//! Ordered policy rules, ported from `forge-go/internal/tool/policy.go`.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ApprovalRequest, Call, Decision, Policy};

pub const ACTION_ALLOW: &str = "allow";
pub const ACTION_ASK: &str = "ask";
pub const ACTION_DENY: &str = "deny";

const TOOL_ANY: &str = "*";
const PATH_ANY: &str = "**";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub action: String,
}

impl Rule {
    pub fn new(
        tool: impl Into<String>,
        path: impl Into<String>,
        action: impl Into<String>,
    ) -> Self {
        Self {
            tool: tool.into(),
            path: path.into(),
            action: action.into(),
        }
    }
}

/// An ordered allow/ask/deny list. The zero value denies everything.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rules {
    pub rules: Vec<Rule>,
    fallback: Decision,
    fallback_reason: String,
    note: String,
    /// The sandbox mode this built-in set was derived from. Empty for a
    /// hand-written rules file, which describes gates but not an execution
    /// boundary. `merge` keeps the base set's mode.
    mode: String,
}

impl Rules {
    pub fn from_rules(rules: Vec<Rule>) -> Self {
        Self {
            rules,
            ..Self::default()
        }
    }

    /// Parse and validate an operator rules file.
    pub fn parse(input: &str) -> std::result::Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Ok(Self::default());
        }
        if trimmed.starts_with('[') {
            return Err(
                "rules: expected an object like {\"rules\":[...]}, got a JSON array".into(),
            );
        }
        if trimmed.starts_with('"') {
            return Err(
                "rules: expected an object like {\"rules\":[...]}, got a JSON string".into(),
            );
        }
        #[derive(Deserialize)]
        struct Raw {
            #[serde(default)]
            rules: Vec<Rule>,
        }
        let raw: Raw =
            serde_json::from_str(trimmed).map_err(|err| format!("rules: parse JSON: {err}"))?;
        let mut rules = Self::from_rules(raw.rules);
        rules.validate()?;
        Ok(rules)
    }

    fn validate(&mut self) -> std::result::Result<(), String> {
        let mut seen = std::collections::BTreeMap::new();
        for (index, rule) in self.rules.iter_mut().enumerate() {
            rule.tool = rule.tool.trim().to_string();
            rule.path = rule.path.trim().to_string();
            rule.action = rule.action.trim().to_string();

            if rule.tool.is_empty() {
                return Err(format!(
                    "rule {index}: empty tool (want a tool name such as \"fs_read\" or \"*\" for every tool)"
                ));
            }
            if parse_action(&rule.action).is_none() {
                return Err(format!(
                    "rule {index}: unknown action {:?} (want allow|ask|deny)",
                    rule.action
                ));
            }
            if rule.tool != TOOL_ANY && rule.tool.chars().any(|c| matches!(c, '*' | '?' | '[')) {
                return Err(format!(
                    "rule {index}: tool {:?}: only an exact tool name or \"*\" is supported; a partial wildcard would silently never match, which is how a deny stops denying",
                    rule.tool
                ));
            }
            if !rule.path.is_empty() {
                let normalized = normalize_rule_path(&rule.path)
                    .map_err(|err| format!("rule {index}: path {:?}: {err}", rule.path))?;
                rule.path = normalized;
            }
            let key = format!("{}\0{}\0{}", rule.tool, rule.path, rule.action);
            if let Some(previous) = seen.insert(key, index) {
                return Err(format!(
                    "rule {index}: duplicate of rule {previous} ({}); first match wins, so the copy is dead weight — and pasted above the original it silently reverses it",
                    rule_label(rule)
                ));
            }
        }
        Ok(())
    }

    pub fn explain(&self, call: &Call) -> String {
        self.decide(call).1
    }

    fn note_prefix(&self) -> String {
        if self.note.is_empty() {
            String::new()
        } else {
            format!("{}; ", self.note)
        }
    }
}

impl Policy for Rules {
    fn decide(&self, call: &Call) -> (Decision, String) {
        let (decision, reason) = self.decide_rules(call);
        // A file call that names a path outside the workspace is refused by the
        // tool's containment check, not by a missing tool. In workspace-write a
        // model may ask for exactly that path; the answer applies to this one
        // call. An explicit rule that denies the tool still wins; a default deny
        // caused only by the path being outside becomes the question.
        if let Some((path, verb)) = self.file_escalation(call) {
            if decision == Decision::Deny && !reason.contains("no rule matched") {
                return (
                    Decision::Deny,
                    format!("{reason}; escalation requested, but an explicit rule denies the tool"),
                );
            }
            return (
                Decision::Ask,
                format!(
                    "{}rule {}: path {:?} is outside the workspace; escalation requested: approving allows this one call to {} outside the workspace with the operator's privileges",
                    self.note_prefix(),
                    call.name,
                    path,
                    verb
                ),
            );
        }
        // A path outside the workspace is a refusal the model can act on, not a
        // missing tool. Without this sentence the only visible fact is "no rule
        // matched", which reads as a policy bug and invites the same call again.
        if decision == Decision::Deny {
            let (path, state) = call_path_arg(call);
            if state == PathState::Outside {
                return (
                    Decision::Deny,
                    format!(
                        "{reason}; the call path {:?} is outside the workspace: retry with a workspace-relative path, or set \"escalate\":true to request one-call approval",
                        path
                    ),
                );
            }
        }
        if let Some(action) = media_engine_action(call) {
            if self.mode != "full-access" {
                if decision == Decision::Deny {
                    return (
                        Decision::Deny,
                        format!(
                            "{reason}; {action} needs an external engine, and this mode denies the tool"
                        ),
                    );
                }
                return (
                    Decision::Ask,
                    format!(
                        "{}rule {}: {action} runs an operator-supplied external command; approving allows this one call",
                        self.note_prefix(),
                        call.name
                    ),
                );
            }
        }
        // `escalate:true` is a request for a different execution boundary, not
        // a way to skip the normal decision. A tool the mode denies stays
        // denied; a tool it allows becomes one question whose answer applies to
        // this call only. The executor sets `approved_escalation` after the
        // answer; the tool refuses the argument without that proof.
        if call.name != "shell" || !call.requests_sandbox_relief() {
            return (decision, reason);
        }
        if self.escalation_is_redundant() {
            return (
                decision,
                format!("{reason}; sandbox relief requested, but this mode already runs commands without a sandbox"),
            );
        }
        let relief = if call.requests_escalation() {
            "escalation requested: approving runs this one command outside the sandbox with the operator's privileges"
        } else {
            "extraWrite requested: approving adds these writable roots to this one command's sandbox; it stays confined"
        };
        match decision {
            Decision::Allow | Decision::Ask => (Decision::Ask, format!("{reason}; {relief}")),
            Decision::Deny => (
                Decision::Deny,
                format!(
                    "{reason}; sandbox relief requested, but this mode does not allow the tool"
                ),
            ),
        }
    }

