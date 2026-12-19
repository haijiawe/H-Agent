//! The browser approval bridge: wait for a decision, or ask in the transcript.

use super::*;

/// Answers one approval by polling the session log for the decision the HTTP
/// handler appended for a browser click (`decidedBy: user`).
pub(super) struct WebApprover {
    pub(super) path: PathBuf,
    pub(super) cancel: h_agent_agent::Cancel,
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
        // The server owns the deadline (`timeoutMs` on the request row) and
        // appends the deny itself, so a card the person is interacting with can
        // hold the timer without this poll loop timing out underneath it.
        loop {
            if self.cancel.is_cancelled() {
                return Err("cancelled: web approval interrupted".to_string());
            }
            match watcher.poll_approval(&req.approval_id) {
                Ok(Some(decision)) => return Ok(decision.decision == decision::ALLOW),
                Ok(None) => {}
                Err(e) => return Err(format!("error: {e}")),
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
    pub(super) cancel: h_agent_agent::Cancel,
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
                "target": h_agent_tool::call_target(&req.call),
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

        // The server owns the deadline from `timeoutMs`; a held card simply
        // keeps waiting for the decision the HTTP handler appends.
        loop {
            if self.cancel.is_cancelled() {
                return Err("cancelled: web approval interrupted".to_string());
            }
            match watcher.poll_approval(&id) {
                Ok(Some(decision)) => return Ok(decision.decision == decision::ALLOW),
                Ok(None) => {}
                Err(e) => return Err(format!("error: {e}")),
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
    pub(super) cancel: h_agent_agent::Cancel,
    pub(super) calls: crate::chat::CallLocator,
}

impl WebAsker {
    /// Write the question card and return its id plus a watcher opened before
    /// the append, so a click that lands immediately cannot be missed.
    fn deliver(
        &self,
        request: &h_agent_tool::AskRequest,
        timed: Option<u64>,
    ) -> std::result::Result<(String, DecisionWatcher), String> {
        let id = crate::chat::approval_id()?;
        let (turn, step) = self.calls.locate(&request.call.id);
        let args = if request.call.args.is_null() {
            json!({})
        } else {
            request.call.args.clone()
        };
        let mut payload = json!({
            "approvalId": id,
            "callId": request.call.id,
            "tool": request.call.name,
            "args": args,
            "reason": request.question,
            "kind": "question",
        });
        match timed {
            // A timed question is never auto-denied by the server: it stays
            // pending until the person answers, and the foreground wait gives
            // up on its own schedule (waitMs) while the card remains.
            Some(wait_ms) => {
                payload["timed"] = json!(true);
                payload["waitMs"] = json!(wait_ms);
                payload["timeoutMs"] = json!(0);
            }
            None => {
                payload["timeoutMs"] = json!(APPROVAL_TIMEOUT.as_millis() as u64);
            }
        }
        let event = crate::chat::step_event(
            &self.session,
            turn,
            step,
            EventType::APPROVAL_REQUEST,
            payload,
        );
        let watcher = DecisionWatcher::new(&self.path);
        self.log
            .append(&event)
            .map_err(|e| e.message().to_string())?;
        Ok((id, watcher))
    }

    fn poll_answer(
        &self,
        id: &str,
        watcher: &mut DecisionWatcher,
        deadline: Option<std::time::Instant>,
    ) -> std::result::Result<h_agent_tool::AskOutcome, String> {
        loop {
            if self.cancel.is_cancelled() {
                return Err("cancelled: the question was not answered".to_string());
            }
            match watcher.poll_approval(id) {
                Ok(Some(decision)) => {
                    if decision.decision == decision::ALLOW {
                        return Ok(h_agent_tool::AskOutcome::Answered(
                            decision.note.unwrap_or_default(),
                        ));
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
            if let Some(deadline) = deadline {
                if std::time::Instant::now() >= deadline {
                    return Ok(h_agent_tool::AskOutcome::Pending);
                }
            }
            thread::sleep(APPROVAL_POLL);
        }
    }
}

impl h_agent_tool::Asker for WebAsker {
    fn ask(&self, request: h_agent_tool::AskRequest) -> std::result::Result<String, String> {
        let (id, mut watcher) = self.deliver(&request, None)?;
        // The server owns the deadline from `timeoutMs`: when it passes, the
        // server appends a deny with `decidedBy: "timeout"` and this loop sees
        // it like any other decision. Holding the card cancels that timer.
        match self.poll_answer(&id, &mut watcher, None)? {
            h_agent_tool::AskOutcome::Answered(answer) => Ok(answer),
            h_agent_tool::AskOutcome::Pending => Err("the question is still pending".to_string()),
        }
    }

    fn ask_timed(
        &self,
        request: h_agent_tool::AskRequest,
        wait_ms: u64,
    ) -> std::result::Result<h_agent_tool::AskOutcome, String> {
        let (id, mut watcher) = self.deliver(&request, Some(wait_ms))?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
        self.poll_answer(&id, &mut watcher, Some(deadline))
    }
}
