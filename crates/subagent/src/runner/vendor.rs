//! Childs that run in somebody else's agent, through that agent's own CLI.
//!
//! `acp` covers hosts that speak the Agent Client Protocol. Some tools do not:
//! `claude` and `codex` ship a one-shot mode with a JSONL transcript on stdout
//! and no protocol handshake. This module is the adapter for exactly those two,
//! and it is deliberately thin — argv in, transcript out — because the thing we
//! would otherwise be guessing at is somebody else's private wire.
//!
//! Two rules keep it honest.
//!
//! 1. **Nothing is inferred from silence.** A run is only a success when the
//!    transcript contains that tool's terminal record (`result` for claude,
//!    `turn.completed` for codex). A child that prints nothing, prints half a
//!    transcript, or exits 0 without ever finishing is a failure carrying the
//!    raw tail. Guessing "no news is good news" is how a broken child gets
//!    reported as a finished one.
//! 2. **The shapes are the ones these tools print today, not a schema we
//!    invented.** Each field is looked up under the spellings both tools have
//!    used (`session_id`/`thread_id`, `item.type`/`item.item_type`), an unknown
//!    line is kept as evidence instead of being dropped, and a shape we do not
//!    recognise never becomes a success. When a vendor changes its transcript,
//!    the failure names the lines it could not read, so the fix starts from the
//!    actual bytes.
//!
//! What this adapter does *not* do: honour `schema`. Both CLIs can be asked for
//! structured output, but the way to ask differs per version and neither is
//! worth faking — a request that carries a schema is refused with a message
//! saying so, before anything is spawned.

use crate::backend::{wait_until_exit, Backend, BackendOutcome, BackendRequest, DEFAULT_BACKEND_TIMEOUT};
use agent_core::{Error, ErrorKind, Result};
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The vendor CLIs this tree knows how to drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    ClaudeCode,
    Codex,
}

/// How many transcript lines travel in a failure message. Enough to see the
/// shape that surprised us, short enough that the error stays readable.
const EVIDENCE_LINES: usize = 3;
/// How much of each evidence line is kept.
const EVIDENCE_CHARS: usize = 300;
/// A prompt longer than this is refused rather than risk the platform's argv
/// limit turning into a truncated (and therefore wrong) instruction.
pub const MAX_PROMPT_CHARS: usize = 6000;

impl Vendor {
    /// The protocol spelling used in `config.toml`, plus the two short aliases
    /// people type by hand.
    pub fn parse(name: &str) -> Option<Vendor> {
        match name.trim() {
            "claude-code" | "claude" => Some(Vendor::ClaudeCode),
            "codex" => Some(Vendor::Codex),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Vendor::ClaudeCode => "claude-code",
            Vendor::Codex => "codex",
        }
    }
}

/// What one call hands to the child: its argv and the prompt.
///
/// Split out from the spawn so the argv can be asserted without a `claude`
/// binary on the machine — the argv is the part that breaks when a vendor
/// renames a flag, and it is the part a test can actually check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub args: Vec<String>,
}

