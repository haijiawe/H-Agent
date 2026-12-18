//! `pty`: a small number of real terminal sessions.
//!
//! The session itself lives in `h-agent-exec`; this tool owns the table, the
//! append-only log and the offsets a caller reads by. It is registered only in
//! `full-access`, because the Windows enforcer cannot install an AppContainer
//! onto a raw `CreateProcessW` call with a pseudoconsole attribute and the Unix
//! sandbox cannot wrap a fork/exec pseudoterminal. Saying that out loud is
//! better than offering a "confined" terminal that is not confined.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use h_agent_exec::{PtyOptions, PtySession};
use serde_json::{json, Value};

use crate::contract::{Call, Meta, Result as ToolResult, CODE_IO_ERROR, ERR_BAD_ARGS};
use crate::truncate::{effective_limits, Limits};
use crate::Tool;

const MAX_LOG_BYTES: usize = 8 << 20;
const DEFAULT_OUTPUT_BYTES: usize = 64 << 10;
const MAX_OUTPUT_BYTES: usize = 512 << 10;
const MAX_SESSIONS: usize = 4;
const MAX_ARGS: usize = 64;
const PTY_SCOPE_NOTE: &str =
    "pty sessions are process-local: a harness restart loses this table; use kill before abandoning a session";
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

pub struct PtyTool {
    limits: Limits,
    sessions: Mutex<BTreeMap<String, SessionRecord>>,
}

struct SessionRecord {
    id: String,
    command: String,
    started: Instant,
    log: PathBuf,
    log_bytes: Arc<AtomicUsize>,
    log_truncated: Arc<AtomicBool>,
    session: Arc<Mutex<PtySession>>,
    pid: u32,
    cols: u16,
    rows: u16,
    killed: bool,
}

