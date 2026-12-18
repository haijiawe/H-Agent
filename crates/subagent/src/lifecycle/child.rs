//! Child session mechanics: fresh ids, the head/end records, and reading the
//! final answer back out of the log.
//!
//! A subagent child is a NEW session with a FRESH id. It never borrows event
//! ids from its parent (that rule belongs to `h_agent_session::fork`, not here).
//! The only parent link is the `parent` member of `session/start`.

use std::path::PathBuf;

use h_agent_core::{new_id, Error, ErrorKind, Event, EventType, Result};
use h_agent_session::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::descriptor::{Descriptor, Mode, ToolFilter};
use crate::options::Options;

/// Token usage folded from the child's own `assistant/message` records. The
/// parent needs this to manage a long delegation budget; the numbers are read
/// from the log after the run, never accumulated in a second ledger.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
}

impl Usage {
    pub fn add_from(&mut self, usage: &Value) {
        self.input_tokens += usage
            .get("inputTokens")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        self.output_tokens += usage
            .get("outputTokens")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        self.cache_read_tokens += usage
            .get("cacheReadTokens")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        self.cache_write_tokens += usage
            .get("cacheWriteTokens")
            .and_then(Value::as_i64)
            .unwrap_or(0);
    }

    pub fn is_empty(&self) -> bool {
        self.input_tokens == 0
            && self.output_tokens == 0
            && self.cache_read_tokens == 0
            && self.cache_write_tokens == 0
    }
}

/// Outcome of one child run. Text and turns come from the log, never from the
/// aggregate provider result — the log is the only truth.
#[derive(Debug, Default)]
pub struct ChildRun {
    pub id: String,
    pub path: PathBuf,
    pub model: String,
    pub steps: usize,
    pub turns: usize,
    /// Tokens spent by this child, folded from its log.
    pub usage: Usage,
    pub text: String,
    /// The object the child submitted through `structured_output`, recovered
    /// from its own log. `None` when the child never submitted one (or when no
    /// schema was requested for this delegation).
    pub structured: Option<Value>,
    /// Whether this child was created under a result schema. The schema is
    /// fixed at creation, so a resumed turn still owes it: a result without a
    /// submission is `bad_output`, never prose passed off as the answer.
    pub structured_required: bool,
    /// Set when the agent loop started and then failed. Setup failures are
    /// returned as `Err` from `Runner::run` instead.
    pub error: Option<h_agent_core::Error>,
    pub cancelled: bool,
    /// The sibling name reserved in the parent catalog, when there was a parent
    /// log to reserve it against.
    pub name: Option<String>,
    /// The `subagent/catalog` payload the parent loop must append, if any. The
    /// runner fills this so the tool can hand it up in `Result.meta` — a tool
    /// never writes the parent log itself.
    pub catalog: Option<Value>,
    /// How this child was started: `OneShot` is terminal at the end of its run;
    /// `Continuable` stays open so [`crate::runner::Runner::resume`] can append
    /// another turn to the same log.
    pub mode: Mode,
    /// The delegation depth at which this child was created (0 for a child of the
    /// root). Read back from `session/start`'s `delegationDepth`, so a cold resume
    /// in a new process counts depth from the header, not from 0 — otherwise a
    /// resumed child could spawn grandchildren past `maxDepth`.
    pub depth: usize,
    /// The descriptor folded from the child's own log. Kept so a resume can
    /// re-apply the same tool filter without trusting the caller to remember it.
    pub descriptor: Option<Descriptor>,
    /// The workspace recorded in `session/start`, read back so a cold resume
    /// uses the same worktree rather than the parent's shared tree.
    pub workspace: String,
    /// When the child ran in an isolated worktree, its root and review branch.
    pub worktree: Option<String>,
    pub worktree_branch: Option<String>,
    /// A capped `git status` + `git diff HEAD` review report.
    pub worktree_diff: Option<String>,
    /// Harness stop reason derived from the child's own `ConsumedWork` fold,
    /// cancellation and loop error (`completed`, `empty`, `aborted`).
    pub stop_reason: String,
    /// Inbox inputs removed with `outcome:"canceled"` that never ran.
    pub canceled_inputs: usize,
}

