//! The entry point of a turn, and the history its first step is built from.

use std::sync::atomic::Ordering;

use agent_evolution_core::{Error, EventType};
use agent_evolution_llm::Message;
use serde_json::json;

use crate::history::{next_turn, open_turn};
use crate::payload::{clip_system, MAX_SYSTEM_BYTES};
use crate::payload::{
    model_selection, plan_mode, system_message, turn_end, turn_reason, turn_start_attempt,
    user_message_with_quote,
};

use super::*;

impl Agent {
    /// Run one user turn. The optional error accompanies (never replaces) the
    /// result: a cancelled or failed turn still carries its partial text and
    /// reason, and the `turn/end` event is always written.
    pub fn run(&self, text: &str) -> (RunResult, Option<Error>) {
        self.run_with_system(text, None)
    }

    /// Run one turn with a system prompt that applies to this run only.
    ///
    /// `None` keeps the configured `Options.system`. The resident web host
    /// deliberately uses that configured prompt for every turn so a
    /// post-turn memory write cannot rewrite the cached system prefix; this
    /// seam remains for callers that genuinely need a one-run prompt.
    pub fn run_with_system(
        &self,
        text: &str,
        system_override: Option<&str>,
    ) -> (RunResult, Option<Error>) {
        // The phase moves in memory only, not on the log: a resident loop's
        // liveness is not part of a session's history, and writing two rows per
        // turn would put a diagnostic in every golden file for no reader's
        // benefit. run_maintenance is the one caller that does record a phase,
        // because there the phase is the whole point.
        let previous = self.phase.swap(PHASE_RUNNING, Ordering::SeqCst);
        let out = self.run_adopted(text, system_override);
        self.phase.store(previous, Ordering::SeqCst);
        out
    }

