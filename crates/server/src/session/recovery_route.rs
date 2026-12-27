//! Where a session's last turn stopped, for `GET /api/sessions/{id}/recovery`.
//!
//! Layer L3. This is a read-only projection: it opens the session log for
//! reading only, never creates one, appends nothing and takes no lock. The fold
//! itself lives in `h_agent_agent::recovery::recovery_preview`; this module
//! only carries it to the browser in camelCase and names the two facts a view
//! must not blur:
//!
//! * `canContinue` — the run may move forward from some recorded point.
//! * `canRedo` (per point) — repeating that point's side effect is safe. A
//!   confirmed or outcome-unknown tool call is never redoable, even though the
//!   run may still continue past it.
//!
//! A missing log or a log with no readable record is `404`, the same answer
//! `GET /api/sessions/{id}` and `GET /api/sessions/{id}/goal` give. A line this
//! build cannot parse is skipped; a record whose `v` is newer than this build
//! refuses the whole log (`500 log_read_failed`), because guessing at it would
//! change the meaning of every other line.

use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use h_agent_agent::recovery::{recovery_preview, RecoveryPoint, RecoveryPreview};
use h_agent_core::{ErrorKind, Event};
use serde::{Deserialize, Serialize};

/// Why [`read`] could not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// There is no log at that path, or it holds no record this build can read.
    /// The route maps this to `404 not_found`, like every other session read.
    NotFound,
    /// The log is there but could not be read as a v1 log: unreadable bytes, or
    /// a record whose version this build does not know.
    Read,
}

/// One resumable point of the last turn, as the browser sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PointView {
    pub id: String,
    pub turn: u32,
    pub seq: u64,
    /// `planning`, `tool_dispatched`, `receipt`, `acceptance` or `turn`.
    pub stage: String,
    /// `completed`, `in_flight`, `unknown` or `allowed`.
    pub state: String,
    pub summary: String,
    /// The run may move forward from here.
    pub can_continue: bool,
    /// Repeating the side effect is safe; never true for a confirmed or
    /// outcome-unknown tool call.
    pub can_redo: bool,
}

/// The wire shape of the answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    pub session: String,
    /// The last turn that has no `turn/end` row, when one is open. Absent, not
    /// null, when every turn is closed — a present-but-null member would read
    /// as "this build does not answer the question".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_turn: Option<u32>,
    pub turn_ended: bool,
    /// True when the preview has a point the run may move forward from.
    pub can_continue: bool,
    pub points: Vec<PointView>,
}

/// Fold a list of events into the answer. Pure: no I/O, no clock, no lock.
#[cfg(test)]
pub fn report(events: &[Event]) -> Reply {
    view(&recovery_preview(events))
}

/// Read one session log and project its recovery preview.
///
/// The caller owns the path (`Server::session_path` builds it from a validated
/// id). This function opens the file for reading only; it never creates one,
/// appends nothing, and takes no lock.
pub fn read(path: &Path) -> Result<Reply, Problem> {
    let metadata = fs::metadata(path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            Problem::NotFound
        } else {
            Problem::Read
        }
    })?;
    if !metadata.is_file() {
        return Err(Problem::NotFound);
    }
    let file = fs::File::open(path).map_err(|_| Problem::Read)?;
    let mut events = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|_| Problem::Read)?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match Event::parse_line(line) {
            Ok(event) => {
                // `seq == 0` is not a record the store ever wrote; the goal and
                // activity routes drop it too.
                if event.seq == 0 {
                    continue;
                }
                events.push(event);
            }
            Err(error) if error.kind() == ErrorKind::UnsupportedVersion => {
                return Err(Problem::Read)
            }
            Err(_) => continue,
        }
    }
    if events.is_empty() {
        // A log with no record this build can read is "no such session"
        // everywhere else in this server, and two routes disagreeing about
        // whether a session exists is worse than agreeing about an empty file.
        return Err(Problem::NotFound);
    }
    Ok(view(&recovery_preview(&events)))
}

fn point(point: &RecoveryPoint) -> PointView {
    PointView {
        id: point.id.clone(),
        turn: point.turn,
        seq: point.seq,
        stage: point.stage.as_str().to_string(),
        state: point.state.as_str().to_string(),
        summary: point.summary.clone(),
        can_continue: point.can_continue,
        can_redo: point.can_redo,
    }
}