impl PtyTool {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            sessions: Mutex::new(BTreeMap::new()),
        }
    }

    fn start(&self, call: &Call) -> ToolResult {
        let args = match call.args.as_object() {
            Some(args) => args,
            None => return ToolResult::error(ERR_BAD_ARGS, "pty: arguments must be an object"),
        };
        let command = match args.get("command").and_then(Value::as_str) {
            Some(value) => value,
            None => default_shell(),
        }
        .trim()
        .to_string();
        if command.is_empty() {
            return ToolResult::error(ERR_BAD_ARGS, "pty: command is empty");
        }
        let argv = match string_array(args.get("args"), "args", MAX_ARGS) {
            Ok(argv) => argv,
            Err(err) => return ToolResult::error(ERR_BAD_ARGS, format!("pty: {err}")),
        };
        let spec_line = format!("{} {}", command, argv.join(" "));
        if let Some(reason) = crate::builtin::danger::dangerous(&spec_line) {
            return ToolResult::error(
                crate::builtin::SHELL_CODE_BLOCKED,
                format!("pty: blocked by the dangerous-command policy: {reason}"),
            )
            .with_meta("blocked", json!(reason));
        }
        let cols = match dimension(args.get("cols"), "cols", 120) {
            Ok(value) => value,
            Err(err) => return ToolResult::error(ERR_BAD_ARGS, format!("pty: {err}")),
        };
        let rows = match dimension(args.get("rows"), "rows", 30) {
            Ok(value) => value,
            Err(err) => return ToolResult::error(ERR_BAD_ARGS, format!("pty: {err}")),
        };
        let dir = match args.get("dir").and_then(Value::as_str) {
            None => PathBuf::from(&call.workspace),
            Some(raw) if raw.trim().is_empty() => {
                return ToolResult::error(ERR_BAD_ARGS, "pty: dir is empty")
            }
            Some(raw) => match crate::path::resolve(&call.workspace, raw) {
                Ok(path) => {
                    if crate::path::rel(&call.workspace, &path).is_none() {
                        return ToolResult::error(
                            crate::CODE_OUTSIDE_WORKSPACE,
                            format!("pty: dir {raw:?} is outside the workspace"),
                        );
                    }
                    path
                }
                Err(err) => {
                    return ToolResult::error(
                        if crate::path::is_outside(&err) {
                            crate::CODE_OUTSIDE_WORKSPACE
                        } else {
                            CODE_IO_ERROR
                        },
                        format!("pty: dir: {err}"),
                    )
                }
            },
        };

        let mut sessions = match self.sessions.lock() {
            Ok(sessions) => sessions,
            Err(poisoned) => poisoned.into_inner(),
        };
        prune_finished(&mut sessions);
        if sessions.len() >= MAX_SESSIONS {
            return ToolResult::error(
                "pty_too_many",
                format!(
                    "pty: at most {MAX_SESSIONS} sessions; kill a running one or wait for it to exit"
                ),
            );
        }

        let id = format!(
            "p{}-{}",
            std::process::id(),
            NEXT_SESSION.fetch_add(1, Ordering::Relaxed)
        );
        let log_dir = PathBuf::from(&call.workspace)
            .join(crate::state::DIR)
            .join("pty");
        if let Err(err) = fs::create_dir_all(&log_dir) {
            return ToolResult::error(
                CODE_IO_ERROR,
                format!("pty: cannot create {:?}: {err}; nothing started", log_dir),
            );
        }
        let log = log_dir.join(format!("{id}.log"));
        let file = match OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&log)
        {
            Ok(file) => file,
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!("pty: cannot create {:?}: {err}; nothing started", log),
                )
            }
        };

        let log_file = Arc::new(Mutex::new(file));
        let log_bytes = Arc::new(AtomicUsize::new(0));
        let log_truncated = Arc::new(AtomicBool::new(false));
        let sink = Arc::clone(&log_file);
        let sink_bytes = Arc::clone(&log_bytes);
        let sink_truncated = Arc::clone(&log_truncated);
        let observer: h_agent_exec::Observer = Arc::new(move |_stream, bytes| {
            if bytes.is_empty() {
                return;
            }
            let reserved = sink_bytes.fetch_add(bytes.len(), Ordering::AcqRel);
            if reserved >= MAX_LOG_BYTES {
                sink_bytes.fetch_sub(bytes.len(), Ordering::AcqRel);
                sink_truncated.store(true, Ordering::Relaxed);
                return;
            }
            let take = bytes.len().min(MAX_LOG_BYTES - reserved);
            if take < bytes.len() {
                sink_truncated.store(true, Ordering::Relaxed);
            }
            if let Ok(mut file) = sink.lock() {
                let _ = file.write_all(&bytes[..take]);
            }
            if take < bytes.len() {
                sink_bytes.fetch_sub(bytes.len() - take, Ordering::AcqRel);
            }
        });

        let session = match PtySession::start(PtyOptions {
            command: command.clone(),
            args: argv.clone(),
            dir: Some(dir.to_string_lossy().into_owned()),
            cols,
            rows,
            observe: Some(observer),
        }) {
            Ok(session) => session,
            Err(err) => {
                let _ = fs::remove_file(&log);
                return ToolResult::error(
                    "pty_start_failed",
                    format!("pty: could not start {command:?}: {}", err.message()),
                );
            }
        };
        let pid = session.pid();
        let relative = format!("{}/pty/{id}.log", crate::state::DIR);
        sessions.insert(
            id.clone(),
            SessionRecord {
                id: id.clone(),
                command: command.clone(),
                started: Instant::now(),
                log,
                log_bytes,
                log_truncated,
                session: Arc::new(Mutex::new(session)),
                pid,
                cols,
                rows,
                killed: false,
            },
        );
        ToolResult::ok(format!(
            "pty started: {id}\ncommand: {command} {}\npid: {pid}\nsize: {cols}x{rows}\nlog: {relative}\n{PTY_SCOPE_NOTE}\nuse action=read with id={id}",
            argv.join(" ")
        ))
        .with_meta("action", json!("start"))
        .with_meta("id", json!(id))
        .with_meta("pid", json!(pid))
        .with_meta("log", json!(relative))
        .with_meta("cols", json!(cols))
        .with_meta("rows", json!(rows))
    }

    fn list(&self) -> ToolResult {
        let sessions = match self.sessions.lock() {
            Ok(sessions) => sessions,
            Err(poisoned) => poisoned.into_inner(),
        };
        if sessions.is_empty() {
            return ToolResult::ok(format!(
                "pty: no sessions are tracked in this process\n{PTY_SCOPE_NOTE}\n"
            ))
            .with_meta("count", json!(0));
        }
        let mut rows = Vec::new();
        for record in sessions.values() {
            rows.push(row(record));
        }
        let mut out = format!("pty: {} tracked\n{PTY_SCOPE_NOTE}\n", rows.len());
        for row in &rows {
            if let Ok(text) = serde_json::to_string(row) {
                out.push_str(&text);
                out.push('\n');
            }
        }
        ToolResult::ok(out)
            .with_meta("count", json!(rows.len()))
            .with_meta("sessions", json!(rows))
    }

    fn status(&self, id: &str) -> ToolResult {
        let (session, log_bytes, truncated, command, pid, cols, rows) = {
            let sessions = match self.sessions.lock() {
                Ok(sessions) => sessions,
                Err(poisoned) => poisoned.into_inner(),
            };
            let Some(record) = sessions.get(id) else {
                return not_found(id);
            };
            (
                Arc::clone(&record.session),
                record.log_bytes.load(Ordering::Relaxed),
                record.log_truncated.load(Ordering::Relaxed),
                record.command.clone(),
                record.pid,
                record.cols,
                record.rows,
            )
        };
        let status = match session.lock() {
            Ok(mut session) => session.status(),
            Err(poisoned) => poisoned.into_inner().status(),
        };
        let state = if status.running {
            "running"
        } else if status.exit_code.is_some() {
            "exited"
        } else {
            "unknown"
        };
        ToolResult::ok(format!(
            "pty {id}: {state} (pid {pid}, exit {})\ncommand: {command}\nsize: {cols}x{rows}\nlog bytes: {log_bytes}{}\n{PTY_SCOPE_NOTE}\n",
            status
                .exit_code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "-".into()),
            if truncated { " (log capped)" } else { "" }
        ))
        .with_meta("id", json!(id))
        .with_meta("pid", json!(pid))
        .with_meta("running", json!(status.running))
        .with_meta("exitCode", json!(status.exit_code))
        .with_meta("logBytes", json!(log_bytes))
        .with_meta("logTruncated", json!(truncated))
    }

    fn read(&self, id: &str, from: u64, max_bytes: u64, limits: Limits) -> ToolResult {
        let (path, log_bytes, truncated, running, exit_code, pid) = {
            let sessions = match self.sessions.lock() {
                Ok(sessions) => sessions,
                Err(poisoned) => poisoned.into_inner(),
            };
            let Some(record) = sessions.get(id) else {
                return not_found(id);
            };
            let status = match record.session.lock() {
                Ok(mut session) => session.status(),
                Err(poisoned) => poisoned.into_inner().status(),
            };
            (
                record.log.clone(),
                record.log_bytes.load(Ordering::Relaxed),
                record.log_truncated.load(Ordering::Relaxed),
                status.running,
                status.exit_code,
                record.pid,
            )
        };
        let bytes = match read_log(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!("pty: could not read {:?}: {err}", path),
                )
            }
        };
        let from = from.min(bytes.len() as u64) as usize;
        let mut cap = if max_bytes == 0 {
            DEFAULT_OUTPUT_BYTES
        } else {
            (max_bytes as usize).min(MAX_OUTPUT_BYTES)
        };
        let limits = effective_limits(limits);
        if limits.max_bytes > 0 {
            cap = cap.min(limits.max_bytes as usize);
        }
        let window_end = bytes.len().min(from.saturating_add(cap));
        let raw = &bytes[from..window_end];
        let (text, used, line_cut) =
            window_head_bytes(raw, usize::try_from(limits.max_lines).unwrap_or(0));
        let more = from + used < bytes.len();
        let cut = line_cut || more;
        let next = (from + used) as u64;
        let mut out = format!(
            "pty {id}: pid {pid}; running {running}; exit {}; log bytes {from}..{} of {log_bytes}; next offset {next}{}\n{PTY_SCOPE_NOTE}\n",
            exit_code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "-".into()),
            from + used,
            if truncated { " (log capped at the harness limit)" } else { "" }
        );
        out.push_str(&text);
        if cut {
            out.push_str("\n[output truncated by the tool limit; ask again with from=next]\n");
        }
        let mut meta = Meta::new();
        meta.insert("id".into(), json!(id));
        meta.insert("from".into(), json!(from as u64));
        meta.insert("next".into(), json!(next));
        meta.insert("bytes".into(), json!(bytes.len()));
        meta.insert("running".into(), json!(running));
        meta.insert("exitCode".into(), json!(exit_code));
        meta.insert("logTruncated".into(), json!(truncated));
        ToolResult {
            output: out,
            truncated: cut,
            is_error: false,
            code: String::new(),
            meta,
            parts: Vec::new(),
        }
    }

    fn write(&self, id: &str, text: &str, submit: bool) -> ToolResult {
        let session = match self.session(id) {
            Ok(session) => session,
            Err(result) => return result,
        };
        if text.len() > 64 * 1024 {
            return ToolResult::error(ERR_BAD_ARGS, "pty: text is too long");
        }
        let mut bytes = text.as_bytes().to_vec();
        if submit {
            bytes.push(b'\r');
        }
        let outcome = match session.lock() {
            Ok(mut session) => session.write(&bytes),
            Err(poisoned) => poisoned.into_inner().write(&bytes),
        };
        match outcome {
            Ok(()) => ToolResult::ok(format!(
                "pty {id}: wrote {} byte(s){}\n{PTY_SCOPE_NOTE}",
                bytes.len(),
                if submit { " and pressed Enter" } else { "" }
            )),
            Err(err) => {
                ToolResult::error("pty_write_failed", format!("pty: {id}: {}", err.message()))
            }
        }
    }

    fn resize(&self, id: &str, cols: u16, rows: u16) -> ToolResult {
        let session = match self.session(id) {
            Ok(session) => session,
            Err(result) => return result,
        };
        let outcome = match session.lock() {
            Ok(mut session) => session.resize(cols, rows),
            Err(poisoned) => poisoned.into_inner().resize(cols, rows),
        };
        match outcome {
            Ok(()) => {
                if let Ok(mut sessions) = self.sessions.lock() {
                    if let Some(record) = sessions.get_mut(id) {
                        record.cols = cols;
                        record.rows = rows;
                    }
                }
                ToolResult::ok(format!("pty {id}: resized to {cols}x{rows}"))
            }
            Err(err) => {
                ToolResult::error("pty_resize_failed", format!("pty: {id}: {}", err.message()))
            }
        }
    }

    fn kill(&self, id: &str) -> ToolResult {
        let session = match self.session(id) {
            Ok(session) => session,
            Err(result) => return result,
        };
        let outcome = match session.lock() {
            Ok(mut session) => session.kill(),
            Err(poisoned) => poisoned.into_inner().kill(),
        };
        match outcome {
            Ok(()) => {
                if let Ok(mut sessions) = self.sessions.lock() {
                    if let Some(record) = sessions.get_mut(id) {
                        record.killed = true;
                    }
                }
                ToolResult::ok(format!("pty {id}: killed\n{PTY_SCOPE_NOTE}"))
            }
            Err(err) => {
                ToolResult::error("pty_kill_failed", format!("pty: {id}: {}", err.message()))
            }
        }
    }

    fn session(&self, id: &str) -> std::result::Result<Arc<Mutex<PtySession>>, ToolResult> {
        let sessions = match self.sessions.lock() {
            Ok(sessions) => sessions,
            Err(poisoned) => poisoned.into_inner(),
        };
        sessions
            .get(id)
            .map(|record| Arc::clone(&record.session))
            .ok_or_else(|| not_found(id))
    }
}

