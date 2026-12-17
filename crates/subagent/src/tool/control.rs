//! Control tools over children: `list_agents`, `wait_agent`, `send_message`,
//! and `interrupt_agent`.
//!
//! The first two are read-only; the second two are the live collaboration
//! actions. A child is a session log, and the log already says everything a
//! parent needs: `session/start` carries `parent` and `depth`, `turn/end` means
//! it settled, `session/end` means it is done. `list_agents` scans logs whose
//! head names this parent, `wait_agent` polls one log's tail, `send_message`
//! appends an `agent/inbox` row (and wakes an idle continuable child through the
//! runner), and `interrupt_agent` trips the live cancel token or drops the
//! cross-process marker. No registry keeps a second copy of the tree, and a row
//! that disagrees with the log cannot exist because there is no other place to
//! read it from.
//!
//! `wait_agent` spends its budget where the executor put it: `Call::deadline`
//! when the caller has one, the call's own `timeoutMs` otherwise. A wait that
//! ran out is `wait_timeout`, with what it last saw — never an empty success.

use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use h_agent_core::{Event, EventType};
use h_agent_llm::ToolSpec;
use h_agent_tool::{Call, Result as ToolResult, Tool, ERR_BAD_ARGS};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::authority::{self, Caller, Verdict};
use crate::child::{child_log_path, is_child_id};
use crate::runner::{Delivery, Runner};

/// Wire name of the listing tool.
pub const LIST_NAME: &str = "list_agents";
/// Wire name of the waiting tool.
pub const WAIT_NAME: &str = "wait_agent";
/// Wire name of the live message tool.
pub const SEND_NAME: &str = "send_message";
/// Wire name of the live interrupt tool.
pub const INTERRUPT_NAME: &str = "interrupt_agent";
/// The wait ran out of budget before the child said anything terminal.
pub const CODE_WAIT_TIMEOUT: &str = "wait_timeout";
/// No log for that id under this data directory.
pub const CODE_NO_CHILD: &str = "no_such_child";
/// The caller is not a live ancestor of the target child.
pub const CODE_NOT_AUTHORIZED: &str = "not_authorized";
/// The child log could not be written because another process owns it and
/// sidecar delivery failed. Kept for API compatibility; live delivery to a
/// running remote-process child normally succeeds through the sidecar.
pub const CODE_BUSY: &str = "child_busy";

/// How much of a log's head the parent check reads. A `session/start` line with
/// the full head is a few hundred bytes; 4 KiB is two orders of magnitude of
/// slack for a long system prompt inside it.
const HEAD_WINDOW: u64 = 4 << 10;
/// Between two reads of the same log.
const POLL: Duration = Duration::from_millis(100);
/// The default wait, when the caller states neither `timeoutMs` nor a deadline.
const DEFAULT_WAIT: Duration = Duration::from_secs(120);
/// The longest a call may ask for, so a typo cannot pin a thread for an hour.
const MAX_WAIT: Duration = Duration::from_secs(900);
/// Most rows one listing renders. The cap is stated in the result when it bites.
const MAX_ROWS: usize = 20;

/// Where the children live and which session is asking.
#[derive(Clone)]
pub struct Control {
    pub data_dir: PathBuf,
    pub parent: String,
}

impl Control {
    pub fn new(data_dir: impl Into<PathBuf>, parent: impl Into<String>) -> Self {
        Control {
            data_dir: data_dir.into(),
            parent: parent.into(),
        }
    }

    fn sessions(&self) -> PathBuf {
        self.data_dir.join("sessions")
    }
}

/// All four tools, ready to register.
///
/// `wait_agent` needs only a child id and the data directory, so it is always
/// useful. The three tree tools need to know whose children they read or steer;
/// with no parent session they refuse instead of listing or waking a stranger.
pub fn control_tools(runner: &Arc<crate::runner::Runner>) -> Vec<Arc<dyn Tool>> {
    let control = Control::new(
        runner.options().data_dir.clone(),
        runner.options().parent_session_id.clone(),
    );
    vec![
        Arc::new(ListAgents {
            control: control.clone(),
        }),
        Arc::new(WaitAgent { control }),
        Arc::new(SendMessage {
            control: Control::new(
                runner.options().data_dir.clone(),
                runner.options().parent_session_id.clone(),
            ),
            runner: Arc::clone(runner),
        }),
        Arc::new(InterruptAgent {
            control: Control::new(
                runner.options().data_dir.clone(),
                runner.options().parent_session_id.clone(),
            ),
            runner: Arc::clone(runner),
        }),
    ]
}

