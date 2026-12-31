//! Ordered policy rules, ported from `forge-go/internal/tool/policy.go`.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{glob, ApprovalRequest, Call, Decision, Policy};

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
            let call_path = call_path_arg(call);
            if call_path.state == PathState::Outside {
                return (
                    Decision::Deny,
                    format!(
                        "{reason}; the call path {:?} is outside the workspace: retry with a workspace-relative path, or set \"escalate\":true to request one-call approval",
                        call_path.path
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
            "fs_read" | "read_image" | "read_pdf" | "read_media" | "transcribe" => "read",
            "fs_write" | "fs_edit" => "write",
            "fs_glob" | "fs_grep" => "search",
            _ => return None,
        };
        let call_path = call_path_arg(call);
        if call_path.state != PathState::Outside {
            return None;
        }
        Some((call_path.path, verb))
    }

    fn decide_rules(&self, call: &Call) -> (Decision, String) {
        let call_path = call_path_arg(call);
        let mut skipped = String::new();
        for (index, rule) in self.rules.iter().enumerate() {
            if !tool_matches(&rule.tool, &call.name) {
                continue;
            }
            if !rule.path.is_empty() {
                match call_path.state {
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
                                call_path.path
                            );
                        }
                        continue;
                    }
                    PathState::Ok => {}
                }
                if !call_path.matches(&rule.path) {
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
/// What the gate needs to know about a tool, in one word.
///
/// The three mode tables used to name every tool separately, so adding one
/// meant editing three lists and remembering which modes should ask. A tool
/// appears once now, with the class that decides what every mode does about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Reads the workspace, the network's answer, or a file: changes nothing.
    Read,
    /// Writes the workspace.
    Write,
    /// Starts a process whose writes the sandbox confines.
    Exec,
    /// Writes only its own bookkeeping: a todo list, a checkpoint, a goal's end.
    Bookkeeping,
    /// Bookkeeping a read-only turn has no reason to want, because it could not
    /// act on it. Absent from read-only rather than denied: the fallback says no.
    Todo,
    /// Runs commands the repository declared. In read-only those commands may
    /// still write build output, so the prompt is the honest gate there.
    Verify,
    /// A script has no permission of its own: every inner call comes back
    /// through this table under its own name and path. Allowing this class
    /// decides only that the model may write a script here.
    Script,
    /// A git worktree writes and moves files, so a confined mode asks.
    Worktree,
    /// Runs in the harness, outside the shell sandbox, so a confined mode
    /// cannot contain it: the prompt is the only gate there is.
    Network,
    /// Cannot be confined by the enforcer at all. Denied in every confined
    /// mode, explicitly, so a hand-written pack cannot quietly re-enable it.
    Desktop,
    /// An operator-registered local process outside the sandbox: it reads
    /// files, but it is also a new executable, so it is asked about.
    Lsp,
}

/// One row per tool: name, class, and the path pattern its rule carries.
///
/// A rule's path is empty unless the decision is about a specific path;
/// `fs_write` and `fs_edit` carry `PATH_ANY` because the sandbox, not the
/// pattern, owns where a write may land. `fs_apply_patch` names several paths,
/// so it has no single argument for a per-path rule to match and the tool
/// itself refuses every path outside the workspace.
const DECLARED: &[(&str, Class, &str)] = &[
    ("fs_read", Class::Read, ""),
    ("fs_glob", Class::Read, ""),
    ("fs_grep", Class::Read, ""),
    ("repo_map", Class::Read, ""),
    ("read_image", Class::Read, ""),
    ("read_pdf", Class::Read, ""),
    ("read_media", Class::Read, ""),
    ("video_understand", Class::Read, ""),
    ("transcribe", Class::Read, ""),
    // Reads a table in the workspace and reports its shape. It was wired for
    // months without a row here, which meant every confined mode denied it by
    // fallback: the tool was advertised and never ran. The table is the gate,
    // so a builtin that is not on it is not a tool yet.
    ("data_inspect", Class::Read, ""),
    ("data_query", Class::Read, ""),
    // `chart` renders an SVG or PNG and writes it to a workspace path; like fs_write,
    // the sandbox and the tool's own path guard own where that write lands.
    ("chart", Class::Write, PATH_ANY),
    // `image_gen` runs an operator-supplied local image command and publishes
    // the output into a workspace path; the path guard owns containment and the
    // media-engine gate below turns confined modes into an explicit ask.
    ("image_gen", Class::Write, PATH_ANY),
    // Native OOXML read/write/edit/merge/split over local workspace files.
    // `office_read` changes nothing; the other four resolve their paths with
    // the same containment/escalation guard as `chart` and the file tools.
    ("office_read", Class::Read, ""),
    ("office_write", Class::Write, PATH_ANY),
    ("office_edit", Class::Write, PATH_ANY),
    ("office_merge", Class::Write, PATH_ANY),
    ("office_split", Class::Write, PATH_ANY),
    ("present", Class::Bookkeeping, ""),
    ("environment", Class::Bookkeeping, ""),
    ("session_trace", Class::Bookkeeping, ""),
    ("session_summary", Class::Bookkeeping, ""),
    ("session_find", Class::Bookkeeping, ""),
    ("ask_user_question", Class::Bookkeeping, ""),
    ("goal_end", Class::Bookkeeping, ""),
    ("progress", Class::Bookkeeping, ""),
    ("final_answer", Class::Bookkeeping, ""),
    // The subagent's structured result is a terminal answer, not a file or
    // network action; it belongs to the child log only.
    ("structured_output", Class::Bookkeeping, ""),
    ("todo_write", Class::Todo, ""),
    ("verify", Class::Verify, ""),
    (crate::ptc::SCRIPT_TOOL, Class::Script, ""),
    ("fs_write", Class::Write, PATH_ANY),
    ("fs_edit", Class::Write, PATH_ANY),
    ("fs_apply_patch", Class::Write, ""),
    ("checkpoint", Class::Write, ""),
    // The sandbox, not the prompt, owns this boundary. Asking for every command
    // trains the operator to click allow and hides the one case worth seeing.
    ("shell", Class::Exec, ""),
    // A background command is still a command: same enforcer, same mode gate.
    ("job", Class::Exec, ""),
    ("worktree", Class::Worktree, ""),
    ("web_fetch", Class::Network, ""),
    ("web_search", Class::Network, ""),
    // `research` orchestrates search + fetch and only reads pages, but it
    // reaches the public network, so it asks in the same modes as the two it
    // wraps rather than being smuggled in under their rule.
    ("research", Class::Network, ""),
    // IMAP/SMTP reads or sends external mail; like other network tools every
    // call asks, and the tool itself never accepts credentials in arguments.
    ("email", Class::Network, ""),
    ("browser_check", Class::Network, ""),
    ("browser_session", Class::Network, ""),
    ("pty", Class::Desktop, ""),
    ("computer", Class::Desktop, ""),
    ("lsp", Class::Lsp, ""),
];

/// The table as data, so a test in another crate can ask "is this name
/// classified?" instead of keeping its own copy of the answer.
pub fn declared() -> &'static [(&'static str, Class, &'static str)] {
    DECLARED
}

