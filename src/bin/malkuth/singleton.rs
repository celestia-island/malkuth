//! Singleton lock for the malkuth watchdog binary.
//!
//! Uses O_CREAT|O_EXCL (CREATE_NEW on Windows) to atomically create a
//! lock file keyed by proxy port. The lock file records:
//! - PID
//! - Creation time (Unix epoch seconds.nanos)
//! - Binary build mtime (Unix epoch seconds.nanos)
//! - Binary path
//! - Working directory
//!
//! Lock directory defaults to /tmp/malkuth-locks (Unix) / %TEMP%\malkuth-locks
//! (Windows). Override via the `lock.dir` key in the configuration file
//! (`MALKUTH_CONFIG`; the retired `MALKUTH_LOCK_DIR` env name no longer feeds
//! it).
//!
//! - Same binary mtime → refuses to start.
//! - Different mtime → SIGTERM old, wait, SIGKILL, proceed.
//! - Old process dead → removes stale lock file, proceeds.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process;
use std::time::SystemTime;

/// Metadata written into every lock file.
struct LockMeta {
    pid: u32,
    created_at: SystemTime,
    build_mtime: SystemTime,
    binary_path: PathBuf,
    working_dir: PathBuf,
}

impl LockMeta {
    fn serialize(&self) -> String {
        let c = self
            .created_at
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let b = self
            .build_mtime
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        format!(
            "{}\n{}.{}\n{}.{}\n{}\n{}",
            self.pid,
            c.as_secs(),
            c.subsec_nanos(),
            b.as_secs(),
            b.subsec_nanos(),
            self.binary_path.display(),
            self.working_dir.display(),
        )
    }

    fn deserialize(raw: &str) -> Option<Self> {
        let lines: Vec<&str> = raw.trim().lines().collect();
        if lines.len() < 5 {
            return None;
        }
        let pid: u32 = lines[0].parse().ok()?;
        let created_at = parse_time(lines[1])?;
        let build_mtime = parse_time(lines[2])?;
        let binary_path = PathBuf::from(lines[3]);
        let working_dir = PathBuf::from(lines[4]);
        Some(LockMeta {
            pid,
            created_at,
            build_mtime,
            binary_path,
            working_dir,
        })
    }
}

fn parse_time(s: &str) -> Option<SystemTime> {
    let (secs, nsecs) = s.split_once('.')?;
    let s: u64 = secs.parse().ok()?;
    let n: u32 = nsecs.parse().ok()?;
    SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::new(s, n))
}

pub struct SingletonGuard {
    _lock_path: PathBuf,
}

impl Drop for SingletonGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self._lock_path);
    }
}

#[derive(Debug)]
pub enum SingletonError {
    AlreadyRunning(u32),
    Io(std::io::Error),
}

impl std::fmt::Display for SingletonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SingletonError::AlreadyRunning(pid) => {
                write!(f, "another malkuth instance is already running (pid {pid})")
            }
            SingletonError::Io(e) => write!(f, "singleton lock I/O error: {e}"),
        }
    }
}

impl From<std::io::Error> for SingletonError {
    fn from(e: std::io::Error) -> Self {
        SingletonError::Io(e)
    }
}

// ── Platform helpers ────────────────────────────────────────────

#[cfg(unix)]
fn is_process_alive(pid: u32) -> Option<bool> {
    // 0 targets the caller's process group in kill(2) and u32::MAX casts to -1
    // (all processes); neither can identify a single lock holder.
    let pid_t = i32::try_from(pid).ok()?;
    if pid_t <= 0 {
        return None;
    }
    let rc = unsafe { libc::kill(pid_t, 0) };
    if rc == 0 {
        return Some(true);
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::ESRCH) => Some(false),
        Some(libc::EPERM) => Some(true),
        _ => None,
    }
}