/// Build the argv for one request.
///
/// `op == "resume"` means continue the child named by `request.child`; the
/// vendor's own session id is what names it, so a resume without one is an
/// error rather than a fresh conversation wearing the old name.
pub fn plan(vendor: Vendor, request: &BackendRequest) -> Result<Invocation> {
    let prompt = request.prompt.trim();
    if prompt.is_empty() {
        return Err(Error::new(
            ErrorKind::Invalid,
            "subagent vendor: the prompt is empty",
        ));
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(Error::new(
            ErrorKind::Invalid,
            format!(
                "subagent vendor: the prompt is {} characters, over the {MAX_PROMPT_CHARS} \
                 this argv-based CLI can carry; summarise it first",
                prompt.chars().count()
            ),
        ));
    }
    let resuming = request.op == "resume";
    let child = request.child.as_deref().map(str::trim).unwrap_or_default();
    if resuming && child.is_empty() {
        return Err(Error::new(
            ErrorKind::Invalid,
            "subagent vendor: a resume needs the vendor session id from the first run",
        ));
    }

    let mut args: Vec<String> = Vec::new();
    match vendor {
        Vendor::ClaudeCode => {
            args.push("-p".to_string());
            args.push(prompt.to_string());
            args.push("--output-format".to_string());
            args.push("stream-json".to_string());
            args.push("--verbose".to_string());
            if resuming {
                args.push("--resume".to_string());
                args.push(child.to_string());
            }
            if let Some(model) = request
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
            {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            if let Some(system) = request
                .system
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                args.push("--append-system-prompt".to_string());
                args.push(system.to_string());
            }
        }
        Vendor::Codex => {
            args.push("exec".to_string());
            if resuming {
                args.push("resume".to_string());
            }
            args.push("--json".to_string());
            if resuming {
                args.push(child.to_string());
            }
            if let Some(model) = request
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
            {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            args.push(prompt.to_string());
        }
    }
    Ok(Invocation { args })
}

/// Read one vendor transcript into the outcome the runner expects.
///
/// Pure: the only inputs are the lines and whether the process exited 0.
/// `exit_ok == false` is never a success, even when a terminal record is
/// present — a child that said "done" and then died did not finish.
pub fn interpret(vendor: Vendor, lines: &[String], exit_ok: bool) -> Result<BackendOutcome> {
    let mut session_id: Option<String> = None;
    let mut text = String::new();
    let mut terminal: Option<&'static str> = None;
    let mut failure: Option<String> = None;
    let mut turns = 0usize;
    let mut steps = 0usize;
    let mut unread: Vec<String> = Vec::new();

    for raw in lines {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            unread.push(clip(line));
            continue;
        };
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match (vendor, kind) {
            (Vendor::ClaudeCode, "system") => {
                if let Some(id) = str_at(&value, &["session_id"]) {
                    session_id = Some(id);
                }
            }
            (Vendor::ClaudeCode, "assistant") => {
                steps += 1;
                if let Some(found) = message_text(&value) {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&found);
                }
            }
            (Vendor::ClaudeCode, "result") => {
                turns += 1;
                if let Some(id) = str_at(&value, &["session_id"]) {
                    session_id = Some(id);
                }
                let subtype = value
                    .get("subtype")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let failed = value
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || subtype != "success";
                if failed {
                    failure = Some(
                        str_at(&value, &["result", "error", "message"])
                            .unwrap_or_else(|| format!("claude-code reported {subtype:?}")),
                    );
                } else {
                    if let Some(found) = str_at(&value, &["result"]) {
                        // The terminal record repeats the whole answer; prefer it
                        // over the accumulated parts.
                        text = found;
                    }
                    terminal = Some("result");
                }
            }
            (Vendor::Codex, "thread.started") | (Vendor::Codex, "session_configured") => {
                if let Some(id) = str_at(&value, &["thread_id", "session_id", "conversation_id"]) {
                    session_id = Some(id);
                }
            }
            (Vendor::Codex, "item.completed") => {
                steps += 1;
                let item = value.get("item").cloned().unwrap_or(Value::Null);
                let item_kind = item
                    .get("type")
                    .and_then(Value::as_str)
                    .or_else(|| item.get("item_type").and_then(Value::as_str))
                    .unwrap_or_default();
                if matches!(item_kind, "agent_message" | "assistant_message") {
                    if let Some(found) = str_at(&item, &["text"]).or_else(|| message_text(&item)) {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(&found);
                    }
                }
            }
            (Vendor::Codex, "turn.completed") => {
                turns += 1;
                if let Some(id) = str_at(&value, &["thread_id", "session_id"]) {
                    session_id = Some(id);
                }
                terminal = Some("turn.completed");
            }
            (Vendor::Codex, "turn.failed")
            | (Vendor::Codex, "error")
            | (Vendor::ClaudeCode, "error") => {
                failure = Some(
                    str_at(&value, &["message", "error", "result"])
                        .unwrap_or_else(|| format!("{} reported {kind:?}", vendor.as_str())),
                );
            }
            _ => unread.push(clip(line)),
        }
    }

    if let Some(message) = failure {
        return Ok(BackendOutcome::failure("vendor/failed", message));
    }
    if !exit_ok {
        return Err(Error::new(
            ErrorKind::Io,
            format!(
                "subagent vendor: {} exited non-zero without a success record{}",
                vendor.as_str(),
                evidence(&unread)
            ),
        ));
    }
    if terminal.is_none() {
        return Err(Error::new(
            ErrorKind::Invalid,
            format!(
                "subagent vendor: {} printed no terminal record, so nothing finished{}",
                vendor.as_str(),
                evidence(&unread)
            ),
        ));
    }
    let session_id = session_id.unwrap_or_else(|| format!("{}-{}", vendor.as_str(), steps));
    Ok(BackendOutcome::success(
        session_id,
        text.trim().to_string(),
        turns,
        steps,
    ))
}