/// What one mode does about one class, or `None` when the tool gets no rule at
/// all — a confined mode that has no reason to offer it, where the fallback
/// denies. Never returning a rule is not the same as denying one: only a class
/// the enforcer cannot contain is denied by name.
fn rule_for(read_only: bool, class: Class) -> Option<&'static str> {
    match class {
        Class::Read | Class::Bookkeeping | Class::Script => Some(ACTION_ALLOW),
        Class::Todo => (!read_only).then_some(ACTION_ALLOW),
        Class::Verify => Some(if read_only { ACTION_ASK } else { ACTION_ALLOW }),
        Class::Write | Class::Exec => (!read_only).then_some(ACTION_ALLOW),
        Class::Worktree => (!read_only).then_some(ACTION_ASK),
        Class::Network => Some(ACTION_ASK),
        Class::Desktop => Some(ACTION_DENY),
        Class::Lsp => Some(ACTION_ASK),
    }
}

/// What one mode does about one tool class, as the action string a [`Rule`]
/// carries — or `None` when that mode offers the class no rule at all, in which
/// case the mode's fallback decides (deny, in every confined mode).
///
/// This is the table [`default_rules`] fills itself from, exposed so a host that
/// adds a tool can ask it instead of writing its own allow rule. An extension
/// that goes through here cannot end up looser than a builtin doing the same
/// kind of work, and it cannot quietly get a rule in a mode that would not give
/// a builtin one.
pub fn action_for(mode: &str, class: Class) -> Option<&'static str> {
    match mode {
        // Full access has no gate: every call is allowed by the fallback, so a
        // per-tool allow rule says the same thing the mode already means.
        "full-access" => Some(ACTION_ALLOW),
        "read-only" => rule_for(true, class),
        "workspace-write" => rule_for(false, class),
        // Everywhere else an unknown mode is treated as read-only, and this
        // function answers the same way rather than inventing a third rule.
        _ => rule_for(true, class),
    }
}

