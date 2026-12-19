//! External command-hook bridge: read Claude Code / Codex `hooks.json` (or a
//! settings file carrying a `hooks` object) and run its command hooks at the
//! matching H-Agent seams.
//!
//! Supported events: `SessionStart` (session-start), `UserPromptSubmit`
//! (pre-step), `PreToolUse` (pre-tool), `PostToolUse` (post-tool), `Stop`
//! (turn-stopping), and `SubagentStart`/`SubagentStop` (the delegated child
//! edges). Command hooks receive the event payload as JSON on stdin; exit code
//! 2 blocks with stderr as the reason; exit 0 with a JSON object reads
//! `decision`/`reason` and `hookSpecificOutput` exactly like the Claude Code /
//! Codex hook protocol (`permissionDecision`, `additionalContext`).
//! Every other failure (spawn error, timeout, unexpected exit code) is
//! fail-open, matching the reference bridges.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use h_agent_agent::{Hook, HookCall, HookOutcome, Hooks, ToolResult};
use h_agent_llm::Message;
use regex::Regex;
use serde_json::{json, Value};

const DEFAULT_TIMEOUT_SECS: u64 = 600;
const MAX_CONTEXT_CHARS: usize = 16_000;
const MAX_STOP_BLOCKS_PER_TURN: u32 = 8;
const EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "Stop",
    "SubagentStart",
    "SubagentStop",
];

/// Loaded external hooks plus the notes the host should log once.
pub struct ExternalHooks {
    pub hooks: Hooks,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
struct CommandHook {
    event: String,
    command: String,
    timeout: Duration,
    matcher: Option<Regex>,
}

/// Read-only description of one configured external hook for the UI.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ExternalHookRow {
    pub event: String,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    #[serde(rename = "timeoutSec")]
    pub timeout_secs: u64,
    /// False only when a hook was skipped by config parsing; the report keeps
    /// the field for wire compatibility with earlier clients.
    pub active: bool,
}

/// What `external_hooks` discovery found for one workspace.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ExternalHookReport {
    pub files: Vec<String>,
    pub hooks: Vec<ExternalHookRow>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Decoded {
    /// One of `allow`, `ask`, `deny`, `block`, `approve`.
    decision: Option<String>,
    reason: Option<String>,
    context: Option<String>,
}

struct Bridge {
    workspace: PathBuf,
    hooks: HashMap<String, Vec<CommandHook>>,
    stop_blocks: Mutex<HashMap<u32, u32>>,
}

/// Discover and load external hook configs for `workspace`.
///
/// Precedence is the explicit `H_AGENT_HOOKS_CONFIG` env var (a single path),
/// otherwise every existing file among `.claude/hooks.json`,
/// `.claude/settings.json`, `.claude/settings.local.json`, and
/// `.codex/hooks.json`. A broken file contributes a note and no hooks.
pub fn load(workspace: impl AsRef<Path>) -> ExternalHooks {
    let workspace = workspace.as_ref();
    let paths = config_paths(workspace);
    load_paths(workspace, &paths)
}

/// Describe the external hooks discoverable for `workspace` without loading
/// them onto a runtime. The settings/guard UI uses this so it can show which
/// files were read, which events are live, and which hooks are skipped.
pub fn report(workspace: impl AsRef<Path>) -> ExternalHookReport {
    let workspace = workspace.as_ref();
    let paths = config_paths(workspace);
    let files: Vec<String> = paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    let mut rows: Vec<ExternalHookRow> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for path in &paths {
        match std::fs::read_to_string(path) {
            Ok(text) => match parse_config(&text, workspace) {
                Ok((parsed, mut warnings)) => {
                    notes.append(&mut warnings);
                    for hook in parsed {
                        rows.push(ExternalHookRow {
                            event: hook.event,
                            command: hook.command,
                            matcher: hook.matcher.map(|regex| regex.as_str().to_string()),
                            timeout_secs: hook.timeout.as_secs(),
                            active: true,
                        });
                    }
                }
                Err(error) => notes.push(format!(
                    "external hooks: could not parse {}: {error}; its hooks are not registered",
                    path.display()
                )),
            },
            Err(error) => notes.push(format!(
                "external hooks: could not read {}: {error}; its hooks are not registered",
                path.display()
            )),
        }
    }
    rows.sort_by(|left, right| {
        left.event
            .cmp(&right.event)
            .then_with(|| left.command.cmp(&right.command))
    });
    notes.sort();
    notes.dedup();
    ExternalHookReport {
        files,
        hooks: rows,
        notes,
    }
}

