//! One step: the provider request, the retry boundary, and where the turn stops.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use h_agent_core::{Error, EventType};
use h_agent_llm::{Message, Request};
use serde_json::{json, Map, Value};

use crate::err::{cancelled_error, code_of, is_cancelled, refusal_error};
use crate::hooks::CODE_HOOK_DENIED;
use crate::payload::{
    developer_message, llm_call, request_context, request_header, step_end, step_start,
    usage_payload, RequestFacts, CODE_CONTEXT_OVERFLOW, STOP_BLOCKED, STOP_CANCELLED, STOP_EMPTY,
    STOP_END_TURN, STOP_ERROR, STOP_MAX_TOKENS, STOP_TOOL_USE,
};
use crate::tool::{ToolAdmission, ToolCatalog};

use super::*;

impl Agent {
    pub(super) fn steps(
        &self,
        turn: u32,
        start: usize,
        history: &mut Vec<Message>,
        flags: &mut TurnFlags,
        pruned: &mut Pruned,
        system: &str,
    ) -> StepsOut {
        let mut text = String::new();
        let mut last_text = String::new();
        // A pre-step reject before `step/start` does not consume a step, so the
        // loop reports the same count and lets the resident caller requeue.
        for index in start..self.opt.max_steps {
            if self.opt.cancel.is_cancelled() {
                return StepsOut {
                    count: index,
                    stop: STOP_CANCELLED,
                    text,
                    last_text,
                    final_answer: None,
                    error: Some(cancelled_error()),
                };
            }
            // The shared run budget is acquired before anything else in the
            // step: a cancelled, expired or exhausted run never opens another
            // provider request. The lease lives until this iteration ends, so
            // an unreported step is still charged conservatively.
            let _budget_lease = if let Some(budget) = &self.opt.run_budget {
                match budget.try_call(&self.opt.cancel, self.opt.run_budget_step_cost) {
                    Ok(lease) => Some(lease),
                    Err(denial) => {
                        if let crate::run_budget::BudgetDenial::Deadline = denial {
                            // A deadline is the harness stopping the turn, not
                            // the operator: record it as a timeout cancellation.
                            self.opt.cancel.cancel_with(crate::cancel::Cause::Timeout);
                            return StepsOut {
                                count: index,
                                stop: STOP_CANCELLED,
                                text,
                                last_text,
                                final_answer: None,
                                error: Some(cancelled_error()),
                            };
                        }
                        if denial.is_cancelled() {
                            return StepsOut {
                                count: index,
                                stop: STOP_CANCELLED,
                                text,
                                last_text,
                                final_answer: None,
                                error: Some(cancelled_error()),
                            };
                        }
                        let msg = denial.message();
                        let code = denial.code();
                        self.record_error(&msg, code, false);
                        return StepsOut {
                            count: index,
                            stop: STOP_ERROR,
                            text,
                            last_text,
                            final_answer: None,
                            error: Some(refusal_error(msg, code)),
                        };
                    }
                }
            } else {
                None
            };
            // Pre-step barrier: every record the preceding step committed must
            // survive a crash before the next request is derived from it.
            if let Err(err) = self.durability_checkpoint("step") {
                self.record_error(err.message(), "durability_checkpoint", false);
                return StepsOut {
                    count: index,
                    stop: STOP_ERROR,
                    text,
                    last_text,
                    final_answer: None,
                    error: Some(err),
                };
            }
            // Steering, two ways, in that order.
            //
            // First the durable queue: a `next-step` row was written by someone
            // who may not be this process at all, so claiming it here and
            // recording what the model saw is the only way the delivery can
            // survive a restart. The row becomes a `user/message` with
            // `steering: true`, which is also what the next turn rebuilds
            // history from — so a steered prompt is not a one-turn ghost.
            //
            // Then the in-memory hook, kept for callers that push text they
            // already recorded themselves (the HTTP layer does this). It stays
            // history-only, as it always was.
            if index > 0 || !flags.preclaimed_first {
                let claimed = match self.claim_batch(false) {
                    Ok(claimed) => claimed,
                    Err(e) => {
                        return StepsOut {
                            count: index,
                            stop: STOP_ERROR,
                            text,
                            last_text,
                            final_answer: None,
                            error: Some(e),
                        }
                    }
                };
                for (_, msg) in &claimed {
                    self.emit_inbox_claimed(msg, turn);
                }
                for (_, msg) in claimed {
                    if msg.text.trim().is_empty() {
                        continue;
                    }
                    flags.pending_user.push((
                        if index == 0 { 0 } else { index as u32 },
                        json!({"text": msg.text, "steering": true}),
                    ));
                    history.push(Message::user(&msg.text));
                    flags.repeats.reset();
                }
            }
            if index > 0 {
                if let Some(steer) = &self.opt.steering {
                    for s in steer() {
                        if !s.trim().is_empty() {
                            history.push(Message::user(s));
                            // A steering message is a new instruction: the same
                            // signal that clears the counts on a rebuilt history.
                            flags.repeats.reset();
                        }
                    }
                }
            }

            let step_no = index as u32; // 0-based payload index, same as step()
            let out = self.step(turn, step_no, history, flags, pruned, system);
            if !out.opened_step {
                if out.stop == STOP_BLOCKED {
                    return StepsOut {
                        count: index,
                        stop: STOP_BLOCKED,
                        text,
                        last_text,
                        final_answer: None,
                        error: None,
                    };
                }
                if out.stop == STOP_EMPTY {
                    return StepsOut {
                        count: index,
                        stop: STOP_END_TURN,
                        text,
                        last_text,
                        final_answer: None,
                        error: None,
                    };
                }
                return StepsOut {
                    count: index,
                    stop: STOP_ERROR,
                    text,
                    last_text,
                    final_answer: None,
                    error: out.error,
                };
            }
            if !out.text.trim().is_empty() {
                last_text = out.text.clone();
            }
            text.push_str(&out.text);
            if !out.text.is_empty() || !out.calls.is_empty() {
                let mut m = Message::assistant(&out.text);
                m.tool_calls = out.calls.clone();
                history.push(m);
            }
            let count = index + 1;

            if out.stop == STOP_CANCELLED {
                return StepsOut {
                    count,
                    stop: STOP_CANCELLED,
                    text,
                    last_text,
                    final_answer: None,
                    error: Some(cancelled_error()),
                };
            }
            if let Some(e) = out.error {
                return StepsOut {
                    count,
                    stop: STOP_ERROR,
                    text,
                    last_text,
                    final_answer: None,
                    error: Some(e),
                };
            }
            if out.stop == STOP_TOOL_USE {
                if out.calls.is_empty() {
                    const MSG: &str = "h-agent: model stopped for tool calls but produced none";
                    self.record_error(MSG, "no_tool_calls", false);
                    return StepsOut {
                        count,
                        stop: STOP_ERROR,
                        text,
                        last_text,
                        final_answer: None,
                        error: Some(refusal_error(MSG, "no_tool_calls")),
                    };
                }
                let tools = match out.admission {
                    Some(t) => t,
                    None => {
                        const MSG: &str = "h-agent: no tools are configured for this session";
                        self.record_error(MSG, "tool_unavailable", false);
                        return StepsOut {
                            count,
                            stop: STOP_ERROR,
                            text,
                            last_text,
                            final_answer: None,
                            error: Some(refusal_error(MSG, "tool_unavailable")),
                        };
                    }
                };
                let stop =
                    match self.run_tools(turn, count as u32, &out.calls, &tools, history, flags) {
                        Ok(stop) => stop,
                        Err(e) => {
                            let stop = if is_cancelled(&e) {
                                STOP_CANCELLED
                            } else {
                                STOP_ERROR
                            };
                            return StepsOut {
                                count,
                                stop,
                                text,
                                last_text,
                                final_answer: None,
                                error: Some(e),
                            };
                        }
                    };
                if stop.concluded {
                    // The tool said the turn is over. Asking the provider again
                    // would be the loop second-guessing the only party that knows
                    // why the work stopped; the leftover calls are already
                    // recorded as skipped.
                    return StepsOut {
                        count,
                        stop: STOP_END_TURN,
                        text,
                        last_text,
                        final_answer: stop.final_answer,
                        error: None,
                    };
                }
                continue;
            }
            if out.stop == STOP_MAX_TOKENS {
                return StepsOut {
                    count,
                    stop: STOP_MAX_TOKENS,
                    text,
                    last_text,
                    final_answer: None,
                    error: None,
                };
            }
            return StepsOut {
                count,
                stop: STOP_END_TURN,
                text,
                last_text,
                final_answer: None,
                error: None,
            };
        }
        let msg = format!("h-agent: turn exceeded {} steps", self.opt.max_steps);
        self.record_error(&msg, "max_steps", false);
        StepsOut {
            count: self.opt.max_steps,
            stop: STOP_ERROR,
            text,
            last_text,
            final_answer: None,
            error: Some(refusal_error(msg, "max_steps")),
        }
    }

