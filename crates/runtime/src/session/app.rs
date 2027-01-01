//! Session write use cases shared by the HTTP and CLI hosts.
//!
//! These helpers append the one durable record a command means and nothing
//! else. Validation (who may rename, which workspace is busy, whether an
//! archive is already recorded) stays with the caller; the log's append path
//! and the configured store live here so every host opens it the same way.

use std::path::Path;

use h_agent_core::{Event, EventType, Result};
use h_agent_session::fork::{fork, ForkOptions, ForkResult};
use serde_json::{json, Value};

/// Append one event to a session log and return the seq the store assigned.
///
/// Creates the parent directory when it is missing; every caller that writes a
/// first row wants that directory to exist, and a host should not open the
/// configured store itself just to get it.
pub fn append_event(path: &Path, event: &Event) -> Result<u64> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Io,
                format!("cannot create {}: {err}", parent.display()),
            )
        })?;
    }
    let store = h_agent_session::Store::open(path, h_agent_session::store::configured())?;
    let seq = store.append(event)?;
    store
        .close()
        .map_err(|error| durability_unknown(path, seq, error))?;
    Ok(seq)
}

/// The record is already in the log when the final flush fails. Say which seq
/// was written and keep the original failure, so a host can verify before
/// retrying instead of treating the write as "did not happen".
fn durability_unknown(path: &Path, seq: u64, error: h_agent_core::Error) -> h_agent_core::Error {
    h_agent_core::Error::new(
        error.kind(),
        format!(
            "session record seq {seq} was written to {} but could not be confirmed durable: {error}; verify the log before retrying",
            path.display()
        ),
    )
    .with_source(error)
}

/// The newest turn of one session, but only while it still has no ending row.
///
/// Folding is not a claim about ownership, so every caller must call this
/// again after it takes the lease. A turn can finish between the first look and
/// the lock, and appending a second `turn/end` would make the log lie.
pub fn newest_open_turn(path: &Path) -> Result<Option<(u32, usize)>> {
    let store = h_agent_session::Store::open(path, h_agent_session::store::configured())?;
    let snapshot = h_agent_session::Projection::from_store(&store)?;
    let open = snapshot
        .turns
        .last()
        .filter(|turn| turn.end_seq == 0)
        .map(|turn| (turn.number, turn.steps));
    let _ = store.close();
    Ok(open)
}

/// Close a turn a dead process left open, but only when no live host owns it.
///
/// The lease is the gate: a live host holds the OS lock, so this returns
/// `Err(Conflict)`; a dead host's lock is gone and the recovery proceeds. Every
/// repair row is marked `synthetic:true` and ends the turn with
/// `reason="interrupted"`.
pub fn recover_open_turn(
    path: &Path,
    data_dir: &Path,
    session_id: &str,
) -> Result<Option<(u32, usize)>> {
    recover_open_turn_with(path, data_dir, session_id, append_repair_events)
}

/// [`recover_open_turn`] with the append step supplied by the caller.
///
/// A host that already owns a server-side append batch (with its in-process
/// session lock) passes that closure so the repair rows are written under the
/// same lock as every other write to the session.
pub fn recover_open_turn_with<F>(
    path: &Path,
    data_dir: &Path,
    session_id: &str,
    append: F,
) -> Result<Option<(u32, usize)>>
where
    F: FnOnce(&Path, &[Event]) -> Result<u64>,
{
    let Some((expected, _)) = newest_open_turn(path)? else {
        return Ok(None);
    };

    let lease = h_agent_session::SessionLease::acquire_configured(data_dir, session_id)?;
    let Some((turn, steps)) = newest_open_turn(path)? else {
        drop(lease);
        return Ok(None);
    };
    if turn != expected {
        drop(lease);
        return Ok(None);
    }

    let store = h_agent_session::Store::open(path, h_agent_session::store::configured())?;
    let tail = h_agent_session::log::repair::read_open_tail(&store)?;
    drop(store);

    let repairs = open_turn_recovery_events(session_id, turn, steps, &tail)?;
    let result = append(path, &repairs).map(|_| Some((turn, steps)));
    drop(lease);
    result
}

fn append_repair_events(path: &Path, events: &[Event]) -> Result<u64> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Io,
                format!("cannot create {}: {err}", parent.display()),
            )
        })?;
    }
    let store = h_agent_session::Store::open(path, h_agent_session::store::configured())?;
    let mut last = 0;
    for event in events {
        last = store.append(event)?;
    }
    store
        .close()
        .map_err(|error| durability_unknown(path, last, error))?;
    Ok(last)
}

/// Record a session rename as a new `session/renamed` row.
///
/// The text is stored exactly as handed in; clipping and empty-title checks
/// belong to the caller that showed the value to a person.
pub fn record_rename(path: &Path, id: &str, title: &str) -> Result<u64> {
    append_event(path, &rename_event(id, title, None))
}