fn config_paths(workspace: &Path) -> Vec<PathBuf> {
    if let Ok(explicit) = std::env::var("H_AGENT_HOOKS_CONFIG") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return vec![PathBuf::from(trimmed)];
        }
    }
    let mut paths = Vec::new();
    for relative in [
        ".claude/hooks.json",
        ".claude/settings.json",
        ".claude/settings.local.json",
        ".codex/hooks.json",
    ] {
        let candidate = workspace.join(relative);
        if candidate.is_file() {
            paths.push(candidate);
        }
    }
    paths
}

/// Load a fixed list of config files (used by tests and embedders with an
/// explicit config path).
pub fn load_paths(workspace: &Path, paths: &[PathBuf]) -> ExternalHooks {
    let mut commands: Vec<CommandHook> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for path in paths {
        match std::fs::read_to_string(path) {
            Ok(text) => match parse_config(&text, workspace) {
                Ok((mut parsed, mut warnings)) => {
                    commands.append(&mut parsed);
                    notes.append(&mut warnings);
                }
                Err(error) => notes.push(format!(
                    "external hooks: could not parse {}: {error}; its hooks are not registered",
                    path.display()
                )),
            },
            Err(error) => notes.push(format!(
                "external hooks: could not read {}: {error}; its hooks are not registered",
                path.display()
            )),
        }
    }
    let mut hooks = Hooks::none();
    if commands.is_empty() {
        return ExternalHooks { hooks, notes };
    }
    let mut by_event: HashMap<String, Vec<CommandHook>> = HashMap::new();
    for hook in commands {
        by_event.entry(hook.event.clone()).or_default().push(hook);
    }
    let bridge = std::sync::Arc::new(Bridge {
        workspace: workspace.to_path_buf(),
        hooks: by_event,
        stop_blocks: Mutex::new(HashMap::new()),
    });
    let run_bridge = std::sync::Arc::clone(&bridge);
    hooks.push(Hook::new("external-hooks", move |call| {
        Ok(run_bridge.dispatch(call))
    }));
    ExternalHooks { hooks, notes }
}

fn parse_config(
    text: &str,
    workspace: &Path,
) -> std::result::Result<(Vec<CommandHook>, Vec<String>), String> {
    let root: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let hooks_map = root
        .get("hooks")
        .filter(|value| value.is_object())
        .unwrap_or(&root);
    let object = hooks_map
        .as_object()
        .ok_or_else(|| "expected a hooks object".to_string())?;
    let project_dir = workspace.to_string_lossy().replace('\\', "/");
    let mut parsed = Vec::new();
    let mut notes = Vec::new();
    for event in EVENTS {
        let Some(groups) = object.get(*event).and_then(Value::as_array) else {
            continue;
        };
        for group in groups {
            let Some(commands) = group.get("hooks").and_then(Value::as_array) else {
                continue;
            };
            let matcher_text = if *event == "UserPromptSubmit" || *event == "Stop" {
                None
            } else {
                group
                    .get("matcher")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
            };
            let matcher = match matcher_text {
                Some(text) if text != "*" => match Regex::new(text) {
                    Ok(regex) => Some(regex),
                    Err(error) => {
                        return Err(format!("invalid matcher {text:?} on {event}: {error}"));
                    }
                },
                _ => None,
            };
            for hook in commands {
                let hook_type = hook
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("command");
                if hook_type != "command" {
                    notes.push(format!(
                        "external hooks: skipping unsupported \"{hook_type}\" hook on {event}"
                    ));
                    continue;
                }
                if hook.get("async").and_then(Value::as_bool) == Some(true) {
                    notes.push(format!("external hooks: skipping async hook on {event}"));
                    continue;
                }
                let Some(command) = hook.get("command").and_then(Value::as_str) else {
                    continue;
                };
                let command = command.replace("${CLAUDE_PROJECT_DIR}", &project_dir);
                let timeout_secs = hook
                    .get("timeout")
                    .or_else(|| hook.get("timeoutSec"))
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_TIMEOUT_SECS)
                    .clamp(1, DEFAULT_TIMEOUT_SECS);
                parsed.push(CommandHook {
                    event: (*event).to_string(),
                    command,
                    timeout: Duration::from_secs(timeout_secs),
                    matcher: matcher.clone(),
                });
            }
        }
    }
    Ok((parsed, notes))
}