    fn escalation_is_redundant(&self) -> bool {
        self.mode == "full-access"
    }
}

impl Rules {
    /// The file tools whose containment check a `workspace-write` escalation may
    /// cross. Only an out-of-workspace path qualifies; an escalation on an
    /// in-workspace path changes nothing and must not produce a prompt.
    fn file_escalation(&self, call: &Call) -> Option<(String, &'static str)> {
        if self.mode != "workspace-write" || !call.requests_escalation() {
            return None;
        }
        let verb = match call.name.as_str() {
            "fs_read" | "read_image" | "read_pdf" | "read_media" => "read",
            "fs_write" | "fs_edit" => "write",
            "fs_glob" | "fs_grep" => "search",
            _ => return None,
        };
        let (path, state) = call_path_arg(call);
        if state != PathState::Outside {
            return None;
        }
        Some((path, verb))
    }

    fn decide_rules(&self, call: &Call) -> (Decision, String) {
        let (path, state) = call_path_arg(call);
        let mut skipped = String::new();
        for (index, rule) in self.rules.iter().enumerate() {
            if !tool_matches(&rule.tool, &call.name) {
                continue;
            }
            if !rule.path.is_empty() {
                match state {
                    PathState::Missing => {
                        if skipped.is_empty() {
                            skipped = format!("rule {index} needs a path; call has none");
                        }
                        continue;
                    }
                    PathState::Outside => {
                        if skipped.is_empty() {
                            skipped = format!(
                                "rule {index} needs a workspace-relative path; call path {:?} is outside the workspace",
                                path
                            );
                        }
                        continue;
                    }
                    PathState::Ok => {}
                }
                if !match_path_glob(&rule.path, &path) {
                    continue;
                }
            }
            let decision = parse_action(&rule.action).unwrap_or(Decision::Deny);
            let reason = format!(
                "rule {index}: tool={} path={} → {decision}",
                rule.tool,
                if rule.path.is_empty() {
                    TOOL_ANY
                } else {
                    &rule.path
                }
            );
            return (decision, format!("{}{}", self.note_prefix(), reason));
        }
        let (mut decision, mut reason) =
            (Decision::Deny, "no rule matched; default deny".to_string());
        if !self.fallback_reason.is_empty() {
            decision = self.fallback;
            reason = self.fallback_reason.clone();
        }
        if !skipped.is_empty() {
            reason.push_str(" (");
            reason.push_str(&skipped);
            reason.push(')');
        }
        (decision, format!("{}{}", self.note_prefix(), reason))
    }
}

