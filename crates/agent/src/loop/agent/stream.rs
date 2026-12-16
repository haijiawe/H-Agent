//! Draining one provider stream into records, and deciding whether to retry.

use std::sync::atomic::Ordering;
use std::time::Duration;

use std::sync::Arc;

use haijiawe_core::Error;
use haijiawe_llm::{Aggregator, Request, Stream, Usage};

use crate::err::{
    cancelled_error, code_of, is_cancelled, refusal_error, retry_delay, retryable_of,
};
use crate::payload::{
    assistant_attempt, normalize_stop, stop_with_calls, AttemptAccounting, STOP_CANCELLED,
    STOP_ERROR,
};
use crate::stream::{StreamRecord, StreamRecorder};

use super::*;

impl Agent {
    pub(super) fn stream(
        &self,
        provider: &Arc<dyn haijiawe_llm::Provider>,
        req: &Request,
        first_token_ms: &mut Option<i64>,
        out_stream: &mut Vec<StreamRecord>,
    ) -> StreamOut {
        let mut text = String::new();
        // Reasoning is collected separately from text: it is recorded on the
        // message, never mixed into the answer the user sees.
        let mut reasoning = String::new();
        let mut usage = Usage::default();
        for attempt in 0..=self.opt.max_retries {
            // A retry starts a new attempt: only its own first delta counts.
            *first_token_ms = None;
            let attempt_started = (self.opt.clock)();
            let mut attempt_usage = Usage::default();
            let mut agg = Aggregator::new();
            // A stream that fails to open is a provider failure like any other.
            let stream = match provider.stream(req) {
                Ok(s) => s,
                Err(e) => {
                    if is_cancelled(&e) {
                        if text.is_empty() && reasoning.is_empty() {
                            self.record_attempt(
                                attempt,
                                "cancelled",
                                &e,
                                AttemptAccounting {
                                    usage: attempt_usage,
                                    duration_ms: (self.opt.clock)() - attempt_started,
                                    first_token_ms: *first_token_ms,
                                },
                                &[],
                            );
                        }
                        return StreamOut {
                            text,
                            reasoning,
                            usage,
                            calls: Vec::new(),
                            stop: STOP_CANCELLED,
                            error: Some(e),
                        };
                    }
                    // Transport policy: retry a retryable failure before any text.
                    if retryable_of(&e)
                        && text.is_empty()
                        && reasoning.is_empty()
                        && attempt < self.opt.max_retries
                    {
                        self.record_attempt(
                            attempt,
                            "retry",
                            &e,
                            AttemptAccounting {
                                usage: attempt_usage,
                                duration_ms: (self.opt.clock)() - attempt_started,
                                first_token_ms: *first_token_ms,
                            },
                            &[],
                        );
                        self.wait_retry(&e, attempt);
                        continue;
                    }
                    // Opt-in override: a `request-error` hook may know a failure is
                    // transient when its code does not say so.
                    match self.hooks_request_retry(attempt, &e) {
                        Ok(true) => {
                            self.record_attempt(
                                attempt,
                                "retry",
                                &e,
                                AttemptAccounting {
                                    usage: attempt_usage,
                                    duration_ms: (self.opt.clock)() - attempt_started,
                                    first_token_ms: *first_token_ms,
                                },
                                &[],
                            );
                            self.wait_retry(&e, attempt);
                            continue;
                        }
                        Ok(false) => {}
                        Err(hook_err) => {
                            self.record_attempt(
                                attempt,
                                "error",
                                &e,
                                AttemptAccounting {
                                    usage: attempt_usage,
                                    duration_ms: (self.opt.clock)() - attempt_started,
                                    first_token_ms: *first_token_ms,
                                },
                                &[],
                            );
                            self.record_error_from(&hook_err);
                            return StreamOut {
                                text,
                                reasoning,
                                usage,
                                calls: Vec::new(),
                                stop: STOP_ERROR,
                                error: Some(hook_err),
                            };
                        }
                    }
                    self.record_attempt(
                        attempt,
                        "error",
                        &e,
                        AttemptAccounting {
                            usage: attempt_usage,
                            duration_ms: (self.opt.clock)() - attempt_started,
                            first_token_ms: *first_token_ms,
                        },
                        &[],
                    );
                    self.record_error_from(&e);
                    return StreamOut {
                        text,
                        reasoning,
                        usage,
                        calls: Vec::new(),
                        stop: STOP_ERROR,
                        error: Some(e),
                    };
                }
            };

            let consumed = self.consume(
                stream,
                &mut agg,
                &mut attempt_usage,
                attempt_started,
                first_token_ms,
            );
            // The step's total includes every attempt; the attempt row keeps
            // only its own share, so a retry's cost cannot be read as the cost
            // of the attempt that succeeded.
            usage.add(attempt_usage);
            text.push_str(&consumed.text);
            reasoning.push_str(&consumed.reasoning);
            if consumed.cancelled {
                let err = cancelled_error();
                let calls = agg.finish_lossy();
                if text.is_empty() && reasoning.is_empty() && calls.is_empty() {
                    self.record_attempt(
                        attempt,
                        "cancelled",
                        &err,
                        AttemptAccounting {
                            usage: attempt_usage,
                            duration_ms: (self.opt.clock)() - attempt_started,
                            first_token_ms: *first_token_ms,
                        },
                        &consumed.stream,
                    );
                }
                *out_stream = consumed.stream;
                return StreamOut {
                    text,
                    reasoning,
                    usage,
                    calls,
                    stop: STOP_CANCELLED,
                    error: Some(err),
                };
            }
            if let Some(e) = consumed.error {
                // Only retry before the first text fragment; a retry after text
                // would duplicate that fragment in the log.
                if retryable_of(&e)
                    && text.is_empty()
                    && reasoning.is_empty()
                    && attempt < self.opt.max_retries
                {
                    self.record_attempt(
                        attempt,
                        "retry",
                        &e,
                        AttemptAccounting {
                            usage: attempt_usage,
                            duration_ms: (self.opt.clock)() - attempt_started,
                            first_token_ms: *first_token_ms,
                        },
                        &consumed.stream,
                    );
                    self.wait_retry(&e, attempt);
                    continue;
                }
                // A retry after text would duplicate it, so the hook is consulted
                // only when nothing has been streamed yet.
                if text.is_empty() && reasoning.is_empty() {
                    match self.hooks_request_retry(attempt, &e) {
                        Ok(true) => {
                            self.record_attempt(
                                attempt,
                                "retry",
                                &e,
                                AttemptAccounting {
                                    usage: attempt_usage,
                                    duration_ms: (self.opt.clock)() - attempt_started,
                                    first_token_ms: *first_token_ms,
                                },
                                &consumed.stream,
                            );
                            self.wait_retry(&e, attempt);
                            continue;
                        }
                        Ok(false) => {}
                        Err(hook_err) => {
                            self.record_attempt(
                                attempt,
                                "error",
                                &e,
                                AttemptAccounting {
                                    usage: attempt_usage,
                                    duration_ms: (self.opt.clock)() - attempt_started,
                                    first_token_ms: *first_token_ms,
                                },
                                &consumed.stream,
                            );
                            self.record_error_from(&hook_err);
                            *out_stream = consumed.stream;
                            return StreamOut {
                                text,
                                reasoning,
                                usage,
                                calls: Vec::new(),
                                stop: STOP_ERROR,
                                error: Some(hook_err),
                            };
                        }
                    }
                }
                self.record_attempt(
                    attempt,
                    "error",
                    &e,
                    AttemptAccounting {
                        usage: attempt_usage,
                        duration_ms: (self.opt.clock)() - attempt_started,
                        first_token_ms: *first_token_ms,
                    },
                    &consumed.stream,
                );
                self.record_error_from(&e);
                *out_stream = consumed.stream;
                return StreamOut {
                    text,
                    reasoning,
                    usage,
                    calls: Vec::new(),
                    stop: STOP_ERROR,
                    error: Some(e),
                };
            }
            let calls = match agg.finish() {
                Ok(c) => c,
                Err(e) => {
                    self.record_attempt(
                        attempt,
                        "error",
                        &e,
                        AttemptAccounting {
                            usage: attempt_usage,
                            duration_ms: (self.opt.clock)() - attempt_started,
                            first_token_ms: *first_token_ms,
                        },
                        &consumed.stream,
                    );
                    self.record_error_from(&e);
                    *out_stream = consumed.stream;
                    return StreamOut {
                        text,
                        reasoning,
                        usage,
                        calls: Vec::new(),
                        stop: STOP_ERROR,
                        error: Some(e),
                    };
                }
            };
            let stop =
                stop_with_calls(normalize_stop(consumed.stop_reason.as_deref()), calls.len());
            *out_stream = consumed.stream;
            return StreamOut {
                text,
                reasoning,
                usage,
                calls,
                stop,
                error: None,
            };
        }
        // Unreachable: every branch above returns at the last attempt.
        StreamOut {
            text,
            reasoning,
            usage,
            calls: Vec::new(),
            stop: STOP_ERROR,
            error: Some(refusal_error(
                "agent: provider retries exhausted",
                "retry_exhausted",
            )),
        }
    }