impl Control {
    /// Resolve a caller-supplied agent name or session id to a child of this
    /// parent, then enforce the same ancestor authority the interrupt CLI uses.
    fn resolve_live(&self, tool: &str, raw: &str) -> std::result::Result<String, ToolResult> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(ToolResult::error(
                ERR_BAD_ARGS,
                format!("{tool}: `agent` must not be empty"),
            ));
        }
        if self.parent.trim().is_empty() {
            return Err(ToolResult::error(
                CODE_NO_CHILD,
                format!("{tool}: this run has no session id, so it has no children to control"),
            ));
        }
        if !is_child_id(raw) && !crate::names::is_agent_path(raw) {
            return Err(ToolResult::error(
                ERR_BAD_ARGS,
                format!("{tool}: `{raw}` is neither a child session id nor an agent name/path"),
            ));
        }
        let id = if is_child_id(raw) && child_log_path(&self.data_dir, raw).is_file() {
            // A session id is opaque; it is not an agent name and must not be
            // passed through the name grammar (generated ids start with a digit).
            raw.to_string()
        } else {
            match crate::list::resolve_name(&self.data_dir, &self.parent, raw) {
                Ok(id) => id,
                Err(error) if error.kind() == h_agent_core::ErrorKind::Invalid => {
                    return Err(ToolResult::error(
                        ERR_BAD_ARGS,
                        format!("{tool}: invalid target {raw:?}: {}", error.message()),
                    ))
                }
                Err(error) => {
                    return Err(ToolResult::error(
                        CODE_NO_CHILD,
                        format!("{tool}: cannot resolve {raw:?}: {}", error.message()),
                    ))
                }
            }
        };
        match authority::check(&self.data_dir, &Caller::Session(self.parent.clone()), &id) {
            Verdict::Allow => Ok(id),
            Verdict::Deny(reason) => Err(ToolResult::error(
                CODE_NOT_AUTHORIZED,
                format!("{tool}: {reason}"),
            )),
        }
    }
}

// ---------------------------------------------------------------- list_agents

fn list_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "limit": {
                "type": "integer",
                "description": "Most rows to render, newest first. Defaults to 20."
            }
        },
        "additionalProperties": false
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    #[serde(default)]
    limit: usize,
}

struct ListAgents {
    control: Control,
}

impl Tool for ListAgents {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: LIST_NAME.to_string(),
            description: "List the child agents this session started, newest first, with the status their own logs report. Read-only: it folds logs under the data directory, so it works after a restart and never invents a row."
                .to_string(),
            schema: list_schema(),
        }
    }

    fn parallel_safe(&self) -> bool {
        true
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: ListArgs = match serde_json::from_value(if call.args.is_null() {
            json!({})
        } else {
            call.args.clone()
        }) {
            Ok(args) => args,
            Err(error) => {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    format!("{LIST_NAME}: invalid arguments: {error}"),
                )
            }
        };
        let limit = if args.limit == 0 {
            MAX_ROWS
        } else {
            args.limit.min(MAX_ROWS)
        };
        if self.control.parent.trim().is_empty() {
            return ToolResult::error(
                CODE_NO_CHILD,
                format!("{LIST_NAME}: this run has no session id, so it has no children to list"),
            );
        }
        let rows = self.collect();
        if rows.is_empty() {
            return ToolResult::ok(format!(
                "no child agents: no catalog row in session {} points at one, and no log under {} names it as parent",
                self.control.parent,
                self.control.sessions().display()
            ));
        }
        let total = rows.len();
        let rows: Vec<Row> = rows.into_iter().take(limit).collect();
        let mut lines = Vec::new();
        let mut json_rows = Vec::new();
        for row in &rows {
            let name = row.name.as_deref().unwrap_or("-");
            lines.push(format!(
                "{} | {} | {} | {} | turns {} | {}",
                row.id,
                name,
                row.view.status,
                row.view.terminal.as_deref().unwrap_or("-"),
                row.view.turns,
                row.view.last_line
            ));
            json_rows.push(json!({
                "sessionId": row.id,
                "name": row.name,
                "label": row.label,
                "mode": row.mode,
                "status": row.view.status,
                "terminal": row.view.terminal,
                "resumable": row.mode == "continuable" && row.view.status == "idle",
                "turns": row.view.turns,
                "steps": row.view.steps,
                "last": row.view.last_line,
            }));
        }
        let mut text = format!("{total} child agent(s), newest first:\n");
        text.push_str(&lines.join("\n"));
        if total > rows.len() {
            text.push_str(&format!(
                "\n… {total} total; this listing shows {} (raise `limit` to see more)",
                rows.len()
            ));
        }
        ToolResult::ok(text).with_meta("agents", Value::Array(json_rows))
    }
}

/// One rendered child: what the catalog calls it, and what its log says now.
struct Row {
    id: String,
    name: Option<String>,
    label: Option<String>,
    mode: &'static str,
    started_ms: i64,
    view: View,
}