/// Built-in policy for a sandbox mode. Unknown modes become read-only.
pub fn default_rules(mode: &str) -> Rules {
    let mut rules = match mode {
        "read-only" => Rules {
            rules: vec![
                Rule::new("fs_read", "", ACTION_ALLOW),
                Rule::new("fs_glob", "", ACTION_ALLOW),
                Rule::new("fs_grep", "", ACTION_ALLOW),
                // The map reads the workspace and nothing else; it is as safe as
                // a read, so every mode can use it.
                Rule::new("repo_map", "", ACTION_ALLOW),
                // Reading an image is reading a file: it changes nothing, and
                // the model can only act on it by asking for it explicitly.
                Rule::new("read_image", "", ACTION_ALLOW),
                // A PDF's text layer is a read too; the tool refuses encrypted
                // files and never writes to them.
                Rule::new("read_pdf", "", ACTION_ALLOW),
                // Container metadata is a read. Frame/transcript actions only run
                // commands the operator configured; they are not a second shell.
                Rule::new("read_media", "", ACTION_ALLOW),
                Rule::new("present", "", ACTION_ALLOW),
                // Reading the project's own declaration changes nothing; it is
                // the same read `fs_read` would perform, with a fixed path.
                Rule::new("environment", "", ACTION_ALLOW),
                // Verification runs commands the repository declared. In
                // read-only mode those commands may still write build output,
                // so the prompt is the honest gate.
                Rule::new("verify", "", ACTION_ASK),
                // The trace tool reads the log this turn already owns; it can
                // neither write nor compact it, so no mode needs a prompt.
                Rule::new("session_trace", "", ACTION_ALLOW),
                Rule::new("session_summary", "", ACTION_ALLOW),
                Rule::new("session_find", "", ACTION_ALLOW),
                // Asking a question changes nothing on disk. It is not a
                // permission either — the approval prompt owns that — so no
                // mode has a reason to gate it. The tool only exists where a
                // person is reachable, which is the real constraint.
                Rule::new("ask_user_question", "", ACTION_ALLOW),
                // A goal's state is bookkeeping the operator already asked
                // for by starting the goal; ending it cannot touch the
                // filesystem, so no mode has a reason to ask.
                Rule::new("goal_end", "", ACTION_ALLOW),
                // A progress line writes one log row and touches nothing on
                // disk; a confined mode has no reason to ask.
                Rule::new("progress", "", ACTION_ALLOW),
                // A final answer writes nothing; it only ends the turn and
                // gives the evaluator a machine-readable value.
                Rule::new("final_answer", "", ACTION_ALLOW),
                // The subagent's structured result is a terminal answer, not a
                // file or network action; it belongs to the child log only.
                Rule::new("structured_output", "", ACTION_ALLOW),
                // A script has no permission of its own: every call it makes
                // comes back through this table with that tool's own name and
                // path. Allowing the tool decides only that the model may write
                // a script here; a script that asks to write in read-only mode
                // is refused inside, by the rule that refuses `fs_write`.
                Rule::new(crate::ptc::SCRIPT_TOOL, "", ACTION_ALLOW),
                // The network tools run inside the harness, not inside the
                // sandbox, so a confined mode cannot contain them by itself:
                // the approval prompt is the only gate there is.
                Rule::new("web_fetch", "", ACTION_ASK),
                Rule::new("web_search", "", ACTION_ASK),
                // A browser runs outside the shell sandbox and can open any
                // loopback service; the URL check narrows where it may go, but
                // the prompt is still the gate for starting it.
                Rule::new("browser_check", "", ACTION_ASK),
                // A persistent browser has the same URL confinement as the
                // one-shot check, but it keeps state and can act repeatedly.
                // The prompt is the gate in both confined modes.
                Rule::new("browser_session", "", ACTION_ASK),
                // A real terminal cannot be confined by the Windows enforcer.
                // It is not registered in this mode; the explicit deny keeps a
                // hand-written pack from accidentally re-enabling it.
                Rule::new("pty", "", ACTION_DENY),
                // Desktop input is just as unconfined; it is not registered in
                // these modes, and the deny keeps a hand-written pack from adding it.
                Rule::new("computer", "", ACTION_DENY),
                // A language server is an operator-registered local process
                // outside the shell sandbox. It reads files, but it is also
                // a new executable; the prompt is the gate for starting it.
                Rule::new("lsp", "", ACTION_ASK),
            ],
            fallback: Decision::Deny,
            fallback_reason:
                "no rule matched; read-only mode denies everything not explicitly allowed".into(),
            note: String::new(),
            mode: "read-only".into(),
        },
        "workspace-write" => Rules {
            rules: vec![
                Rule::new("fs_read", "", ACTION_ALLOW),
                Rule::new("fs_glob", "", ACTION_ALLOW),
                Rule::new("fs_grep", "", ACTION_ALLOW),
                Rule::new("repo_map", "", ACTION_ALLOW),
                Rule::new("read_image", "", ACTION_ALLOW),
                Rule::new("read_pdf", "", ACTION_ALLOW),
                // Container metadata is a read. Frame/transcript actions only run
                // commands the operator configured; they are not a second shell.
                Rule::new("read_media", "", ACTION_ALLOW),
                Rule::new("todo_write", "", ACTION_ALLOW),
                Rule::new("environment", "", ACTION_ALLOW),
                Rule::new("verify", "", ACTION_ALLOW),
                Rule::new("session_trace", "", ACTION_ALLOW),
                Rule::new("session_summary", "", ACTION_ALLOW),
                Rule::new("session_find", "", ACTION_ALLOW),
                Rule::new("present", "", ACTION_ALLOW),
                Rule::new("ask_user_question", "", ACTION_ALLOW),
                // Ending a goal cannot touch anything outside the log.
                Rule::new("goal_end", "", ACTION_ALLOW),
                Rule::new("progress", "", ACTION_ALLOW),
                Rule::new("final_answer", "", ACTION_ALLOW),
                // The subagent's structured result is a terminal answer, not a
                // file or network action; it belongs to the child log only.
                Rule::new("structured_output", "", ACTION_ALLOW),
                // Same reason as read-only: the script is not a capability, it
                // is a second way to reach the capabilities already listed
                // above. Each inner call is decided by its own name and path.
                Rule::new(crate::ptc::SCRIPT_TOOL, "", ACTION_ALLOW),
                Rule::new("fs_write", PATH_ANY, ACTION_ALLOW),
                Rule::new("fs_edit", PATH_ANY, ACTION_ALLOW),
                // A patch names several paths, so it has no single `path`
                // argument for a per-path rule to match. The tool itself
                // refuses every path outside the workspace; this rule only
                // decides that the write family is available in this mode.
                Rule::new("fs_apply_patch", "", ACTION_ALLOW),
                // A checkpoint writes only under `.agent-evolution/checkpoints` and is
                // the recovery point for the file tools above; read-only still
                // has no reason to offer it.
                Rule::new("checkpoint", "", ACTION_ALLOW),
                // The sandbox, not the prompt, owns this boundary. `shell` runs
                // inside the installed enforcer; workspace-write either confines
                // writes to the workspace or refuses to start. Asking for every
                // command trains the operator to click allow and hides the one
                // case worth seeing. Network tools below are different: they
                // run in the harness, outside that enclosure.
                Rule::new("shell", "", ACTION_ALLOW),
                // A background command is still a command. It gets the same
                // enforcer as `shell`, and the same mode gate: read-only does
                // not get a second way to start one.
                Rule::new("job", "", ACTION_ALLOW),
                Rule::new("worktree", "", ACTION_ASK),
                Rule::new("web_fetch", "", ACTION_ASK),
                Rule::new("web_search", "", ACTION_ASK),
                Rule::new("browser_check", "", ACTION_ASK),
                // A persistent browser has the same URL confinement as the
                // one-shot check, but it keeps state and can act repeatedly.
                // The prompt is the gate in both confined modes.
                Rule::new("browser_session", "", ACTION_ASK),
                // A real terminal cannot be confined by the Windows enforcer.
                // It is not registered in this mode; the explicit deny keeps a
                // hand-written pack from accidentally re-enabling it.
                Rule::new("pty", "", ACTION_DENY),
                // Desktop input is just as unconfined; it is not registered in
                // these modes, and the deny keeps a hand-written pack from adding it.
                Rule::new("computer", "", ACTION_DENY),
                // A language server is an operator-registered local process
                // outside the shell sandbox. It reads files, but it is also
                // a new executable; the prompt is the gate for starting it.
                Rule::new("lsp", "", ACTION_ASK),
            ],
            fallback: Decision::Deny,
            fallback_reason:
                "no rule matched; workspace-write mode denies tools with no matching rule".into(),
            note: String::new(),
            mode: "workspace-write".into(),
        },
        "full-access" => Rules {
            rules: Vec::new(),
            fallback: Decision::Allow,
            fallback_reason: "no rule matched; full-access means no gate, every call is allowed"
                .into(),
            note: String::new(),
            mode: "full-access".into(),
        },
        other => {
            let mut read_only = default_rules("read-only");
            read_only.note = format!("unknown mode {other:?}, assuming read-only");
            return read_only;
        }
    };
    rules
        .validate()
        .expect("built-in rules are validated constants");
    rules
}