    /// The body of one turn. Split out so the phase is restored at exactly one
    /// place instead of at every early return.
    pub(super) fn run_adopted(
        &self,
        text: &str,
        system_override: Option<&str>,
    ) -> (RunResult, Option<Error>) {
        let system = system_override.unwrap_or(&self.opt.system);
        if let Err(e) = self.ensure_session() {
            return (RunResult::default(), Some(e));
        }
        let mut snap = match self.snapshot() {
            Ok(s) => s,
            Err(e) => return (RunResult::default(), Some(e)),
        };
        // The model boundary, written before anything this turn appends. A
        // session-scoped fact (turn 0): which model was in force is not a
        // property of a turn, and a host rebuilt against another model must be
        // visible as such — `session/start` keeps naming the model the session
        // was born with. The projection folds this row back into the snapshot,
        // so a second turn on the same model writes nothing.
        if !self.opt.model.is_empty() && snap.model != self.opt.model {
            if let Err(e) = self.emit(0, 0, model_selection(&self.opt.model, &snap.model)) {
                return (RunResult::default(), Some(e));
            }
        }
        // Plan mode is read once, at this same boundary, so the row and the
        // behaviour it explains are the same decision. Written only when it
        // moves: `Some(false)` over `None` is not a change a reader needs (a log
        // that never mentions plan mode means it was never on), but turning it
        // off after a recorded `true` must be written or the log keeps claiming
        // a read-only session.
        let plan = self.plan_mode();
        if snap.plan != Some(plan) && (snap.plan.is_some() || plan) {
            if let Err(e) = self.emit(0, 0, plan_mode(plan, snap.plan)) {
                return (RunResult::default(), Some(e));
            }
        }
        let mut turn = next_turn(&snap);

        // PromptRecorded: adopt the turn the HTTP layer already opened instead
        // of writing turn/start + user/message a second time.
        let mut adopted = false;
        if self.opt.prompt_recorded {
            let open = open_turn(&snap);
            if open != 0 {
                turn = open;
                adopted = true;
            }
        }
        if !adopted {
            if let Err(e) = self.emit(
                turn,
                0,
                turn_start_attempt(turn, self.opt.turn_attempt, self.opt.retry_of),
            ) {
                return (RunResult::default(), Some(e));
            }
            if let Err(e) = self.emit(turn, 0, user_message_with_quote(text, self.opt.quote)) {
                return (RunResult::default(), Some(e));
            }
        }

        // The prompt this run actually leads with, when the caller passed one
        // that differs from the configured body. `session/system` stays the
        // configured prompt; this row is the exception, and it is written before
        // the first request so the order of the log matches the order of events.
        // Identical bodies are recorded once per process: quoting the same text
        // every turn would bury the rows that did change.
        if let Some(body) =
            system_override.filter(|body| !body.is_empty() && *body != self.opt.system)
        {
            let changed = match self.last_system.lock() {
                Ok(guard) => guard.as_str() != body,
                Err(poisoned) => poisoned.into_inner().as_str() != body,
            };
            if changed {
                let (kept, truncated) = clip_system(body, MAX_SYSTEM_BYTES);
                if let Err(e) = self.emit(turn, 0, system_message(&kept, body.len(), truncated)) {
                    return (RunResult::default(), Some(e));
                }
                let mut slot = match self.last_system.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                *slot = body.to_string();
            }
        }

        // Trimming happens on the snapshot, before any builder sees it: every
        // wrapper above `to_llm_messages` and every hook downstream then agree
        // on one history. The original tool result stays on the log; the
        // replacement is written as `compaction/prune`, so a replay sends the
        // model the same shortened history this request used.
        let mut pruned = match self.prune_snapshot(&mut snap) {
            Ok(pruned) => pruned,
            Err(e) => return (RunResult::default(), Some(e)),
        };
        let mut history = match self.build_history(&snap, system, turn, true) {
            Ok(history) => history,
            Err(e) => return (RunResult::default(), Some(e)),
        };
        if !adopted {
            history.push(Message::user(text));
        }

        // Auto-compaction normally happens at a turn boundary: the summary
        // clears the projection's message list, so it is safe only while the
        // history in hand is about to be rebuilt anyway. A request that overflows
        // after the turn started gets one retry inside `step`, after the previous
        // tool round has closed and before any request is sent; no call is in
        // flight there. The step loop never compacts while a tool call is running.
        if let Err(e) = self.compact_if_needed(&mut history, &mut pruned, system) {
            return (RunResult::default(), Some(e));
        }

        // The repetition reminder is derived here rather than recorded: the log
        // already says which calls happened, in what order, so the same scan over
        // the same records rebuilds the same reminders after a restart (I1).
        //
        // The plan flag is read once, at the turn boundary: a mode that changed
        // halfway through a turn would mean the model was told one thing and
        // faced another. Both facts live in one struct because they travel
        // together through the step functions.
        let mut flags = TurnFlags {
            repeats: crate::repeat::annotate(&mut history),
            plan: self.plan_mode(),
            context_warned: false,
            sources: None,
        };
        let steps = self.steps(turn, &mut history, &mut flags, &mut pruned, system);
        let final_answer = steps.final_answer.clone();
        // `steps.text` is the accumulated transcript of every assistant message,
        // which is the right shape for a partial reply but the wrong shape for a
        // final answer. The evaluator needs only the last assistant text this turn;
        // compaction can shorten the history below the turn's original start,
        // so `StepsOut` tracks that text as the steps run instead of slicing here.
        let last_text = steps.last_text.clone();
        let reason = turn_reason(steps.stop);
        // Serial listeners run at the boundary between the last step and the
        // turn's own close: this is the one place a listener may need to finish
        // something that must happen before the turn is over.
        if !self.opt.dispatch.is_empty() {
            let stopping = json!({"reason": reason, "steps": steps.count});
            let view =
                crate::dispatch::EventView::new(&EventType::TURN_END, turn, 0, Some(&stopping));
            self.opt.dispatch.serial(&view);
        }
        // A cancelled turn records why, when the token knows. The operator
        // stopping a turn and an owner being disposed are both `cancelled`, and
        // telling them apart afterwards is the whole point of the member.
        let cancelled_by = self.opt.cancel.cause_str();
        // endErr only overrides err when err is nil (Go parity).
        let end_res = self.emit(turn, 0, turn_end(reason, steps.count, cancelled_by));
        // The boundary the grouped flush waits for. Everything this turn
        // appended — including `turn/end` — reaches the device here or the turn
        // is not reported as complete; a power cut can then cost an unfinished
        // turn, never a finished one.
        let durable = self.opt.log.sync();
        let error = match steps.error {
            Some(e) => Some(e),
            None => end_res.err().or_else(|| durable.err()),
        };
        (
            RunResult {
                turn,
                steps: steps.count,
                text: steps.text,
                last_text,
                final_answer,
                reason,
            },
            error,
        )
    }
}
