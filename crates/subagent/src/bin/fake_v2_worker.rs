//! A tiny, deterministic protocol-v2 worker used by `crates/subagent/tests/backend_v2.rs`.
//!
//! It exists so the process backend's initialize handshake, run outcome and
//! cancellation forwarding can be tested with a native process instead of a
//! shell script: platform shells start slowly and at unpredictable times on a
//! loaded CI runner. It is not a product worker.

use std::io::{self, BufRead, BufReader, Write};
use std::process::ExitCode;

use serde_json::{json, Value};

fn main() -> ExitCode {
    let marker = std::env::args().nth(1).unwrap_or_default();
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut stdout = stdout.lock();
    let mut initialized = false;
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return ExitCode::SUCCESS,
            Ok(_) => {}
            Err(_) => return ExitCode::FAILURE,
        }
        let Ok(request) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let op = request
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        match op {
            "initialize" => {
                initialized = true;
                if !emit(
                    &mut stdout,
                    json!({
                        "v": 2,
                        "ok": true,
                        "op": "initialize",
                        "id": id,
                        "capabilities": ["run", "resume", "cancel", "shutdown"],
                    }),
                ) {
                    return ExitCode::FAILURE;
                }
            }
            "run" => {
                if !initialized {
                    if !emit(
                        &mut stdout,
                        json!({
                            "v": 2,
                            "ok": false,
                            "op": "run",
                            "id": id,
                            "stopReason": "refused",
                            "diagnostic": {"stage": "run", "category": "invalid-result"},
                        }),
                    ) {
                        return ExitCode::FAILURE;
                    }
                    continue;
                }
                let prompt = request
                    .get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if prompt == "cancel-me" {
                    if !marker.is_empty() {
                        let _ = std::fs::write(&marker, "started");
                    }
                    let mut next = String::new();
                    loop {
                        next.clear();
                        match reader.read_line(&mut next) {
                            Ok(0) => return ExitCode::SUCCESS,
                            Ok(_) => {}
                            Err(_) => return ExitCode::FAILURE,
                        }
                        let Ok(control) = serde_json::from_str::<Value>(next.trim()) else {
                            continue;
                        };
                        let control_op = control
                            .get("op")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let control_id = control.get("id").cloned().unwrap_or(Value::Null);
                        if control_op == "cancel" {
                            if !emit(
                                &mut stdout,
                                json!({
                                    "v": 2,
                                    "ok": true,
                                    "op": "cancel",
                                    "id": control_id,
                                    "accepted": true,
                                }),
                            ) || !emit(
                                &mut stdout,
                                json!({
                                    "v": 2,
                                    "ok": false,
                                    "op": "run",
                                    "id": id,
                                    "stopReason": "cancelled",
                                    "diagnostic": {"stage": "run", "category": "cancelled"},
                                }),
                            ) {
                                return ExitCode::FAILURE;
                            }
                            break;
                        }
                        if control_op == "shutdown" {
                            let _ = emit(
                                &mut stdout,
                                json!({"v": 2, "ok": true, "op": "shutdown", "id": control_id}),
                            );
                            return ExitCode::SUCCESS;
                        }
                    }
                } else if !emit(
                    &mut stdout,
                    json!({
                        "v": 2,
                        "ok": true,
                        "op": "run",
                        "id": id,
                        "sessionId": "s1",
                        "text": "ok",
                        "turns": 1,
                        "steps": 1,
                        "stopReason": "completed",
                    }),
                ) {
                    return ExitCode::FAILURE;
                }
            }
            "shutdown" => {
                let _ = emit(
                    &mut stdout,
                    json!({"v": 2, "ok": true, "op": "shutdown", "id": id}),
                );
                return ExitCode::SUCCESS;
            }
            _ => {}
        }
    }
}

fn emit(stdout: &mut io::StdoutLock<'_>, value: Value) -> bool {
    writeln!(stdout, "{value}").is_ok() && stdout.flush().is_ok()
}