/// Extra rules win over base rules; the fallback comes from the base set.
pub fn merge(base: Option<&Rules>, extra: Option<&Rules>) -> Rules {
    let mut out = Rules::default();
    if let Some(extra) = extra {
        out.rules.extend(extra.rules.iter().cloned());
    }
    if let Some(base) = base {
        out.rules.extend(base.rules.iter().cloned());
    }
    let source = base
        .filter(|rules| !rules.fallback_reason.is_empty())
        .or_else(|| extra.filter(|rules| !rules.fallback_reason.is_empty()));
    if let Some(source) = source {
        out.fallback = source.fallback;
        out.fallback_reason = source.fallback_reason.clone();
        out.note = source.note.clone();
    }
    if out.note.is_empty() {
        if let Some(extra) = extra {
            out.note = extra.note.clone();
        }
    }
    // A hand-written rules file has no mode; the built-in base set owns the
    // execution boundary. If only extra rules exist, there is no boundary
    // claim to inherit.
    if let Some(base) = base {
        out.mode = base.mode.clone();
    } else if let Some(extra) = extra {
        out.mode = extra.mode.clone();
    }
    out
}

fn parse_action(action: &str) -> Option<Decision> {
    match action {
        ACTION_ALLOW => Some(Decision::Allow),
        ACTION_ASK => Some(Decision::Ask),
        ACTION_DENY => Some(Decision::Deny),
        _ => None,
    }
}

fn tool_matches(rule: &str, call: &str) -> bool {
    rule == TOOL_ANY || rule == call
}