/// `message.content[*].text`, the assistant shape both CLIs share.
fn message_text(value: &Value) -> Option<String> {
    let content = value
        .get("message")
        .and_then(|m| m.get("content"))
        .or_else(|| value.get("content"))?;
    let mut out = String::new();
    match content {
        Value::Array(items) => {
            for item in items {
                if let Some(part) = item.get("text").and_then(Value::as_str) {
                    out.push_str(part);
                }
            }
        }
        Value::String(s) => out.push_str(s),
        _ => return None,
    }
    if out.trim().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn str_at(value: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(found) = value.get(*key).and_then(Value::as_str) {
            let found = found.trim();
            if !found.is_empty() {
                return Some(found.to_string());
            }
        }
    }
    None
}

fn clip(line: &str) -> String {
    let mut out: String = line.chars().take(EVIDENCE_CHARS).collect();
    if line.chars().count() > EVIDENCE_CHARS {
        out.push('…');
    }
    out
}

fn evidence(unread: &[String]) -> String {
    if unread.is_empty() {
        return String::new();
    }
    let tail: Vec<&str> = unread
        .iter()
        .rev()
        .take(EVIDENCE_LINES)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("; last unread lines: {}", tail.join(" ⏎ "))
}

/// A [`Backend`] that runs one request through a vendor CLI.
///
/// The child's stderr is inherited, like every other backend here, so a
/// vendor's own diagnostics reach the operator instead of disappearing into a
/// pipe we never drain.
pub struct VendorBackend {
    vendor: Vendor,
    program: PathBuf,
    args: Vec<String>,
    timeout: Duration,
}

impl VendorBackend {
    pub fn new(vendor: Vendor, program: impl Into<PathBuf>, args: Vec<String>) -> Self {
        VendorBackend {
            vendor,
            program: program.into(),
            args,
            timeout: DEFAULT_BACKEND_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn vendor(&self) -> Vendor {
        self.vendor
    }
}

impl Backend for VendorBackend {
    fn name(&self) -> &str {
        self.vendor.as_str()
    }

    fn call(&self, request: &BackendRequest) -> Result<BackendOutcome> {
        if request.schema.is_some() {
            return Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "subagent vendor: {} cannot be asked for a response schema here; \
                     drop the schema or use an ACP child",
                    self.vendor.as_str()
                ),
            ));
        }
        let invocation = plan(self.vendor, request)?;