#[cfg(unix)]
fn kill_process(pid: u32) -> std::io::Result<()> {
    let pid_t = i32::try_from(pid).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "pid exceeds i32::MAX")
    })?;
    if pid_t <= 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing to signal non-positive pid",
        ));
    }
    let rc = unsafe { libc::kill(pid_t, libc::SIGTERM) };
    if rc != 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(libc::ESRCH) {
            return Ok(());
        }
        return Err(e);
    }
    for _ in 0..20 {
        if is_process_alive(pid) == Some(false) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    unsafe {
        libc::kill(pid_t, libc::SIGKILL);
    }
    Ok(())
}

#[cfg(windows)]
fn is_process_alive(pid: u32) -> Option<bool> {
    if pid == 0 {
        return Some(false);
    }
    let out = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let needle = pid.to_string();
    let alive = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .any(|tok| tok == needle);
    Some(alive)
}

#[cfg(windows)]
fn kill_process(pid: u32) -> std::io::Result<()> {
    if is_process_alive(pid) == Some(false) {
        return Ok(());
    }
    let s = std::process::Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .status()?;
    if !s.success() {
        return Err(std::io::Error::other("taskkill failed"));
    }
    for _ in 0..20 {
        if is_process_alive(pid) == Some(false) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
}

// ── Main acquire logic ──────────────────────────────────────────

/// Maximum stale-lock cleanup retries before giving up with AlreadyRunning.
const MAX_ACQUIRE_RETRIES: usize = 8;

pub fn acquire(proxy_port: u16) -> Result<SingletonGuard, SingletonError> {
    let lock_dir = lock_dir_path();
    acquire_in(&lock_dir, proxy_port)
}

fn acquire_in(
    lock_dir: &std::path::Path,
    proxy_port: u16,
) -> Result<SingletonGuard, SingletonError> {
    fs::create_dir_all(lock_dir).ok();
    // Audit malkuth-R1-3: the lock directory must not be world-writable
    // — a permissive mode lets any local user pre-plant lock files.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(lock_dir, std::fs::Permissions::from_mode(0o755));
    }
    let lock_path = lock_dir.join(format!("malkuth-{proxy_port}.lock"));

    let meta = LockMeta {
        pid: process::id(),
        created_at: SystemTime::now(),
        build_mtime: get_binary_mtime().unwrap_or(SystemTime::UNIX_EPOCH),
        binary_path: std::env::current_exe().unwrap_or_default(),
        working_dir: std::env::current_dir().unwrap_or_default(),
    };

    for _attempt in 0..MAX_ACQUIRE_RETRIES {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut file) => {
                if let Err(e) = file.write_all(meta.serialize().as_bytes()) {
                    drop(file);
                    let _ = fs::remove_file(&lock_path);
                    return Err(SingletonError::Io(e));
                }
                return Ok(SingletonGuard {
                    _lock_path: lock_path,
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let Some(old_meta) = read_meta(&lock_path) else {
                    // Unparseable/truncated lock file (or unreadable): never fall
                    // back to pid 0 and trigger a spurious kill/reclaim loop.
                    return Err(SingletonError::AlreadyRunning(0));
                };

                match is_process_alive(old_meta.pid) {
                    Some(false) => {
                        let _ = fs::remove_file(&lock_path);
                        continue;
                    }
                    None => {
                        // Cannot verify liveness safely — refuse rather than risk killing
                        // an unrelated live process.
                        return Err(SingletonError::AlreadyRunning(old_meta.pid));
                    }
                    Some(true) => {}
                }

                if meta.build_mtime == old_meta.build_mtime {
                    return Err(SingletonError::AlreadyRunning(old_meta.pid));
                }

                if old_meta.pid == process::id() {
                    return Err(SingletonError::AlreadyRunning(old_meta.pid));
                }

                eprintln!(
                    "malkuth: killing old instance (pid {}, different build)",
                    old_meta.pid
                );
                if let Err(e) = kill_process(old_meta.pid) {
                    eprintln!(
                        "malkuth: failed to stop old instance (pid {}): {e}",
                        old_meta.pid
                    );
                    return Err(SingletonError::AlreadyRunning(old_meta.pid));
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
                let _ = fs::remove_file(&lock_path);
            }
            Err(e) => return Err(SingletonError::Io(e)),
        }
    }
    Err(SingletonError::AlreadyRunning(0))
}

fn lock_dir_path() -> PathBuf {
    // `lock.dir` in the configuration file; the old `MALKUTH_LOCK_DIR`
    // environment name deliberately no longer serves it.
    if let Some(dir) = malkuth::deployment::lock_dir() {
        return dir;
    }
    #[cfg(unix)]
    {
        // Audit malkuth-R1-3: /run/malkuth is root-owned (mode 0755) on
        // systemd systems — a local low-privilege user can no longer
        // pre-plant lock files to weaponise the stale-instance kill.
        PathBuf::from("/run/malkuth/locks")
    }
    #[cfg(windows)]
    {
        std::env::temp_dir().join("malkuth-locks")
    }
}

fn read_meta(lock_path: &std::path::Path) -> Option<LockMeta> {
    let mut buf = String::new();
    let mut f = fs::File::open(lock_path).ok()?;
    f.read_to_string(&mut buf).ok()?;
    LockMeta::deserialize(&buf)
}

fn get_binary_mtime() -> Option<SystemTime> {
    std::env::current_exe()
        .ok()?
        .metadata()
        .ok()?
        .modified()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "malkuth-singleton-{tag}-{}-{}",
                process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn lock_meta_roundtrips_and_rejects_malformed() {
        let meta = LockMeta {
            pid: 42424,
            created_at: SystemTime::UNIX_EPOCH + std::time::Duration::new(1_700_000_123, 456),
            build_mtime: SystemTime::UNIX_EPOCH + std::time::Duration::new(1_700_000_789, 999),
            binary_path: PathBuf::from("/usr/local/bin/malkuth"),
            working_dir: PathBuf::from("/srv/app"),
        };
        let raw = meta.serialize();
        let parsed = LockMeta::deserialize(&raw).expect("valid lock meta");
        assert_eq!(parsed.pid, 42424);
        assert_eq!(parsed.created_at, meta.created_at);
        assert_eq!(parsed.build_mtime, meta.build_mtime);
        assert_eq!(parsed.binary_path, meta.binary_path);
        assert_eq!(parsed.working_dir, meta.working_dir);

        assert!(LockMeta::deserialize("").is_none());
        assert!(LockMeta::deserialize("123\nbad\n1.0\n/bin\n/wd").is_none());
        assert!(LockMeta::deserialize("123\n1.0\n1.0\n/bin").is_none());
        assert!(LockMeta::deserialize("not-a-pid\n1.0\n1.0\n/bin\n/wd").is_none());
        assert!(parse_time("123").is_none());
        assert!(parse_time("abc.0").is_none());
        assert!(parse_time("1.abc").is_none());
    }

    #[test]
    fn acquire_in_creates_cleans_up_on_drop_and_reclaims_stale_lock() {
        let dir = TempDir::new("lifecycle");
        let lock_file = dir.path("malkuth-41001.lock");

        {
            let _guard = acquire_in(&dir.0, 41001).expect("first acquire succeeds");
            assert!(lock_file.exists());
            // Same binary mtime and live PID → refuses to start.
            let err = acquire_in(&dir.0, 41001)
                .err()
                .expect("duplicate must fail");
            assert!(matches!(err, SingletonError::AlreadyRunning(pid) if pid == process::id()));
        }
        assert!(!lock_file.exists(), "drop must remove lock file");

        // Stale lock with an exited child PID is removed and reclaimed.
        #[cfg(unix)]
        let dead_pid = {
            let mut child = process::Command::new("/bin/sh")
                .args(["-c", "exit 0"])
                .spawn()
                .expect("spawn short-lived child");
            let pid = child.id();
            let _ = child.wait();
            pid
        };
        #[cfg(not(unix))]
        let dead_pid = u32::MAX - 1;
        let stale = LockMeta {
            pid: dead_pid,
            created_at: SystemTime::UNIX_EPOCH,
            build_mtime: SystemTime::UNIX_EPOCH,
            binary_path: PathBuf::from("/nonexistent/malkuth"),
            working_dir: PathBuf::from("/nonexistent"),
        };
        fs::write(&lock_file, stale.serialize()).unwrap();
        let _guard = acquire_in(&dir.0, 41001).expect("stale lock must be reclaimed");
        let content = fs::read_to_string(&lock_file).unwrap();
        let current = LockMeta::deserialize(&content).expect("reclaimed lock parses");
        assert_eq!(current.pid, process::id());
    }

    #[test]
    fn acquire_in_refuses_corrupt_lock_and_reports_io_errors() {
        let dir = TempDir::new("corrupt");
        let lock_file = dir.path("malkuth-41002.lock");
        fs::write(&lock_file, "truncated-garbage").unwrap();

        let err = acquire_in(&dir.0, 41002)
            .err()
            .expect("corrupt lock must be refused");
        assert!(matches!(err, SingletonError::AlreadyRunning(0)));
        assert_eq!(fs::read_to_string(&lock_file).unwrap(), "truncated-garbage");

        // Non-existent directory under a regular file returns Io error cleanly.
        let blocker = dir.path("not-a-dir");
        fs::write(&blocker, b"x").unwrap();
        let err = acquire_in(&blocker.join("nested"), 41003)
            .err()
            .expect("file-blocked dir must fail with Io");
        assert!(matches!(err, SingletonError::Io(_)));
        assert!(
            SingletonError::AlreadyRunning(99)
                .to_string()
                .contains("99")
        );
        assert!(
            SingletonError::from(std::io::Error::other("boom"))
                .to_string()
                .contains("boom")
        );
    }

    #[cfg(unix)]
    #[test]
    fn process_liveness_handles_dead_current_and_unrepresentable_pids() {
        // Current process is alive.
        assert_eq!(is_process_alive(process::id()), Some(true));
        // Reaped child process is dead (ESRCH -> Some(false)).
        let mut child = process::Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("spawn short-lived child");
        let dead_pid = child.id();
        let _ = child.wait();
        assert_eq!(is_process_alive(dead_pid), Some(false));
        // kill(0, 0) targets our own process group and kill(-1, 0) (from u32::MAX)
        // targets every process — both must fail closed as None, as must pid > i32::MAX.
        assert_eq!(is_process_alive(0), None);
        assert_eq!(is_process_alive(u32::MAX), None);
        assert_eq!(is_process_alive((i32::MAX as u32) + 1), None);
    }

    #[cfg(unix)]
    #[test]
    fn acquire_in_does_not_reclaim_unrepresentable_pids() {
        let dir = TempDir::new("overflow-pid");
        for (port, bad_pid) in [
            (41004u16, (i32::MAX as u32) + 1),
            (41005u16, u32::MAX),
            (41006u16, 0u32),
        ] {
            let lock_file = dir.path(&format!("malkuth-{port}.lock"));
            let meta = LockMeta {
                pid: bad_pid,
                created_at: SystemTime::UNIX_EPOCH,
                build_mtime: SystemTime::UNIX_EPOCH,
                binary_path: PathBuf::from("/bin/malkuth"),
                working_dir: PathBuf::from("/tmp"),
            };
            fs::write(&lock_file, meta.serialize()).unwrap();
            let err = acquire_in(&dir.0, port)
                .err()
                .expect("unrepresentable pid must fail closed");
            assert!(matches!(err, SingletonError::AlreadyRunning(p) if p == bad_pid));
        }
    }
}
