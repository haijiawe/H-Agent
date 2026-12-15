//! Two read-only tools over children: `list_agents` and `wait_agent`.
//!
//! Neither is a control plane. A child is a session log, and the log already
//! says everything a parent needs: `session/start` carries `parent` and
//! `depth`, `turn/end` means it settled, `session/end` means it is done. So
//! `list_agents` scans `<data_dir>/sessions` for logs whose head names this
//! parent, and `wait_agent` polls one log's tail. No registry to keep in sync,
//! nothing to resurrect after a restart, and a row that disagrees with the log
//! cannot exist because there is no other place to read it from.
//!
//! `wait_agent` spends its budget where the executor put it: `Call::deadline`
//! when the caller has one, the call's own `timeoutMs` otherwise. A wait that
//! ran out is `wait_timeout`, with what it last saw — never an empty success.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_evolution_core::{Event, EventType};
use agent_evolution_llm::ToolSpec;
use agent_evolution_tool::{Call, Result as ToolResult, Tool, ERR_BAD_ARGS};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::child::{child_log_path, is_child_id};

/// Wire name of the listing tool.
pub const LIST_NAME: &str = "list_agents";
/// Wire name of the waiting tool.
pub const WAIT_NAME: &str = "wait_agent";
/// The wait ran out of budget before the child said anything terminal.
pub const CODE_WAIT_TIMEOUT: &str = "wait_timeout";
/// No log for that id under this data directory.
pub const CODE_NO_CHILD: &str = "no_such_child";

/// How much of a log's head the parent check reads. A `session/start` line with
/// the full head is a few hundred bytes; 4 KiB is two orders of magnitude of
/// slack for a long system prompt inside it.
const HEAD_WINDOW: u64 = 4 << 10;
/// How much of a log's tail one read looks at. Terminal records sit at the end;
/// a child that just wrote a 200 KiB tool result still has its last events here.
const TAIL_WINDOW: u64 = 16 << 10;
/// Between two reads of the same tail.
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