impl ListAgents {
    /// The children of this session, newest first.
    ///
    /// Two sources, in this order, because they answer different questions and
    /// neither can answer the other's:
    ///
    /// 1. `children_in_log` folds the parent log's direct `subagent/catalog`
    ///    rows. That is the register: it carries sibling names and modes and
    ///    survives a restart without walking (and rescanning) every descendant
    ///    log. The full tree is available through `subagent tree`, not here.
    /// 2. A directory scan for logs whose `session/start` names this session as
    ///    parent. A child that is still running has not written a catalog row
    ///    yet — the row is written when the delegation returns — so without this
    ///    a background child would be invisible exactly while it is interesting.
    ///
    /// The union is by id; the catalog's name and mode win for a child in both.
    fn collect(&self) -> Vec<Row> {
        let mut rows: std::collections::BTreeMap<String, Row> = std::collections::BTreeMap::new();
        let parent_log = child_log_path(&self.control.data_dir, &self.control.parent);
        if let Ok(entries) = crate::list::children_in_log(&parent_log) {
            for entry in entries {
                let id = entry.child_id;
                let path = child_log_path(&self.control.data_dir, &id);
                let head = read_head(&path);
                let view = view_all(&path);
                rows.insert(
                    id.clone(),
                    Row {
                        mode: match entry.mode {
                            crate::descriptor::Mode::Continuable => "continuable",
                            crate::descriptor::Mode::OneShot => "one-shot",
                        },
                        name: entry.name,
                        label: entry.label,
                        started_ms: head.map(|event| event.ts).unwrap_or(0),
                        view,
                        id,
                    },
                );
            }
        }
        if let Ok(entries) = self.control.sessions().read_dir() {
            for path in entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
            {
                let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                    continue;
                };
                if rows.contains_key(id) {
                    continue;
                }
                let Some(head) = read_head(&path) else {
                    continue;
                };
                if head.typ.as_str() != EventType::SESSION_START.as_str() {
                    continue;
                }
                let parent = head
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("parent"))
                    .and_then(Value::as_str);
                // Only children of this session. Every session log in a data
                // directory is somebody's, and listing a stranger's child as
                // ours would be a lie with a straight face.
                if parent != Some(self.control.parent.as_str()) {
                    continue;
                }
                let view = view_all(&path);
                rows.insert(
                    id.to_string(),
                    Row {
                        id: id.to_string(),
                        name: None,
                        label: None,
                        mode: view.mode.unwrap_or("live"),
                        started_ms: head.ts,
                        view,
                    },
                );
            }
        }
        let mut rows: Vec<Row> = rows.into_values().collect();
        rows.sort_by(|a, b| {
            b.started_ms
                .cmp(&a.started_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        rows
    }
}

// ---------------------------------------------------------------- wait_agent

fn wait_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": {
                "type": "string",
                "description": "The child's session id, as `list_agents` or a background `subagent` call reported it."
            },
            "timeoutMs": {
                "type": "integer",
                "description": "How long to wait, in milliseconds. Defaults to 120000, capped at 900000. A call deadline set by the host always wins."
            }
        },
        "required": ["id"],
        "additionalProperties": false
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WaitArgs {
    id: String,
    #[serde(default, rename = "timeoutMs")]
    timeout_ms: u64,
}

struct WaitAgent {
    control: Control,
}

impl Tool for WaitAgent {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: WAIT_NAME.to_string(),
            description: "Wait for one child agent to settle, then report what its log says: the last assistant text and the terminal record. Returns at once if the child already settled. Gives up with `wait_timeout` when the budget runs out — it never reports a wait it did not see end."
                .to_string(),
            schema: wait_schema(),
        }
    }

    fn parallel_safe(&self) -> bool {
        true
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: WaitArgs = match serde_json::from_value(if call.args.is_null() {
            json!({})
        } else {
            call.args.clone()
        }) {
            Ok(args) => args,
            Err(error) => {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    format!("{WAIT_NAME}: invalid arguments: {error}"),
                )
            }
        };
        let id = args.id.trim();
        if !is_child_id(id) {
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!(
                    "{WAIT_NAME}: `{}` is not a child session id (letters, digits, `-`, at most 64)",
                    args.id
                ),
            );
        }
        let path = child_log_path(&self.control.data_dir, id);
        if !path.is_file() {
            return ToolResult::error(
                CODE_NO_CHILD,
                format!("{WAIT_NAME}: no child log at {}", path.display()),
            );
        }

        let asked = if args.timeout_ms == 0 {
            DEFAULT_WAIT
        } else {
            Duration::from_millis(args.timeout_ms).min(MAX_WAIT)
        };
        let start = Instant::now();
        // The executor's deadline is the outer bound: a tool that promised a
        // budget and then waited past it would be the thing the budget exists to
        // prevent.
        let until = match call.deadline {
            Some(deadline) => deadline.min(start + asked),
            None => start + asked,
        };
        let mut reader = ViewReader::new();
        let mut last = reader.refresh(&path);
        loop {
            if last.terminal.is_some() {
                break;
            }
            let now = Instant::now();
            if now >= until {
                return ToolResult::error(
                    CODE_WAIT_TIMEOUT,
                    format!(
                        "{WAIT_NAME}: {} did not settle within {} ms; it is {} (turns {}, steps {}), its log is {}",
                        id,
                        start.elapsed().as_millis(),
                        last.status,
                        last.turns,
                        last.steps,
                        path.display()
                    ),
                )
                .with_meta("sessionId", json!(id))
                .with_meta("status", json!(last.status));
            }
            std::thread::sleep(POLL.min(until - now));
            last = reader.refresh(&path);
        }
        let terminal = last.terminal.clone().unwrap_or_default();
        let mut text = match last.last_text.as_deref() {
            Some(text) if !text.trim().is_empty() => text.to_string(),
            _ => format!("{id} settled ({}) without assistant text", last.status),
        };
        if !terminal.is_empty() && !terminal.ends_with(": completed") {
            let next = if last.mode == Some("continuable") {
                format!("task incomplete; continue this same session with subagent resume={id}")
            } else {
                "one-shot session ended; start a new child if work remains".to_string()
            };
            text.push_str(&format!("\n[settlement: {terminal}; {next}]"));
        }
        ToolResult::ok(text)
            .with_meta("sessionId", json!(id))
            .with_meta("mode", json!(last.mode.unwrap_or("")))
            .with_meta("resumable", json!(last.mode == Some("continuable")))
            .with_meta("status", json!(last.status))
            .with_meta("terminal", json!(terminal))
            .with_meta("turns", json!(last.turns))
            .with_meta("steps", json!(last.steps))
    }
}