    /// One row for a provider attempt that did not become the visible answer.
    /// `outcome` is `retry` (the loop will try again) or `error` (it will not).
    /// The successful attempt writes no row of this type: it is the single
    /// `assistant/message` the step records.
    pub(super) fn record_attempt(
        &self,
        attempt: usize,
        outcome: &str,
        err: &Error,
        accounting: AttemptAccounting,
        stream: &[StreamRecord],
    ) {
        let _ = self.emit(
            self.cur_turn.load(Ordering::SeqCst),
            self.cur_step.load(Ordering::SeqCst),
            assistant_attempt(
                attempt as u32,
                outcome,
                err.message(),
                code_of(err),
                retryable_of(err),
                &accounting,
                stream,
            ),
        );
    }

    /// Consult a `request-error` hook for a retry the transport policy refused.
    /// Inert (`false`) when no hook is installed or the retry budget is spent, so
    /// the loop's behaviour with no hook is exactly the policy above.
    pub(super) fn hooks_request_retry(
        &self,
        attempt: usize,
        err: &Error,
    ) -> haijiawe_core::Result<bool> {
        if self.opt.hooks.is_empty() || attempt >= self.opt.max_retries {
            return Ok(false);
        }
        self.opt.hooks.run_request_error(
            self.cur_turn.load(Ordering::SeqCst),
            self.cur_step.load(Ordering::SeqCst),
            attempt as u32,
            err.message(),
        )
    }