/// Both tools, ready to register.
///
/// `wait_agent` needs only a child id and the data directory, so it is always
/// useful. `list_agents` needs to know whose children it lists; with no parent
/// session it says so instead of listing the data directory's strangers.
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
    ]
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
                "{} | {} | {} | turns {} | {}",
                row.id, name, row.view.status, row.view.turns, row.view.last_line
            ));
            json_rows.push(json!({
                "sessionId": row.id,
                "name": row.name,
                "label": row.label,
                "mode": row.mode,
                "status": row.view.status,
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
    /// 1. `catalog::descendants` folds the parent log's `subagent/catalog` rows.
    ///    That is the register: it carries sibling names and modes, survives a
    ///    restart, and is the same tree `subagent tree` prints.
    /// 2. A directory scan for logs whose `session/start` names this session as
    ///    parent. A child that is still running has not written a catalog row
    ///    yet — the row is written when the delegation returns — so without this
    ///    a background child would be invisible exactly while it is interesting.
    ///
    /// The union is by id; the catalog's name and mode win for a child in both.
    fn collect(&self) -> Vec<Row> {
        let mut rows: std::collections::BTreeMap<String, Row> = std::collections::BTreeMap::new();
        if let Ok(nodes) = crate::list::descendants(&self.control.data_dir, &self.control.parent) {
            let mut stack: Vec<crate::list::Node> = nodes;
            while let Some(node) = stack.pop() {
                let id = node.entry.child_id.clone();
                let head = read_head(&child_log_path(&self.control.data_dir, &id));
                let view = peek(&child_log_path(&self.control.data_dir, &id));
                rows.insert(
                    id.clone(),
                    Row {
                        mode: match node.entry.mode {
                            crate::descriptor::Mode::Continuable => "continuable",
                            crate::descriptor::Mode::OneShot => "one-shot",
                        },
                        name: node.entry.name.clone(),
                        label: node.entry.label.clone(),
                        started_ms: head.map(|event| event.ts).unwrap_or(0),
                        view,
                        id,
                    },
                );
                stack.extend(node.children);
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
                rows.insert(
                    id.to_string(),
                    Row {
                        id: id.to_string(),
                        name: None,
                        label: None,
                        mode: "live",
                        started_ms: head.ts,
                        view: peek(&path),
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
        let mut last = peek(&path);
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
            last = peek(&path);
        }
        let terminal = last.terminal.clone().unwrap_or_default();
        let text = match last.last_text {
            Some(text) if !text.trim().is_empty() => text,
            _ => format!("{id} settled ({}) without assistant text", last.status),
        };
        ToolResult::ok(text)
            .with_meta("sessionId", json!(id))
            .with_meta("status", json!(last.status))
            .with_meta("terminal", json!(terminal))
            .with_meta("turns", json!(last.turns))
            .with_meta("steps", json!(last.steps))
    }
}

// ------------------------------------------------------------------- reading

/// What the tail of a child log says. A view, not a state machine: the tools
/// render it and never write it back.
#[derive(Default)]
struct View {
    /// `running`, `idle`, `finished`, or `empty`.
    status: &'static str,
    turns: usize,
    steps: usize,
    last_text: Option<String>,
    /// `session/end` or `turn/end`, whichever ended it, as `typ: reason`.
    terminal: Option<String>,
    last_line: String,
}

fn peek(path: &Path) -> View {
    let mut view = View {
        status: "empty",
        last_line: "(no events yet)".to_string(),
        ..View::default()
    };
    let events = tail_events(path);
    if events.is_empty() {
        return view;
    }
    for event in &events {
        match event.typ.as_str() {
            "turn/start" => view.turns += 1,
            "step/start" => view.steps += 1,
            "assistant/message" => {
                if let Some(text) = event
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("text"))
                    .and_then(Value::as_str)
                {
                    if !text.trim().is_empty() {
                        view.last_text = Some(text.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    let last = events.last().expect("checked non-empty");
    // A child whose log does not end on a turn boundary is not settled: either
    // it is running or it died mid-turn, and both mean "wait or look again".
    match last.typ.as_str() {
        "session/end" => {
            view.status = "finished";
            view.terminal = Some(format!("session/end: {}", reason_of(last)));
        }
        "turn/end" => {
            view.status = "idle";
            view.terminal = Some(format!("turn/end: {}", reason_of(last)));
        }
        other => {
            view.status = "running";
            view.last_line = format!("last event: {other}");
            if let Some(text) = &view.last_text {
                view.last_line = format!("last: {}", clip(text, 80));
            }
            return view;
        }
    }
    view.last_line = match &view.last_text {
        Some(text) => format!("last: {}", clip(text, 80)),
        None => format!("last event: {}", last.typ),
    };
    view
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

/// The last events of a log, from the tail window. A window that starts
/// mid-line drops that partial line rather than trying to repair it.
fn tail_events(path: &Path) -> Vec<Event> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return Vec::new(),
    };
    let len = match file.metadata() {
        Ok(meta) => meta.len(),
        Err(_) => 0,
    };
    let start = len.saturating_sub(TAIL_WINDOW);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<&str> = text.split('\n').filter(|l| !l.trim().is_empty()).collect();
    if start > 0 && !lines.is_empty() {
        // The first line of a non-zero window is almost certainly a fragment.
        lines.remove(0);
    }
    lines
        .iter()
        .filter_map(|line| serde_json::from_str::<Event>(line.trim()).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_evolution_session::Store;

    /// A data directory with `sessions/`, and a writer for child logs that uses
    /// the real store so the test reads what production writes.
    struct Scratch {
        dir: PathBuf,
    }

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "agent-evolution-control-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("sessions")).expect("sessions dir");
            Scratch { dir }
        }

        fn control(&self, parent: &str) -> Control {
            Control::new(&self.dir, parent)
        }

        fn child(&self, id: &str, parent: &str, finish: bool, text: &str) {
            let path = child_log_path(&self.dir, id);
            let store = Store::open(&path, agent_evolution_session::store::configured())
                .expect("open child");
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
}