fn rule_label(rule: &Rule) -> String {
    format!(
        "tool={} path={} action={}",
        rule.tool,
        if rule.path.is_empty() {
            TOOL_ANY
        } else {
            &rule.path
        },
        rule.action
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathState {
    Ok,
    Missing,
    Outside,
}

fn media_engine_action(call: &Call) -> Option<&'static str> {
    if call.name != "read_media" {
        return None;
    }
    let Value::Object(args) = &call.args else {
        return None;
    };
    let frames =
        matches!(args.get("frames"), Some(Value::Number(n)) if n.as_u64().is_some_and(|n| n > 0));
    let transcript = matches!(args.get("transcript"), Some(Value::Bool(true)));
    match (frames, transcript) {
        (true, true) => Some("frame extraction and transcription"),
        (true, false) => Some("frame extraction"),
        (false, true) => Some("transcription"),
        (false, false) => None,
    }
}

/// Windows accepts `/C:/dir` as a spelling of `C:/dir`; the leading slash is
/// Git Bash's, not part of the drive. Normalizing it here keeps the policy and
/// the resolver looking at the same path the caller meant.
fn normalize_rooted_drive(path: String) -> String {
    #[cfg(windows)]
    {
        let bytes = path.as_bytes();
        if bytes.len() >= 4
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
            && (bytes[3] == b'/' || bytes[3] == b'\\')
        {
            return path[1..].to_string();
        }
    }
    path
}

fn call_path_arg(call: &Call) -> (String, PathState) {
    let Value::Object(args) = &call.args else {
        return (String::new(), PathState::Missing);
    };
    let Some(Value::String(raw)) = args.get("path") else {
        return (String::new(), PathState::Missing);
    };
    let normalized = raw.trim().replace('\\', "/");
    let normalized = normalize_rooted_drive(normalized);
    if normalized.is_empty() {
        return (String::new(), PathState::Missing);
    }
    if !is_slash_abs(&normalized) && escapes_workspace(&normalized) {
        return (normalized, PathState::Outside);
    }
    let clean = clean_slash(&normalized);
    if !is_slash_abs(&clean) {
        if escapes_workspace(&clean) {
            return (clean, PathState::Outside);
        }
        return (clean, PathState::Ok);
    }
    if call.workspace.is_empty() {
        return (clean, PathState::Outside);
    }
    match relative_inside(&call.workspace, &clean) {
        Some(rel) => {
            if escapes_workspace(&rel) {
                (rel, PathState::Outside)
            } else {
                (rel, PathState::Ok)
            }
        }
        None => (clean, PathState::Outside),
    }
}

fn relative_inside(workspace: &str, absolute: &str) -> Option<String> {
    let workspace = workspace.trim().replace('\\', "/");
    let workspace = workspace.trim_end_matches('/');
    let absolute = absolute.trim_end_matches('/');
    let equal = if cfg!(windows) {
        workspace.to_lowercase() == absolute.to_lowercase()
    } else {
        workspace == absolute
    };
    if equal {
        return Some(".".to_string());
    }
    let prefix = format!("{workspace}/");
    let starts = if cfg!(windows) {
        absolute.to_lowercase().starts_with(&prefix.to_lowercase())
    } else {
        absolute.starts_with(&prefix)
    };
    if starts {
        Some(absolute[prefix.len()..].to_string())
    } else {
        None
    }
}

fn escapes_workspace(path: &str) -> bool {
    path == ".." || path.starts_with("../") || is_slash_abs(path)
}

fn is_slash_abs(path: &str) -> bool {
    if path.starts_with('/') {
        return true;
    }
    let bytes = path.as_bytes();
    bytes.len() >= 3 && bytes[1] == b':' && bytes[2] == b'/' && bytes[0].is_ascii_alphabetic()
}

fn clean_slash(path: &str) -> String {
    let absolute = is_slash_abs(path);
    let drive = {
        let bytes = path.as_bytes();
        bytes.len() >= 3 && bytes[1] == b':' && bytes[2] == b'/' && bytes[0].is_ascii_alphabetic()
    };
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                let keep = parts.last().map(|last| *last == "..").unwrap_or(false);
                if !keep {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            part => parts.push(part),
        }
    }
    let joined = parts.join("/");
    if drive {
        joined
    } else if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

fn normalize_rule_path(path: &str) -> std::result::Result<String, String> {
    let normalized = path.trim().replace('\\', "/");
    if normalized.is_empty() {
        return Ok(String::new());
    }
    if is_slash_abs(&normalized) {
        return Err(
            "must be workspace-relative; an absolute glob can never match a path inside the workspace"
                .into(),
        );
    }
    for segment in normalized.split('/') {
        if segment == ".." {
            return Err(
                "must not contain \"..\"; a call's path is already workspace-relative, so \"..\" can never match"
                    .into(),
            );
        }
    }
    let clean = clean_slash(&normalized);
    if clean == "." {
        return Err("must name something inside the workspace (use \"**\" for everything)".into());
    }
    for segment in clean.split('/') {
        if segment == PATH_ANY {
            continue;
        }
        if segment.matches('[').count() != segment.matches(']').count() {
            return Err("unbalanced \"[\" in glob".into());
        }
        validate_glob_segment(segment)
            .map_err(|err| format!("invalid glob segment {segment:?}: {err}"))?;
    }
    Ok(clean)
}

fn validate_glob_segment(pattern: &str) -> std::result::Result<(), String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' => {
                index += 1;
                if index >= chars.len() {
                    return Err("trailing backslash".into());
                }
                index += 1;
            }
            '[' => match parse_class(&chars, index, '\0') {
                Ok((_, next)) => index = next,
                Err(err) => return Err(err),
            },
            _ => index += 1,
        }
    }
    Ok(())
}

fn parse_class(
    chars: &[char],
    start: usize,
    probe: char,
) -> std::result::Result<(bool, usize), String> {
    let mut index = start + 1;
    let mut negate = false;
    if chars.get(index) == Some(&'^') {
        negate = true;
        index += 1;
    }
    let mut matched = false;
    let mut first = true;
    while index < chars.len() {
        if chars[index] == ']' && !first {
            return Ok((matched != negate, index + 1));
        }
        let mut low = chars[index];
        if low == '\\' {
            index += 1;
            if index >= chars.len() {
                return Err("trailing backslash in bracket class".into());
            }
            low = chars[index];
        }
        index += 1;
        if index + 1 < chars.len() && chars[index] == '-' && chars[index + 1] != ']' {
            index += 1;
            let mut high = chars[index];
            if high == '\\' {
                index += 1;
                if index >= chars.len() {
                    return Err("trailing backslash in bracket class".into());
                }
                high = chars[index];
            }
            index += 1;
            if low > high {
                return Err(format!("invalid range {low:?}-{high:?}"));
            }
            if low <= probe && probe <= high {
                matched = true;
            }
        } else if low == probe {
            matched = true;
        }
        first = false;
    }
    Err("unclosed bracket class".into())
}

fn match_path_glob(pattern: &str, name: &str) -> bool {
    match_segments(
        &pattern.split('/').collect::<Vec<_>>(),
        &name.split('/').collect::<Vec<_>>(),
    )
}