impl Bridge {
    fn dispatch(&self, call: &HookCall<'_>) -> HookOutcome {
        match call {
            HookCall::PreStep {
                turn,
                step,
                messages,
            } => {
                if *step == 0 {
                    if let Ok(mut blocks) = self.stop_blocks.lock() {
                        blocks.remove(turn);
                    }
                    let prompt = messages
                        .iter()
                        .rev()
                        .find(|message| message.role == h_agent_llm::Role::User)
                        .map(|message| message.content.clone())
                        .unwrap_or_default();
                    let payload = json!({
                        "hook_event_name": "UserPromptSubmit",
                        "cwd": self.workspace,
                        "prompt": prompt,
                        "turn_id": turn,
                    });
                    let decoded = self.run_event("UserPromptSubmit", "", &payload);
                    if is_block(&decoded) {
                        return HookOutcome::Reject {
                            code: Some(h_agent_agent::CODE_HOOK_DENIED.to_string()),
                            message: decoded
                                .reason
                                .unwrap_or_else(|| "blocked by UserPromptSubmit hook".to_string()),
                        };
                    }
                    if let Some(context) = decoded.context {
                        let mut next = messages.to_vec();
                        next.push(Message::user(format!(
                            "[hook context]\n{}",
                            truncate_context(&context)
                        )));
                        return HookOutcome::Messages(next);
                    }
                }
                HookOutcome::Unchanged
            }
            HookCall::PreTool { turn, call, .. } => {
                let payload = json!({
                    "hook_event_name": "PreToolUse",
                    "cwd": self.workspace,
                    "turn_id": turn,
                    "tool_name": call.name,
                    "tool_input": call.args,
                    "tool_use_id": call.id,
                });
                let decoded = self.run_event("PreToolUse", &call.name, &payload);
                if is_block(&decoded) || decoded.decision.as_deref() == Some("ask") {
                    let default_reason = if decoded.decision.as_deref() == Some("ask") {
                        "hook requested approval, which this bridge does not support; blocked"
                    } else {
                        "blocked by PreToolUse hook"
                    };
                    return HookOutcome::DenyTool {
                        code: h_agent_agent::CODE_HOOK_DENIED.to_string(),
                        message: decoded.reason.unwrap_or_else(|| default_reason.to_string()),
                    };
                }
                HookOutcome::Unchanged
            }
            HookCall::PostTool {
                turn, call, result, ..
            } => {
                let payload = json!({
                    "hook_event_name": "PostToolUse",
                    "cwd": self.workspace,
                    "turn_id": turn,
                    "tool_name": call.name,
                    "tool_input": call.args,
                    "tool_use_id": call.id,
                    "tool_response": result.output,
                });
                let decoded = self.run_event("PostToolUse", &call.name, &payload);
                if !is_block(&decoded) && decoded.context.is_none() {
                    return HookOutcome::Unchanged;
                }
                let mut next: ToolResult = (*result).clone();
                if is_block(&decoded) {
                    next.is_error = true;
                    next.code = "hook_blocked".to_string();
                    next.output = decoded
                        .reason
                        .clone()
                        .unwrap_or_else(|| "blocked by PostToolUse hook".to_string());
                }
                if let Some(context) = decoded.context {
                    if !next.output.is_empty() && !next.output.ends_with('\n') {
                        next.output.push('\n');
                    }
                    next.output.push_str("\n[hook context]\n");
                    next.output.push_str(&truncate_context(&context));
                }
                HookOutcome::ToolResult(next)
            }
            HookCall::TurnStopping { turn, .. } => {
                let payload = json!({
                    "hook_event_name": "Stop",
                    "cwd": self.workspace,
                    "turn_id": turn,
                    "stop_hook_active": false,
                    "last_assistant_message": null,
                });
                let decoded = self.run_event("Stop", "", &payload);
                if !is_block(&decoded) {
                    return HookOutcome::Unchanged;
                }
                if let Ok(mut blocks) = self.stop_blocks.lock() {
                    let count = blocks.entry(*turn).or_insert(0);
                    if *count >= MAX_STOP_BLOCKS_PER_TURN {
                        return HookOutcome::Unchanged;
                    }
                    *count += 1;
                }
                let reason = decoded
                    .reason
                    .unwrap_or_else(|| "continue: blocked by Stop hook".to_string());
                HookOutcome::Steer(reason)
            }
            HookCall::SessionStart { session, source } => {
                let payload = json!({
                    "hook_event_name": "SessionStart",
                    "cwd": self.workspace,
                    "session_id": session,
                    "source": source,
                });
                let decoded = self.run_event("SessionStart", source, &payload);
                match decoded.context {
                    Some(context) => HookOutcome::Context(truncate_context(&context)),
                    None => HookOutcome::Unchanged,
                }
            }
            HookCall::SubagentStart {
                session,
                parent,
                agent_type,
            } => {
                let payload = json!({
                    "hook_event_name": "SubagentStart",
                    "cwd": self.workspace,
                    "session_id": session,
                    "agent_id": session,
                    "agent_type": agent_type,
                    "parent_session_id": parent,
                });
                let decoded = self.run_event("SubagentStart", agent_type, &payload);
                match decoded.context {
                    Some(context) => HookOutcome::Context(truncate_context(&context)),
                    None => HookOutcome::Unchanged,
                }
            }
            HookCall::SubagentStop {
                session,
                parent,
                agent_type,
                reason,
            } => {
                let payload = json!({
                    "hook_event_name": "SubagentStop",
                    "cwd": self.workspace,
                    "session_id": session,
                    "agent_id": session,
                    "agent_type": agent_type,
                    "parent_session_id": parent,
                    "reason": reason,
                    "stop_hook_active": false,
                });
                // Observation-only: the run is already over, so a block or
                // context decision is consumed without changing the outcome.
                let _ = self.run_event("SubagentStop", agent_type, &payload);
                HookOutcome::Unchanged
            }
            HookCall::Request { .. } | HookCall::RequestError { .. } => HookOutcome::Unchanged,
        }
    }