/// A `session/renamed` row; an idempotent HTTP write carries its key, a plain
/// CLI rename leaves it out.
pub fn rename_event(id: &str, title: &str, idempotency_key: Option<&str>) -> Event {
    let mut payload = json!({ "title": title });
    if let Some(key) = idempotency_key.filter(|key| !key.is_empty()) {
        payload["idempotencyKey"] = json!(key);
    }
    Event::new(id, EventType::SESSION_RENAMED, Some(payload))
}

/// Record that a session was archived. Idempotency is the caller's decision:
/// this always appends one row when called.
pub fn record_archive(path: &Path, id: &str, reason: &str) -> Result<u64> {
    append_event(path, &archive_event(id, reason))
}

/// A `session/archived` row; the shared payload trims the reason and omits an
/// empty one.
pub fn archive_event(id: &str, reason: &str) -> Event {
    Event::new(
        id,
        EventType::SESSION_ARCHIVED,
        Some(h_agent_subagent::archive::payload(reason)),
    )
}

/// Build the events that close a turn a dead writer left open.
///
/// An unfinished step/call tail is repaired record by record; a turn with only
/// its `turn/start` gets a single interrupted `turn/end`. Both hosts use this
/// so `h-agent chat --resume` and `h-agent web` recover the same log shape.
pub fn open_turn_recovery_events(
    session_id: &str,
    turn: u32,
    steps: usize,
    tail: &h_agent_session::log::repair::OpenTail,
) -> Result<Vec<Event>> {
    if !tail.is_empty() && tail.turn() == turn {
        h_agent_session::log::repair::close_open_tail(session_id, h_agent_core::now_millis(), tail)
    } else {
        Ok(vec![turn_end_event(
            session_id,
            turn,
            h_agent_agent::TURN_INTERRUPTED,
            u32::try_from(steps).unwrap_or(u32::MAX),
        )])
    }
}
/// Copy a parent log up to `at` into a new session log.
pub fn fork_session(
    parent_path: &Path,
    target_path: &Path,
    target_id: &str,
    at: u64,
) -> Result<ForkResult> {
    let target_path = std::path::PathBuf::from(target_path);
    fork(ForkOptions {
        parent_path: parent_path.to_path_buf(),
        target_path,
        target_id: target_id.to_string(),
        at,
    })
}

/// A `turn/start` row for one attempt, including a retry's provenance.
pub fn turn_start_event(id: &str, turn: u32, attempt: u32, retry_of: u32) -> Event {
    let (typ, payload) = h_agent_agent::turn_start_attempt(turn, attempt, retry_of);
    let mut event = Event::new(id, typ, Some(payload));
    event.turn = turn;
    event
}

/// A `user/message` row. Steering rows keep the open turn number and mark
/// `steering: true`; a retry keeps the original attachment references and
/// `plan` flag so repeated work stays read-only.
pub fn user_message_event(
    id: &str,
    turn: u32,
    text: &str,
    key: &str,
    attachments: Vec<Value>,
    plan: bool,
    steering: bool,
) -> Event {
    let mut payload = json!({ "text": text, "idempotencyKey": key });
    if steering {
        payload["steering"] = json!(true);
    }
    if !attachments.is_empty() {
        payload["attachments"] = Value::Array(attachments);
    }
    if plan {
        payload["plan"] = json!(true);
    }
    let mut event = Event::new(id, EventType::USER_MESSAGE, Some(payload));
    event.turn = turn;
    event
}

/// A `turn/end` row with the reason and the step count the fold observed.
pub fn turn_end_event(id: &str, turn: u32, reason: &str, steps: u32) -> Event {
    let mut event = Event::new(
        id,
        EventType::TURN_END,
        Some(json!({ "reason": reason, "steps": steps })),
    );
    event.turn = turn;
    event
}