    /// Read one stream to EOF (or cancellation/error), closing exactly once.
    pub(super) fn consume(
        &self,
        stream: Box<dyn Stream>,
        agg: &mut Aggregator,
        usage: &mut Usage,
        started: i64,
        first_token_ms: &mut Option<i64>,
    ) -> Consumed {
        let mut closer = StreamClose {
            stream,
            closed: false,
        };
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut stop_reason: Option<String> = None;
        let mut recorder = StreamRecorder::default();
        loop {
            if self.opt.cancel.is_cancelled() {
                return Consumed {
                    text,
                    reasoning,
                    stop_reason,
                    cancelled: true,
                    error: None,
                    stream: recorder.into_records(),
                };
            }
            match closer.stream.recv() {
                Ok(Some(delta)) => {
                    // One clock read per fragment: the same timestamp orders
                    // the compact stream, measures the first token, and is not
                    // re-derived after the callbacks run.
                    let time = (self.opt.clock)();
                    if first_token_ms.is_none()
                        && (!delta.text.is_empty()
                            || !delta.reasoning.is_empty()
                            || delta.tool_call.is_some())
                    {
                        let elapsed = time - started;
                        if elapsed > 0 {
                            *first_token_ms = Some(elapsed);
                        }
                    }
                    if !delta.text.is_empty() {
                        text.push_str(&delta.text);
                        recorder.text(time, &delta.text);
                        if let Some(cb) = &self.opt.on_text {
                            cb(&delta.text);
                        }
                        if let Some(cb) = &self.opt.on_delta {
                            cb(
                                self.cur_turn.load(Ordering::SeqCst),
                                self.cur_step.load(Ordering::SeqCst),
                                &delta.text,
                            );
                        }
                    }
                    if !delta.reasoning.is_empty() {
                        reasoning.push_str(&delta.reasoning);
                        recorder.reasoning(time, &delta.reasoning);
                        if let Some(cb) = &self.opt.on_reasoning {
                            cb(
                                self.cur_turn.load(Ordering::SeqCst),
                                self.cur_step.load(Ordering::SeqCst),
                                &delta.reasoning,
                            );
                        }
                    }
                    if let Some(tc) = delta.tool_call.clone() {
                        recorder.tool_call(time, &tc);
                        agg.add(tc);
                    }
                    if let Some(u) = delta.usage {
                        recorder.usage(time, u);
                        usage.add(u);
                    }
                    if let Some(reason) = delta.stop_reason {
                        recorder.finish(time, &reason);
                        stop_reason = Some(reason);
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    return Consumed {
                        text,
                        reasoning,
                        stop_reason,
                        cancelled: is_cancelled(&e),
                        error: Some(e),
                        stream: recorder.into_records(),
                    };
                }
            }
        }
        Consumed {
            text,
            reasoning,
            stop_reason,
            cancelled: false,
            error: None,
            stream: recorder.into_records(),
        }
    }

    pub(super) fn wait_retry(&self, err: &Error, attempt: usize) {
        let attempt = attempt.min(u32::MAX as usize) as u32;
        let mut remaining = retry_delay(err, attempt, (self.opt.clock)() as u64);
        let slice = Duration::from_millis(10);
        while !remaining.is_zero() && !self.opt.cancel.is_cancelled() {
            let d = remaining.min(slice);
            std::thread::sleep(d);
            remaining = remaining.saturating_sub(d);
        }
    }

    // ---- tool execution ---------------------------------------------------
}