fn match_segments(pattern: &[&str], name: &[&str]) -> bool {
    if pattern.is_empty() {
        return name.is_empty();
    }
    if pattern[0] == PATH_ANY {
        return (0..=name.len()).any(|index| match_segments(&pattern[1..], &name[index..]));
    }
    if name.is_empty() {
        return false;
    }
    match_segment(pattern[0], name[0]) && match_segments(&pattern[1..], &name[1..])
}

fn match_segment(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    match_chars(&pattern, &name)
}

fn match_chars(pattern: &[char], name: &[char]) -> bool {
    if pattern.is_empty() {
        return name.is_empty();
    }
    match pattern[0] {
        '*' => (0..=name.len()).any(|index| match_chars(&pattern[1..], &name[index..])),
        '?' => !name.is_empty() && match_chars(&pattern[1..], &name[1..]),
        '[' => {
            if name.is_empty() {
                return false;
            }
            match parse_class(pattern, 0, name[0]) {
                Ok((matched, next)) => matched && match_chars(&pattern[next..], &name[1..]),
                Err(_) => false,
            }
        }
        '\\' => {
            pattern.len() >= 2
                && !name.is_empty()
                && pattern[1] == name[0]
                && match_chars(&pattern[2..], &name[1..])
        }
        literal => !name.is_empty() && literal == name[0] && match_chars(&pattern[1..], &name[1..]),
    }
}

impl fmt::Display for Rules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("rules")
    }
}

