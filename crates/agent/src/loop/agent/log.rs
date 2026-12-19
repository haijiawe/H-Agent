//! What the loop writes into the log, and the snapshot it reads back.

use std::sync::atomic::Ordering;

use h_agent_core::{Error, ErrorKind, Event, EventType, Result};
use h_agent_llm::ToolCall;
use h_agent_session::{Projection, Snapshot};
use serde_json::{json, Map, Value};

use crate::err::{code_of, retryable_of};
use crate::payload::{clip_system, error_event, MAX_SYSTEM_BYTES};

use super::*;

impl Agent {
    /// Durability barrier before an externally visible step: the model request,
    /// a top-level tool body, or the next step. Everything already appended must
    /// reach the device before the next side effect begins; a failed barrier is
    /// fail-closed and the caller must not send the request or run the tools.
    pub(super) fn durability_checkpoint(&self, boundary: &str) -> Result<()> {
        self.opt.log.sync().map_err(|err| {
            Error::new(
                ErrorKind::Io,
                format!(
                    "durability checkpoint before {boundary} failed: {}",
                    err.message()
                ),
            )
        })
    }

    pub(super) fn ensure_session(&self) -> Result<()> {
        if self.opt.log.last_seq() > 0 {
            return self.ensure_system_logged();
        }
        let system_body = self.system_prompt();
        let mut m = Map::new();
        m.insert("workspace".into(), json!(self.opt.workspace));
        m.insert("model".into(), json!(self.opt.model));
        m.insert("startedBy".into(), json!("cli"));
        if !system_body.is_empty() {
            let (kept, truncated) = clip_system(&system_body, MAX_SYSTEM_BYTES);
            m.insert("system".into(), json!(kept));
            if truncated {
                m.insert("systemTruncated".into(), json!(true));
                m.insert("systemBytes".into(), json!(system_body.len()));
            }
        }
        if !self.opt.workbench.is_empty() {
            m.insert("workbench".into(), json!(self.opt.workbench));
        }
        self.emit(0, 0, (EventType::SESSION_START, Value::Object(m)))?;
        self.system_checked.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// An HTTP-created session already has `session/start` at seq 1, but the
    /// HTTP layer does not know the pack prompt the resident loop will use. The
    /// prompt is a fact, not a per-request copy: record it once, before the first
    /// `request/context`, so a restart can show the body the model actually got.
    /// CLI sessions already carry it in `session/start` and skip this row.
    pub(super) fn ensure_system_logged(&self) -> Result<()> {
        let system_body = self.system_prompt();
        if system_body.is_empty() || self.system_checked.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut already = false;
        self.opt.log.read_after(0, &mut |event| {
            if event.typ != EventType::SESSION_START.as_str()
                && event.typ != EventType::SESSION_SYSTEM.as_str()
            {
                return Ok(());
            }
            if event
                .payload
                .as_ref()
                .and_then(|payload| payload.get("system"))
                .and_then(Value::as_str)
                .is_some_and(|system| !system.is_empty())
            {
                already = true;
            }
            Ok(())
        })?;
        if !already {
            let (kept, truncated) = clip_system(&system_body, MAX_SYSTEM_BYTES);
            let mut payload = Map::new();
            payload.insert("system".into(), json!(kept));
            payload.insert("systemBytes".into(), json!(system_body.len()));
            payload.insert(
                "systemFingerprint".into(),
                json!(self.system_fingerprint.clone()),
            );
            payload.insert("systemTruncated".into(), json!(truncated));
            if !self.opt.workbench.is_empty() {
                payload.insert("workbench".into(), json!(self.opt.workbench));
            }
            let event = Event::new(
                self.opt.session_id.clone(),
                EventType::SESSION_SYSTEM,
                Some(Value::Object(payload)),
            );
            self.opt.log.append(&event)?;
        }
        self.system_checked.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// I1: derive history from the log, and from nothing else.
    ///
    /// A resident loop folds once and then replays only what was appended since.
    /// The fallback path is not dead code: an in-memory log cannot report byte
    /// positions, so `read_after` answers `Ok(None)` there and this folds the
    /// whole file exactly as it always did. That keeps every existing test on
    /// the same code path it was written against.
    pub(super) fn snapshot(&self) -> Result<Snapshot> {
        let mut guard = self.folded.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.as_mut() {
            let offset = state.offset;
            let projection = &mut state.projection;
            match self
                .opt
                .log
                .read_after(offset, &mut |event| projection.apply(event))
            {
                Ok(Some(moved)) => {
                    state.offset = moved;
                    return Ok(state.projection.snapshot());
                }
                // No cursor support: fall through and fold afresh.
                Ok(None) => {}
                Err(e) => {
                    // Leave the cursor where it was. Applying is idempotent by
                    // seq, so the next turn re-reads from here without
                    // double-counting anything it already folded.
                    return Err(e);
                }
            }
        }
        let mut projection = Projection::new();
        let offset = self
            .opt
            .log
            .read_after(0, &mut |event| projection.apply(event))?;
        let snapshot = projection.snapshot();
        if let Some(offset) = offset {
            *guard = Some(Folded { projection, offset });
        }
        Ok(snapshot)
    }

    // ---- event emission ---------------------------------------------------

    pub(super) fn emit(&self, turn: u32, step: u32, spec: (EventType, Value)) -> Result<u64> {
        let (typ, payload) = spec;
        let mut ev = Event::new(self.opt.session_id.clone(), typ, Some(payload));
        ev.turn = turn;
        ev.step = step;
        let seq = self.opt.log.append(&ev)?;
        // Observers run after the append, never before: an event a listener sees
        // is an event the log already holds, so a listener cannot promise
        // anything the log does not.
        if !self.opt.dispatch.is_empty() {
            let view = crate::dispatch::EventView::new(&typ, turn, step, ev.payload.as_ref());
            self.opt.dispatch.emit(&view);
        }
        Ok(seq)
    }

    /// Emit a live-only event that is not a durable log row. DSH's inbox
    /// notifications and `agent/turn-stopping` are observers of an action, not
    /// session facts, so they go only to live listeners.
    pub(super) fn emit_live(&self, typ: &'static str, turn: u32, step: u32, payload: Value) {
        if self.opt.dispatch.is_empty() {
            return;
        }
        let view = crate::dispatch::EventView::named(typ, turn, step, Some(&payload));
        self.opt.dispatch.emit(&view);
    }

    pub(super) fn emit_inbox_inserted(&self, msg: &crate::inbox::Msg) {
        self.emit_inbox_state("agent/inbox/inserted", msg);
    }

    pub(super) fn emit_inbox_discarded(&self, msg: &crate::inbox::Msg) {
        self.emit_inbox_state("agent/inbox/discarded", msg);
    }

    fn emit_inbox_state(&self, typ: &'static str, msg: &crate::inbox::Msg) {
        self.emit_live(
            typ,
            self.cur_turn.load(Ordering::SeqCst),
            self.cur_step.load(Ordering::SeqCst),
            json!({"message": msg.payload()}),
        );
    }

    pub(super) fn emit_inbox_claimed(&self, msg: &crate::inbox::Msg, turn: u32) {
        self.emit_live(
            "agent/inbox/claimed",
            turn,
            self.cur_step.load(Ordering::SeqCst),
            json!({"message": msg.payload(), "turn": turn}),
        );
    }

    pub(super) fn record_error(&self, message: &str, code: &str, retryable: bool) {
        // Append failures on the diagnostic channel are deliberately ignored;
        // the primary outcome is carried by the turn's own events.
        //
        // The envelope names the turn and step the error belongs to. It used to
        // write zero/zero, which made a turn-scoped reader (`turn_facts`) unable
        // to see the error at all; the log looked like a clean turn.
        let turn = self.cur_turn.load(Ordering::SeqCst);
        let step = self.cur_step.load(Ordering::SeqCst);
        let _ = self.emit(turn, step, error_event(message, code, retryable));
    }

    pub(super) fn record_error_from(&self, err: &Error) {
        self.record_error(err.message(), code_of(err), retryable_of(err));
    }

    /// Record a hook rewrite as one `hook/rewrite` event, one line per phase that
    /// actually changed something. `changed` is the list of hook names that
    /// rewrote the request; an empty list means no hook changed anything and no
    /// event is written (the inert case must stay silent).
    pub(super) fn record_hook_rewrite(
        &self,
        turn: u32,
        step: u32,
        phase: &str,
        changed: &[String],
    ) {
        if changed.is_empty() {
            return;
        }
        let _ = self.emit(
            turn,
            step,
            (
                EventType::HOOK_REWRITE,
                json!({"phase": phase, "hook": changed.join(","), "changed": changed.len()}),
            ),
        );
    }

    pub(super) fn record_tool_hook_rewrite(
        &self,
        turn: u32,
        step: u32,
        call_id: &str,
        changed: &[String],
    ) {
        if changed.is_empty() {
            return;
        }
        let _ = self.emit(
            turn,
            step,
            (
                EventType::HOOK_REWRITE,
                json!({
                    "phase": "post-tool",
                    "hook": changed.join(","),
                    "changed": changed.len(),
                    "callId": call_id,
                }),
            ),
        );
    }

    pub(super) fn record_tool_calls(&self, turn: u32, step: u32, calls: &[ToolCall]) {
        for c in calls {
            let args = if c.args.is_null() {
                json!({})
            } else {
                c.args.clone()
            };
            let _ = self.emit(
                turn,
                step,
                (
                    EventType::TOOL_CALL,
                    json!({"callId": c.id, "tool": c.name, "args": args}),
                ),
            );
        }
    }

    // ---- step loop --------------------------------------------------------
}