// ----------------------------------------------------------------- send_message

fn send_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "agent": {
                "type": "string",
                "description": "The child's name/path as `list_agents` or the tree shows it (for example `agent-1` or `lead/agent-1`), or its session id."
            },
            "message": {
                "type": "string",
                "description": "The message to hand to the child."
            },
            "mode": {
                "type": "string",
                "enum": ["steer", "queue"],
                "description": "`steer` (default) asks the child to see the message before its next model call; `queue` delivers it as a fresh turn after the current one. An idle continuable child is woken either way."
            }
        },
        "required": ["agent", "message"],
        "additionalProperties": false
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SendArgs {
    agent: String,
    message: String,
    #[serde(default)]
    mode: String,
}

struct SendMessage {
    control: Control,
    runner: Arc<Runner>,
}

impl Tool for SendMessage {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SEND_NAME.to_string(),
            description: "Send a message to a child agent this session started. A running child gets it through its durable inbox at the next step (`steer`) or after its current turn (`queue`); an idle continuable child is woken and its settlement comes back to you as a later message. Returns acceptance, not the child's answer."
                .to_string(),
            schema: send_schema(),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: SendArgs = match serde_json::from_value(if call.args.is_null() {
            json!({})
        } else {
            call.args.clone()
        }) {
            Ok(args) => args,
            Err(error) => {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    format!("{SEND_NAME}: invalid arguments: {error}"),
                )
            }
        };
        if args.message.trim().is_empty() {
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!("{SEND_NAME}: message must not be empty"),
            );
        }
        let delivery = match args.mode.trim() {
            "" | "steer" => Delivery::Steer,
            "queue" => Delivery::Queue,
            other => {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    format!("{SEND_NAME}: mode must be `steer` or `queue`, got {other:?}"),
                )
            }
        };
        let id = match self.control.resolve_live(SEND_NAME, &args.agent) {
            Ok(id) => id,
            Err(failed) => return failed,
        };
        match self.runner.send_message(&id, &args.message, delivery) {
            Ok(receipt) => {
                let mode = match receipt.delivery {
                    Delivery::Steer => "steer",
                    Delivery::Queue => "queue",
                };
                let state = if receipt.started { "woke" } else { "queued" };
                let text = if receipt.started {
                    format!(
                        "message {} accepted for child {}; the child was idle, so a turn was started and its settlement will arrive as a later message",
                        receipt.message_id, receipt.child_id
                    )
                } else {
                    format!(
                        "message {} accepted for child {} ({mode}); it will be delivered to the running child",
                        receipt.message_id, receipt.child_id
                    )
                };
                ToolResult::ok(text)
                    .with_meta("sessionId", json!(receipt.child_id))
                    .with_meta("messageId", json!(receipt.message_id))
                    .with_meta("mode", json!(mode))
                    .with_meta("state", json!(state))
            }
            Err(error) if error.kind() == h_agent_core::ErrorKind::Conflict => {
                ToolResult::error(CODE_BUSY, format!("{SEND_NAME}: {}", error.message()))
            }
            Err(error) if error.kind() == h_agent_core::ErrorKind::NotFound => {
                ToolResult::error(CODE_NO_CHILD, format!("{SEND_NAME}: {}", error.message()))
            }
            Err(error) if error.kind() == h_agent_core::ErrorKind::Refused => ToolResult::error(
                crate::error_code::Code::InputClosed.as_str(),
                format!("{SEND_NAME}: {}", error.message()),
            ),
            Err(error) => {
                ToolResult::error(ERR_BAD_ARGS, format!("{SEND_NAME}: {}", error.message()))
            }
        }
    }
}

// -------------------------------------------------------------- interrupt_agent

fn interrupt_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "agent": {
                "type": "string",
                "description": "The child's name/path as `list_agents` or the tree shows it, or its session id."
            }
        },
        "required": ["agent"],
        "additionalProperties": false
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InterruptArgs {
    agent: String,
}

struct InterruptAgent {
    control: Control,
    runner: Arc<Runner>,
}

