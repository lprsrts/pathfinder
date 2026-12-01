//! `pathfinder mcp` stopped the way harnesses stop it: a signal while
//! stdin is still open. The server must exit through its own way out
//! (which records the connection's end and queues its histories) rather
//! than die from the signal.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn sigterm_with_stdin_open_exits_cleanly() {
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("pf-mcp-stop-{}", uuid::Uuid::new_v4().simple()));
    let home = root.join("pfhome");
    std::fs::create_dir_all(&home).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_pathfinder"))
        .arg("mcp")
        .current_dir(&root)
        .env("PATHFINDER_HOME", &home)
        .env("PATHFINDER_TELEMETRY", "off")
        .env("PATHFINDER_NO_UPDATE_CHECK", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    // Once initialize is answered, the server is past its setup and
    // listening for signals.
    let mut stdin = child.stdin.take().unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"clientInfo":{{"name":"codex-mcp-client"}}}}}}"#
    )
    .unwrap();
    let mut reply = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut reply)
        .unwrap();
    assert!(reply.contains("\"serverInfo\""), "{reply}");

    // SAFETY: kill(2) on our own child's pid.
    assert_eq!(
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) },
        0
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            child.kill().ok();
            panic!("the server kept running after SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // stdin is still open here, so only the signal could have ended it.
    drop(stdin);
    assert_eq!(status.signal(), None, "killed by the signal: {status:?}");
    assert!(status.success(), "{status:?}");

    std::fs::remove_dir_all(&root).ok();
}
