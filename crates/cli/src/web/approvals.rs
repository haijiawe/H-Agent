//! The browser approval bridge: wait for a decision, or ask in the transcript.

use super::*;

/// Answers one approval by polling the session log for the decision the HTTP
/// handler appended for a browser click (`decidedBy: user`).
pub(super) struct WebApprover {
    pub(super) path: PathBuf,
    pub(super) cancel: haijiawe_agent::Cancel,
}

impl Approver for WebApprover {
    fn approve(&self, req: ApprovalRequest) -> std::result::Result<bool, String> {
        if req.approval_id.is_empty() {
            return Err(
                "error: web approval has no approval id; the request row was not recorded"
                    .to_string(),
            );
        }
        let mut watcher = DecisionWatcher::new(&self.path);
        let deadline = Instant::now() + APPROVAL_TIMEOUT;
        loop {
            if self.cancel.is_cancelled() {
                return Err("cancelled: web approval interrupted".to_string());
            }
            match watcher.poll_approval(&req.approval_id) {
                Ok(Some(decision)) => return Ok(decision.decision == decision::ALLOW),
                Ok(None) => {}
                Err(e) => return Err(format!("error: {e}")),
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "timeout: no decision in {}s",
                    APPROVAL_TIMEOUT.as_secs()
                ));
            }
            thread::sleep(APPROVAL_POLL);
        }
    }

    fn records_own_decision(&self) -> bool {
        // The HTTP handler appends the decision for a browser click. The CLI must
        // not write a second one on a real answer; only the failure path is ours.
        true
    }
}

/// Answers a subagent's approval in the parent session's browser card.
///
/// The parent executor already owns the card-writing `RecordingApprover`; a
/// child call has a different call id and no card of its own, so this approver
/// writes the request itself into the parent log, then waits for the decision
/// the HTTP handler appends. It is intentionally not wrapped in another
/// `RecordingApprover`: that would write the same request twice.
pub(super) struct WebChildApprover {
    pub(super) log: Arc<dyn EventLog>,
    pub(super) session: String,
    pub(super) path: PathBuf,
    pub(super) cancel: haijiawe_agent::Cancel,
}

impl Approver for WebChildApprover {
    fn approve(&self, req: ApprovalRequest) -> std::result::Result<bool, String> {
        let id = crate::chat::approval_id()?;
        let args = if req.call.args.is_null() {
            json!({})
        } else {
            req.call.args.clone()
        };
        let event = crate::chat::step_event(
            &self.session,
            open_turn(&self.log),
            0,
            EventType::APPROVAL_REQUEST,
            json!({
                "approvalId": id,
                "callId": req.call.id,
                "tool": req.call.name,
                "args": args,
                "target": haijiawe_tool::call_target(&req.call),
                "reason": req.reason,
                "from": "subagent",
                "timeoutMs": APPROVAL_TIMEOUT.as_millis() as u64,
            }),
        );
        // Open the tail before writing the request. A browser click can land as
        // soon as the event is visible, and a watcher created afterwards would
        // start past that decision and wait for a click that already happened.
        let mut watcher = DecisionWatcher::new(&self.path);
        self.log
            .append(&event)
            .map_err(|e| e.message().to_string())?;

        let deadline = Instant::now() + APPROVAL_TIMEOUT;
        loop {
            if self.cancel.is_cancelled() {
                return Err("cancelled: web approval interrupted".to_string());
            }
            match watcher.poll_approval(&id) {
                Ok(Some(decision)) => return Ok(decision.decision == decision::ALLOW),
                Ok(None) => {}
                Err(e) => return Err(format!("error: {e}")),
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "timeout: no decision in {}s",
                    APPROVAL_TIMEOUT.as_secs()
                ));
            }
            thread::sleep(APPROVAL_POLL);
        }
    }

    fn records_own_decision(&self) -> bool {
        // The HTTP handler writes the decision when the person clicks.
        true
    }
}

/// The turn a child approval belongs to. A child runs inside the parent's open
/// turn; using that number keeps `turn/end` able to retire the pending card.
/// If the log cannot be read, zero is the honest "not located" value.
pub(super) fn open_turn(log: &Arc<dyn EventLog>) -> u32 {
    let Ok(events) = log.read_all() else {
        return 0;
    };
    let mut open = 0;
    for event in events {
        if event.typ == EventType::TURN_START.as_str() {
            open = event.turn;
        } else if event.typ == EventType::TURN_END.as_str() && event.turn == open {
            open = 0;
        }
    }
    open
}

/// Asks the browser a question and waits for the answer.
///
/// A question travels the same road as an approval: an `approval/request` is
/// appended before anybody is asked, the HTTP layer folds it into the session's
/// pending approval, and the human's answer arrives as `approval/decision` with
/// the text in `note`. Reusing that road is deliberate — a question and a
/// permission request are the same fact from the loop's side (the turn is
/// blocked on a person), and a second event pair just for questions would need
/// its own projection, route, and UI for the same block.
pub(super) struct WebAsker {
    pub(super) log: Arc<dyn EventLog>,
    pub(super) session: String,
    pub(super) path: PathBuf,
    pub(super) cancel: haijiawe_agent::Cancel,
    pub(super) calls: crate::chat::CallLocator,
}

impl haijiawe_tool::Asker for WebAsker {
    fn ask(&self, request: haijiawe_tool::AskRequest) -> std::result::Result<String, String> {
        let id = crate::chat::approval_id()?;
        let (turn, step) = self.calls.locate(&request.call.id);
        let args = if request.call.args.is_null() {
            json!({})
        } else {
            request.call.args.clone()
        };
        // "kind": "question" is what tells the browser to render a text answer
        // rather than allow/deny. An approval that is a question and an approval
        // that is a permission differ in what the human is being asked, and that
        // difference has to survive the log.
        let event = crate::chat::step_event(
            &self.session,
            turn,
            step,
            EventType::APPROVAL_REQUEST,
            json!({
                "approvalId": id,
                "callId": request.call.id,
                "tool": request.call.name,
                "args": args,
                "reason": request.question,
                "kind": "question",
            }),
        );
        self.log
            .append(&event)
            .map_err(|e| e.message().to_string())?;

        let mut watcher = DecisionWatcher::new(&self.path);
        let deadline = Instant::now() + APPROVAL_TIMEOUT;
        loop {
            if self.cancel.is_cancelled() {
                return Err("cancelled: the question was not answered".to_string());
            }
            match watcher.poll_approval(&id) {
                Ok(Some(decision)) => {
                    if decision.decision == decision::ALLOW {
                        return Ok(decision.note.unwrap_or_default());
                    }
                    return Err(match decision.note {
                        Some(note) if !note.trim().is_empty() => {
                            format!("the user did not answer: {note}")
                        }
                        _ => "the user did not answer".to_string(),
                    });
                }
                Ok(None) => {}
                Err(e) => return Err(format!("error: {e}")),
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "no answer in {}s; ask again or continue without it",
                    APPROVAL_TIMEOUT.as_secs()
                ));
            }
            thread::sleep(APPROVAL_POLL);
        }
    }
}
