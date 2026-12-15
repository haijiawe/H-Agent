//! Live ConPTY acceptance. Run on Windows with a real console host:
//!
//! `cargo test -p haijiawe-exec --offline --test pty -- --ignored --nocapture`

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use haijiawe_exec::{PtyOptions, PtySession, Stream};

#[test]
#[ignore = "requires a Windows host with ConPTY (Windows 10 1809 or newer)"]
fn a_conpty_session_runs_a_command_and_returns_its_output() {
    if !cfg!(windows) {
        eprintln!("SKIP: ConPTY is Windows-only");
        return;
    }
    let output = Arc::new(Mutex::new(Vec::<u8>::new()));
    let sink = Arc::clone(&output);
    let observer: haijiawe_exec::Observer = Arc::new(move |stream, bytes| {
        if stream == Stream::Out {
            if let Ok(mut sink) = sink.lock() {
                sink.extend_from_slice(bytes);
            }
        }
    });
    let mut session = PtySession::start(PtyOptions {
        command: if cfg!(windows) {
            "powershell.exe".into()
        } else {
            "/bin/sh".into()
        },
        args: if cfg!(windows) {
            vec![
                "-NoLogo".into(),
                "-NoProfile".into(),
                "-Command".into(),
                "Write-Output pty-hello".into(),
            ]
        } else {
            vec!["-c".into(), "echo pty-hello".into()]
        },
        dir: None,
        cols: 80,
        rows: 24,
        observe: Some(observer),
    })
    .expect("start ConPTY");
    let started = Instant::now();
    let mut status = session.status();
    while status.running && started.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
        status = session.status();
    }
    assert!(!status.running, "child did not exit: {status:?}");
    assert_eq!(status.exit_code, Some(0), "status: {status:?}");
    let bytes = output.lock().expect("output").clone();
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        text.contains("pty-hello"),
        "ConPTY output did not contain the marker: {text:?}"
    );
}
