//! Interactive PTY socket: a persistent shell behind a WebSocket.
//!
//! The line terminal in `terminal.rs` runs one command per frame and keeps no
//! shell state. This socket is the other product surface: keystrokes, resize
//! and merged ConPTY/POSIX output for one shell that stays alive until the
//! socket closes. Process creation still belongs to the CLI; this module only
//! owns the socket, the frames and the lifecycle.

use super::*;

/// Bounds for a client-supplied terminal size. A resize frame is untrusted
/// input; an enormous grid would ask the pseudoconsole to allocate it.
const DEFAULT_COLS: u16 = 120;
const DEFAULT_ROWS: u16 = 30;
const MIN_COLS: u16 = 20;
const MAX_COLS: u16 = 400;
const MIN_ROWS: u16 = 5;
const MAX_ROWS: u16 = 200;
/// One input frame is keystrokes or a short paste, not a file upload.
const MAX_INPUT_BYTES: usize = 64 << 10;
const EXIT_POLL: Duration = Duration::from_millis(40);

struct PtyOutputSink {
    writer: Arc<Mutex<TcpStream>>,
}

impl PtySink for PtyOutputSink {
    fn output(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let frame = json!({
            "kind": kind::OUTPUT,
            "protocol": VERSION,
            "data": base64_encode_padded(bytes),
        });
        send_pty(&self.writer, &frame);
    }
}

