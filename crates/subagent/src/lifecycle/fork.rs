//! The optional `fork` starting point for a local child.
//!
//! A forked child is still a new session with its own id and its own tools,
//! permissions and model context. What it gains is a one-time copy of the
//! parent's completed turns: every event up to the last `turn/end`, projected
//! into the child log before the child starts. Later parent turns never enter
//! the child, and the parent log is only read, never modified.
//!
//! The copy is deliberately a whitelist. Session headers, descriptors, inbox
//! rows, status changes and compaction rows belong to the parent's control
//! plane or refer to parent sequence ranges; copying them would either make the
//! child claim the parent's configuration or point at seqs that do not exist in
//! the child log. `structured_output` calls are dropped too: a parent's final
//! structured submission is not the child's result.

use std::collections::BTreeSet;

use agent_core::{Error, ErrorKind, Event, EventType, Result};
use agent_session::Store;
use serde_json::Value;

use crate::child::{child_log_path, is_session_id};
use crate::options::Options;
use crate::structured::STRUCTURED_OUTPUT_TOOL;

/// The completed parent history ready to copy into a new child log.
pub(crate) struct ParentHistory {
    /// The seq of the last parent `turn/end` included, or 0 when there was no
    /// completed turn.
    pub at_seq: u64,
    pub(crate) events: Vec<Event>,
}

/// The last child-log seq that belongs to the copied parent snapshot, when the
/// descriptor records how many copied events follow it. `None` for fresh
/// children and for logs written before `forkedEvents` existed.
pub(crate) fn fork_boundary(event: &Event) -> Option<u64> {
    if event.typ.as_str() != EventType::SUBAGENT_DESCRIPTOR.as_str() {
        return None;
    }
    let payload = event.payload.as_ref()?;
    payload.get("forkedFrom").and_then(Value::as_str)?;
    let count = payload.get("forkedEvents").and_then(Value::as_u64)?;
    event.seq.checked_add(count)
}

fn is_history_type(typ: &str) -> bool {
    typ == EventType::TURN_START.as_str()
        || typ == EventType::TURN_END.as_str()
        || typ == EventType::USER_MESSAGE.as_str()
        || typ == EventType::ASSISTANT_MESSAGE.as_str()
        || typ == EventType::TOOL_CALL.as_str()
        || typ == EventType::TOOL_RESULT.as_str()
}

fn call_id(payload: &Value) -> Option<&str> {
    ["callId", "call_id", "id"]
        .iter()
        .find_map(|key| payload.get(*key).and_then(Value::as_str))
        .filter(|id| !id.is_empty())
}

fn tool_name(payload: &Value) -> Option<&str> {
    ["name", "toolName", "tool"]
        .iter()
        .find_map(|key| payload.get(*key).and_then(Value::as_str))
        .filter(|name| !name.is_empty())
}

/// Read the parent's completed-turn snapshot without holding a write lock on
/// the parent log. A missing parent log is refused: silently starting fresh
/// would make a caller believe context was inherited when it was not.
pub(crate) fn read_completed(opt: &Options, parent_id: &str) -> Result<ParentHistory> {
    if !is_session_id(parent_id) {
        return Err(Error::new(
            ErrorKind::Invalid,
            format!("subagent: not a parent session id: {parent_id:?}"),
        ));
    }
    let path = child_log_path(&opt.data_dir, parent_id);
    if !path.exists() {
        return Err(Error::new(
            ErrorKind::NotFound,
            format!(
                "subagent: cannot fork: parent session log does not exist: {}",
                path.display()
            ),
        ));
    }
    let store = Store::open(
        &path,
        agent_session::Options {
            no_fsync: true,
            ..agent_session::Options::default()
        },
    )?;

    let mut kept: Vec<Event> = Vec::new();
    let mut last_end: Option<usize> = None;
    store.read_from(0, |event: &Event| {
        if !is_history_type(event.typ.as_str()) {
            return Ok(());
        }
        kept.push(event.clone());
        if event.typ.as_str() == EventType::TURN_END.as_str() {
            last_end = Some(kept.len() - 1);
        }
        Ok(())
    })?;

    let Some(index) = last_end else {
        return Ok(ParentHistory {
            at_seq: 0,
            events: Vec::new(),
        });
    };
    kept.truncate(index + 1);
    let at_seq = kept.last().map(|event| event.seq).unwrap_or(0);

    // A parent's structured submission belongs to that parent turn. Drop both
    // its call and result so the child cannot mistake them for its own answer.
    let mut structured: BTreeSet<String> = BTreeSet::new();
    for event in &kept {
        if event.typ.as_str() == EventType::TOOL_CALL.as_str() {
            if let Some(payload) = &event.payload {
                if tool_name(payload) == Some(STRUCTURED_OUTPUT_TOOL) {
                    if let Some(id) = call_id(payload) {
                        structured.insert(id.to_string());
                    }
                }
            }
        }
    }

    let mut events = Vec::with_capacity(kept.len());
    for mut event in kept {
        if event.typ.as_str() == EventType::TOOL_CALL.as_str() {
            let is_structured = event
                .payload
                .as_ref()
                .and_then(tool_name)
                .is_some_and(|name| name == STRUCTURED_OUTPUT_TOOL);
            if is_structured {
                continue;
            }
        }
        if event.typ.as_str() == EventType::TOOL_RESULT.as_str() {
            let id = event
                .payload
                .as_ref()
                .and_then(call_id)
                .map(str::to_string);
            if id.is_some_and(|id| structured.contains(&id)) {
                continue;
            }
        }
        event.seq = 0;
        if event.typ.as_str() == EventType::ASSISTANT_MESSAGE.as_str() {
            if let Some(Value::Object(map)) = event.payload.as_mut() {
                map.remove("usage");
            }
        }
        events.push(event);
    }

    Ok(ParentHistory { at_seq, events })
}

/// Append the snapshot to the child log under the child's session id. The
/// shared store assigns dense seqs in one atomic batch.
pub(crate) fn append_to_child(
    store: &Store,
    child_id: &str,
    history: ParentHistory,
) -> Result<usize> {
    if history.events.is_empty() {
        return Ok(0);
    }
    let events: Vec<Event> = history
        .events
        .into_iter()
        .map(|mut event| {
            event.session = child_id.to_string();
            event.seq = 0;
            event
        })
        .collect();
    store.append_many(&events)?;
    Ok(events.len())
}