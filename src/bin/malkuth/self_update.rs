//! Self-update: spawn a new binary inheriting a listener fd.
//!
//! Uses `std::process::Command::pre_exec()` to clear `FD_CLOEXEC` on the
//! listener fd before the child execs, then passes the fd number via the
//! `MALKUTH_LISTEN_FD` environment variable.
//!
//! All other fds with `FD_CLOEXEC` set (tokio's eventfd, timer fd, epoll fd,
//! etc.) are automatically closed by the kernel at exec time — no blind
//! close loop, no undefined behaviour.

use std::os::unix::{io::RawFd, process::CommandExt};

/// Environment variable name used to hand the inherited fd number to the
/// child process.
pub const LISTEN_FD_ENV: &str = "MALKUTH_LISTEN_FD";

/// Spawn `program` with `args` as a child process, preserving `listen_fd`
/// across the exec boundary by clearing its `FD_CLOEXEC` flag in the child's
/// `pre_exec` hook.
///
/// On success the returned [`std::process::Child`] represents the new
/// process.  The caller is responsible for waiting on it and/or terminating
/// the current (parent) process once handoff is complete.
///
/// # Safety
///
/// `pre_exec` runs in the child after `fork(2)` but before `execve(2)`.
/// Only async-signal-safe operations are legal there; `fcntl` is safe.
pub fn spawn_with_listen_fd(
    program: &str,
    args: &[String],
    listen_fd: RawFd,
) -> std::io::Result<std::process::Child> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args);
    prepare_command_with_listen_fd(&mut cmd, listen_fd);
    cmd.spawn()
}

/// Configure `cmd` to inherit `listen_fd` across exec by clearing `FD_CLOEXEC`
/// in `pre_exec` and exporting `LISTEN_FD_ENV`.
///
/// Fails `pre_exec` with the OS error if `fcntl` cannot inspect or update
/// `listen_fd` (for example `EBADF` on a closed descriptor) instead of
/// silently exec'ing without a usable listener fd.
fn prepare_command_with_listen_fd(cmd: &mut std::process::Command, listen_fd: RawFd) {
    cmd.env(LISTEN_FD_ENV, listen_fd.to_string());

    unsafe {
        cmd.pre_exec(move || {
            let flags = libc::fcntl(listen_fd, libc::F_GETFD);
            if flags == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::fcntl(listen_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Check if the current process was started with an inherited listener fd.
/// Returns the fd number if `LISTEN_FD_ENV` is set and valid.
fn parse_inherited_listener_fd(raw: Option<&str>) -> Option<i32> {
    let val: i32 = raw?.trim().parse().ok()?;
    (val >= 3).then_some(val)
}

pub fn inherited_listener_fd() -> Option<i32> {
    parse_inherited_listener_fd(std::env::var(LISTEN_FD_ENV).ok().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_inherited_listener_fd_enforces_minimum_fd_without_env_mutation() {
        assert_eq!(parse_inherited_listener_fd(None), None);
        assert_eq!(parse_inherited_listener_fd(Some("")), None);
        assert_eq!(parse_inherited_listener_fd(Some("not_a_number")), None);
        assert_eq!(parse_inherited_listener_fd(Some("-1")), None);
        assert_eq!(parse_inherited_listener_fd(Some("0")), None);
        assert_eq!(parse_inherited_listener_fd(Some("2")), None);
        assert_eq!(parse_inherited_listener_fd(Some("3")), Some(3));
        assert_eq!(parse_inherited_listener_fd(Some(" 42 ")), Some(42));
    }

    /// All inherited-fd cases in ONE test: they mutate the same process
    /// environment variable, so running them as separate #[test]s races
    /// (one test's remove_var lands between another's set_var and assert)
    /// and flakes on loaded CI runners. Sequential here, deterministic.
    #[test]
    fn inherited_fd_env_handling() {
        // Unset → None.
        unsafe { std::env::remove_var(LISTEN_FD_ENV) };
        assert!(inherited_listener_fd().is_none());

        // Valid fd number → Some(fd).
        unsafe { std::env::set_var(LISTEN_FD_ENV, "5") };
        assert_eq!(inherited_listener_fd(), Some(5));

        // Non-numeric → None.
        unsafe { std::env::set_var(LISTEN_FD_ENV, "not_a_number") };
        assert!(inherited_listener_fd().is_none());

        // Below the std-fd range → None.
        unsafe { std::env::set_var(LISTEN_FD_ENV, "2") };
        assert!(inherited_listener_fd().is_none());

        unsafe { std::env::remove_var(LISTEN_FD_ENV) };
    }

    #[test]
    fn spawn_with_listen_fd_preserves_open_fd_and_rejects_closed_fd() {
        struct FdGuard(Option<RawFd>);
        impl FdGuard {
            fn raw(&self) -> RawFd {
                self.0.expect("fd still open")
            }
            fn close_now(&mut self) {
                if let Some(fd) = self.0.take() {
                    unsafe { libc::close(fd) };
                }
            }
        }
        impl Drop for FdGuard {
            fn drop(&mut self) {
                self.close_now();
            }
        }

        let mut fds = [0 as RawFd; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let mut read_guard = FdGuard(Some(fds[0]));
        let mut write_guard = FdGuard(Some(fds[1]));
        assert_eq!(
            unsafe { libc::fcntl(read_guard.raw(), libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );

        // 1) Open fd: spawn_with_listen_fd succeeds and child receives LISTEN_FD_ENV.
        let status = spawn_with_listen_fd(
            "/bin/sh",
            &["-c".into(), r#"test "$MALKUTH_LISTEN_FD" -ge 3"#.into()],
            read_guard.raw(),
        )
        .expect("spawn_with_listen_fd with valid cloexec fd must succeed")
        .wait()
        .unwrap();
        assert!(status.success());

        // 2) When python3 is available, verify the exact FD_CLOEXEC-cleared
        // descriptor is readable across exec via MALKUTH_LISTEN_FD.
        let has_python = std::process::Command::new("python3")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if has_python {
            let byte = b"Z";
            assert_eq!(
                unsafe { libc::write(write_guard.raw(), byte.as_ptr().cast(), 1) },
                1
            );
            write_guard.close_now();

            let script = r#"python3 -c 'import os, sys; fd=int(os.environ["MALKUTH_LISTEN_FD"]); sys.stdout.write(os.read(fd, 1).decode())'"#;
            let mut cmd = std::process::Command::new("/bin/sh");
            cmd.args(["-c", script]);
            prepare_command_with_listen_fd(&mut cmd, read_guard.raw());
            let out = cmd
                .output()
                .expect("running command with cleared FD_CLOEXEC must succeed");
            assert!(
                out.status.success(),
                "stderr: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(String::from_utf8_lossy(&out.stdout), "Z");
        }

        // 3) Closed fd: pre_exec must fail with EBADF instead of silently
        // ignoring F_GETFD == -1.
        let closed_fd = read_guard.raw();
        drop(write_guard);
        read_guard.close_now();
        let err = spawn_with_listen_fd("/bin/sh", &["-c".into(), "exit 0".into()], closed_fd);
        assert!(err.is_err(), "closed fd must fail spawn pre_exec");
    }
}