    /// How full this request is against the compaction budget the caller stated,
    /// when that is at or past the warning line. `None` when no budget is stated
    /// or the request is not close to it.
    ///
    /// The same precedence the compaction decision uses: tokens when the operator
    /// stated a window, bytes otherwise. Warning against a different number than
    /// the one that triggers compaction would make the notice fire at the wrong
    /// moment, which is worse than no notice.
    pub(super) fn context_fill(
        &self,
        messages: &[Message],
        specs: &[h_agent_llm::ToolSpec],
    ) -> Option<usize> {
        let fill = if self.opt.context.compact_at_tokens > 0 {
            let used =
                crate::budget::request_tokens(messages, specs, self.opt.context.image_tokens);
            crate::budget::fill_percent(used, self.opt.context.compact_at_tokens)
        } else if self.opt.compact_after_bytes > 0 {
            crate::budget::fill_percent(request_bytes(messages), self.opt.compact_after_bytes)
        } else {
            None
        };
        fill.filter(|percent| *percent >= crate::budget::WARN_AT_PERCENT)
    }

    /// Refuse a request that cannot fit the operator-stated window even under
    /// the conservative estimator. Zero means "no window stated", never a
    /// zero-token window; a request with no stated window is not checked here.
    pub(super) fn context_window_error(
        &self,
        req: &Request,
        estimated_tokens: usize,
    ) -> Option<Error> {
        let window = self.opt.context.window_tokens;
        if window == 0 {
            return None;
        }
        let reserve = req
            .max_tokens
            .filter(|n| *n > 0)
            .map(|n| n as usize)
            .unwrap_or(self.opt.context.reserve_output_tokens);
        if estimated_tokens.saturating_add(reserve) <= window {
            return None;
        }
        let reserve_note = if reserve > 0 {
            format!(" plus up to {reserve} output tokens")
        } else {
            String::new()
        };
        Some(refusal_error(
            format!(
                "h-agent: this request is about {estimated_tokens} input tokens{reserve_note}; \
                 the stated context window is {window}. Compact the session or raise \
                 context.contextWindowTokens. The request was not sent."
            ),
            CODE_CONTEXT_OVERFLOW,
        ))
    }