/// An `error` row for a host-observed failure that closed a turn.
pub fn error_event(id: &str, turn: u32, message: &str, retryable: bool) -> Event {
    let mut event = Event::new(
        id,
        EventType::ERROR,
        Some(json!({ "message": message, "retryable": retryable })),
    );
    event.turn = turn;
    event
}
/// An `approval/decision` row carrying whatever answer the host collected.
pub fn approval_decision_event(id: &str, turn: u32, step: u32, payload: Value) -> Event {
    let mut event = Event::new(id, EventType::APPROVAL_DECISION, Some(payload));
    event.turn = turn;
    event.step = step;
    event
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionProjection;
    use h_agent_agent::EventLog;

    #[test]
    fn writes_open_a_configured_store_at_the_given_path() {
        let dir = std::env::temp_dir().join(format!(
            "agent-runtime-app-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("s1.jsonl");
        append_event(
            &path,
            &Event::new(
                "s1",
                EventType::SESSION_START,
                Some(json!({"workspace": "/tmp"})),
            ),
        )
        .expect("append start");
        let seq = record_rename(&path, "s1", "新名字").expect("append rename");
        assert_eq!(seq, 2);
        record_archive(&path, "s1", "done").expect("append archive");

        let mut view = SessionProjection::new("s1", path.clone());
        let store = h_agent_session::Store::open(&path, h_agent_session::store::configured())
            .expect("open log");
        let events = store.read_all().expect("read log");
        for event in events {
            view.apply(&event);
        }
        let _ = store.close();
        assert_eq!(view.display_title(), "新名字");
        assert!(view.archived);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovery_events_close_an_empty_tail_with_one_interrupted_end() {
        let tail = h_agent_session::log::repair::OpenTail::default();
        let events = open_turn_recovery_events("s1", 4, 2, &tail).expect("recovery");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].typ, EventType::TURN_END.as_str());
        assert_eq!(events[0].turn, 4);
        let payload = events[0].payload.clone().expect("payload");
        assert_eq!(payload["reason"], h_agent_agent::TURN_INTERRUPTED);
        assert_eq!(payload["steps"], 2);
    }
    #[test]
    fn open_turn_recovery_waits_for_a_dead_lease_and_runs_once() {
        let dir = std::env::temp_dir().join(format!(
            "agent-runtime-recover-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let path = dir.join("sessions").join("s1.jsonl");
        append_event(
            &path,
            &Event::new(
                "s1",
                EventType::SESSION_START,
                Some(json!({"workspace": "/tmp"})),
            ),
        )
        .expect("start");
        append_event(&path, &turn_start_event("s1", 1, 0, 0)).expect("turn start");
        assert_eq!(
            newest_open_turn(&path).expect("fold"),
            Some((1, 0)),
            "an unfinished turn is open"
        );

        let live = h_agent_session::SessionLease::acquire(&dir, "s1").expect("live lease");
        let blocked = recover_open_turn(&path, &dir, "s1").expect_err("live host owns it");
        assert_eq!(blocked.kind(), h_agent_core::ErrorKind::Conflict);
        assert_eq!(
            newest_open_turn(&path).expect("fold"),
            Some((1, 0)),
            "a blocked recovery must not write"
        );
        drop(live);

        assert_eq!(
            recover_open_turn(&path, &dir, "s1").expect("recover"),
            Some((1, 0))
        );
        assert_eq!(newest_open_turn(&path).expect("fold"), None);
        assert_eq!(
            recover_open_turn(&path, &dir, "s1").expect("second pass"),
            None,
            "recovery must not append a second ending row"
        );
        let store = h_agent_session::Store::open(&path, h_agent_session::store::configured())
            .expect("open log");
        let ends = store
            .read_all()
            .expect("read log")
            .into_iter()
            .filter(|event| event.typ == EventType::TURN_END.as_str())
            .count();
        assert_eq!(ends, 1);
        let _ = store.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_event_only_adds_a_nonempty_idempotency_key() {
        let plain = rename_event("s1", "Name", None).payload.expect("payload");
        assert_eq!(plain["title"], "Name");
        assert!(plain.get("idempotencyKey").is_none());
        let keyed = rename_event("s1", "Name", Some("k1"))
            .payload
            .expect("payload");
        assert_eq!(keyed["idempotencyKey"], "k1");
    }
    #[test]
    fn turn_builders_keep_envelope_fields_and_payload_shapes() {
        let start = turn_start_event("s1", 3, 2, 3);
        assert_eq!(start.turn, 3);
        assert_eq!(start.typ, EventType::TURN_START.as_str());
        let message = user_message_event("s1", 3, "hello", "k", Vec::new(), true, false);
        assert_eq!(message.turn, 3);
        assert_eq!(message.typ, EventType::USER_MESSAGE.as_str());
        let payload = message.payload.expect("payload");
        assert_eq!(payload["text"], "hello");
        assert_eq!(payload["idempotencyKey"], "k");
        assert_eq!(payload["plan"], true);
        assert!(payload.get("attachments").is_none());
        let steering = user_message_event("s1", 3, "steer", "k2", Vec::new(), false, true);
        assert_eq!(steering.payload.expect("payload")["steering"], true);
        let end = turn_end_event("s1", 3, "error", 4);
        assert_eq!(end.turn, 3);
        assert_eq!(end.payload.expect("payload")["steps"], 4);
        let error = error_event("s1", 3, "boom", false);
        assert_eq!(error.turn, 3);
        assert_eq!(error.payload.expect("payload")["message"], "boom");
        let decision = approval_decision_event("s1", 3, 2, json!({"decision": "allow"}));
        assert_eq!(decision.turn, 3);
        assert_eq!(decision.step, 2);
        assert_eq!(decision.typ, EventType::APPROVAL_DECISION.as_str());
    }
}