    fn run_event(&self, event: &str, query: &str, payload: &Value) -> Decoded {
        let Some(hooks) = self.hooks.get(event) else {
            return Decoded::default();
        };
        let mut decoded = Decoded::default();
        let mut rank = 0u8;
        let mut reasons: Vec<String> = Vec::new();
        let mut contexts: Vec<String> = Vec::new();
        for hook in hooks {
            if let Some(matcher) = &hook.matcher {
                if !matcher.is_match(query) {
                    continue;
                }
            }
            let Some((code, stdout, stderr)) =
                run_command(&hook.command, hook.timeout, payload, &self.workspace)
            else {
                continue;
            };
            let output = decode_output(code, &stdout, &stderr, event);
            let output_rank = match output.decision.as_deref() {
                Some("deny") | Some("block") => 3,
                Some("ask") => 2,
                Some("allow") | Some("approve") => 1,
                _ => 0,
            };
            if output_rank >= 2 {
                if let Some(reason) = output.reason.clone() {
                    if !reason.is_empty() {
                        reasons.push(reason);
                    }
                }
            }
            if output_rank > rank {
                rank = output_rank;
                decoded.decision = output.decision;
            }
            if let Some(context) = output.context {
                if !context.trim().is_empty() {
                    contexts.push(context);
                }
            }
        }
        if !reasons.is_empty() {
            decoded.reason = Some(reasons.join("\n\n"));
        }
        if !contexts.is_empty() {
            decoded.context = Some(contexts.join("\n\n"));
        }
        decoded
    }
}