impl ChildRun {
    /// The stop reason a settlement or tool result reports. An empty value on a
    /// backend-built run means the worker reported success, so it is completed.
    pub fn stop_reason(&self) -> &str {
        if self.cancelled || self.error.is_some() {
            "aborted"
        } else if self.stop_reason.is_empty() {
            "completed"
        } else {
            self.stop_reason.as_str()
        }
    }

    /// Apply facts folded from the child's log, including the consumed-work
    /// projection that distinguishes a real turn from an empty completion.
    pub(crate) fn apply_facts(&mut self, facts: ChildFacts) {
        self.turns = facts.turns;
        self.text = facts.text;
        self.usage = facts.usage;
        self.canceled_inputs = facts.canceled_inputs;
        self.stop_reason = if self.cancelled || self.error.is_some() {
            "aborted".to_string()
        } else {
            match facts.last_work {
                Some(h_agent_agent::TurnWork::Empty) => "empty",
                Some(h_agent_agent::TurnWork::Unfinished) => "aborted",
                _ => "completed",
            }
            .to_string()
        };
    }
}

/// Log-derived facts for one child, read after the fork boundary.
#[derive(Debug, Default)]
pub(crate) struct ChildFacts {
    pub turns: usize,
    pub text: String,
    pub usage: Usage,
    pub last_work: Option<h_agent_agent::TurnWork>,
    pub canceled_inputs: usize,
}

/// `<data_dir>/sessions/<child_id>.jsonl`.
pub fn child_log_path(data_dir: &std::path::Path, child_id: &str) -> PathBuf {
    data_dir.join("sessions").join(format!("{child_id}.jsonl"))
}

/// `<data_dir>/sessions/<child_id>.inbox`: the cross-process live inbox
/// sidecar a running child drains into its log at each claim boundary.
pub fn child_inbox_path(data_dir: &std::path::Path, child_id: &str) -> PathBuf {
    data_dir.join("sessions").join(format!("{child_id}.inbox"))
}

/// UTC civil timestamp `YYYYMMDD-HHMMSS` for an epoch-millisecond value.
/// Implemented locally because there is no chrono in the workspace budget.
/// Negative instants are clamped to the epoch; this only mints ids.
pub fn format_stamp(ms: i64) -> String {
    let secs = if ms <= 0 { 0 } else { ms / 1000 };
    let days = secs / 86_400;
    let sod = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

/// Howard Hinnant's `civil_from_days`, valid for proleptic Gregorian dates.
fn civil_from_days(days_since_epoch: i64) -> (i64, i64, i64) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    (y, m, d)
}

/// Mint a fresh child id: `<stamp>-<first 8 hex of a new random id>`. No
/// collision with the parent is possible because a new random suffix is drawn.
pub fn new_child_id(now_ms: i64) -> Result<String> {
    let id = new_id()?;
    let suffix: String = id.chars().take(8).collect();
    Ok(format!("{}-{}", format_stamp(now_ms), suffix))
}