impl Tool for InterruptAgent {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: INTERRUPT_NAME.to_string(),
            description: "Stop a running child agent this session started (a descendant). In this process the child's live cancel token is tripped; a child running in another process gets a cancel marker. An idle or finished child is reported as not interrupted rather than pretending a stop happened."
                .to_string(),
            schema: interrupt_schema(),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: InterruptArgs = match serde_json::from_value(if call.args.is_null() {
            json!({})
        } else {
            call.args.clone()
        }) {
            Ok(args) => args,
            Err(error) => {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    format!("{INTERRUPT_NAME}: invalid arguments: {error}"),
                )
            }
        };
        let id = match self.control.resolve_live(INTERRUPT_NAME, &args.agent) {
            Ok(id) => id,
            Err(failed) => return failed,
        };
        let path = child_log_path(&self.control.data_dir, &id);
        let status = view_all(&path).status;
        if status == "finished" || status == "idle" {
            return ToolResult::ok(format!(
                "child {id} is already {status}; nothing was interrupted"
            ))
            .with_meta("sessionId", json!(id))
            .with_meta("interrupted", json!(false))
            .with_meta("status", json!(status));
        }
        if status != "running" {
            return ToolResult::error(
                CODE_NO_CHILD,
                format!("{INTERRUPT_NAME}: child {id} has no running turn to interrupt ({status})"),
            );
        }
        let (method, text) = if self.runner.interrupt(&id) {
            (
                "in_process",
                format!("interrupt delivered to running child {id}"),
            )
        } else {
            match crate::cancel_file::request(&self.control.data_dir, &id) {
                Ok(marker) => (
                    "marker",
                    format!(
                        "interrupt requested for child {id} via {} (the child is owned by another process)",
                        marker.display()
                    ),
                ),
                Err(error) => {
                    return ToolResult::error(
                        ERR_BAD_ARGS,
                        format!("{INTERRUPT_NAME}: {}", error.message()),
                    )
                }
            }
        };
        ToolResult::ok(text)
            .with_meta("sessionId", json!(id))
            .with_meta("interrupted", json!(true))
            .with_meta("method", json!(method))
    }
}

// ------------------------------------------------------------------- reading

/// What a child log says. A view, not a state machine: the tools render it and
/// never write it back.
#[derive(Default)]
pub(crate) struct View {
    /// `running`, `idle`, `finished`, or `empty`.
    pub(crate) status: &'static str,
    turns: usize,
    steps: usize,
    last_text: Option<String>,
    /// `session/end` or `turn/end`, whichever ended it, as `typ: reason`.
    terminal: Option<String>,
    /// `continuable` or `one-shot`, folded from the child's own descriptor.
    mode: Option<&'static str>,
    last_line: String,
}

/// Fold one child's log into the compact view the control tools render.
///
/// The fold is streaming: every event is visited once and only the last
/// assistant text is retained, so a 100 MiB tool result inside a child log does
/// not become a 100 MiB `Vec<Event>` in the parent. It covers the whole log (not
/// a tail window), so totals stay correct and a final message larger than one
/// read buffer is not lost.
#[derive(Default)]
struct ViewFold {
    status: Option<&'static str>,
    turns: usize,
    steps: usize,
    last_text: Option<String>,
    last_typ: String,
    boundary: Option<(&'static str, String)>,
    mode: Option<&'static str>,
    saw_event: bool,
}

impl ViewFold {
    fn push(&mut self, event: &Event) {
        self.saw_event = true;
        let typ = event.typ.as_str();
        match typ {
            "turn/start" => {
                self.turns += 1;
                self.status = Some("running");
                self.boundary = None;
            }
            "step/start" => self.steps += 1,
            "subagent/descriptor" => {
                if let Some(mode) = event
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("mode"))
                    .and_then(Value::as_str)
                {
                    self.mode = Some(match mode {
                        "continuable" => "continuable",
                        "one-shot" => "one-shot",
                        _ => "unknown",
                    });
                }
            }
            "assistant/message" => {
                if let Some(text) = event
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("text"))
                    .and_then(Value::as_str)
                {
                    if !text.trim().is_empty() {
                        self.last_text = Some(text.to_string());
                    }
                }
            }
            "turn/end" | "session/end" => {
                self.status = Some(if typ == "session/end" {
                    "finished"
                } else {
                    "idle"
                });
                self.boundary = Some((
                    if typ == "session/end" {
                        "session/end"
                    } else {
                        "turn/end"
                    },
                    reason_of(event),
                ));
            }
            _ => {}
        }
        self.last_typ = typ.to_string();
    }

    fn finish(&self) -> View {
        let mut view = View {
            status: "empty",
            turns: self.turns,
            steps: self.steps,
            last_text: self.last_text.clone(),
            terminal: None,
            mode: self.mode,
            last_line: "(no events yet)".to_string(),
        };
        if !self.saw_event {
            return view;
        }
        view.status = self.status.unwrap_or("running");
        match view.status {
            "finished" | "idle" => {
                let (typ, reason) = match &self.boundary {
                    Some((typ, reason)) => (*typ, reason.as_str()),
                    None => (self.last_typ.as_str(), "(unstated)"),
                };
                view.terminal = Some(format!("{typ}: {reason}"));
                view.last_line = match &view.last_text {
                    Some(text) => format!("last: {}", clip(text, 80)),
                    None => format!("last event: {typ}"),
                };
            }
            _ => {
                view.last_line = match &view.last_text {
                    Some(text) => format!("last: {}", clip(text, 80)),
                    None => format!("last event: {}", self.last_typ),
                };
            }
        }
        view
    }
}