fn is_block(decoded: &Decoded) -> bool {
    matches!(decoded.decision.as_deref(), Some("deny") | Some("block"))
}

fn truncate_context(text: &str) -> String {
    if text.chars().count() <= MAX_CONTEXT_CHARS {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(MAX_CONTEXT_CHARS).collect();
    clipped.push_str("\n[hook context truncated]");
    clipped
}

fn run_command(
    command: &str,
    timeout: Duration,
    payload: &Value,
    workspace: &Path,
) -> Option<(i32, String, String)> {
    let mut child = shell_command(command);
    child
        .current_dir(workspace)
        .env("CLAUDE_PROJECT_DIR", workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = child.spawn().ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let body = format!("{payload}\n");
        let _ = stdin.write_all(body.as_bytes());
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let read_stdout = std::thread::spawn(move || read_all(stdout));
    let read_stderr = std::thread::spawn(move || read_all(stderr));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break None,
        }
    };
    let stdout = read_stdout.join().unwrap_or_default();
    let stderr = read_stderr.join().unwrap_or_default();
    let status = status?;
    let code = status.code().unwrap_or(-1);
    Some((code, stdout, stderr))
}

fn read_all<R: Read + Send + 'static>(reader: Option<R>) -> String {
    let Some(mut reader) = reader else {
        return String::new();
    };
    let mut bytes = Vec::new();
    let _ = reader.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(windows)]
fn shell_command(command: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut cmd = Command::new("cmd");
    cmd.arg("/C");
    // Raw: a hook command is already a shell line (it may contain quotes or
    // `&&`), so std's argv quoting must not rewrite it before cmd parses it.
    cmd.raw_arg(command);
    cmd
}

#[cfg(not(windows))]
fn shell_command(command: &str) -> Command {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", command]);
    cmd
}

