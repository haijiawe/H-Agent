//! The entry point of a turn, and the history its first step is built from.

use std::sync::atomic::Ordering;

use h_agent_core::{Error, EventType};
use h_agent_llm::Message;
use serde_json::json;

use crate::err::code_of;
use crate::history::{next_turn, open_turn};
use crate::payload::{clip_system, MAX_SYSTEM_BYTES};
use crate::payload::{
    model_selection, plan_mode, system_message, turn_end, turn_reason, turn_start_attempt,
    user_message_with_quote, STOP_END_TURN, STOP_ERROR, STOP_MAX_TOKENS,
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
        // A turn moves the phase on the record: `running` before the first
        // request, then back to whatever was there before (normally `idle`).
        // The session must exist before the phase row: `agent/status` is a
        // session-scoped event, and appending it first would suppress
        // `session/start`.
        if let Err(e) = self.ensure_session() {
            return (RunResult::default(), Some(e));
        }
        let previous = self.phase.load(Ordering::SeqCst);
        let _ = self.set_phase(PHASE_RUNNING, true);
        let initial = vec![(
            text.to_string(),
            user_message_with_quote(text, self.opt.quote).1,
        )];
        let out = self.run_adopted(initial, system_override, false, &[]);
        let _ = self.set_phase(previous, true);
        out
    }

    /// One turn whose opening user messages were claimed from the resident
    /// inbox (next-step batch followed by the next-turn head). The caller owns
    /// the running phase for the whole driver.
    pub(super) fn run_claimed(
        &self,
        claimed: &[(crate::inbox::Target, crate::inbox::Msg)],
    ) -> (RunResult, Option<Error>) {
        let initial: Vec<(String, serde_json::Value)> = claimed
            .iter()
            .map(|(target, msg)| {
                let payload = match target {
                    crate::inbox::Target::NextStep => json!({
                        "text": msg.text,
                        "steering": true,
                    }),
                    crate::inbox::Target::NextTurn => {
                        let mut payload = user_message_with_quote(&msg.text, None).1;
                        if let Some(plan) = msg.plan {
                            payload["plan"] = json!(plan);
                        }
                        if !msg.attachments.is_empty() {
                            payload["attachments"] = json!(msg.attachments);
                        }
                        payload
                    }
                };
                (msg.text.clone(), payload)
            })
            .collect();
        let messages: Vec<crate::inbox::Msg> = claimed.iter().map(|(_, msg)| msg.clone()).collect();
        // A web prompt carries its plan flag on the message rather than on the
        // process. Apply it for this claimed turn only, then put the session
        // default back so the next turn does not inherit a mode nobody chose.
        let queued_plan = claimed.iter().rev().find_map(|(target, msg)| match target {
            crate::inbox::Target::NextTurn => msg.plan,
            crate::inbox::Target::NextStep => None,
        });
        let previous_plan = self.plan_mode();
        if let Some(plan) = queued_plan {
            self.set_plan_mode(plan);
        }
        let out = self.run_adopted(initial, None, true, &messages);
        if let Some(plan) = queued_plan {
            // An approved `exit_plan_mode` already turned plan mode off and
            // wrote that row; do not flip it back to the one-turn override.
            if self.plan_mode() == plan {
                self.set_plan_mode(previous_plan);
                // The turn boundary wrote `plan_mode(plan)` into the log so a
                // restart during the turn reads the right mode. Put the log back
                // when the one-message override ends; otherwise a later reader
                // would keep showing a plan session nobody asked to keep.
                if plan != previous_plan {
                    let _ = self.emit(0, 0, plan_mode(previous_plan, Some(plan)));
                }
            }
        }
        out
    }

    /// The body of one turn. Split out so the phase is restored at exactly one
    /// place instead of at every early return.
    fn run_adopted(
        &self,
        initial: Vec<(String, serde_json::Value)>,
        system_override: Option<&str>,
        from_resident: bool,
        claimed: &[crate::inbox::Msg],
    ) -> (RunResult, Option<Error>) {
        let composed = self.system_prompt();
        let system = system_override.unwrap_or(&composed);
        if let Err(e) = self.ensure_session() {
            return (RunResult::default(), Some(e));
        }
        let mut snap = match self.snapshot() {
            Ok(s) => s,
            Err(e) => return (RunResult::default(), Some(e)),
        };
        self.ensure_session_start_hook(&snap);
        // The model boundary, written before anything this turn appends. A
        // session-scoped fact (turn 0): which model was in force is not a
        // property of a turn, and a host rebuilt against another model must be
        // visible as such — `session/start` keeps naming the model the session
        // was born with. The projection folds this row back into the snapshot,
        // so a second turn on the same model writes nothing.
        let selected = self.selection().model;
        if !selected.is_empty() && snap.model != selected {
            if let Err(e) = self.emit(0, 0, model_selection(&selected, &snap.model)) {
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
        if !from_resident && self.opt.prompt_recorded {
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
            // DSH announces the claimed inbox batch after opening the turn and
            // before the step starts; the payload carries the owning turn.
            for msg in claimed {
                self.emit_inbox_claimed(msg, turn);
            }
            // user/message is deferred until pre-step admits the first step: a
            // rejected pre-step closes the turn blocked without leaving a user
            // row for a prompt the model never saw.
        }

        // The prompt this run actually leads with, when the caller passed one
        // that differs from the configured body. `session/system` stays the
        // configured prompt; this row is the exception, and it is written before
        // the first request so the order of the log matches the order of events.
        // Identical bodies are recorded once per process: quoting the same text
        // every turn would bury the rows that did change.
        if !system.is_empty() && system != self.opt.system {
            let changed = match self.last_system.lock() {
                Ok(guard) => guard.as_str() != system,
                Err(poisoned) => poisoned.into_inner().as_str() != system,
            };
            if changed {
                let (kept, truncated) = clip_system(system, MAX_SYSTEM_BYTES);
                if let Err(e) = self.emit(turn, 0, system_message(&kept, system.len(), truncated)) {
                    return (RunResult::default(), Some(e));
                }
                let mut slot = match self.last_system.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                *slot = system.to_string();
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
            for (text, payload) in &initial {
                let mut message = Message::user(text);
                if let (Some(hook), Some(attachments)) = (
                    self.opt.attachments.as_ref(),
                    payload
                        .get("attachments")
                        .and_then(serde_json::Value::as_array),
                ) {
                    if !attachments.is_empty() {
                        let projected = h_agent_session::projection::Message {
                            kind: h_agent_session::projection::MESSAGE_USER.to_string(),
                            attachments: attachments
                                .iter()
                                .filter_map(|value| serde_json::from_value(value.clone()).ok())
                                .collect(),
                            ..Default::default()
                        };
                        let parts = hook(&projected);
                        if !parts.is_empty() {
                            message = message.with_parts(parts);
                        }
                    }
                }
                history.push(message);
            }
        }

        // Auto-compaction runs in the first step after pre-step admits it and the
        // user message is on the log, so rebuilding history from the snapshot
        // keeps the prompt that triggered compaction in the request.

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
            pending_user: if adopted {
                Vec::new()
            } else {
                initial
                    .iter()
                    .map(|(_, payload)| (0, payload.clone()))
                    .collect()
            },
            preclaimed_first: from_resident,
            context_warned: false,
            sources: None,
        };
        let mut steps = self.steps(turn, 0, &mut history, &mut flags, &mut pruned, system);
        let mut max_tokens_sticky = steps.stop == STOP_MAX_TOKENS;
        loop {
            if steps.error.is_some()
                || (steps.stop != STOP_END_TURN && steps.stop != STOP_MAX_TOKENS)
            {
                break;
            }
            // A next-step message that arrived while the model was finishing
            // keeps the same turn open: it is claimed at the top of the next
            // step, and the turn only gets to consult `turn-stopping` when no
            // queued steering exists.
            let has_next_step = self
                .pending()
                .map(|pending| !pending.next_step.is_empty())
                .unwrap_or(false);
            if has_next_step {
                let next = self.steps(
                    turn,
                    steps.count,
                    &mut history,
                    &mut flags,
                    &mut pruned,
                    system,
                );
                if next.stop == STOP_MAX_TOKENS {
                    max_tokens_sticky = true;
                }
                merge_steps(&mut steps, next);
                if max_tokens_sticky && steps.stop == STOP_END_TURN {
                    steps.stop = STOP_MAX_TOKENS;
                }
                continue;
            }
            if !self.opt.dispatch.is_empty() {
                let payload = json!({
                    "turn": turn,
                    "steps": steps.count,
                    "reason": turn_reason(steps.stop),
                });
                let view = crate::dispatch::EventView::named(
                    "agent/turn-stopping",
                    turn,
                    0,
                    Some(&payload),
                );
                self.opt.dispatch.serial(&view);
                let queued_after = self
                    .pending()
                    .map(|pending| !pending.next_step.is_empty())
                    .unwrap_or(false);
                if queued_after {
                    let next = self.steps(
                        turn,
                        steps.count,
                        &mut history,
                        &mut flags,
                        &mut pruned,
                        system,
                    );
                    if next.stop == STOP_MAX_TOKENS {
                        max_tokens_sticky = true;
                    }
                    merge_steps(&mut steps, next);
                    if max_tokens_sticky && steps.stop == STOP_END_TURN {
                        steps.stop = STOP_MAX_TOKENS;
                    }
                    continue;
                }
            }
            if self.opt.hooks.is_empty() {
                break;
            }
            let steers =
                match self
                    .opt
                    .hooks
                    .run_turn_stopping(turn, steps.count, turn_reason(steps.stop))
                {
                    Ok(steers) => steers,
                    Err(e) => {
                        self.record_error(e.message(), crate::hooks::CODE_HOOK_FAILED, false);
                        steps.error = Some(e);
                        steps.stop = STOP_ERROR;
                        break;
                    }
                };
            if steers.is_empty() {
                break;
            }
            let mut emit_failed = None;
            for text in steers {
                let payload = json!({
                    "text": text,
                    "steering": true,
                    "source": {"kind": "turn-stopping", "form": "steer"},
                });
                if let Err(e) =
                    self.emit(turn, steps.count as u32, (EventType::USER_MESSAGE, payload))
                {
                    emit_failed = Some(e);
                    break;
                }
                history.push(Message::user(&text));
            }
            if let Some(e) = emit_failed {
                self.record_error(e.message(), code_of(&e), false);
                steps.error = Some(e);
                steps.stop = STOP_ERROR;
                break;
            }
            flags.repeats.reset();
            let next = self.steps(
                turn,
                steps.count,
                &mut history,
                &mut flags,
                &mut pruned,
                system,
            );
            if next.stop == STOP_MAX_TOKENS {
                max_tokens_sticky = true;
            }
            merge_steps(&mut steps, next);
            if max_tokens_sticky && steps.stop == STOP_END_TURN {
                steps.stop = STOP_MAX_TOKENS;
            }
        }
        let final_answer = steps.final_answer.clone();
        // `steps.text` is the accumulated transcript of every assistant message,
        // which is the right shape for a partial reply but the wrong shape for a
        // final answer. The evaluator needs only the last assistant text this turn;
        // compaction can shorten the history below the turn's original start,
        // so `StepsOut` tracks that text as the steps run instead of slicing here.
        let last_text = steps.last_text.clone();
        let reason = turn_reason(steps.stop);
        // Before `turn/end` settles a claim, an error/cancel path returns the
        // batch it never opened. A blocked pre-step does not return it.
        if reason == crate::payload::TURN_ERROR || reason == crate::payload::TURN_CANCELLED {
            let _ = self.return_claims();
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

/// Fold another batch of steps into the turn's running totals.
fn merge_steps(steps: &mut StepsOut, next: StepsOut) {
    let next_last = next.last_text;
    steps.count = next.count;
    steps.stop = next.stop;
    steps.text.push_str(&next.text);
    if !next_last.is_empty() {
        steps.last_text = next_last;
    }
    steps.final_answer = next.final_answer;
    steps.error = next.error;
}