pub fn default_rules(mode: &str) -> Rules {
    let rules = match mode {
        "read-only" | "workspace-write" => {
            let read_only = mode == "read-only";
            Rules {
                rules: DECLARED
                    .iter()
                    .filter_map(|(name, class, path)| {
                        rule_for(read_only, *class).map(|action| Rule::new(*name, *path, action))
                    })
                    .collect(),
                fallback: Decision::Deny,
                fallback_reason: if read_only {
                    "no rule matched; read-only mode denies everything not explicitly allowed"
                        .into()
                } else {
                    "no rule matched; workspace-write mode denies tools with no matching rule"
                        .into()
                },
                note: String::new(),
                mode: mode.into(),
            }
        }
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
    validated(rules)
}

/// Validate the returned built-in rule set, failing closed with an explicit
/// note if a constant rule is ever malformed instead of aborting the process.
fn validated(mut rules: Rules) -> Rules {
    if let Err(problem) = rules.validate() {
        rules.rules.clear();
        rules.fallback = Decision::Deny;
        rules.fallback_reason =
            "built-in rules failed validation; failing closed and denying every call".into();
        rules.note = format!("built-in rules failed validation: {problem}");
    }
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

/// The path a rule is matched against.
///
/// `path` is the lexically cleaned argument the model wrote; `resolved` is the
/// canonical workspace-relative target after following symlinks. Path rules are
/// matched against `resolved` when it exists, so a workspace symlink such as
/// `public/link -> ../secrets/key` cannot make a call spelled `public/link`
/// satisfy a rule for `public/**` while the file tools actually touch
/// `secrets/key`. A symlink that leaves the workspace turns the call into
/// `Outside` before any rule can match or an escalation can look redundant.
struct CallPath {
    path: String,
    resolved: Option<String>,
    state: PathState,
}

impl CallPath {
    fn new(path: String, state: PathState) -> Self {
        Self {
            path,
            resolved: None,
            state,
        }
    }

    fn matches(&self, pattern: &str) -> bool {
        let candidate = self.resolved.as_deref().unwrap_or(self.path.as_str());
        // Windows and macOS file systems are case-insensitive by default. The
        // resolved path carries the on-disk spelling, so a case-sensitive walk
        // would skip `secrets/**` for a directory actually named `Secrets/` and
        // let a later allow rule run. Compare folded on those hosts.
        let case_insensitive = cfg!(any(windows, target_os = "macos"));
        glob::path_matches_with(pattern, candidate, false, case_insensitive)
    }
}

fn media_engine_action(call: &Call) -> Option<&'static str> {
    let Value::Object(args) = &call.args else {
        return None;
    };
    if call.name == "transcribe" {
        // The whole tool is an engine call: it has no plain-read mode.
        return Some("transcription");
    }
    if call.name == "image_gen" {
        // The whole tool is an engine call: it always launches the configured
        // local image command, so confined modes must ask before running it.
        return Some("image generation/editing");
    }
    if call.name == "video_understand" {
        // Frame extraction and transcription both launch local engines. A
        // metadata-only call (frames:0, transcript:false) remains a plain read.
        let frames = match args.get("frames") {
            Some(Value::Number(n)) => n.as_u64().is_some_and(|n| n > 0),
            Some(_) => true,
            None => true,
        };
        let transcript = !matches!(args.get("transcript"), Some(Value::Bool(false)));
        return match (frames, transcript) {
            (true, true) => Some("video frame extraction and transcription"),
            (true, false) => Some("video frame extraction"),
            (false, true) => Some("video transcription"),
            (false, false) => None,
        };
    }
    if call.name == "read_image" {
        let ocr = matches!(args.get("ocr"), Some(Value::Bool(true)));
        return ocr.then_some("OCR");
    }
    if call.name != "read_media" {
        return None;
    }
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

fn call_path_arg(call: &Call) -> CallPath {
    let Value::Object(args) = &call.args else {
        return CallPath::new(String::new(), PathState::Missing);
    };
    let Some(Value::String(raw)) = args.get("path") else {
        return CallPath::new(String::new(), PathState::Missing);
    };
    let normalized = raw.trim().replace('\\', "/");
    let normalized = normalize_rooted_drive(normalized);
    if normalized.is_empty() {
        return CallPath::new(String::new(), PathState::Missing);
    }
    if !is_slash_abs(&normalized) && escapes_workspace(&normalized) {
        return CallPath::new(normalized, PathState::Outside);
    }
    let clean = clean_slash(&normalized);
    let (path, state) = if !is_slash_abs(&clean) {
        if escapes_workspace(&clean) {
            return CallPath::new(clean, PathState::Outside);
        }
        (clean, PathState::Ok)
    } else if call.workspace.is_empty() {
        return CallPath::new(clean, PathState::Outside);
    } else {
        match relative_inside(&call.workspace, &clean) {
            Some(rel) => {
                if escapes_workspace(&rel) {
                    return CallPath::new(rel, PathState::Outside);
                }
                (rel, PathState::Ok)
            }
            None => return CallPath::new(clean, PathState::Outside),
        }
    };
    if call.workspace.trim().is_empty() {
        return CallPath::new(path, state);
    }
    match crate::path::resolve(&call.workspace, &path) {
        Ok(resolved) => CallPath {
            resolved: crate::path::rel(&call.workspace, &resolved),
            path,
            state: PathState::Ok,
        },
        Err(error) if crate::path::is_outside(&error) => CallPath::new(path, PathState::Outside),
        // An unreadable path (for example a dangling symlink) falls back to the
        // lexical path; the filesystem tools will fail their own resolve, and
        // the policy does not widen an allow rule because resolution failed.
        Err(_) => CallPath::new(path, state),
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
        glob::validate_segment(segment)
            .map_err(|err| format!("invalid glob segment {segment:?}: {err}"))?;
    }
    Ok(clean)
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
        approval_id: String::new(),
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
    fn deny_rules_match_case_variant_paths_on_case_insensitive_hosts() {
        let extra =
            Rules::parse(r#"{"rules":[{"tool":"fs_write","path":"secrets/**","action":"deny"}]}"#)
                .unwrap();
        let merged = merge(Some(&default_rules("workspace-write")), Some(&extra));
        let call = Call::new(
            "c",
            "fs_write",
            serde_json::json!({"path": "Secrets/key.txt"}),
            "/ws",
        );
        let expected = if cfg!(any(windows, target_os = "macos")) {
            Decision::Deny
        } else {
            Decision::Allow
        };
        assert_eq!(
            merged.decide(&call).0,
            expected,
            "case-insensitive hosts must apply the operator's deny rule to Secrets/ as well"
        );
    }

    #[test]
    fn path_rules_match_the_symlink_target_not_only_the_lexical_alias() {
        let workspace = std::env::temp_dir().join(format!(
            "h-agent-policy-symlink-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        let outside = workspace.with_extension("outside");
        let _ = std::fs::remove_dir_all(&workspace);
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(workspace.join("secrets")).expect("secrets dir");
        std::fs::create_dir_all(workspace.join("public")).expect("public dir");
        std::fs::create_dir_all(&outside).expect("outside dir");
        std::fs::write(workspace.join("secrets/key.txt"), "secret").expect("secret");
        std::fs::write(outside.join("escape.txt"), "outside").expect("outside");
        let inside_link = workspace.join("public/link.txt");
        let outside_link = workspace.join("public/escape.txt");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(workspace.join("secrets/key.txt"), &inside_link)
                .expect("inside symlink");
            std::os::unix::fs::symlink(outside.join("escape.txt"), &outside_link)
                .expect("outside symlink");
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_file(workspace.join("secrets/key.txt"), &inside_link)
                .is_err()
            {
                let _ = std::fs::remove_dir_all(&workspace);
                let _ = std::fs::remove_dir_all(&outside);
                return;
            }
            std::os::windows::fs::symlink_file(outside.join("escape.txt"), &outside_link)
                .expect("outside symlink");
        }
        let rules = Rules::parse(
            r#"{"rules":[{"tool":"fs_read","path":"public/**","action":"allow"},{"tool":"*","action":"deny"}]}"#,
        )
        .expect("rules");
        let workspace_text = workspace.to_string_lossy().to_string();
        let target = Call::new(
            "c",
            "fs_read",
            serde_json::json!({"path": "public/link.txt"}),
            &workspace_text,
        );
        let (decision, reason) = rules.decide(&target);
        assert_eq!(
            decision,
            Decision::Deny,
            "a public alias of secrets/key.txt must not pass a public/** allow rule: {reason}"
        );
        let escape = Call::new(
            "c",
            "fs_read",
            serde_json::json!({"path": "public/escape.txt"}),
            &workspace_text,
        );
        let (decision, reason) = rules.decide(&escape);
        assert_eq!(
            decision,
            Decision::Deny,
            "a symlink out of the workspace is Outside, not public/**: {reason}"
        );
        assert!(reason.contains("outside the workspace"), "{reason}");
        let _ = std::fs::remove_dir_all(&workspace);
        let _ = std::fs::remove_dir_all(&outside);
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
        let ocr = Call::new(
            "c",
            "read_image",
            serde_json::json!({"path": "scan.png", "ocr": true}),
            "/ws",
        );
        let transcribe = Call::new(
            "c",
            "transcribe",
            serde_json::json!({"path": "talk.wav"}),
            "/ws",
        );
        let image_gen = Call::new(
            "c",
            "image_gen",
            serde_json::json!({"prompt": "fox", "path": "art/fox.png"}),
            "/ws",
        );
        let video = Call::new(
            "c",
            "video_understand",
            serde_json::json!({"path": "clip.mp4"}),
            "/ws",
        );
        let video_meta_only = Call::new(
            "c",
            "video_understand",
            serde_json::json!({"path": "clip.mp4", "frames": 0, "transcript": false}),
            "/ws",
        );
        let image = Call::new(
            "c",
            "read_image",
            serde_json::json!({"path": "shot.png"}),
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
                rules.decide(&image).0,
                Decision::Allow,
                "{mode}: showing an image is a plain read"
            );
            assert_eq!(
                rules.decide(&video_meta_only).0,
                Decision::Allow,
                "{mode}: video metadata only is a plain read"
            );
            assert_eq!(
                rules.decide(&video).0,
                Decision::Ask,
                "{mode}: video understanding launches ffmpeg or ASR"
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
            assert_eq!(
                rules.decide(&ocr).0,
                Decision::Ask,
                "{mode}: OCR is an external process"
            );
            assert_eq!(
                rules.decide(&transcribe).0,
                Decision::Ask,
                "{mode}: transcription is an external process"
            );
            let expected_image = if mode == "read-only" {
                Decision::Deny
            } else {
                Decision::Ask
            };
            assert_eq!(
                rules.decide(&image_gen).0,
                expected_image,
                "{mode}: image generation runs an external process"
            );
        }
        let full = default_rules("full-access");
        assert_eq!(full.decide(&frames).0, Decision::Allow);
        assert_eq!(full.decide(&transcript).0, Decision::Allow);
        assert_eq!(full.decide(&ocr).0, Decision::Allow);
        assert_eq!(full.decide(&transcribe).0, Decision::Allow);
        assert_eq!(full.decide(&image_gen).0, Decision::Allow);
        assert_eq!(full.decide(&video).0, Decision::Allow);
    }

    #[test]
    fn platform_tools_are_gated_by_the_mode() {
        let call = |tool: &str| Call::new("c", tool, serde_json::json!({}), "/ws");

        let read_only = default_rules("read-only");
        assert_eq!(read_only.decide(&call("present")).0, Decision::Allow);
        assert_eq!(read_only.decide(&call("web_fetch")).0, Decision::Ask);
        assert_eq!(read_only.decide(&call("web_search")).0, Decision::Ask);
        assert_eq!(
            read_only.decide(&call("research")).0,
            Decision::Ask,
            "research reaches the public network like the two tools it wraps"
        );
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
        assert_eq!(workspace.decide(&call("research")).0, Decision::Ask);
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