fn decode_output(exit_code: i32, stdout: &str, stderr: &str, event: &str) -> Decoded {
    let trimmed_err = stderr.trim();
    let trimmed_out = stdout.trim();
    let mut decoded = Decoded::default();
    if exit_code == 2 {
        decoded.decision = Some("block".to_string());
        if !trimmed_err.is_empty() {
            decoded.reason = Some(trimmed_err.to_string());
        }
        return decoded;
    }
    if exit_code != 0 || !trimmed_out.starts_with('{') {
        return decoded;
    }
    let Ok(parsed) = serde_json::from_str::<Value>(trimmed_out) else {
        return decoded;
    };
    if parsed.get("continue").and_then(Value::as_bool) == Some(false) {
        decoded.decision = Some("block".to_string());
        if let Some(reason) = parsed
            .get("stopReason")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            decoded.reason = Some(reason.to_string());
        }
    }
    if let Some(decision) = parsed.get("decision").and_then(Value::as_str) {
        // The reference protocol only documents `approve`/`block` at the top
        // level, but accepting `deny` as a block costs nothing and matches what
        // hook authors commonly write.
        if matches!(decision, "approve" | "block" | "deny") {
            decoded.decision = Some(decision.to_string());
        }
    }
    if let Some(reason) = parsed.get("reason").and_then(Value::as_str) {
        if !reason.is_empty() {
            decoded.reason = Some(reason.to_string());
        }
    }
    if let Some(hso) = parsed.get("hookSpecificOutput").and_then(Value::as_object) {
        // Event-scoped fields only apply when the discriminator names this event.
        if hso.get("hookEventName").and_then(Value::as_str) == Some(event) {
            if let Some(permission) = hso.get("permissionDecision").and_then(Value::as_str) {
                if matches!(permission, "allow" | "deny" | "ask") {
                    decoded.decision = Some(permission.to_string());
                }
            }
            if let Some(reason) = hso
                .get("permissionDecisionReason")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
            {
                decoded.reason = Some(reason.to_string());
            }
            if let Some(context) = hso.get("additionalContext").and_then(Value::as_str) {
                if !context.trim().is_empty() {
                    decoded.context = Some(context.to_string());
                }
            }
        }
    }
    decoded
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-ext-hooks-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    /// Write a tiny executable hook script for the current platform and return
    /// the command string that runs it. Quoting JSON through `cmd /C echo` is
    /// fragile; a script file keeps the test about the bridge, not the shell.
    #[cfg(windows)]
    fn hook_script(dir: &Path, name: &str, windows_body: &str, _unix_body: &str) -> String {
        let path = dir.join(format!("{name}.cmd"));
        std::fs::write(&path, format!("@echo off\r\n{windows_body}\r\n"))
            .expect("write hook script");
        format!("\"{}\"", path.display())
    }

    #[cfg(not(windows))]
    fn hook_script(dir: &Path, name: &str, _windows_body: &str, unix_body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(format!("{name}.sh"));
        std::fs::write(&path, format!("#!/bin/sh\n{unix_body}\n")).expect("write hook script");
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        format!("'{}'", path.display())
    }

    #[test]
    fn parses_claude_settings_and_discards_prompt_matchers() {
        let workspace = temp_dir("parse");
        let (hooks, notes) = parse_config(
            r#"{
              "hooks": {
                "UserPromptSubmit": [
                  {"matcher": "ignored", "hooks": [{"type": "command", "command": "echo ${CLAUDE_PROJECT_DIR}"}]}
                ],
                "PreToolUse": [
                  {"matcher": "Bash|shell", "hooks": [
                    {"type": "command", "command": "guard", "timeout": 30},
                    {"type": "prompt", "command": "x"},
                    {"type": "command", "command": "later", "async": true}
                  ]}
                ],
                "SessionStart": [{"hooks": [{"type": "command", "command": "start"}]}]
              }
            }"#,
            &workspace,
        )
        .expect("parses");
        assert_eq!(hooks.len(), 3);
        let prompt = hooks
            .iter()
            .find(|hook| hook.event == "UserPromptSubmit")
            .unwrap();
        assert!(prompt.matcher.is_none());
        assert!(prompt
            .command
            .contains(&workspace.to_string_lossy().replace('\\', "/")));
        let tool = hooks
            .iter()
            .find(|hook| hook.event == "PreToolUse")
            .unwrap();
        assert_eq!(tool.timeout, Duration::from_secs(30));
        assert!(tool.matcher.as_ref().unwrap().is_match("Bash"));
        assert!(tool.matcher.as_ref().unwrap().is_match("shell"));
        assert!(!tool.matcher.as_ref().unwrap().is_match("fs_read"));
        assert_eq!(notes.len(), 2, "non-command and async hooks are noted");
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn decodes_exit_two_and_hook_specific_output() {
        let blocked = decode_output(2, "", "dangerous command\n", "PreToolUse");
        assert_eq!(blocked.decision.as_deref(), Some("block"));
        assert_eq!(blocked.reason.as_deref(), Some("dangerous command"));

        let out = decode_output(
            0,
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"no writes"}}"#,
            "",
            "PreToolUse",
        );
        assert_eq!(out.decision.as_deref(), Some("deny"));
        assert_eq!(out.reason.as_deref(), Some("no writes"));

        let mismatch = decode_output(
            0,
            r#"{"hookSpecificOutput":{"hookEventName":"Stop","permissionDecision":"deny"}}"#,
            "",
            "PreToolUse",
        );
        assert_eq!(
            mismatch.decision, None,
            "a foreign hookEventName is ignored"
        );

        let context = decode_output(
            0,
            r#"{"decision":"approve","hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"remember the style guide"}}"#,
            "",
            "UserPromptSubmit",
        );
        assert_eq!(context.decision.as_deref(), Some("approve"));
        assert_eq!(context.context.as_deref(), Some("remember the style guide"));
    }

    #[test]
    fn end_to_end_pre_tool_hook_blocks_and_allows() {
        let workspace = temp_dir("e2e");
        let blocking = hook_script(
            &workspace,
            "deny",
            r#"echo {"decision":"deny","reason":"blocked by policy"}"#,
            r#"printf '%s' '{"decision":"deny","reason":"blocked by policy"}'"#,
        );
        let config = json!({
            "hooks": {
                "PreToolUse": [
                    {"matcher": "shell", "hooks": [{"type": "command", "command": blocking}]}
                ]
            }
        });
        let file = workspace.join("hooks.json");
        std::fs::write(&file, config.to_string()).unwrap();
        let loaded = load_paths(&workspace, &[file]);
        assert_eq!(loaded.hooks.len(), 1);
        let call = h_agent_llm::ToolCall {
            id: "c1".to_string(),
            name: "shell".to_string(),
            args: json!({"command": "echo hi"}),
        };
        let outcome = loaded.hooks.run_pre_tool(1, 0, &call).expect("hook runs");
        assert!(outcome.is_some(), "deny must be turned into a tool refusal");
        let allowed = h_agent_llm::ToolCall {
            id: "c2".to_string(),
            name: "fs_read".to_string(),
            args: json!({"path": "a"}),
        };
        assert!(loaded
            .hooks
            .run_pre_tool(1, 0, &allowed)
            .expect("hook runs")
            .is_none());
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn pre_prompt_context_is_appended_and_block_becomes_reject() {
        let workspace = temp_dir("prompt");
        let context_cmd = hook_script(
            &workspace,
            "context",
            r#"echo {"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"use tabs"}}"#,
            r#"printf '%s' '{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"use tabs"}}'"#,
        );
        let config = json!({
            "hooks": {
                "UserPromptSubmit": [{"hooks": [{"type": "command", "command": context_cmd}]}]
            }
        });
        let file = workspace.join("hooks.json");
        std::fs::write(&file, config.to_string()).unwrap();
        let loaded = load_paths(&workspace, &[file]);
        let messages = vec![Message::user("hello")];
        let outcome = loaded
            .hooks
            .run_pre_step(1, 0, messages)
            .expect("hook runs");
        let messages = outcome.0;
        assert_eq!(messages.len(), 2);
        assert!(messages[1].content.contains("use tabs"));
        assert_eq!(outcome.1, vec!["external-hooks".to_string()]);
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn lifecycle_hooks_run_with_context_and_observation() {
        let workspace = temp_dir("lifecycle");
        let session_cmd = hook_script(
            &workspace,
            "session",
            r#"echo {"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"session brief"}}"#,
            r#"printf '%s' '{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"session brief"}}'"#,
        );
        let start_cmd = hook_script(
            &workspace,
            "child-start",
            r#"echo {"hookSpecificOutput":{"hookEventName":"SubagentStart","additionalContext":"child brief"}}"#,
            r#"printf '%s' '{"hookSpecificOutput":{"hookEventName":"SubagentStart","additionalContext":"child brief"}}'"#,
        );
        let stop_cmd = hook_script(
            &workspace,
            "child-stop",
            r#"echo {"decision":"block","reason":"observed"}"#,
            r#"printf '%s' '{"decision":"block","reason":"observed"}'"#,
        );
        let config = json!({
            "hooks": {
                "SessionStart": [{"hooks": [{"type": "command", "command": session_cmd}]}],
                "SubagentStart": [{"matcher": "general-purpose", "hooks": [{"type": "command", "command": start_cmd}]}],
                "SubagentStop": [{"hooks": [{"type": "command", "command": stop_cmd}]}]
            }
        });
        let file = workspace.join("hooks.json");
        std::fs::write(&file, config.to_string()).unwrap();
        let loaded = load_paths(&workspace, &[file]);
        assert_eq!(loaded.hooks.len(), 1);
        let session = loaded
            .hooks
            .run_session_start("s1", "startup")
            .expect("session hook runs");
        assert_eq!(session, vec!["session brief".to_string()]);
        let child = loaded
            .hooks
            .run_subagent_start("c1", "s1", "general-purpose")
            .expect("subagent start runs");
        assert_eq!(child, vec!["child brief".to_string()]);
        loaded
            .hooks
            .run_subagent_stop("c1", "s1", "general-purpose", "completed")
            .expect("subagent stop is observation-only");
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn report_lists_discovered_files_active_and_skipped_hooks() {
        let workspace = temp_dir("report");
        std::fs::create_dir_all(workspace.join(".claude")).unwrap();
        let hooks = json!({
            "hooks": {
                "PreToolUse": [
                    {"matcher": "shell", "hooks": [
                        {"type": "command", "command": "echo pre", "timeout": 12}
                    ]}
                ],
                "SessionStart": [
                    {"hooks": [{"type": "command", "command": "echo start"}]}
                ]
            }
        });
        std::fs::write(workspace.join(".claude/hooks.json"), hooks.to_string()).unwrap();
        let settings = json!({
            "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "echo stop"}]}]}
        });
        std::fs::write(
            workspace.join(".claude/settings.json"),
            settings.to_string(),
        )
        .unwrap();

        let report = report(&workspace);
        assert_eq!(report.files.len(), 2, "{:?}", report.files);
        assert!(report.files[0].ends_with("hooks.json"));
        assert!(report.files[1].ends_with("settings.json"));
        assert_eq!(report.hooks.len(), 3, "{:?}", report.hooks);
        let pre = report
            .hooks
            .iter()
            .find(|hook| hook.event == "PreToolUse")
            .unwrap();
        assert_eq!(pre.command, "echo pre");
        assert_eq!(pre.matcher.as_deref(), Some("shell"));
        assert_eq!(pre.timeout_secs, 12);
        assert!(pre.active);
        let start = report
            .hooks
            .iter()
            .find(|hook| hook.event == "SessionStart")
            .unwrap();
        assert!(start.active);
        let stop = report
            .hooks
            .iter()
            .find(|hook| hook.event == "Stop")
            .unwrap();
        assert!(stop.active);
        assert_eq!(stop.timeout_secs, 600);
        assert!(
            !report.notes.iter().any(|note| note.contains("skipped")),
            "{:?}",
            report.notes
        );
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn report_is_empty_for_a_workspace_without_hook_files_and_notes_broken_ones() {
        let workspace = temp_dir("report-empty");
        let empty = report(&workspace);
        assert!(empty.files.is_empty());
        assert!(empty.hooks.is_empty());
        assert!(empty.notes.is_empty());

        std::fs::create_dir_all(workspace.join(".codex")).unwrap();
        std::fs::write(workspace.join(".codex/hooks.json"), "{ not json").unwrap();
        let broken = report(&workspace);
        assert_eq!(broken.files.len(), 1);
        assert!(broken.hooks.is_empty());
        assert!(
            broken
                .notes
                .iter()
                .any(|note| note.contains("could not parse")),
            "{:?}",
            broken.notes
        );
        let _ = std::fs::remove_dir_all(&workspace);
    }
}