impl Server {
    /// Open one interactive shell for a session.
    ///
    /// The factory is absent for non-full-access hosts because a PTY cannot be
    /// wrapped by the existing workspace enforcer, and a full-access host can
    /// still have individual sessions that were narrowed to read-only or
    /// workspace-write; those sessions must use the sandboxed command terminal.
    /// Refusing before the upgrade gives the browser a status instead of a
    /// socket that opens and immediately closes.
    pub(super) fn handle_pty(
        &self,
        request: &Request,
        stream: &mut TcpStream,
        id: &str,
    ) -> ApiResult<Option<Response>> {
        let Some(factory) = self.shared.options.new_pty.clone() else {
            return Err(ApiFailure::new(
                403,
                code::FORBIDDEN,
                "this host offers no interactive terminal: switch to full-access, or use the command terminal in sandboxed sessions",
            ));
        };
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let state = self.fold_session(id).map_err(fold_failure)?;
        let mode = self.session_sandbox_mode(&state);
        if mode != "full-access" {
            let message = if mode == "read-only" {
                "this session is read-only: switch to a wider permission preset first".to_string()
            } else if mode.is_empty() {
                "this session has no recorded sandbox mode and this host declares no default: \
                 the interactive terminal requires an explicit full-access session"
                    .to_string()
            } else {
                format!(
                    "this session runs in {mode}: the interactive terminal only runs in full-access; use the sandboxed command terminal instead"
                )
            };
            return Err(ApiFailure::new(403, code::FORBIDDEN, message));
        }
        let workspace = self.session_workspace(id)?;
        let cwd = PathBuf::from(&workspace);
        if !cwd.is_dir() {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "the session workspace does not exist on this host",
            ));
        }
        let cols = clamp_dim(request.query.get("cols"), DEFAULT_COLS, MIN_COLS, MAX_COLS);
        let rows = clamp_dim(request.query.get("rows"), DEFAULT_ROWS, MIN_ROWS, MAX_ROWS);

        self.ws_upgrade(request, stream)?;
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(None);

        let Ok(writer_stream) = stream.try_clone() else {
            return Ok(None);
        };
        let writer = Arc::new(Mutex::new(writer_stream));
        let sink: Arc<dyn PtySink> = Arc::new(PtyOutputSink {
            writer: Arc::clone(&writer),
        });
        let process = match factory(
            id,
            PtySpawn {
                cwd: cwd.clone(),
                cols,
                rows,
                sink,
            },
        ) {
            Ok(process) => Arc::new(Mutex::new(process)),
            Err(error) => {
                send_pty(
                    &writer,
                    &json!({
                        "kind": kind::DENIED,
                        "protocol": VERSION,
                        "reason": error.message(),
                    }),
                );
                return Ok(None);
            }
        };
        let pid = match process.lock() {
            Ok(process) => process.pid(),
            Err(_) => 0,
        };
        send_pty(
            &writer,
            &json!({
                "kind": "ready",
                "protocol": VERSION,
                "pid": pid,
                "cwd": workspace,
                "cols": cols,
                "rows": rows,
            }),
        );

        // The connection thread blocks on the next client frame, so exit is
        // observed here rather than by polling inside the read loop.
        let monitor_stop = Arc::new(AtomicBool::new(false));
        let monitor = {
            let process = Arc::clone(&process);
            let writer = Arc::clone(&writer);
            let stop = Arc::clone(&monitor_stop);
            thread::spawn(move || loop {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let exit = match process.lock() {
                    Ok(mut process) => process.poll_exit(),
                    Err(_) => None,
                };
                if let Some(exit_code) = exit {
                    send_pty(
                        &writer,
                        &json!({
                            "kind": kind::EXIT,
                            "protocol": VERSION,
                            "exitCode": exit_code,
                        }),
                    );
                    break;
                }
                thread::sleep(EXIT_POLL);
            })
        };

        loop {
            let frame = match read_client_frame(stream) {
                Ok(frame) => frame,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                    continue;
                }
                Err(_) => break,
            };
            match frame {
                ClientFrame::Text(payload) => {
                    let Ok(value) = serde_json::from_slice::<Value>(&payload) else {
                        deny_pty(&writer, "a pty frame must be a JSON object");
                        continue;
                    };
                    match value.get("kind").and_then(Value::as_str).unwrap_or("") {
                        "input" => {
                            let text = value.get("text").and_then(Value::as_str).unwrap_or("");
                            if text.len() > MAX_INPUT_BYTES {
                                deny_pty(&writer, "input frame is too large");
                                continue;
                            }
                            if text.is_empty() {
                                continue;
                            }
                            let written = match process.lock() {
                                Ok(mut process) => process.write(text.as_bytes()),
                                Err(_) => continue,
                            };
                            if let Err(error) = written {
                                deny_pty(&writer, error.message());
                            }
                        }
                        "resize" => {
                            let cols = frame_dim(&value, "cols", MIN_COLS, MAX_COLS);
                            let rows = frame_dim(&value, "rows", MIN_ROWS, MAX_ROWS);
                            if let (Some(cols), Some(rows)) = (cols, rows) {
                                let resized = match process.lock() {
                                    Ok(mut process) => process.resize(cols, rows),
                                    Err(_) => continue,
                                };
                                if let Err(error) = resized {
                                    deny_pty(&writer, error.message());
                                }
                            } else {
                                deny_pty(&writer, "resize needs cols and rows within bounds");
                            }
                        }
                        "kill" => {
                            if let Ok(mut process) = process.lock() {
                                process.kill();
                            }
                        }
                        _ => deny_pty(&writer, "unknown pty frame kind"),
                    }
                }
                ClientFrame::Ping => {
                    if let Ok(mut socket) = writer.lock() {
                        let _ = write_ws_frame(&mut socket, OP_PONG, b"");
                    }
                }
                ClientFrame::Pong => {}
                ClientFrame::Close | ClientFrame::Unsupported => break,
            }
        }

        // The socket is the only thing that asked for this shell. Closing the
        // tab must not leave it running out of sight.
        monitor_stop.store(true, Ordering::Release);
        if let Ok(mut process) = process.lock() {
            process.kill();
        }
        drop(process);
        let _ = monitor.join();
        Ok(None)
    }
}

fn clamp_dim(raw: Option<&String>, fallback: u16, min: u16, max: u16) -> u16 {
    raw.and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(fallback)
        .clamp(min, max)
}

fn frame_dim(value: &Value, key: &str, min: u16, max: u16) -> Option<u16> {
    let parsed = value.get(key)?.as_u64()?;
    if parsed < u64::from(min) || parsed > u64::from(max) {
        return None;
    }
    u16::try_from(parsed).ok()
}

fn deny_pty(writer: &Arc<Mutex<TcpStream>>, reason: &str) {
    send_pty(
        writer,
        &json!({
            "kind": kind::DENIED,
            "protocol": VERSION,
            "reason": reason,
        }),
    );
}

fn send_pty(writer: &Arc<Mutex<TcpStream>>, frame: &Value) {
    if let Ok(mut socket) = writer.lock() {
        let _ = send_ws_json(&mut socket, frame);
    }
}