fn view(preview: &RecoveryPreview) -> Reply {
    Reply {
        session: preview.session.clone(),
        open_turn: preview.open_turn,
        turn_ended: preview.turn_ended,
        can_continue: preview.can_continue(),
        points: preview.points.iter().map(point).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_agent::tool::CODE_TOOL_NOT_STARTED;
    use h_agent_core::EventType;
    use serde_json::{json, Value};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    const SESSION: &str = "s_01jya7c9q3r5t7v9w1x3y5z7ab";

    fn event(seq: u64, turn: u32, step: u32, typ: EventType, payload: Value) -> Event {
        let mut event = Event::new(SESSION, typ, Some(payload));
        event.seq = seq;
        event.turn = turn;
        event.step = step;
        event
    }

    fn encoded(reply: &Reply) -> String {
        serde_json::to_string(reply).expect("encode reply")
    }

    #[test]
    fn a_planned_step_is_reported_as_in_flight_and_safe_to_resume() {
        let events = vec![
            event(1, 1, 0, EventType::TURN_START, json!({})),
            event(2, 1, 0, EventType::USER_MESSAGE, json!({ "text": "go" })),
            event(3, 1, 1, EventType::STEP_START, json!({ "index": 0 })),
        ];
        let reply = report(&events);
        assert_eq!(reply.open_turn, Some(1));
        assert!(!reply.turn_ended);
        assert!(reply.can_continue);
        assert_eq!(reply.points.len(), 1);
        let planned = &reply.points[0];
        assert_eq!(planned.stage, "planning");
        assert_eq!(planned.state, "in_flight");
        assert!(planned.can_continue);
        assert!(planned.can_redo);
        let wire = encoded(&reply);
        assert!(
            wire.contains(r#""openTurn":1"#),
            "open turn must stay a member: {wire}"
        );
        assert!(
            wire.contains(r#""canContinue":true"#),
            "camelCase booleans on the wire: {wire}"
        );
    }

    #[test]
    fn a_tool_call_without_a_result_is_unknown_and_not_redoable() {
        let events = vec![
            event(1, 2, 0, EventType::TURN_START, json!({})),
            event(2, 2, 1, EventType::STEP_START, json!({ "index": 0 })),
            event(
                3,
                2,
                1,
                EventType::TOOL_CALL,
                json!({ "callId": "call_1", "tool": "write_file" }),
            ),
            event(
                4,
                2,
                0,
                EventType::TURN_END,
                json!({ "reason": "interrupted" }),
            ),
        ];
        let reply = report(&events);
        assert_eq!(reply.open_turn, None);
        assert!(reply.turn_ended);
        assert!(reply.can_continue);
        let tool = reply
            .points
            .iter()
            .find(|point| point.id == "tool:call_1")
            .expect("the dispatched call is a point");
        assert_eq!(tool.stage, "tool_dispatched");
        assert_eq!(tool.state, "unknown");
        assert!(
            !tool.can_redo,
            "an unconfirmed side effect must not be redone"
        );
        assert!(tool.can_continue);
        let wire = encoded(&reply);
        assert!(
            !wire.contains("openTurn"),
            "closed turn has no openTurn: {wire}"
        );
    }

    #[test]
    fn a_failed_call_before_dispatch_is_allowed_to_retry() {
        let events = vec![
            event(1, 1, 0, EventType::TURN_START, json!({})),
            event(2, 1, 1, EventType::STEP_START, json!({ "index": 0 })),
            event(
                3,
                1,
                1,
                EventType::TOOL_CALL,
                json!({ "callId": "call_2", "tool": "bash" }),
            ),
            event(
                4,
                1,
                1,
                EventType::TOOL_RESULT,
                json!({ "callId": "call_2", "tool": "bash", "ok": false, "code": CODE_TOOL_NOT_STARTED }),
            ),
            event(5, 1, 0, EventType::TURN_END, json!({ "reason": "error" })),
        ];
        let reply = report(&events);
        let tool = reply
            .points
            .iter()
            .find(|point| point.id == "tool:call_2")
            .expect("the failed call is a point");
        assert_eq!(tool.state, "allowed");
        assert!(
            tool.can_redo,
            "a call that never dispatched is safe to retry"
        );
    }

    #[test]
    fn a_completed_turn_cannot_continue_and_lists_completed_points() {
        let events = vec![
            event(1, 1, 0, EventType::TURN_START, json!({})),
            event(2, 1, 1, EventType::STEP_START, json!({ "index": 0 })),
            event(
                3,
                1,
                1,
                EventType::TOOL_CALL,
                json!({ "callId": "call_3", "tool": "read_file" }),
            ),
            event(
                4,
                1,
                1,
                EventType::TOOL_RESULT,
                json!({ "callId": "call_3", "tool": "read_file", "ok": true }),
            ),
            event(5, 1, 1, EventType::STEP_END, json!({})),
            event(
                6,
                1,
                0,
                EventType::TURN_END,
                json!({ "reason": "completed" }),
            ),
        ];
        let reply = report(&events);
        assert!(reply.turn_ended);
        assert!(
            !reply.can_continue,
            "a finished turn offers no continuation"
        );
        let tool = reply
            .points
            .iter()
            .find(|point| point.id == "tool:call_3")
            .expect("the completed call is a point");
        assert_eq!(tool.state, "completed");
        assert!(!tool.can_redo, "a confirmed write is never redone");
    }

    // -----------------------------------------------------------------------
    // The file reader. A read-only route must never create the log it cannot
    // find, and a newer format must refuse the whole file rather than guess.
    // -----------------------------------------------------------------------

    static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

    struct TempLog(PathBuf);

    impl TempLog {
        fn new(label: &str) -> TempLog {
            TempLog(std::env::temp_dir().join(format!(
                "agent-recovery-route-{}-{}-{}.jsonl",
                label,
                std::process::id(),
                NEXT_FILE.fetch_add(1, Ordering::Relaxed)
            )))
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, events: &[Event]) -> &TempLog {
            let mut text = String::new();
            for (index, event) in events.iter().enumerate() {
                let mut record = event.clone();
                record.seq = index as u64 + 1;
                record.ts = 1_794_787_200_000 + index as i64;
                record.id = format!("{:032x}", index as u128 + 0xb2e0);
                text.push_str(&record.canonical().expect("canonical line"));
                text.push('\n');
            }
            fs::write(&self.0, text).expect("write log");
            self
        }

        fn append_raw(&self, text: &str) -> &TempLog {
            let mut existing = fs::read_to_string(&self.0).unwrap_or_default();
            existing.push_str(text);
            fs::write(&self.0, existing).expect("append raw");
            self
        }
    }

    impl Drop for TempLog {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn a_missing_log_is_not_found_and_is_still_missing() {
        let log = TempLog::new("missing");
        assert_eq!(read(log.path()), Err(Problem::NotFound));
        assert!(
            !log.path().exists(),
            "the route created {}",
            log.path().display()
        );
    }

    #[test]
    fn a_log_with_no_readable_record_is_not_found() {
        let log = TempLog::new("empty");
        log.append_raw("\nnot json\n{\"v\":1}\n");
        assert_eq!(read(log.path()), Err(Problem::NotFound));
    }

    #[test]
    fn a_future_version_record_refuses_the_whole_log() {
        let log = TempLog::new("future");
        log.append_raw(
            r#"{"v":99,"id":"00000000000000000000000000000001","ts":1,"session":"s_1","seq":1,"type":"session/start"}"#,
        );
        assert_eq!(read(log.path()), Err(Problem::Read));
    }

    #[test]
    fn a_bad_line_is_skipped_and_the_rest_still_answers() {
        let log = TempLog::new("badline");
        let events = vec![
            event(1, 1, 0, EventType::TURN_START, json!({})),
            event(2, 1, 1, EventType::STEP_START, json!({ "index": 0 })),
        ];
        log.write(&events);
        log.append_raw("{torn line\n");
        let reply = read(log.path()).expect("the healthy rows still fold");
        assert_eq!(reply.open_turn, Some(1));
        assert_eq!(reply.points.len(), 1);
        assert_eq!(reply.points[0].stage, "planning");
    }
}
