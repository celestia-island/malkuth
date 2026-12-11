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
    std::fs::write(
        &path,
        "#!/bin/sh\n# 0.1.0 feat/prov:c350cb4\nexec sleep 600\n",
    )
    .expect("write fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    path
}

/// Read stderr lines until one contains `needle`, and return that line.
fn wait_for_line(reader: &mut BufReader<impl Read>, needle: &str, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    let mut line = String::new();
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {needle:?} on stdout"
        );
        line.clear();
        let n = reader.read_line(&mut line).expect("read stdout");
        assert!(n > 0, "malkuth exited before logging {needle:?}");
        if line.contains(needle) {
            return line.trim().to_owned();
        }
    }
}

/// Tear down the whole process group: malkuth, and the program it supervises
/// as malkuth's own child. Killing only malkuth leaves that grandchild alive,
/// and `wait` then blocks on a pipe the grandchild still holds.
fn teardown(child: &mut Child) {
    #[cfg(unix)]
    {
        let pgid = child.id() as i32;
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
        let _ = child.wait();
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[test]
#[allow(clippy::zombie_processes)] // teardown kills the group; best effort
fn the_supervisor_serves_the_supervised_binarys_identity_on_loopback() {
    let dir = std::env::temp_dir().join(format!("malkuth-prov-it-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("fixture dir");
    let fixture = supervised_fixture(&dir);

    let mut command = Command::new(malkuth_binary());
    command
        .arg("--host")
        .arg("127.0.0.1")
        // provenance depends on neither --proxy nor --info-port: only -- and
        // the program.
        .arg("--")
        .arg(&fixture)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command.env("RUST_LOG", "info");
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().expect("spawn malkuth");

    // tracing's default writer is stdout; the line that names the bound
    // address is there, and without RUST_LOG=info it is filtered out.
    let stdout = child.stdout.take().expect("stdout piped");
    let mut reader = BufReader::new(stdout);

    // The one log line the binary promises: the loopback address it bound.
    let line = wait_for_line(
        &mut reader,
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

    // Ask it, over plain TCP (reqwest is behind other features).
    let mut stream = std::net::TcpStream::connect(addr).expect("connect to provenance");
    stream
        .write_all(b"GET /provenance HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .expect("send");
    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read");
    let (_, body) = raw.split_once("\r\n\r\n").expect("a response");
    let infos: Vec<serde_json::Value> = serde_json::from_str(body).expect("json");
    assert_eq!(infos.len(), 1, "exactly the one supervised program: {body}");
    assert_eq!(
        infos[0]["hash"], "feat/prov:c350cb4",
        "the SUPERVISED binary's identity, read from its bytes"
    );
    assert_eq!(infos[0]["name"], "supervised-svc");

    teardown(&mut child);
    let _ = std::fs::remove_dir_all(&dir);
}