        let deadline = Instant::now() + self.timeout;
        let mut command = Command::new(&self.program);
        command.args(&self.args).args(&invocation.args);
        if let Some(workspace) = request.workspace.as_deref().filter(|w| !w.is_empty()) {
            command.current_dir(workspace);
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| {
                Error::new(
                    ErrorKind::Io,
                    format!(
                        "subagent vendor: cannot spawn {} ({}): {e}",
                        self.program.display(),
                        self.vendor.as_str()
                    ),
                )
            })?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::new(ErrorKind::Io, "subagent vendor: the child has no stdout"))?;

        // Drain on a thread: a long transcript must not be able to deadlock the
        // timeout, and the timeout must not depend on the child exiting.
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("subagent-vendor-reader".to_string())
            .spawn(move || {
                let reader = BufReader::new(stdout);
                let mut lines = Vec::new();
                for line in reader.lines() {
                    match line {
                        Ok(line) => lines.push(line),
                        Err(_) => break,
                    }
                }
                let _ = tx.send(lines);
            })
            .map_err(|error| {
                let _ = child.kill();
                let _ = child.wait();
                Error::new(
                    ErrorKind::Io,
                    format!("subagent vendor: cannot start reader thread: {error}"),
                )
            })?;

        let lines = match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(lines) => lines,
            Err(_) => {
                let _ = child.kill();
                let _ = wait_until_exit(&mut child, Instant::now() + Duration::from_secs(1));
                return Err(Error::new(
                    ErrorKind::Io,
                    format!(
                        "subagent vendor: {} produced no complete transcript within {:?}",
                        self.vendor.as_str(),
                        self.timeout
                    ),
                ));
            }
        };
        let status = match wait_until_exit(&mut child, deadline) {
            Ok(Some(status)) => status,
            Ok(None) => {
                let _ = child.kill();
                let _ = wait_until_exit(&mut child, Instant::now() + Duration::from_secs(1));
                return Err(Error::new(
                    ErrorKind::Io,
                    format!(
                        "subagent vendor: {} printed a transcript but did not exit within {:?}",
                        self.vendor.as_str(),
                        self.timeout
                    ),
                ));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = wait_until_exit(&mut child, Instant::now() + Duration::from_secs(1));
                return Err(Error::new(
                    ErrorKind::Io,
                    format!("subagent vendor: wait for {}: {error}", self.program.display()),
                ));
            }
        };
        interpret(self.vendor, &lines, status.success())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptor::Mode;

    fn request(prompt: &str) -> BackendRequest {
        BackendRequest::run(prompt, Mode::OneShot, "C:/work")
    }

    #[test]
    fn a_claude_run_is_one_prompt_flag_and_a_stream() {
        let plan = plan(Vendor::ClaudeCode, &request("say hi")).expect("plan");
        assert_eq!(
            plan.args,
            vec![
                "-p",
                "say hi",
                "--output-format",
                "stream-json",
                "--verbose"
            ]
        );
    }

    #[test]
    fn a_codex_run_is_exec_json_with_the_prompt_last() {
        let plan = plan(Vendor::Codex, &request("say hi")).expect("plan");
        assert_eq!(plan.args, vec!["exec", "--json", "say hi"]);
    }

    #[test]
    fn a_resume_carries_the_vendor_session_id() {
        let mut req = request("again");
        req.op = "resume".to_string();
        req.child = Some("abc-123".to_string());
        let claude = plan(Vendor::ClaudeCode, &req).expect("claude plan");
        assert!(claude.args.windows(2).any(|w| w == ["--resume", "abc-123"]));
        let codex = plan(Vendor::Codex, &req).expect("codex plan");
        assert_eq!(
            codex.args,
            vec!["exec", "resume", "--json", "abc-123", "again"]
        );
    }

    #[test]
    fn a_resume_without_an_id_is_refused_rather_than_starting_fresh() {
        let mut req = request("again");
        req.op = "resume".to_string();
        let err = plan(Vendor::ClaudeCode, &req).expect_err("must refuse");
        assert_eq!(err.kind(), ErrorKind::Invalid);
    }

    #[test]
    fn an_over_long_prompt_is_refused_not_truncated() {
        let req = request(&"x".repeat(MAX_PROMPT_CHARS + 1));
        let err = plan(Vendor::Codex, &req).expect_err("must refuse");
        assert_eq!(err.kind(), ErrorKind::Invalid);
    }

    #[test]
    fn a_claude_transcript_becomes_the_answer_and_the_session_id() {
        let lines = vec![
            r#"{"type":"system","subtype":"init","session_id":"s-1"}"#.to_string(),
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi "}]}}"#
                .to_string(),
            r#"{"type":"result","subtype":"success","is_error":false,"result":"hi there","session_id":"s-1"}"#
                .to_string(),
        ];
        let outcome = interpret(Vendor::ClaudeCode, &lines, true).expect("interpret");
        assert!(outcome.ok);
        assert_eq!(outcome.text.as_deref(), Some("hi there"));
        assert_eq!(outcome.session_id.as_deref(), Some("s-1"));
    }

    #[test]
    fn a_codex_transcript_becomes_the_answer() {
        let lines = vec![
            r#"{"type":"thread.started","thread_id":"t-9"}"#.to_string(),
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"done"}}"#
                .to_string(),
            r#"{"type":"turn.completed","usage":{"output_tokens":3}}"#.to_string(),
        ];
        let outcome = interpret(Vendor::Codex, &lines, true).expect("interpret");
        assert!(outcome.ok);
        assert_eq!(outcome.text.as_deref(), Some("done"));
        assert_eq!(outcome.session_id.as_deref(), Some("t-9"));
    }

    #[test]
    fn a_transcript_without_a_terminal_record_is_a_failure_naming_the_lines() {
        let lines = vec![
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"half"}]}}"#
                .to_string(),
        ];
        let err = interpret(Vendor::ClaudeCode, &lines, true).expect_err("must fail closed");
        assert_eq!(err.kind(), ErrorKind::Invalid);
        assert!(
            err.message().contains("no terminal record"),
            "{}",
            err.message()
        );
    }

    #[test]
    fn a_vendor_reported_error_is_an_outcome_not_a_success() {
        let lines = vec![
            r#"{"type":"result","subtype":"error_max_turns","is_error":true,"result":"stopped"}"#
                .to_string(),
        ];
        let outcome = interpret(Vendor::ClaudeCode, &lines, true).expect("interpret");
        assert!(!outcome.ok);
        assert!(outcome
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("stopped"));
    }

    #[test]
    fn a_zero_exit_after_a_terminal_record_still_does_not_rescue_a_non_zero_exit() {
        let lines = vec![r#"{"type":"result","subtype":"success","result":"ok"}"#.to_string()];
        let err = interpret(Vendor::ClaudeCode, &lines, false).expect_err("exit wins");
        assert_eq!(err.kind(), ErrorKind::Io);
    }

    #[cfg(windows)]
    #[test]
    fn a_real_process_is_driven_end_to_end() {
        // A stand-in CLI: a .cmd that prints two transcript records. It takes
        // the same code path a real `claude` takes — spawn, drain, interpret —
        // with the vendor's bytes fixed so the assertion is about our reading.
        // `cmd /C` is how Windows runs a .cmd, and program+args is the seam the
        // config already exposes, so no production branch exists for this test.
        let dir = std::env::temp_dir().join(format!("ae-vendor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let script = dir.join("fake-claude.cmd");
        std::fs::write(
            &script,
            "@echo off\r\n\
             echo {\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"s-7\"}\r\n\
             echo {\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"from the fake\"}\r\n",
        )
        .expect("write script");

        let backend = VendorBackend::new(
            Vendor::ClaudeCode,
            "cmd",
            vec!["/C".to_string(), script.display().to_string()],
        );
        // The child runs inside the request's workspace, so it has to exist —
        // the same rule a real child lives under.
        let mut req = request("hello");
        req.workspace = Some(dir.display().to_string());
        let outcome = backend.call(&req).expect("call");
        assert!(outcome.ok, "{:?}", outcome.error);
        assert_eq!(outcome.text.as_deref(), Some("from the fake"));
        assert_eq!(outcome.session_id.as_deref(), Some("s-7"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