/// Incremental reader over one child log. The wait loop polls every 100 ms;
/// each poll consumes only bytes appended since the previous one instead of
/// re-reading a tail window (and losing totals/large final messages).
struct ViewReader {
    fold: ViewFold,
    offset: u64,
}

impl ViewReader {
    fn new() -> Self {
        Self {
            fold: ViewFold::default(),
            offset: 0,
        }
    }

    fn refresh(&mut self, path: &Path) -> View {
        let mut file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(_) => return self.fold.finish(),
        };
        let len = match file.metadata() {
            Ok(meta) => meta.len(),
            Err(_) => return self.fold.finish(),
        };
        if len < self.offset {
            // The file was truncated/replaced underneath us. Start over rather
            // than seek past its end and report the old fold forever.
            self.fold = ViewFold::default();
            self.offset = 0;
        }
        if len == self.offset {
            return self.fold.finish();
        }
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return self.fold.finish();
        }
        let mut reader = std::io::BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            // A record without its newline is not committed yet: leave the
            // cursor before it so the next refresh sees the whole line.
            if line.last() != Some(&b'\n') {
                break;
            }
            self.offset += read as u64;
            line.pop();
            if let Ok(text) = std::str::from_utf8(&line) {
                if let Ok(event) = serde_json::from_str::<Event>(text.trim()) {
                    self.fold.push(&event);
                }
            }
        }
        self.fold.finish()
    }
}

/// Read a whole child log once with bounded memory. Used by `list_agents`,
/// where correctness of totals matters more than the last few kilobytes.
fn view_all(path: &Path) -> View {
    let mut reader = ViewReader::new();
    reader.refresh(path)
}

fn reason_of(event: &Event) -> String {
    event
        .payload
        .as_ref()
        .and_then(|payload| payload.get("reason").or_else(|| payload.get("stop")))
        .and_then(Value::as_str)
        .unwrap_or("(unstated)")
        .to_string()
}

fn clip(text: &str, chars: usize) -> String {
    let mut kept: String = text.chars().take(chars).collect();
    if text.chars().count() > chars {
        kept.push('…');
    }
    kept.replace('\n', " ")
}