/// Create `<data_dir>/sessions` and open a fresh log. Retries id minting on a
/// path collision, exactly like the Go implementation.
// The lineage (workspace/model/system/parent/depth) plus the creation mode and
// label is the full head a child must record; splitting it would only relocate
// the arguments.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_child_log(
    opt: &Options,
    workspace: &str,
    model: &str,
    system: &str,
    parent: &str,
    depth: usize,
    mode: Mode,
    label: Option<&str>,
    tool_filter: Option<&ToolFilter>,
    result_schema: Option<&Value>,
    persona: Option<&str>,
    forked_from: Option<(&str, u64, usize)>,
) -> Result<(ChildRun, Store)> {
    let sessions = opt.data_dir.join("sessions");
    std::fs::create_dir_all(&sessions).map_err(|e| {
        h_agent_core::Error::new(
            h_agent_core::ErrorKind::Io,
            format!(
                "subagent: cannot create sessions dir {}: {e}",
                sessions.display()
            ),
        )
    })?;

    let mut last = None;
    for attempt in 0..4 {
        // A control surface that already appended the catalog row must mint the
        // id before the child exists, so it passes one in. We still refuse a
        // collision rather than retrying under a different id: the catalog row
        // already names this one, and a second id would be an invisible child.
        let id = if opt.child_id.trim().is_empty() {
            new_child_id((opt.now)())?
        } else {
            if attempt > 0 {
                break;
            }
            let id = opt.child_id.trim().to_string();
            if !is_child_id(&id) {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("subagent: not a child id: {id:?}"),
                ));
            }
            id
        };
        let path = child_log_path(&opt.data_dir, &id);
        if path.exists() {
            last = Some(h_agent_core::Error::new(
                h_agent_core::ErrorKind::Conflict,
                format!("subagent: child log id collision: {id}"),
            ));
            continue;
        }
        let store = h_agent_session::Store::open(
            &path,
            h_agent_session::Options {
                no_fsync: true,
                ..h_agent_session::Options::default()
            },
        )?;
        write_head(&store, &id, workspace, model, system, parent, depth)?;
        // The child's own record of what it was started as. Written here, right
        // after the head, so the descriptor precedes every turn: this process is
        // the child log's only writer until `Agent::run` takes over, then again
        // for `write_end`, so there is no race to sequence around.
        let descriptor = match mode {
            Mode::OneShot => Descriptor::one_shot("local"),
            Mode::Continuable => Descriptor::continuable("local", label.unwrap_or("")),
        };
        let descriptor = match tool_filter {
            Some(filter) => descriptor.with_tool_filter(filter.clone()),
            None => descriptor,
        };
        // The result schema is part of the child's identity, not a per-turn
        // option: a resumed turn must advertise the same `structured_output`
        // terminal tool or the contract quietly disappears after turn one.
        let descriptor = match result_schema {
            Some(schema) => descriptor.with_result_schema(schema.clone()),
            None => descriptor,
        };
        let descriptor = match persona {
            Some(persona) if !persona.trim().is_empty() => descriptor.with_persona(persona.trim()),
            _ => descriptor,
        };
        let descriptor = match forked_from {
            Some((parent, at_seq, events)) => descriptor
                .with_forked_from(parent, at_seq)
                .with_forked_events(events),
            None => descriptor,
        };
        store.append(&descriptor.event(&id))?;
        return Ok((
            ChildRun {
                id,
                path,
                model: model.to_string(),
                mode,
                depth,
                workspace: workspace.to_string(),
                descriptor: Some(descriptor),
                ..ChildRun::default()
            },
            store,
        ));
    }
    Err(last.unwrap_or_else(|| {
        h_agent_core::Error::new(
            h_agent_core::ErrorKind::Io,
            "subagent: could not mint a unique child id",
        )
    }))
}

/// Write `session/start` with the child's lineage. Written before the agent
/// loop so that `Agent::ensure_session` is a no-op and cannot overwrite the
/// `startedBy`/`parent`/`depth` facts.
pub(crate) fn write_head(
    store: &Store,
    child_id: &str,
    workspace: &str,
    model: &str,
    system: &str,
    parent: &str,
    depth: usize,
) -> Result<()> {
    let mut payload = Map::new();
    payload.insert("workspace".into(), json!(workspace));
    payload.insert("model".into(), json!(model));
    payload.insert("startedBy".into(), json!("subagent"));
    payload.insert("depth".into(), json!(depth));
    // The header is the authoritative, monotone floor for depth (DSH's
    // `delegationDepthOf` takes `max(header, options)`). A resuming process must
    // read this rather than start counting from zero.
    payload.insert("delegationDepth".into(), json!(depth));
    if !parent.is_empty() {
        payload.insert("parent".into(), json!(parent));
    }
    if !system.is_empty() {
        let (kept, truncated) = h_agent_agent::clip_system(system, h_agent_agent::MAX_SYSTEM_BYTES);
        payload.insert("system".into(), json!(kept));
        if truncated {
            payload.insert("systemTruncated".into(), json!(true));
            payload.insert("systemBytes".into(), json!(system.len()));
        }
    }
    store.append(&Event::new(
        child_id,
        EventType::SESSION_START,
        Some(Value::Object(payload)),
    ))?;
    Ok(())
}

/// Write the single terminal `session/end` record for a delegation.
pub(crate) fn write_end(store: &Store, child_id: &str, reason: &str, turns: usize) -> Result<()> {
    store.append(&Event::new(
        child_id,
        EventType::SESSION_END,
        Some(json!({"reason": reason, "turns": turns})),
    ))?;
    Ok(())
}