impl Tool for PtyTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "pty".into(),
            description: "Run a real terminal (Windows ConPTY; POSIX pty on Linux/macOS) when a program needs a TTY instead of pipes. Actions: start, read, write, resize, kill, status, list. Output appends to a workspace log read by byte offset, so a chatty session cannot grow without bound. Sessions are process-local and capped, and only offered in full-access because the sandbox cannot install itself on a pseudoconsole process. Prefer shell for ordinary commands."
                .into(),
            schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {"type": "string", "enum": ["start", "read", "write", "resize", "kill", "status", "list"]},
                    "id": {"type": "string", "description": "Session id from start."},
                    "command": {"type": "string", "description": "Executable. Default: powershell.exe on Windows, /bin/sh on Unix."},
                    "args": {"type": "array", "items": {"type": "string"}, "maxItems": 64},
                    "dir": {"type": "string", "description": "Working directory inside the workspace. Default: root."},
                    "cols": {"type": "integer", "minimum": 1, "maximum": 32767, "description": "Default 120."},
                    "rows": {"type": "integer", "minimum": 1, "maximum": 32767, "description": "Default 30."},
                    "text": {"type": "string", "description": "Bytes to write."},
                    "submit": {"type": "boolean", "description": "Append Enter after text. Default: true."},
                    "from": {"type": "integer", "minimum": 0, "description": "Byte offset. Default 0."},
                    "maxBytes": {"type": "integer", "minimum": 1, "maximum": 524288, "description": "Read window. Default 65536."}
                }
            }),
        }
    }

    fn parallel_safe(&self) -> bool {
        false
    }

    fn call(&self, call: Call) -> ToolResult {
        let action = call
            .args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let id = call.args.get("id").and_then(Value::as_str).unwrap_or("");
        match action.as_str() {
            "start" => self.start(&call),
            "list" => self.list(),
            "status" if !id.is_empty() => self.status(id),
            "read" if !id.is_empty() => self.read(
                id,
                call.args.get("from").and_then(Value::as_u64).unwrap_or(0),
                call.args
                    .get("maxBytes")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                self.limits,
            ),
            "write" if !id.is_empty() => {
                let text = call.args.get("text").and_then(Value::as_str).unwrap_or("");
                self.write(
                    id,
                    text,
                    call.args.get("submit").and_then(Value::as_bool).unwrap_or(true),
                )
            }
            "resize" if !id.is_empty() => {
                let cols = match dimension(call.args.get("cols"), "cols", 120) {
                    Ok(value) => value,
                    Err(err) => return ToolResult::error(ERR_BAD_ARGS, format!("pty: {err}")),
                };
                let rows = match dimension(call.args.get("rows"), "rows", 30) {
                    Ok(value) => value,
                    Err(err) => return ToolResult::error(ERR_BAD_ARGS, format!("pty: {err}")),
                };
                self.resize(id, cols, rows)
            }
            "kill" if !id.is_empty() => self.kill(id),
            "status" | "read" | "write" | "resize" | "kill" => {
                ToolResult::error(ERR_BAD_ARGS, format!("pty: action={action} needs id"))
            }
            _ => ToolResult::error(
                ERR_BAD_ARGS,
                format!(
                    "pty: unknown action {action:?}; want start, read, write, resize, kill, status, or list"
                ),
            ),
        }
    }
}