/// Keep `ApprovalRequest` reachable from this module for callers wiring policy.
pub fn approval_request(call: Call, reason: impl Into<String>) -> ApprovalRequest {
    ApprovalRequest {
        call,
        reason: reason.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escalation_is_one_question_and_never_a_deny_bypass() {
        let shell = |escalate: bool| {
            Call::new(
                "c",
                "shell",
                serde_json::json!({"command": "git status", "escalate": escalate}),
                "/ws",
            )
        };

        // The normal shell call stays allowed: the sandbox, not a prompt, is
        // the boundary for ordinary work.
        assert_eq!(
            default_rules("workspace-write").decide(&shell(false)).0,
            Decision::Allow
        );
        // Asking for an unsandboxed run turns that allow into one question.
        let (decision, reason) = default_rules("workspace-write").decide(&shell(true));
        assert_eq!(decision, Decision::Ask);
        assert!(reason.contains("escalation requested"), "{reason}");
        // A mode that denies the tool cannot be escalated into allowing it.
        assert_eq!(
            default_rules("read-only").decide(&shell(true)).0,
            Decision::Deny
        );
        // Full-access has no sandbox to escape. The request moves no boundary,
        // so it must not become an approval prompt (the executor drops it
        // before policy; this branch documents the same answer for direct
        // callers).
        let (decision, reason) = default_rules("full-access").decide(&shell(true));
        assert_eq!(decision, Decision::Allow);
        assert!(
            reason.contains("already runs commands without a sandbox"),
            "{reason}"
        );
        assert!(default_rules("full-access").escalation_is_redundant());
        assert!(!default_rules("workspace-write").escalation_is_redundant());
        // Only shell implements the argument; another tool cannot use it to
        // turn its own allow into an approval prompt.
        let fs = Call::new(
            "c",
            "fs_read",
            serde_json::json!({"path": "a.txt", "escalate": true}),
            "/ws",
        );
        assert_eq!(
            default_rules("workspace-write").decide(&fs).0,
            Decision::Allow
        );
    }

    #[test]
    fn session_trace_is_read_only_and_allowed_in_every_mode() {
        // `session_summary` folds the same log the same way: both only read what
        // the turn already owns, so neither may be gated by a mode.
        for name in ["session_trace", "session_summary", "session_find"] {
            let call = Call::new("c", name, serde_json::json!({}), "/ws");
            for mode in ["read-only", "workspace-write", "full-access"] {
                assert_eq!(
                    default_rules(mode).decide(&call).0,
                    Decision::Allow,
                    "{name} only reads the log the turn already owns"
                );
            }
        }
    }

    #[test]
    fn job_follows_shell_and_is_denied_in_read_only() {
        let call = Call::new("c", "job", serde_json::json!({"action": "list"}), "/ws");
        assert_eq!(
            default_rules("read-only").decide(&call).0,
            Decision::Deny,
            "read-only must not gain a second way to start a command"
        );
        assert_eq!(
            default_rules("workspace-write").decide(&call).0,
            Decision::Allow,
            "workspace-write already allows shell, and job uses the same enforcer"
        );
        assert_eq!(
            default_rules("full-access").decide(&call).0,
            Decision::Allow
        );
    }

    #[test]
    fn lsp_is_a_prompted_platform_process_not_a_default() {
        let call = Call::new("c", "lsp", serde_json::json!({"action": "symbols"}), "/ws");
        assert_eq!(
            default_rules("read-only").decide(&call).0,
            Decision::Ask,
            "a server is an external process even when the request only reads"
        );
        assert_eq!(
            default_rules("workspace-write").decide(&call).0,
            Decision::Ask
        );
        assert_eq!(
            default_rules("full-access").decide(&call).0,
            Decision::Allow
        );
    }

    #[test]
    fn repo_map_is_read_only_and_allowed_in_every_mode() {
        let call = Call::new("c", "repo_map", serde_json::json!({}), "/ws");
        for mode in ["read-only", "workspace-write", "full-access"] {
            assert_eq!(
                default_rules(mode).decide(&call).0,
                Decision::Allow,
                "repo_map only reads the workspace"
            );
        }
    }

    #[test]
    fn checkpoint_is_a_workspace_write_capability_not_a_read_one() {
        let call = Call::new(
            "c",
            "checkpoint",
            serde_json::json!({"action": "list"}),
            "/ws",
        );
        assert_eq!(
            default_rules("read-only").decide(&call).0,
            Decision::Deny,
            "read-only must not gain a tool that writes recovery data"
        );
        assert_eq!(
            default_rules("workspace-write").decide(&call).0,
            Decision::Allow
        );
        assert_eq!(
            default_rules("full-access").decide(&call).0,
            Decision::Allow
        );
    }

    #[test]
    fn file_escalation_is_one_question_for_an_outside_path_only() {
        let call = |name: &str, path: &str, escalate: bool| {
            Call::new(
                "c",
                name,
                serde_json::json!({"path": path, "escalate": escalate}),
                "/ws",
            )
        };

        // The same containment refusal becomes a question in workspace-write.
        let (decision, reason) =
            default_rules("workspace-write").decide(&call("fs_write", "../outside/notes.md", true));
        assert_eq!(decision, Decision::Ask);
        assert!(reason.contains("outside the workspace"), "{reason}");
        assert!(reason.contains("write outside"), "{reason}");
        assert_eq!(
            default_rules("workspace-write")
                .decide(&call("fs_read", "C:/Windows/win.ini", true))
                .0,
            Decision::Ask
        );
        // An in-workspace path changes no boundary, so it must not become a
        // prompt even when the model sets the flag.
        assert_eq!(
            default_rules("workspace-write")
                .decide(&call("fs_read", "src/main.rs", true))
                .0,
            Decision::Allow
        );
        // A mode that denies the tool cannot be escalated into allowing it.
        assert_eq!(
            default_rules("read-only")
                .decide(&call("fs_write", "../outside/notes.md", true))
                .0,
            Decision::Deny
        );
        // Without the flag, workspace-write does not open a write outside.
        assert_eq!(
            default_rules("workspace-write")
                .decide(&call("fs_write", "../outside/notes.md", false))
                .0,
            Decision::Deny
        );
        // Search tools use the same exact-path question for their root.
        assert_eq!(
            default_rules("workspace-write")
                .decide(&call("fs_grep", "../outside", true))
                .0,
            Decision::Ask
        );
        // Reading an image outside the workspace is the same containment
        // question as `fs_read`; approving it lets this one call see the file.
        assert_eq!(
            default_rules("workspace-write")
                .decide(&call("read_image", "../outside.png", true))
                .0,
            Decision::Ask,
        );
        // With no flag the policy keeps its ordinary answer; the tool's
        // containment check still refuses the path before opening it.
        assert_eq!(
            default_rules("workspace-write")
                .decide(&call("read_image", "../outside.png", false))
                .0,
            Decision::Allow,
        );

        // An explicit deny from the operator's rules outranks the escalation.
        let extra = Rules::parse(r#"{"rules":[{"tool":"fs_write","action":"deny"}]}"#).unwrap();
        let merged = merge(Some(&default_rules("workspace-write")), Some(&extra));
        let (decision, reason) = merged.decide(&call("fs_write", "../outside/notes.md", true));
        assert_eq!(decision, Decision::Deny);
        assert!(reason.contains("explicit rule denies"), "{reason}");
    }

    #[test]
    fn a_path_outside_the_workspace_says_what_to_do_next() {
        let call = Call::new(
            "c",
            "fs_edit",
            serde_json::json!({"path": "../outside/notes.md"}),
            "/ws",
        );
        let (decision, reason) = default_rules("workspace-write").decide(&call);
        assert_eq!(decision, Decision::Deny);
        assert!(reason.contains("outside the workspace"), "{reason}");
        assert!(
            reason.contains("workspace-relative path") && reason.contains("escalate"),
            "a denial must name the two ways forward: {reason}"
        );
    }

    #[test]
    fn a_git_bash_drive_spelling_is_inside_its_workspace() {
        #[cfg(windows)]
        let (workspace, path) = ("C:/ws", "/C:/ws/src/main.rs");
        #[cfg(not(windows))]
        let (workspace, path) = ("/ws", "/ws/src/main.rs");
        let call = Call::new("c", "fs_edit", serde_json::json!({"path": path}), workspace);
        assert_eq!(
            default_rules("workspace-write").decide(&call).0,
            Decision::Allow,
            "a /C:/... path is the same file as C:/..., not an escape"
        );
    }

    #[test]
    fn first_match_wins_and_reason_names_rule() {
        let rules = Rules::parse(
            r#"{"rules":[{"tool":"shell","action":"ask"},{"tool":"*","action":"deny"}]}"#,
        )
        .unwrap();
        let call = Call::new("c", "shell", Value::Null, "/ws");
        assert_eq!(
            rules.decide(&call),
            (Decision::Ask, "rule 0: tool=shell path=* → ask".into())
        );
    }

    #[test]
    fn recursive_glob_crosses_directories() {
        let rules = Rules::parse(
            r#"{"rules":[{"tool":"fs_write","path":"internal/**","action":"allow"}]}"#,
        )
        .unwrap();
        let call = Call::new(
            "c",
            "fs_write",
            serde_json::json!({"path": "internal/a/b.go"}),
            "/ws",
        );
        assert_eq!(rules.decide(&call).0, Decision::Allow);
    }

    #[test]
    fn outside_path_does_not_match_rule() {
        let rules = Rules::parse(r#"{"rules":[{"tool":"fs_write","path":"**","action":"allow"}]}"#)
            .unwrap();
        let call = Call::new(
            "c",
            "fs_write",
            serde_json::json!({"path": "../outside"}),
            "/ws",
        );
        let (decision, reason) = rules.decide(&call);
        assert_eq!(decision, Decision::Deny);
        assert!(reason.contains("outside the workspace"), "{reason}");
    }

    /// The platform tools are gated by the mode, not by the sandbox: they run
    /// inside the harness, so a confined mode can only put a person in front of
    /// them. This asserts the built-in table, because a tool that no rule
    /// mentions is denied by the fallback and would silently disappear.
    #[test]
    fn media_engines_need_a_person_in_confined_modes() {
        let metadata = Call::new(
            "c",
            "read_media",
            serde_json::json!({"path": "clip.mp4"}),
            "/ws",
        );
        let frames = Call::new(
            "c",
            "read_media",
            serde_json::json!({"path": "clip.mp4", "frames": 2}),
            "/ws",
        );
        let transcript = Call::new(
            "c",
            "read_media",
            serde_json::json!({"path": "talk.wav", "transcript": true}),
            "/ws",
        );
        for mode in ["read-only", "workspace-write"] {
            let rules = default_rules(mode);
            assert_eq!(
                rules.decide(&metadata).0,
                Decision::Allow,
                "{mode}: container metadata is a plain read"
            );
            assert_eq!(
                rules.decide(&frames).0,
                Decision::Ask,
                "{mode}: ffmpeg is an external process"
            );
            assert_eq!(
                rules.decide(&transcript).0,
                Decision::Ask,
                "{mode}: ASR is an external process"
            );
        }
        let full = default_rules("full-access");
        assert_eq!(full.decide(&frames).0, Decision::Allow);
        assert_eq!(full.decide(&transcript).0, Decision::Allow);
    }

    #[test]
    fn platform_tools_are_gated_by_the_mode() {
        let call = |tool: &str| Call::new("c", tool, serde_json::json!({}), "/ws");

        let read_only = default_rules("read-only");
        assert_eq!(read_only.decide(&call("present")).0, Decision::Allow);
        assert_eq!(read_only.decide(&call("web_fetch")).0, Decision::Ask);
        assert_eq!(read_only.decide(&call("web_search")).0, Decision::Ask);
        assert_eq!(
            read_only.decide(&call("browser_check")).0,
            Decision::Ask,
            "a browser starts outside the shell sandbox, so it needs the operator"
        );
        assert_eq!(read_only.decide(&call("worktree")).0, Decision::Deny);
        assert_eq!(read_only.decide(&call("shell")).0, Decision::Deny);
        assert_eq!(
            read_only.decide(&call("computer")).0,
            Decision::Deny,
            "desktop input cannot be confined"
        );
        // Ending a goal touches nothing on disk; gating it would mean a goal
        // that cannot be stopped in the mode that can change nothing.
        assert_eq!(read_only.decide(&call("goal_end")).0, Decision::Allow);
        // Reading an image opens a file and writes nothing; if the mode allows
        // fs_read it has no reason to interrogate read_image.
        assert_eq!(read_only.decide(&call("read_image")).0, Decision::Allow);
        // A question is not a permission and touches nothing on disk; whether
        // anyone can answer decides whether the tool exists at all.
        assert_eq!(
            read_only.decide(&call("ask_user_question")).0,
            Decision::Allow
        );
        // A progress line writes one log row and touches nothing on disk.
        assert_eq!(read_only.decide(&call("progress")).0, Decision::Allow);
        // A final answer only ends the turn and writes no file.
        assert_eq!(read_only.decide(&call("final_answer")).0, Decision::Allow);
        // A structured result is a terminal answer, not a disk or net action.
        assert_eq!(
            read_only.decide(&call("structured_output")).0,
            Decision::Allow
        );

        let workspace = default_rules("workspace-write");
        assert_eq!(workspace.decide(&call("present")).0, Decision::Allow);
        assert_eq!(workspace.decide(&call("web_fetch")).0, Decision::Ask);
        assert_eq!(workspace.decide(&call("web_search")).0, Decision::Ask);
        assert_eq!(workspace.decide(&call("browser_check")).0, Decision::Ask);
        assert_eq!(workspace.decide(&call("worktree")).0, Decision::Ask);
        // The enforcer confines the child, so the prompt is not the boundary.
        // Keeping ask here would make every `dir` a permission request.
        assert_eq!(workspace.decide(&call("shell")).0, Decision::Allow);
        assert_eq!(
            workspace.decide(&call("computer")).0,
            Decision::Deny,
            "the process sandbox does not cover the real desktop"
        );
        assert_eq!(workspace.decide(&call("fs_read")).0, Decision::Allow);
        assert_eq!(workspace.decide(&call("read_image")).0, Decision::Allow);
        assert_eq!(
            workspace.decide(&call("ask_user_question")).0,
            Decision::Allow
        );
        assert_eq!(workspace.decide(&call("progress")).0, Decision::Allow);
        assert_eq!(workspace.decide(&call("final_answer")).0, Decision::Allow);
        assert_eq!(
            workspace.decide(&call("structured_output")).0,
            Decision::Allow
        );

        let full = default_rules("full-access");
        for tool in [
            "present",
            "web_fetch",
            "web_search",
            "browser_check",
            "worktree",
            "shell",
            "computer",
            "progress",
        ] {
            assert_eq!(full.decide(&call(tool)).0, Decision::Allow, "{tool}");
        }
    }
}