/// The first event of a log, read from the head window only. Used to answer
/// "whose child is this" without reading the whole file.
fn read_head(path: &Path) -> Option<Event> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; HEAD_WINDOW as usize];
    let read = file.read(&mut buf).ok()?;
    buf.truncate(read);
    let text = String::from_utf8_lossy(&buf);
    let line = text.split('\n').find(|line| !line.trim().is_empty())?;
    serde_json::from_str::<Event>(line.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_session::Store;

    /// A data directory with `sessions/`, and a writer for child logs that uses
    /// the real store so the test reads what production writes.
    struct Scratch {
        dir: PathBuf,
    }

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("agent-control-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("sessions")).expect("sessions dir");
            Scratch { dir }
        }

        fn control(&self, parent: &str) -> Control {
            Control::new(&self.dir, parent)
        }

        fn catalog(&self, parent: &str, child_id: &str, name: &str) {
            let path = child_log_path(&self.dir, parent);
            let store = Store::open(&path, h_agent_session::store::configured()).expect("parent");
            let entry =
                crate::catalog::CatalogEntry::new(child_id, crate::descriptor::Mode::Continuable)
                    .with_name(name);
            store.append(&entry.event(parent)).expect("catalog row");
        }

        fn long_child(&self, id: &str, parent: &str, steps: usize, text_size: usize) {
            let path = child_log_path(&self.dir, id);
            let store =
                Store::open(&path, h_agent_session::store::configured()).expect("open child");
            store
                .append(&Event::new(
                    id,
                    EventType::SESSION_START,
                    Some(json!({
                        "workspace": ".",
                        "model": "fake",
                        "startedBy": "subagent",
                        "depth": 1,
                        "delegationDepth": 1,
                        "parent": parent,
                    })),
                ))
                .expect("head");
            store
                .append(&Event::new(
                    id,
                    EventType::TURN_START,
                    Some(json!({"index": 0})),
                ))
                .expect("turn start");
            for index in 0..steps {
                store
                    .append(&Event::new(
                        id,
                        EventType::STEP_START,
                        Some(json!({"index": index})),
                    ))
                    .expect("step");
            }
            let big = "x".repeat(text_size);
            store
                .append(&Event::new(
                    id,
                    EventType::ASSISTANT_MESSAGE,
                    Some(json!({"text": big})),
                ))
                .expect("assistant");
            store
                .append(&Event::new(
                    id,
                    EventType::TURN_END,
                    Some(json!({"reason": "completed"})),
                ))
                .expect("turn end");
            store
                .append(&Event::new(
                    id,
                    EventType::SESSION_END,
                    Some(json!({"reason": "done", "turns": 1})),
                ))
                .expect("session end");
        }

        fn child(&self, id: &str, parent: &str, finish: bool, text: &str) {
            let path = child_log_path(&self.dir, id);
            let store =
                Store::open(&path, h_agent_session::store::configured()).expect("open child");
            store
                .append(&Event::new(
                    id,
                    EventType::SESSION_START,
                    Some(json!({
                        "workspace": ".",
                        "model": "fake",
                        "startedBy": "subagent",
                        "depth": 1,
                        "delegationDepth": 1,
                        "parent": parent,
                    })),
                ))
                .expect("head");
            store
                .append(&Event::new(
                    id,
                    EventType::TURN_START,
                    Some(json!({"index": 0})),
                ))
                .expect("turn start");
            store
                .append(&Event::new(
                    id,
                    EventType::ASSISTANT_MESSAGE,
                    Some(json!({"text": text})),
                ))
                .expect("assistant");
            if finish {
                store
                    .append(&Event::new(
                        id,
                        EventType::TURN_END,
                        Some(json!({"reason": "completed"})),
                    ))
                    .expect("turn end");
                store
                    .append(&Event::new(
                        id,
                        EventType::SESSION_END,
                        Some(json!({"reason": "done", "turns": 1})),
                    ))
                    .expect("session end");
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn list(control: Control) -> ToolResult {
        ListAgents { control }.call(Call::new("c1", LIST_NAME, json!({}), "."))
    }

    fn wait(control: Control, id: &str, timeout_ms: u64, deadline_ms: Option<u64>) -> ToolResult {
        let mut call = Call::new(
            "c2",
            WAIT_NAME,
            json!({"id": id, "timeoutMs": timeout_ms}),
            ".",
        );
        if let Some(ms) = deadline_ms {
            call.deadline = Some(Instant::now() + Duration::from_millis(ms));
        }
        WaitAgent { control }.call(call)
    }

    #[test]
    fn the_listing_names_this_sessions_children_and_nobody_elses() {
        let scratch = Scratch::new("list");
        scratch.child("20260101-aaaaaaaa", "s_me", true, "the answer is 42");
        scratch.child("20260101-bbbbbbbb", "s_other", true, "not mine");
        let out = list(scratch.control("s_me"));
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.contains("20260101-aaaaaaaa"), "{}", out.output);
        assert!(out.output.contains("finished"), "{}", out.output);
        assert!(
            !out.output.contains("20260101-bbbbbbbb"),
            "a stranger's child is not ours: {}",
            out.output
        );
        assert!(out.output.contains("1 child agent(s)"), "{}", out.output);
    }

    #[test]
    fn the_listing_is_direct_children_only_not_the_whole_subtree() {
        let scratch = Scratch::new("list-direct");
        scratch.catalog("s_me", "20260101-aaaaaaaa", "agent-1");
        scratch.child("20260101-aaaaaaaa", "s_me", true, "direct child");
        scratch.catalog("20260101-aaaaaaaa", "20260101-bbbbbbbb", "agent-1");
        scratch.child("20260101-bbbbbbbb", "20260101-aaaaaaaa", true, "grandchild");
        let out = list(scratch.control("s_me"));
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.contains("20260101-aaaaaaaa"), "{}", out.output);
        assert!(
            !out.output.contains("20260101-bbbbbbbb"),
            "list_agents describes this session's children, not its grandchildren: {}",
            out.output
        );
        assert!(out.output.contains("1 child agent(s)"), "{}", out.output);
    }

    #[test]
    fn the_view_counts_every_step_and_keeps_a_final_message_larger_than_a_tail_window() {
        let scratch = Scratch::new("long-view");
        scratch.long_child("20260101-ffffffff", "s_me", 7, 40 * 1024);
        let path = child_log_path(&scratch.dir, "20260101-ffffffff");
        let view = view_all(&path);
        assert_eq!(view.status, "finished");
        assert_eq!(view.turns, 1);
        assert_eq!(view.steps, 7, "steps outside a tail window still count");
        assert_eq!(view.last_text.as_deref().map(str::len), Some(40 * 1024));
        assert!(
            view.last_line.starts_with("last: xxx"),
            "{}",
            view.last_line
        );
    }

    #[test]
    fn the_incremental_wait_reader_picks_up_appended_records_without_rereading() {
        let scratch = Scratch::new("incremental");
        let id = "20260101-12345678";
        let path = child_log_path(&scratch.dir, id);
        let store = Store::open(&path, h_agent_session::store::configured()).expect("open child");
        store
            .append(&Event::new(
                id,
                EventType::SESSION_START,
                Some(json!({"workspace": ".", "parent": "s_me"})),
            ))
            .expect("head");
        let mut reader = ViewReader::new();
        let first = reader.refresh(&path);
        assert_eq!(first.status, "running");
        store
            .append(&Event::new(
                id,
                EventType::TURN_START,
                Some(json!({"index": 0})),
            ))
            .expect("turn start");
        store
            .append(&Event::new(
                id,
                EventType::ASSISTANT_MESSAGE,
                Some(json!({"text": "late answer"})),
            ))
            .expect("assistant");
        let second = reader.refresh(&path);
        assert_eq!(second.turns, 1);
        assert_eq!(second.last_text.as_deref(), Some("late answer"));
        let before = reader.offset;
        store
            .append(&Event::new(
                id,
                EventType::TURN_END,
                Some(json!({"reason": "completed"})),
            ))
            .expect("turn end");
        store
            .append(&Event::new(
                id,
                EventType::SESSION_END,
                Some(json!({"reason": "done"})),
            ))
            .expect("session end");
        let third = reader.refresh(&path);
        assert!(reader.offset > before);
        assert_eq!(third.status, "finished");
        assert!(third.terminal.as_deref().unwrap_or("").contains("done"));
    }

    #[test]
    fn waiting_on_a_child_that_already_finished_returns_at_once() {
        let scratch = Scratch::new("done");
        scratch.child("20260101-cccccccc", "s_me", true, "shipped it");
        let started = Instant::now();
        let out = wait(scratch.control("s_me"), "20260101-cccccccc", 60_000, None);
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.contains("shipped it"), "{}", out.output);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "a finished child is not waited on: {:?}",
            started.elapsed()
        );
    }

    /// The budget that ends a wait is the call's, not a constant: a deadline of
    /// 300 ms wins over a `timeoutMs` of 60 s, and the result says what it saw.
    #[test]
    fn the_calls_deadline_ends_the_wait_and_the_timeout_says_what_it_saw() {
        let scratch = Scratch::new("timeout");
        scratch.child("20260101-dddddddd", "s_me", false, "still thinking");
        let started = Instant::now();
        let out = wait(
            scratch.control("s_me"),
            "20260101-dddddddd",
            60_000,
            Some(300),
        );
        let elapsed = started.elapsed();
        assert!(out.is_error, "{}", out.output);
        assert_eq!(out.code, CODE_WAIT_TIMEOUT, "{}", out.output);
        assert!(out.output.contains("did not settle"), "{}", out.output);
        assert!(out.output.contains("running"), "{}", out.output);
        assert!(
            elapsed < Duration::from_secs(3),
            "the deadline, not the 60 s request, ended it: {elapsed:?}"
        );
    }

    #[test]
    fn a_parent_id_is_not_a_child_id_and_a_missing_child_is_named() {
        let scratch = Scratch::new("bad");
        let out = wait(scratch.control("s_me"), "s_me", 1_000, None);
        assert_eq!(out.code, ERR_BAD_ARGS, "{}", out.output);
        assert!(
            out.output.contains("not a child session id"),
            "{}",
            out.output
        );
        let out = wait(scratch.control("s_me"), "20260101-eeeeeeee", 1_000, None);
        assert_eq!(out.code, CODE_NO_CHILD, "{}", out.output);
        assert!(out.output.contains("20260101-eeeeeeee"), "{}", out.output);
    }

    #[test]
    fn an_interrupted_continuable_child_is_listed_and_waited_as_resumable() {
        let scratch = Scratch::new("interrupted");
        let id = "20260101-ffffffff";
        let parent = "s_me";
        scratch.catalog(parent, id, "worker");
        let path = child_log_path(&scratch.dir, id);
        let store = Store::open(&path, h_agent_session::store::configured()).expect("open child");
        for event in [
            Event::new(
                id,
                EventType::SESSION_START,
                Some(json!({
                    "workspace": ".",
                    "model": "fake",
                    "startedBy": "subagent",
                    "depth": 1,
                    "delegationDepth": 1,
                    "parent": parent,
                })),
            ),
            Event::new(
                id,
                EventType::SUBAGENT_DESCRIPTOR,
                Some(json!({"version": 3, "mode": "continuable", "provider": "local"})),
            ),
            Event::new(id, EventType::TURN_START, Some(json!({"index": 0}))),
            Event::new(
                id,
                EventType::ASSISTANT_MESSAGE,
                Some(json!({"text": "halfway through"})),
            ),
            Event::new(
                id,
                EventType::TURN_END,
                Some(json!({"reason": "cancelled"})),
            ),
        ] {
            store.append(&event).expect("append child event");
        }

        let listed = list(scratch.control(parent));
        assert!(!listed.is_error, "{}", listed.output);
        assert!(
            listed.output.contains("turn/end: cancelled"),
            "the listing must show why it stopped: {}",
            listed.output
        );
        let agent = &listed.meta["agents"][0];
        assert_eq!(agent["mode"], json!("continuable"));
        assert_eq!(agent["resumable"], json!(true));
        assert_eq!(agent["terminal"], json!("turn/end: cancelled"));

        let out = wait(scratch.control(parent), id, 1_000, None);
        assert!(!out.is_error, "{}", out.output);
        assert!(out.output.contains("halfway through"), "{}", out.output);
        assert!(
            out.output.contains("task incomplete") && out.output.contains(&format!("resume={id}")),
            "the wait must tell the parent to continue the same session: {}",
            out.output
        );
        assert_eq!(out.meta["mode"], json!("continuable"));
        assert_eq!(out.meta["resumable"], json!(true));
        assert_eq!(out.meta["terminal"], json!("turn/end: cancelled"));
    }
}