fn row(record: &SessionRecord) -> Value {
    let status = match record.session.lock() {
        Ok(mut session) => session.status(),
        Err(poisoned) => poisoned.into_inner().status(),
    };
    json!({
        "id": record.id,
        "pid": record.pid,
        "command": record.command,
        "running": status.running,
        "exitCode": status.exit_code,
        "cols": record.cols,
        "rows": record.rows,
        "log": format!("{}/pty/{}.log", crate::state::DIR, record.id),
        "logBytes": record.log_bytes.load(Ordering::Relaxed),
        "logTruncated": record.log_truncated.load(Ordering::Relaxed),
        "killed": record.killed,
        "ageMs": record.started.elapsed().as_millis() as u64,
    })
}

fn prune_finished(sessions: &mut BTreeMap<String, SessionRecord>) {
    let finished: Vec<String> = sessions
        .iter()
        .filter(|(_, record)| {
            let status = match record.session.lock() {
                Ok(mut session) => session.status(),
                Err(poisoned) => poisoned.into_inner().status(),
            };
            !status.running
        })
        .map(|(id, _)| id.clone())
        .collect();
    for id in finished {
        sessions.remove(&id);
    }
}

fn read_log(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    match File::open(path) {
        Ok(mut file) => {
            file.read_to_end(&mut bytes)?;
            Ok(bytes)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(bytes),
        Err(err) => Err(err),
    }
}

/// Keep the same line/byte windowing rules as `job` and `shell`.
fn window_head_bytes(raw: &[u8], max_lines: usize) -> (String, usize, bool) {
    let text = String::from_utf8_lossy(raw);
    let mut used = 0;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        if max_lines > 0 && index >= max_lines {
            return (text[..used].to_string(), used, true);
        }
        used += line.len();
    }
    (text.into_owned(), raw.len(), false)
}

