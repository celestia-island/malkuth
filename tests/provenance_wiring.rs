//! The malkuth binary, run as a supervisor, serves the identity of the
//! binary it supervises on loopback. This is the wiring test: everything in
//! the library is pinned under `cargo test --lib`, but the lines that make
//! the feature exist in production are in the binary, and deleting them
//! left every library test green (review round 2, M4/M5).

use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn malkuth_binary() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_malkuth"))
}

/// A supervised "binary": an executable script whose bytes carry a family
/// identity line, so collect_binaries finds it the way it finds a real one.
/// It sleeps long enough for the test to ask, and is killed with the group.
fn supervised_fixture(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("supervised-svc");
    // The identity must be in the file's bytes: plana_build_info bakes it
    // into .rodata and the scanner reads raw bytes, so a literal line is a
    // faithful stand-in.
    // The script touches a marker before sleeping, so the test can tell
    // "malkuth spawned it" from "malkuth tried and the shebang was bad".
    // An earlier cut only asked /provenance, which answers even when the
    // pod never came up (review round 5, S2-2).
    std::fs::write(
        &path,
        "#!/bin/sh\n# 0.1.0 feat/prov:c350cb4\ntouch \"$(dirname \"$0\")/started\"\nexec sleep 600\n",
    )
    .expect("write fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    path
}

/// A running supervisor and its process group, killed on drop even if the
/// test panics. The supervised program is malkuth's child and does not die
/// with it; killing only malkuth leaves that program running, so the whole
/// group goes.
struct Supervisor(Child);

impl Supervisor {
    fn spawn(
        fixture: &std::path::Path,
        extra_args: &[std::path::PathBuf],
    ) -> (Self, BufReader<std::process::ChildStdout>) {
        let mut command = Command::new(malkuth_binary());
        command
            // --host 0.0.0.0 on purpose: provenance must bind loopback even when
            // the supervisor's own host is not loopback. With 127.0.0.1 here
            // a bind to --host would be indistinguishable from a bind to
            // 127.0.0.1, and that mutation survived review round 4.
            .arg("--host")
            .arg("0.0.0.0")
            // provenance depends on neither --proxy nor --info-port: only --
            // and the program.
            .arg("--")
            .arg(fixture)
            .args(extra_args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // malkuth defaults RUST_LOG to info, so the address line is on
            // stdout; set it anyway so a changed default cannot hang this.
            .env("RUST_LOG", "info")
            // And NO_COLOR: tracing paints `addr` and `=` separately when the
            // stream is a tty or NO_COLOR is unset, so the line reads
            // `\x1b[3maddr\x1b[0m\x1b[2m=\x1b[0m127.0.0.1:...` and a
            // plain `split("addr=")` never matches. The test passed only
            // because this host happened to export NO_COLOR (review round 5).
            .env("NO_COLOR", "1");
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command.spawn().expect("spawn malkuth");
        let stdout = child.stdout.take().expect("stdout piped");
        (Self(child), BufReader::new(stdout))
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let pgid = self.0.id() as i32;
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
        #[cfg(not(unix))]
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Read lines until one contains `needle`, or panic after `timeout`.
///
/// `read_line` blocks, so the deadline is enforced by reading on a helper
/// thread and receiving with a timeout; an earlier cut checked the clock
/// after the read, which never fired when the line never came.
fn wait_for_line(
    reader: BufReader<std::process::ChildStdout>,
    needle: &'static str,
    timeout: Duration,
) -> String {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if line.contains(needle) {
                        let _ = tx.send(line.trim().to_owned());
                        break;
                    }
                }
            }
        }
    });
    rx.recv_timeout(timeout)
        .unwrap_or_else(|e| panic!("no {needle:?} line on stdout within {timeout:?}: {e}"))
}

#[test]
#[allow(clippy::zombie_processes)] // the guard kills the group on drop
fn the_supervisor_serves_the_supervised_binarys_identity_on_loopback() {
    let dir = std::env::temp_dir().join(format!("malkuth-prov-it-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("fixture dir");
    let fixture = supervised_fixture(&dir);

    // A config file passed as the program's own argument. It carries a
    // family identity line too, on purpose: an earlier cut listed every
    // argument that named a file, so this file would have been reported as
    // a supervised binary, and a forged identity could be planted that way.
    // Only the program after `--` is supervised; its argv is its own.
    let decoy_config = dir.join("app.toml");
    std::fs::write(
        &decoy_config,
        "# 9.9.9 evil/main:deadbeef\nkey = \"value\"\n",
    )
    .expect("write decoy config");
    // Executable on purpose too: one candidate mutation lists every argument
    // that is a file, another every argument carrying the execute bit. This
    // file has both, so either rule reports it (review round 5, M2).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&decoy_config, std::fs::Permissions::from_mode(0o755))
            .expect("chmod decoy");
    }

    let (_guard, stdout) = Supervisor::spawn(&fixture, std::slice::from_ref(&decoy_config));

    // The pod must actually be running: /provenance answers even when the
    // supervised program never started, so the marker is what proves it.
    let marker = dir.join("started");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !marker.exists() {
        assert!(
            Instant::now() < deadline,
            "malkuth never spawned the supervised program (no marker file)"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // The one log line the binary promises: the loopback address it bound.
    let line = wait_for_line(
        stdout,
        "build provenance served on loopback",
        Duration::from_secs(20),
    );
    let addr = line
        .split("addr=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("no addr= in: {line}"));
    assert!(
        addr.starts_with("127.0.0.1:"),
        "provenance must bind loopback, got {addr}"
    );
    // And prove it, rather than trusting the line the binary printed about
    // itself. 127.0.0.0/8 is all loopback on Linux, so a server bound to
    // 0.0.0.0 answers on 127.0.0.2 while one bound to 127.0.0.1 does not.
    // A mutation that binds --host and prints a comforting log line passed
    // every gate before this (review round 5, M4).
    #[cfg(target_os = "linux")]
    {
        let port: u16 = addr
            .rsplit(':')
            .next()
            .expect("a port")
            .parse()
            .expect("port");
        assert!(
            std::net::TcpStream::connect(("127.0.0.2", port)).is_err(),
            "provenance answered on another loopback address, so it is not bound to 127.0.0.1"
        );
    }

    // Ask it, over plain TCP (reqwest is behind other features).
    let mut stream = std::net::TcpStream::connect(addr).expect("connect to provenance");
    stream
        .write_all(b"GET /provenance HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .expect("send");
    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read");
    let (head, body) = raw.split_once("\r\n\r\n").expect("a response");
    // The status matters: a handler that errors on an empty program list still
    // sends a body shaped like the happy case, and an earlier cut read only
    // the body (review round 5, M5).
    assert!(
        head.lines().next().unwrap_or_default().contains(" 200"),
        "provenance must answer 200: {head}"
    );
    let infos: Vec<serde_json::Value> = serde_json::from_str(body).expect("json");
    assert_eq!(
        infos.len(),
        1,
        "exactly the one supervised program; the config file passed as an argument is not one: {body}"
    );
    assert_eq!(
        infos[0]["hash"], "feat/prov:c350cb4",
        "the SUPERVISED binary's identity, read from its bytes"
    );
    assert_eq!(infos[0]["name"], "supervised-svc");
    // The hash is shortened to seven characters, so the forged identity
    // would appear as `evil/main:deadbee`; an earlier cut looked for the
    // full `deadbeef` and could never match.
    assert!(
        !body.contains("deadbee") && !body.contains("evil/main"),
        "a forged identity in an argument file must never be reported: {body}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