/// Read the child's turn count and its LAST non-empty assistant text.
/// Unknown event types are data and are skipped; a read failure is non-fatal
/// here (the head/tail are already in the log and the caller still reports
/// the run) — mirrored from Go's `readChildFacts`.
pub(crate) fn read_child_facts(store: &Store) -> ChildFacts {
    let mut facts = ChildFacts::default();
    let mut consumed = h_agent_agent::consumed::ConsumedWork::default();
    let mut boundary: Option<u64> = None;
    let read = store.read_from(0, |event: &Event| {
        if let Some(end) = crate::fork::fork_boundary(event) {
            boundary = Some(end);
        }
        // The copied parent snapshot carries its own turn/end rows and final
        // assistant text. It is context for the child, not work the child did.
        if boundary.is_some_and(|end| event.seq <= end) {
            return Ok(());
        }
        // Feed both projections from the same streaming read. Cloning every
        // event into a Vec just to fold it again doubles peak memory on long
        // child logs for no reader-visible reason.
        consumed.apply(event);
        match event.typ.as_str() {
            t if t == EventType::TURN_END.as_str() => facts.turns += 1,
            t if t == EventType::ASSISTANT_MESSAGE.as_str() => {
                if let Some(payload) = &event.payload {
                    if let Some(t) = payload.get("text").and_then(Value::as_str) {
                        if !t.trim().is_empty() {
                            facts.text = t.to_string();
                        }
                    }
                    if let Some(raw) = payload.get("usage") {
                        facts.usage.add_from(raw);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    });
    if read.is_err() {
        return facts;
    }
    facts.last_work = consumed.last_turn().map(|turn| turn.status);
    facts.canceled_inputs = consumed.canceled_inputs.len();
    facts
}

/// True when `id` is shaped like a child id (`<stamp>-<hex>`) and is safe to
/// join onto `<data_dir>/sessions`. Rejects separators and `..` before any path
/// is built, so a caller can never turn a resume into a directory escape.
pub fn is_child_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && id != "."
        && id != ".."
}

/// Whether `id` may name a log under `<data_dir>/sessions`.
///
/// A parent session is not a child: the web mints `s_…` ids, and an underscore
/// is legal in a file name. The only thing that matters here is that the value
/// stays one path segment; refusing a parent by the child-id rule would make
/// every web session unable to start a subagent.
pub(crate) fn is_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id != "."
        && id != ".."
        && !id.contains('/')
        && !id.contains('\\')
}

/// Reopen an existing child log for a cold resume. Fails when the id is not a
/// child id, the log is missing, the child was one-shot, or it already wrote a
/// terminal `session/end` — in each case with a different, honest reason.
pub(crate) fn reopen_child_log(opt: &Options, child_id: &str) -> Result<(ChildRun, Store)> {
    if !is_child_id(child_id) {
        return Err(Error::new(
            ErrorKind::Invalid,
            format!("subagent: not a child id: {child_id:?}"),
        ));
    }
    let path = child_log_path(&opt.data_dir, child_id);
    if !path.exists() {
        return Err(Error::new(
            ErrorKind::NotFound,
            format!("subagent: no such child session: {}", path.display()),
        ));
    }
    let store = Store::open(
        &path,
        h_agent_session::Options {
            no_fsync: true,
            ..h_agent_session::Options::default()
        },
    )?;

    let mut model = String::new();
    let mut ended = false;
    let mut depth = 0usize;
    let mut workspace = String::new();
    let mut descriptor: Option<Descriptor> = None;
    let mut descriptor_seen = false;
    store.read_from(0, |event: &Event| {
        match event.typ.as_str() {
            t if t == EventType::SESSION_START.as_str() => {
                if let Some(payload) = &event.payload {
                    model = payload
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    workspace = payload
                        .get("workspace")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    // `delegationDepth` is the authoritative field; fall back to the
                    // older `depth` for logs written before it existed.
                    depth = payload
                        .get("delegationDepth")
                        .or_else(|| payload.get("depth"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize;
                }
            }
            t if t == EventType::SESSION_END.as_str() => ended = true,
            t if t == EventType::SUBAGENT_DESCRIPTOR.as_str() && !descriptor_seen => {
                descriptor_seen = true;
                descriptor = event.payload.as_ref().and_then(Descriptor::from_payload);
            }
            _ => {}
        }
        Ok(())
    })?;
    if ended {
        return Err(Error::new(
            ErrorKind::Refused,
            format!("subagent: child {child_id} already wrote session/end and cannot be resumed"),
        ));
    }
    match &descriptor {
        Some(descriptor) if descriptor.mode == Mode::Continuable => {}
        Some(_) => {
            return Err(Error::new(
                ErrorKind::Refused,
                format!("subagent: child {child_id} was started as one-shot and cannot be resumed"),
            ))
        }
        None => {
            return Err(Error::new(
                ErrorKind::NotFound,
                format!("subagent: child {child_id} has no descriptor; it cannot be resumed"),
            ))
        }
    }

    let facts = read_child_facts(&store);
    let turns = facts.turns;
    Ok((
        ChildRun {
            id: child_id.to_string(),
            path,
            model,
            turns,
            usage: facts.usage,
            text: facts.text,
            mode: Mode::Continuable,
            depth,
            workspace,
            descriptor,
            ..ChildRun::default()
        },
        store,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_session::Options;

    #[test]
    fn child_facts_fold_usage_from_the_log() {
        let dir = std::env::temp_dir().join(format!(
            "agent-child-usage-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("child.jsonl");
        let store = Store::open(&path, Options::default()).expect("store");
        let child = "20260101-000000-abcdef";
        let mut turn_start = Event::new(child, EventType::TURN_START, Some(json!({"number": 1})));
        turn_start.turn = 1;
        store.append(&turn_start).expect("turn");
        store
            .append(&Event::new(
                child,
                EventType::ASSISTANT_MESSAGE,
                Some(json!({
                    "text": "done",
                    "usage": {"inputTokens": 10, "outputTokens": 5, "cacheReadTokens": 2, "cacheWriteTokens": 1}
                })),
            ))
            .expect("message");
        let mut turn_end = Event::new(
            child,
            EventType::TURN_END,
            Some(json!({"reason": "completed"})),
        );
        turn_end.turn = 1;
        store.append(&turn_end).expect("end");
        let facts = read_child_facts(&store);
        assert_eq!(facts.turns, 1);
        assert_eq!(facts.text, "done");
        assert_eq!(facts.usage.input_tokens, 10);
        assert_eq!(facts.usage.output_tokens, 5);
        assert_eq!(facts.usage.cache_read_tokens, 2);
        assert_eq!(facts.usage.cache_write_tokens, 1);
        assert_eq!(facts.last_work, Some(h_agent_agent::TurnWork::Empty));
        assert_eq!(facts.canceled_inputs, 0);

        let mut run = ChildRun::default();
        run.apply_facts(facts);
        assert_eq!(run.stop_reason(), "empty");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn child_facts_count_consumed_work_and_canceled_inputs() {
        let dir = std::env::temp_dir().join(format!(
            "agent-child-consumed-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let store = Store::open(dir.join("child.jsonl"), Options::default()).expect("store");
        let child = "20260101-000000-abcdef";
        let msg = h_agent_agent::Msg::new("never run").expect("msg");
        let inbox = h_agent_agent::Inbox::default();
        let enqueue =
            h_agent_agent::inbox::enqueue(child, h_agent_agent::Target::NextTurn, &inbox, &msg);
        store.append(&enqueue).expect("enqueue");
        let cleared = h_agent_agent::inbox::clear(child, &h_agent_agent::inbox::fold(&[enqueue]));
        store.append(&cleared[0]).expect("clear");
        let mut turn_start = Event::new(child, EventType::TURN_START, Some(json!({"number": 1})));
        turn_start.turn = 1;
        store.append(&turn_start).expect("turn start");
        let mut step_start = Event::new(child, EventType::STEP_START, None);
        step_start.turn = 1;
        store.append(&step_start).expect("step start");
        let mut turn_end = Event::new(
            child,
            EventType::TURN_END,
            Some(json!({"reason": "completed"})),
        );
        turn_end.turn = 1;
        store.append(&turn_end).expect("turn end");
        let mut run = ChildRun::default();
        run.apply_facts(read_child_facts(&store));
        assert_eq!(run.canceled_inputs, 1);
        assert_eq!(run.stop_reason(), "completed");

        let mut aborted = run;
        aborted.cancelled = true;
        assert_eq!(aborted.stop_reason(), "aborted");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