fn string_array(
    value: Option<&Value>,
    name: &str,
    max: usize,
) -> std::result::Result<Vec<String>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let Some(items) = value.as_array() else {
        return Err(format!("{name} must be an array of strings"));
    };
    if items.len() > max {
        return Err(format!("{name} takes at most {max} entries"));
    }
    let mut out = Vec::new();
    for item in items {
        let text = item
            .as_str()
            .ok_or_else(|| format!("{name} entries must be strings"))?;
        if text.len() > 4096 {
            return Err(format!("{name} entry is too long"));
        }
        out.push(text.to_string());
    }
    Ok(out)
}

fn dimension(value: Option<&Value>, name: &str, default: u16) -> std::result::Result<u16, String> {
    let Some(value) = value else {
        return Ok(default);
    };
    let number = value
        .as_u64()
        .ok_or_else(|| format!("{name} must be an integer"))?;
    if !(1..=32767).contains(&number) {
        return Err(format!("{name} must be between 1 and 32767"));
    }
    Ok(number as u16)
}

fn default_shell() -> &'static str {
    if cfg!(windows) {
        "powershell.exe"
    } else {
        "/bin/sh"
    }
}

fn not_found(id: &str) -> ToolResult {
    ToolResult::error(
        "pty_not_found",
        format!("pty: no session {id:?} in this process; sessions are process-local"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agent-pty-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    fn call(workspace: &Path, args: Value) -> Call {
        Call::new("c1", "pty", args, workspace.to_string_lossy().to_string())
    }

    #[test]
    fn the_schema_names_all_actions_and_is_not_parallel() {
        let tool = PtyTool::new(Limits::default());
        let spec = tool.spec();
        assert_eq!(spec.name, "pty");
        let actions = spec.schema["properties"]["action"]["enum"]
            .as_array()
            .expect("enum");
        for action in ["start", "read", "write", "resize", "kill", "status", "list"] {
            assert!(actions.iter().any(|value| value == action), "{action}");
        }
        assert!(!tool.parallel_safe());
        assert!(tool.timeout().is_none());
    }

    #[test]
    fn actions_that_need_a_session_say_so_without_starting_one() {
        let dir = scratch("missing");
        let tool = PtyTool::new(Limits::default());
        for action in ["read", "write", "resize", "kill", "status"] {
            let result = tool.call(call(&dir, json!({"action": action, "id": "nope"})));
            assert!(result.is_error, "{action}");
            assert_eq!(result.code, "pty_not_found");
        }
        let result = tool.call(call(&dir, json!({"action": "read"})));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_dangerous_start_is_refused_before_a_process_exists() {
        let dir = scratch("danger");
        let tool = PtyTool::new(Limits::default());
        let result = tool.call(call(
            &dir,
            json!({
                "action": "start",
                "command": "powershell.exe",
                "args": ["-Command", "Remove-Item -Recurse -Force C:\\"]
            }),
        ));
        assert!(result.is_error);
        assert_eq!(result.code, crate::builtin::SHELL_CODE_BLOCKED);
        assert!(result.meta.contains_key("blocked"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn dimensions_and_arg_counts_are_validated_before_spawn() {
        let dir = scratch("args");
        let tool = PtyTool::new(Limits::default());
        let result = tool.call(call(
            &dir,
            json!({"action": "start", "command": "x", "cols": 0}),
        ));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
        let too_many: Vec<&str> = (0..=MAX_ARGS).map(|_| "a").collect();
        let result = tool.call(call(
            &dir,
            json!({"action": "start", "command": "x", "args": too_many}),
        ));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
        let _ = fs::remove_dir_all(dir);
    }
}