    pub(super) fn step(
        &self,
        turn: u32,
        index: u32,
        history: &mut Vec<Message>,
        flags: &mut TurnFlags,
        pruned: &mut Pruned,
        system: &str,
    ) -> StepOut {
        let step_no = index + 1; // envelope step is 1-based; payload index stays 0-based
        self.cur_turn.store(turn, Ordering::SeqCst);
        self.cur_step.store(step_no, Ordering::SeqCst);
        let selection = self.selection();
        let mut step_started = false;

        // One overflow retry per step. Only the built request, after both hooks,
        // knows the real estimate; the previous tool round has closed, so no call
        // is in flight. A second overflow fails.
        let mut overflow_compacted = false;
        let mut starts_series = false;
        // Lifecycle context is a one-shot prefix on the first step of a turn.
        // It is transient like every other hook rewrite: the durable user
        // message stays exactly what the caller sent.
        let hook_contexts = if index == 0 {
            self.take_hook_contexts()
        } else {
            Vec::new()
        };
        let provider_label = self.selection_provider_name(&selection);
        'attempt: loop {
            let mut catalog = self
                .opt
                .tools
                .as_ref()
                .map(|t| t.describe())
                .unwrap_or_default();
            // Plan mode narrows the offer as well as guarding the call: a tool the
            // model cannot call should not be advertised, or every step becomes a
            // refusal the model has to learn from instead of a plan.
            if flags.plan {
                catalog.retain(|spec| crate::plan_allows(&spec.name));
                let mut specs = catalog.specs().to_vec();
                specs.push(exit_plan_spec());
                catalog = ToolCatalog::new(specs);
            }
            // `batch` is an executor-level wrapper: its nested calls do not cross the
            // agent's tool hooks. With hooks installed it must not be advertised, and
            // `run_tools` refuses a stale call as a second gate.
            if !self.opt.hooks.is_empty() && !self.nested_hooks_covered() {
                catalog.retain(|spec| spec.name != BATCH_TOOL && spec.name != SCRIPT_TOOL);
            }

            // Seam 1 (`pre-step`): the message list the provider is about to receive.
            // The rewrite is transient — it shapes this request, it does not edit the
            // durable history, or a redaction would compound on every later step. No
            // hook installed => `history.to_vec()` unchanged, byte-for-byte the loop
            // this crate shipped before.
            let mut messages = history.to_vec();
            if !hook_contexts.is_empty() {
                let mut prefixed: Vec<Message> = hook_contexts
                    .iter()
                    .map(|text| Message::user(format!("[hook context]\n{text}")))
                    .collect();
                prefixed.append(&mut messages);
                messages = prefixed;
            }
            if flags.plan {
                // Transient, like every other seam rewrite: this shapes the request,
                // it does not become a record. Recorded policy in the log would have
                // to be folded by every reader, and the mode is a property of how the
                // turn runs, not of what the session is.
                messages.push(Message::system(PLAN_BRIEF));
            } else {
                let remaining = self.opt.max_steps.saturating_sub(index as usize + 1);
                // `== 5` never fires when the turn's whole budget is five steps.
                // Pick the one step that is five-from-the-end, capped to the first
                // step for smaller budgets, so every turn gets exactly one notice.
                let brief_at = self.opt.max_steps.saturating_sub(1).min(5);
                if remaining == brief_at {
                    messages.push(Message::system(format!(
                        "{BUDGET_BRIEF} You have {remaining} steps left."
                    )));
                }
            }
            // The context notice fires once per turn, on the first request that
            // reaches the warning line. Checking every step matters because a turn
            // grows through its own tool results: a notice that waited for the next
            // turn would arrive only after the summary had already taken the records
            // away. Firing only once keeps it from spending the budget it warns about.
            let fill = if flags.context_warned {
                None
            } else {
                self.context_fill(&messages, catalog.specs())
            };
            if let Some(fill) = fill {
                flags.context_warned = true;
                messages.push(Message::system(format!(
                    "{CONTEXT_BRIEF} This request is at about {fill}% of that size."
                )));
            }
            // Prompt-side context: the clock, and the files the user named with
            // `@path`. Rendered on the first step and reused for the rest of the
            // turn, so the cached prefix does not move between steps. A reference
            // that could not be read is part of the block, not an omission: the
            // model acts on what it was told, and "the file you named is 9 MB"
            // is something it can act on.
            if let Some(limits) = self.opt.sources.as_ref() {
                if flags.sources.is_none() {
                    let prompt = last_user_text(&messages);
                    let need = h_agent_context::sources::Need {
                        workspace: &self.opt.workspace,
                        prompt: &prompt,
                        now_ms: (self.opt.clock)(),
                    };
                    flags.sources = Some(crate::sources_turn::render_turn(
                        &need,
                        limits,
                        self.opt.session_reader.as_ref(),
                    ));
                }
                if let Some(rendered) = flags.sources.as_ref() {
                    if !rendered.text.is_empty() {
                        messages.push(Message::system(rendered.text.clone()));
                    }
                }
            }
            // The standing instruction, restated once the turn has enough of the
            // model's own output in front of it to drift from the sentence that
            // started it. Derived from history we already hold, so it costs a
            // clone and no authority.
            if let Some(after) = self.opt.remind_latest_after {
                if let Some(line) = crate::sources_turn::standing_reminder(
                    &last_user_text(&messages),
                    step_no,
                    after,
                ) {
                    messages.push(Message::system(line));
                }
            }
            let mut hook_rewrite: Option<Vec<String>> = None;
            if !self.opt.hooks.is_empty() {
                match self.opt.hooks.run_pre_step_series(turn, index, messages) {
                    Ok((next, changed, series)) => {
                        messages = next;
                        starts_series |= series;
                        hook_rewrite = Some(changed);
                    }
                    Err(e) => {
                        if code_of(&e) == CODE_HOOK_DENIED
                            || matches!(e.kind(), h_agent_core::ErrorKind::Refused)
                        {
                            // DSH: a rejected pre-step closes the turn `blocked`
                            // without an error row, step/start, user/message or
                            // model call. The claimed batch is consumed by
                            // turn/end (non-interrupted clears it).
                            return StepOut {
                                text: String::new(),
                                stop: STOP_BLOCKED,
                                calls: Vec::new(),
                                error: None,
                                admission: None,
                                opened_step: false,
                            };
                        }
                        self.record_error(e.message(), "hook_failed", false);
                        if step_started {
                            let _ = self.emit(turn, step_no, step_end(index, STOP_ERROR));
                        }
                        return StepOut {
                            text: String::new(),
                            stop: STOP_ERROR,
                            calls: Vec::new(),
                            error: Some(e),
                            admission: None,
                            opened_step: step_started,
                        };
                    }
                }
            }
            // DSH checks the decision list before opening the step: an empty
            // list spends no model call and leaves no user/message row.
            if messages.is_empty() {
                flags.pending_user.clear();
                return StepOut {
                    text: String::new(),
                    stop: STOP_EMPTY,
                    calls: Vec::new(),
                    error: None,
                    admission: None,
                    opened_step: false,
                };
            }
            for (pending_step, payload) in flags.pending_user.drain(..) {
                if let Err(e) = self.emit(turn, pending_step, (EventType::USER_MESSAGE, payload)) {
                    self.record_error(e.message(), code_of(&e), false);
                    return StepOut {
                        text: String::new(),
                        stop: STOP_ERROR,
                        calls: Vec::new(),
                        error: Some(e),
                        admission: None,
                        opened_step: step_started,
                    };
                }
            }
            if index == 0 {
                let old_history = history.clone();
                if let Err(e) = self.compact_if_needed(history, pruned, system) {
                    self.record_error(e.message(), code_of(&e), false);
                    return StepOut {
                        text: String::new(),
                        stop: STOP_ERROR,
                        calls: Vec::new(),
                        error: Some(e),
                        admission: None,
                        opened_step: step_started,
                    };
                }
                if history.len() != old_history.len() && messages.len() >= old_history.len() {
                    // `messages` was cloned before compaction. Splice the rebuilt
                    // prefix in so the request carries the summary and keeps any
                    // transient notices already appended to the tail.
                    let tail = messages.split_off(old_history.len());
                    let mut rebuilt = history.clone();
                    rebuilt.extend(tail);
                    messages = rebuilt;
                }
                flags.repeats = crate::repeat::annotate(history);
            }
            if !step_started {
                let _ = self.emit(turn, step_no, step_start(index, &selection.model));
                step_started = true;
            }
            if let Some(changed) = hook_rewrite.take() {
                self.record_hook_rewrite(turn, step_no, "pre-step", &changed);
            }
            self.record_model_notice(turn, step_no, history, &mut messages);

            let mut req = Request {
                model: selection.model.clone(),
                messages,
                tools: catalog.specs().to_vec(),
                max_tokens: selection.max_tokens,
                temperature: self.opt.temperature,
                top_p: self.opt.top_p,
                reasoning_effort: selection.reasoning_effort.clone(),
                ..Request::default()
            };

            // Seam 2 (`request`): the fully built request, before it is sent. Only
            // messages and tool descriptions may change; the model id is restored
            // inside `run_request`, so a hook cannot pick a model.
            if !self.opt.hooks.is_empty() {
                match self.opt.hooks.run_request(turn, index, req) {
                    Ok((next, changed)) => {
                        self.record_hook_rewrite(turn, step_no, "request", &changed);
                        req = next;
                    }
                    Err(e) => {
                        self.record_error(e.message(), "hook_failed", false);
                        let _ = self.emit(turn, step_no, step_end(index, STOP_ERROR));
                        return StepOut {
                            text: String::new(),
                            stop: STOP_ERROR,
                            calls: Vec::new(),
                            error: Some(e),
                            admission: None,
                            opened_step: step_started,
                        };
                    }
                }
            }

            // The hook may have added or removed schemas. Rebuild the catalog from
            // the request that is actually sent; this is the one admission the
            // tool calls of this step will be checked against.
            catalog = ToolCatalog::new(req.tools.clone());

            if let Err(e) = req.validate() {
                self.record_error(e.message(), "invalid_request", false);
                let _ = self.emit(turn, step_no, step_end(index, STOP_ERROR));
                return StepOut {
                    text: String::new(),
                    stop: STOP_ERROR,
                    calls: Vec::new(),
                    error: Some(e),
                    admission: None,
                    opened_step: step_started,
                };
            }

            // A stated window is a hard ceiling, not a suggestion. Check the built
            // request after both hooks have had their say, because that is the only
            // byte sequence the provider will see. The estimator is deliberately an
            // upper bound (three ASCII bytes per token, one token per non-ASCII
            // character), so a request it rejects may still fit a dense-English tokenizer; this is
            // the safe side of that uncertainty, because sending a request the loop
            // cannot bound under the window spends a round trip on a provider 400.
            let estimated_tokens = crate::budget::request_tokens(
                &req.messages,
                &req.tools,
                self.opt.context.image_tokens,
            );
            if let Some(e) = self.context_window_error(&req, estimated_tokens) {
                if !overflow_compacted {
                    overflow_compacted = true;
                    match self.compact_now() {
                        Ok(true) => {
                            if let Err(rebuild) =
                                self.rebuild_history_after_compaction(history, pruned, system)
                            {
                                self.record_error(rebuild.message(), "compaction_failed", false);
                                let _ = self.emit(turn, step_no, step_end(index, STOP_ERROR));
                                return StepOut {
                                    text: String::new(),
                                    stop: STOP_ERROR,
                                    calls: Vec::new(),
                                    error: Some(rebuild),
                                    admission: None,
                                    opened_step: step_started,
                                };
                            }
                            // The rebuilt history is shorter and may sit below the
                            // warning line again; a later growth deserves its own
                            // notice. Repeat annotations describe the old list.
                            flags.repeats = crate::repeat::annotate(history);
                            flags.context_warned = false;
                            continue 'attempt;
                        }
                        // Nothing replaceable, or the summarizer failed and wrote
                        // that to the log. Fall through to the overflow refusal.
                        Ok(false) => {}
                        Err(compact) => {
                            self.record_error(compact.message(), "compaction_failed", false);
                            let _ = self.emit(turn, step_no, step_end(index, STOP_ERROR));
                            return StepOut {
                                text: String::new(),
                                stop: STOP_ERROR,
                                calls: Vec::new(),
                                error: Some(compact),
                                admission: None,
                                opened_step: step_started,
                            };
                        }
                    }
                }
                self.record_error(e.message(), CODE_CONTEXT_OVERFLOW, false);
                let _ = self.emit(turn, step_no, step_end(index, STOP_ERROR));
                return StepOut {
                    text: String::new(),
                    stop: STOP_ERROR,
                    calls: Vec::new(),
                    error: Some(e),
                    admission: None,
                    opened_step: step_started,
                };
            }
            let names: Vec<String> = req.tools.iter().map(|t| t.name.clone()).collect();
            // One row per request built, before it goes out. The reason names why a
            // fresh request exists at all: adopting an HTTP-recorded turn, the tool
            // set moving, the first step, or just the next step of the same series.
            let (reason, added, removed) = self.request_reason(step_no, &names, starts_series);
            let _ = self.emit(
                turn,
                step_no,
                request_header(&reason, &selection.model, req.messages.len(), &names),
            );
            // What moved, next to the header that says something did. Two rows
            // rather than one: the header is written for every request, this one
            // only for a change, and a reader that cares about tool churn should
            // not have to decode a union payload to find it.
            if !(added.is_empty() && removed.is_empty()) {
                let _ = self.emit(turn, step_no, developer_message(&added, &removed));
            }
            // What the request carries, as opposed to why it exists. The system
            // prompt is fingerprinted rather than repeated: it is already on
            // `session/start`, and a per-step copy would be the largest row in the
            // log for the smallest amount of new information.
            //
            // The digest is taken from the block the request actually leads with,
            // not from `opt.system`: both hook seams rewrite `messages` after the
            // history is built, so the configured prompt's digest would describe an
            // intent. A rewrite of the system block rewrites the cached prefix, and
            // that must be visible. `session/system` keeps reporting the configured
            // prompt, which is the other fact.
            let (system_bytes, system_fingerprint) = match req.messages.first() {
                Some(message) if message.role == h_agent_llm::Role::System => (
                    message.content.len(),
                    h_agent_core::fingerprint(message.content.as_bytes()),
                ),
                // No system block above the prefix. Absence is one fact with one
                // digest, not a missing measurement.
                _ => (0, h_agent_core::fingerprint(b"")),
            };
            //
            // The tool table gets its own digest because a name list cannot see an
            // edited description, and that edit rewrites the cached prefix just as
            // surely as adding a tool.
            let (tools_fingerprint, tools_bytes) = if req.tools.is_empty() {
                (String::new(), 0)
            } else {
                h_agent_llm::tools_fingerprint_and_bytes(&req.tools)
            };
            let _ = self.emit(
                turn,
                step_no,
                request_context(RequestFacts {
                    request: &req,
                    provider: &provider_label,
                    context_window: self.opt.context.window_tokens,
                    estimated_tokens,
                    compact_at_tokens: self.opt.context.compact_at_tokens,
                    system_bytes,
                    system_fingerprint: &system_fingerprint,
                    tools_fingerprint: &tools_fingerprint,
                    tools_bytes,
                    pruned: *pruned,
                    policy: &self.opt.cache,
                    context_parts: flags
                        .sources
                        .as_ref()
                        .map(|rendered| rendered.segments.as_slice())
                        .unwrap_or(&[]),
                    context_refused: flags
                        .sources
                        .as_ref()
                        .map(|rendered| rendered.refusals.len())
                        .unwrap_or(0),
                }),
            );
            let _ = self.emit(
                turn,
                step_no,
                llm_call(&selection.model, req.messages.len(), &names),
            );

            // Request barrier: the request rows and the history they describe
            // are on the device before the provider can act on them. A failed
            // write stops here instead of spending a request the log cannot
            // account for.
            if let Err(err) = self.durability_checkpoint("model-request") {
                self.record_error(err.message(), "durability_checkpoint", false);
                let _ = self.emit(turn, step_no, step_end(index, STOP_ERROR));
                return StepOut {
                    text: String::new(),
                    stop: STOP_ERROR,
                    calls: Vec::new(),
                    error: Some(err),
                    admission: None,
                    opened_step: step_started,
                };
            }

            let started = (self.opt.clock)();
            // The first visible output delta is what makes a decode speed
            // measurable. It is passed back separately instead of living on
            // `StreamOut`, so the error paths keep returning one shape.
            let mut first_token_ms = None;
            let mut streamed_stream = Vec::new();
            let provider = self.provider_for(&selection);
            let streamed = self.stream(&provider, &req, &mut first_token_ms, &mut streamed_stream);
            let duration_ms = (self.opt.clock)() - started;

            let has_content = !streamed.text.is_empty()
                || !streamed.reasoning.is_empty()
                || !streamed.calls.is_empty();
            let cancelled_with_content = streamed.stop == STOP_CANCELLED && has_content;
            let cancelled_empty = streamed.stop == STOP_CANCELLED && !has_content;
            // DSH settlement: a provider error leaves only `assistant/attempt`;
            // only a normal stop (end_turn/tool_use/max_tokens) or an aborted
            // stream with partial content leaves `assistant/message`. An aborted
            // stream with nothing in it leaves only the attempt row.
            if streamed.stop != STOP_ERROR && !cancelled_empty {
                let mut payload = Map::new();
                payload.insert("text".into(), json!(streamed.text));
                payload.insert("stopReason".into(), json!(streamed.stop));
                payload.insert("durationMs".into(), json!(duration_ms));
                if let Some(first) = first_token_ms {
                    if first > 0 && first <= duration_ms {
                        payload.insert("firstTokenMs".into(), json!(first));
                    }
                }
                if streamed.usage.total() > 0 {
                    payload.insert("usage".into(), usage_payload(&streamed.usage));
                }
                if !streamed.reasoning.is_empty() {
                    payload.insert("reasoning".into(), json!(streamed.reasoning));
                }
                if cancelled_with_content {
                    payload.insert("partial".into(), json!(true));
                    payload.insert("interrupted".into(), json!(true));
                }
                if !streamed_stream.is_empty() {
                    payload.insert("stream".into(), json!(&streamed_stream));
                }
                let _ = self.emit(
                    turn,
                    step_no,
                    (EventType::ASSISTANT_MESSAGE, Value::Object(payload)),
                );
            }
            if streamed.stop == STOP_TOOL_USE {
                self.record_tool_calls(turn, step_no, &streamed.calls);
            } else if cancelled_with_content && !streamed.calls.is_empty() {
                self.record_tool_calls(turn, step_no, &streamed.calls);
                for call in &streamed.calls {
                    let _ = self.emit(
                        turn,
                        step_no,
                        (
                            EventType::TOOL_RESULT,
                            json!({
                                "callId": call.id,
                                "tool": call.name,
                                "ok": false,
                                "output": "Error: tool call aborted before dispatch",
                                "code": crate::tool::CODE_ABORTED_BEFORE_DISPATCH,
                            }),
                        ),
                    );
                }
            }
            let _ = self.emit(turn, step_no, step_end(index, streamed.stop));

            let hooks_covered = self.nested_hooks_covered();
            let admission = self.opt.tools.as_ref().map(|executor| {
                let admission = ToolAdmission::new(Arc::clone(executor), catalog);
                if hooks_covered {
                    admission.with_interceptor(self.tool_interceptor(turn, step_no))
                } else {
                    admission
                }
            });
            return StepOut {
                text: streamed.text,
                stop: streamed.stop,
                calls: streamed.calls,
                error: streamed.error,
                admission,
                opened_step: true,
            };
        }
    }

    // ---- provider streaming ----------------------------------------------

    /// Append the DSH-style model-switch notice when the route moved since the
    /// previous assistant step. The notice is a durable `user/message` row with
    /// a `model-selection` source, and is also pushed into this request.
    pub(super) fn record_model_notice(
        &self,
        turn: u32,
        step: u32,
        history: &mut Vec<Message>,
        messages: &mut Vec<Message>,
    ) {
        let selection = self.selection();
        let route = (
            self.selection_provider_name(&selection),
            selection.model.clone(),
        );
        let previous = {
            let mut guard = self.last_route.lock().unwrap_or_else(|e| e.into_inner());
            let previous = guard.clone();
            *guard = Some(route.clone());
            previous
        };
        let Some(previous) = previous else {
            return;
        };
        if previous == route {
            return;
        }
        // A switch before any assistant output has no "turns above this point"
        // to describe, so the route is still updated without a notice row.
        if !history
            .iter()
            .any(|message| matches!(message.role, h_agent_llm::Role::Assistant))
        {
            return;
        }
        let text = format!(
            "[model changed: assistant turns above this point were generated by {}/{}; the session continues with {}/{}]",
            previous.0, previous.1, route.0, route.1
        );
        let payload = json!({
            "text": text,
            "attachments": [],
            "steering": true,
            "source": {
                "kind": "model-selection",
                "form": "notice",
                "summary": format!("{}/{} → {}/{}", previous.0, previous.1, route.0, route.1),
            }
        });
        if let Err(e) = self.emit(turn, step, (EventType::USER_MESSAGE, payload)) {
            self.record_error(e.message(), code_of(&e), false);
            return;
        }
        history.push(Message::user(&text));
        messages.push(Message::user(&text));
    }

    /// Why this request exists. `resume` when the loop is adopting a turn the
    /// HTTP layer already recorded, `change` when the tool set differs from the
    /// previous request, `initial` for the first step of a turn, `series` for
    /// every step after that. The answer is a pure function of what this agent
    /// has already sent, so replaying a log gives the same words.
    ///
    /// The same comparison yields the two halves of a tool-set change, because
    /// it is the only place the previous set still exists: `previous` is
    /// overwritten on the next line. Both lists are empty unless the reason is
    /// `change`, so a caller can emit them without re-testing the reason.
    pub(super) fn request_reason(
        &self,
        step_no: u32,
        names: &[String],
        starts_series: bool,
    ) -> (String, Vec<String>, Vec<String>) {
        let mut last = match self.last_tools.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let moved = *last != names;
        let reason = if starts_series {
            // A hook that declares an independent request series gets a fresh
            // `initial` header even in the middle of a turn.
            "initial"
        } else if step_no == 1 && self.opt.prompt_recorded {
            "resume"
        } else if moved && !last.is_empty() {
            "change"
        } else if step_no == 1 {
            "initial"
        } else {
            "series"
        };
        // A `resume` on a fresh process has no previous set either; the diff is
        // only meaningful where the reason says the set moved.
        let (added, removed) = if reason == "change" {
            let added = names
                .iter()
                .filter(|name| !last.contains(name))
                .cloned()
                .collect();
            let removed = last
                .iter()
                .filter(|name| !names.contains(name))
                .cloned()
                .collect();
            (added, removed)
        } else {
            (Vec::new(), Vec::new())
        };
        *last = names.to_vec();
        (reason.to_string(), added, removed)
    }
}
