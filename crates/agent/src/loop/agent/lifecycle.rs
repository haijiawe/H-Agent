//! Construction, the inbox, plan mode, and the idle/phase flags.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;

use h_agent_core::{Error, ErrorKind, EventType, Result};
use serde_json::json;

use crate::cancel::{Cancel, Cause};
use crate::inbox::{Inbox, Msg, Target};
use crate::payload::model_selection;

use super::*;

impl Agent {
    /// Validate the required knobs. Provider and log are `Arc`s, so presence is
    /// guaranteed by the type; model/session are checked to match the Go errors.
    pub fn new(opt: Options) -> Result<Self> {
        if opt.model.is_empty() {
            return Err(Error::new(ErrorKind::Invalid, "h-agent: Model is required"));
        }
        if opt.session_id.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "h-agent: SessionID is required",
            ));
        }
        if opt.max_steps == 0 {
            return Err(Error::new(
                ErrorKind::Invalid,
                "h-agent: MaxSteps must be positive",
            ));
        }
        let system_fingerprint = h_agent_core::fingerprint(opt.system.as_bytes());
        let selection = ModelSelection {
            provider: (!opt.provider_name.trim().is_empty()).then(|| opt.provider_name.clone()),
            model: opt.model.clone(),
            reasoning_effort: opt.reasoning_effort.clone(),
            max_tokens: opt.max_tokens,
        };
        Ok(Self {
            opt,
            cur_turn: AtomicU32::new(0),
            cur_step: AtomicU32::new(0),
            selection: Mutex::new(selection),
            prompt_sections: Mutex::new(PromptSections::new()),
            idle_lock: Mutex::new(()),
            idle_cv: std::sync::Condvar::new(),
            last_tools: Mutex::new(Vec::new()),
            last_route: Mutex::new(None),
            driver_running: AtomicBool::new(false),
            wake_requested: AtomicBool::new(false),
            disposed: AtomicBool::new(false),
            maintenance_cancel: Mutex::new(None),
            claim_discarded: AtomicBool::new(false),
            phase: AtomicU8::new(PHASE_IDLE),
            folded: Mutex::new(None),
            inbox: Mutex::new(InboxCursor::new()),
            system_fingerprint,
            system_checked: AtomicBool::new(false),
            image_offloads: Mutex::new(None),
            last_system: Mutex::new(String::new()),
            session_started: AtomicBool::new(false),
            hook_contexts: Mutex::new(Vec::new()),
            title_request: AtomicU64::new(0),
            title_write: Mutex::new(()),
        })
    }

    /// Queue hook context (or any host-provided context) to be sent once as a
    /// user message at the start of the next model step.
    pub fn inject_context(&self, text: impl Into<String>) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        let mut queue = self
            .hook_contexts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.push(text);
    }

    /// Fire `session-start` once per Agent instance, after the session log has
    /// been ensured. Errors stay fail-open, matching the external hook bridge:
    /// a broken observability script must not make a session unusable.
    pub(super) fn ensure_session_start_hook(&self, snap: &h_agent_session::projection::Snapshot) {
        if self.opt.hooks.is_empty() || self.session_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let source = if snap.turns.is_empty() {
            "startup"
        } else {
            "resume"
        };
        if let Ok(contexts) = self
            .opt
            .hooks
            .run_session_start(&self.opt.session_id, source)
        {
            for text in contexts {
                self.inject_context(text);
            }
        }
    }

    /// Take queued hook context for the first step of a turn.
    pub(super) fn take_hook_contexts(&self) -> Vec<String> {
        let mut queue = self
            .hook_contexts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *queue)
    }

    /// A handle callers use to cancel an in-flight turn.
    pub fn canceller(&self) -> Cancel {
        self.opt.cancel.clone()
    }

    /// Turn plan mode on or off. The next turn that starts reads it; a turn
    /// already running keeps the mode it started with, because flipping it
    /// mid-turn would let a write through a wall the model was told about.
    pub fn set_plan_mode(&self, on: bool) {
        self.opt.plan_mode.store(on, Ordering::SeqCst);
    }

    /// Whether plan mode is on right now.
    pub fn plan_mode(&self) -> bool {
        self.opt.plan_mode.load(Ordering::SeqCst)
    }

    // ---- the resident surface ---------------------------------------------
    //
    // DSH's `ReactLoopAgent` is a long-lived object with a phase, an inbox and a
    // `kick()` that runs turns until there is nothing left. h's loop has
    // always been `run(text)` = exactly one turn, and that stays: the CLI, the
    // HTTP server and every golden file depend on it. What this section adds is
    // the *resident* shape on top, so a caller that wants a queue gets one that
    // survives a restart instead of one that dies with the process.
    //
    // The queue itself lives in the log (`agent/inbox` rows). The only field
    // here is `InboxCursor`, a fold cursor over that log: every call reconciles
    // it against the file's tail, and a restart begins from nothing. That is
    // deliberate: an in-process deque would be a second copy of the truth, and
    // the whole point is that a second process can pick the work up.

    /// The phase a resident loop is in.
    pub fn phase(&self) -> &'static str {
        match self.phase.load(Ordering::SeqCst) {
            PHASE_RUNNING => "running",
            PHASE_MAINTENANCE => "maintenance",
            _ => "idle",
        }
    }

    /// Move to a phase and record it. A same-phase transition writes nothing:
    /// the log records changes, not heartbeats.
    pub(super) fn set_phase(&self, next: u8, record: bool) -> Result<()> {
        let prev = self.phase.swap(next, Ordering::SeqCst);
        if prev == next || !record {
            self.notify_phase(next);
            return Ok(());
        }
        let name = match next {
            PHASE_RUNNING => "running",
            PHASE_MAINTENANCE => "maintenance",
            _ => "idle",
        };
        let out = self
            .emit(0, 0, (EventType::H_AGENT_STATUS, json!({"phase": name})))
            .map(|_| ());
        self.notify_phase(next);
        out
    }

    pub(super) fn notify_phase(&self, next: u8) {
        if next == PHASE_IDLE {
            let _guard = self.idle_lock.lock().unwrap_or_else(|e| e.into_inner());
            self.idle_cv.notify_all();
        }
    }

    /// The shared prompt-section map. A runtime scope can keep a handle and
    /// mutate it while this Agent is resident.
    pub fn prompt_sections(&self) -> PromptSections {
        self.prompt_sections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Attach a different shared section map (for example a session scope's).
    pub fn attach_prompt_sections(&self, sections: PromptSections) {
        *self
            .prompt_sections
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = sections;
    }

    /// The base prompt plus any runtime sections currently installed.
    pub fn system_prompt(&self) -> String {
        let extra = self.prompt_sections().render();
        if extra.is_empty() {
            return self.opt.system.clone();
        }
        if self.opt.system.trim().is_empty() {
            extra
        } else {
            format!("{}\n\n{extra}", self.opt.system)
        }
    }

    /// The current model selection, effective from the next unprepared step.
    pub fn selection(&self) -> ModelSelection {
        self.selection
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Change the model-facing selection for the next unprepared step. A step
    /// already streaming keeps the selection it started with. Changing the model
    /// appends a session-scoped `model/selection` row; reasoning/max-tokens
    /// changes are visible in the next `request/context`.
    pub fn select_model(
        &self,
        model: impl Into<String>,
        reasoning_effort: Option<String>,
        max_tokens: Option<i64>,
    ) -> Result<ModelSelection> {
        let model = model.into();
        if model.trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "h-agent: Model is required when selecting a model",
            ));
        }
        let previous = {
            let mut guard = self.selection.lock().unwrap_or_else(|e| e.into_inner());
            let previous = guard.clone();
            guard.model = model.clone();
            guard.reasoning_effort = reasoning_effort;
            guard.max_tokens = max_tokens;
            previous
        };
        if previous.model != model {
            self.ensure_session()?;
            self.emit(0, 0, model_selection(&model, &previous.model))?;
        }
        Ok(self.selection())
    }

    /// Reapply a selection restored from the log without appending another
    /// `model/selection` row. Used by `AgentFactory` when resuming a session.
    pub(crate) fn restore_selection(&self, selection: ModelSelection) -> Result<()> {
        if selection.model.trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "h-agent: Model is required when restoring a model selection",
            ));
        }
        let mut guard = self.selection.lock().unwrap_or_else(|e| e.into_inner());
        *guard = selection;
        Ok(())
    }

    /// Switch to a named provider registered in [`Options::providers`] (or the
    /// main `provider` when the name matches `Options::provider_name`) and
    /// select its model. The switch is visible from the next unprepared step.
    pub fn select_provider(
        &self,
        provider: impl Into<String>,
        model: impl Into<String>,
        reasoning_effort: Option<String>,
        max_tokens: Option<i64>,
    ) -> Result<ModelSelection> {
        let provider = provider.into();
        let model = model.into();
        if provider.trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "h-agent: Provider is required when selecting a provider",
            ));
        }
        if model.trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "h-agent: Model is required when selecting a model",
            ));
        }
        if provider != self.opt.provider_name && !self.opt.providers.contains_key(&provider) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("h-agent: provider {provider:?} is not registered"),
            ));
        }
        let previous = {
            let mut guard = self.selection.lock().unwrap_or_else(|e| e.into_inner());
            let previous = guard.clone();
            guard.provider = Some(provider.clone());
            guard.model = model.clone();
            guard.reasoning_effort = reasoning_effort;
            guard.max_tokens = max_tokens;
            previous
        };
        if previous.model != model || previous.provider.as_deref() != Some(provider.as_str()) {
            self.ensure_session()?;
            let (typ, mut payload) = model_selection(&model, &previous.model);
            if previous.provider.as_deref() != Some(provider.as_str()) {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("provider".into(), json!(provider));
                    if let Some(from) = &previous.provider {
                        obj.insert("providerFrom".into(), json!(from));
                    }
                }
            }
            self.emit(0, 0, (typ, payload))?;
        }
        Ok(self.selection())
    }

    /// The provider label in force for a selection.
    pub fn selection_provider_name(&self, selection: &ModelSelection) -> String {
        selection
            .provider
            .clone()
            .unwrap_or_else(|| self.opt.provider_name.clone())
    }

    /// The provider implementation in force for a selection.
    pub fn provider_for(
        &self,
        selection: &ModelSelection,
    ) -> std::sync::Arc<dyn h_agent_llm::Provider> {
        if let Some(name) = &selection.provider {
            if let Some(provider) = self.opt.providers.get(name) {
                return std::sync::Arc::clone(provider);
            }
            if name == &self.opt.provider_name {
                return std::sync::Arc::clone(&self.opt.provider);
            }
        }
        std::sync::Arc::clone(&self.opt.provider)
    }

    /// Queue a follow-up turn and wake a drainer if this agent is idle. This is
    /// the async counterpart of `enqueue(..., Target::NextTurn)`.
    pub fn followup(self: &std::sync::Arc<Self>, text: &str) -> Result<Msg> {
        let waking_after_abort = self.waking_after_abort();
        let msg = self.enqueue(text, Target::NextTurn)?;
        self.wake_after(waking_after_abort);
        Ok(msg)
    }

    /// Queue a next-step steering message and wake the drainer if idle.
    ///
    /// Waking input cannot join an aborted activity, so when the active phase
    /// is already cancelled it goes to `next-turn` instead, matching DSH.
    pub fn steer(self: &std::sync::Arc<Self>, text: &str) -> Result<Msg> {
        let waking_after_abort = self.waking_after_abort();
        let target = if waking_after_abort {
            Target::NextTurn
        } else {
            Target::NextStep
        };
        let msg = self.enqueue(text, target)?;
        self.wake_after(waking_after_abort);
        Ok(msg)
    }

    fn waking_after_abort(&self) -> bool {
        self.phase.load(Ordering::SeqCst) != PHASE_IDLE && self.opt.cancel.is_cancelled()
    }

    /// Queue a next-step injection without waking an idle agent.
    pub fn inject(&self, text: &str) -> Result<Msg> {
        self.enqueue(text, Target::NextStep)
    }

    /// Ensure one background drainer will run queued input once the agent is
    /// idle. Cheap to call repeatedly; only one thread drains at a time.
    pub fn wake(self: &std::sync::Arc<Self>) {
        self.wake_after(false);
    }

    fn wake_after(self: &std::sync::Arc<Self>, wake_after_abort: bool) {
        if self.disposed.load(Ordering::SeqCst) {
            return;
        }
        let phase = self.phase.load(Ordering::SeqCst);
        if phase == PHASE_MAINTENANCE {
            // Maintenance owns the loop until its job returns; replay this
            // wake at convergence instead of starting a driver underneath it.
            self.wake_requested.store(true, Ordering::SeqCst);
            return;
        }
        if phase != PHASE_IDLE && wake_after_abort {
            // A wake aimed at an aborted activity is latched for the driver
            // boundary; the aborted turn cannot deliver it.
            self.wake_requested.store(true, Ordering::SeqCst);
        }
        if self.driver_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = std::sync::Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("agent-agent-wake".into())
            .spawn(move || me.drain_queue());
        if spawned.is_err() {
            self.driver_running.store(false, Ordering::SeqCst);
        }
    }

    fn drain_queue(&self) {
        loop {
            self.wait_idle();
            if self.disposed.load(Ordering::SeqCst) {
                self.driver_running.store(false, Ordering::SeqCst);
                return;
            }
            let has_pending = self
                .pending()
                .map(|pending| !pending.is_empty())
                .unwrap_or(false);
            if has_pending {
                // A fresh driver phase starts without a stale latch; wakeups
                // arriving during kick latch on this phase and replay below.
                self.wake_requested.store(false, Ordering::SeqCst);
                let _ = self.kick();
            }
            let still_pending = self
                .pending()
                .map(|pending| !pending.is_empty())
                .unwrap_or(false);
            if !still_pending {
                self.driver_running.store(false, Ordering::SeqCst);
                let raced = self
                    .pending()
                    .map(|pending| !pending.is_empty())
                    .unwrap_or(false);
                if !raced || self.disposed.load(Ordering::SeqCst) {
                    return;
                }
                if self.driver_running.swap(true, Ordering::SeqCst) {
                    return;
                }
            }
        }
    }

    /// The pending queues, folded out of the log.
    /// Copy messages another process left in the sidecar into this agent's
    /// durable queues. Runs under the sidecar lock and before any claim, so a
    /// cross-process `next-step` message is visible to the same step boundary
    /// as an in-process enqueue. No-op when the agent has no sidecar.
    pub(super) fn drain_external_inbox(&self) -> Result<()> {
        let Some(path) = self.opt.external_inbox.as_ref() else {
            return Ok(());
        };
        let sidecar = crate::inbox_sidecar::Sidecar::new(path);
        let _guard = sidecar.lock()?;
        let records = sidecar.read_locked()?;
        if records.is_empty() {
            sidecar.clear_locked()?;
            return Ok(());
        }
        self.ensure_session()?;
        let mut pending = self.pending()?;
        for record in &records {
            let Some(target) = record.target() else {
                continue;
            };
            let msg = record.msg();
            if pending.find(&msg.id).is_some() {
                // Already copied by an earlier attempt that failed after the
                // append but before clearing the sidecar.
                continue;
            }
            let event = crate::inbox::enqueue(&self.opt.session_id, target, &pending, &msg);
            self.opt.log.append(&event)?;
            crate::inbox::apply(&mut pending, &event);
            self.emit_inbox_inserted(&msg);
        }
        sidecar.clear_locked()?;
        Ok(())
    }

    pub fn pending(&self) -> Result<Inbox> {
        let mut cursor = self.inbox.lock().unwrap_or_else(|e| e.into_inner());
        cursor.pending(self.opt.log.as_ref())
    }

    /// Queue a message for a later turn or step.
    pub fn enqueue(&self, text: &str, target: Target) -> Result<Msg> {
        self.enqueue_from(text, target, None)
    }

    /// Queue a message and record where it came from.
    ///
    /// `source` is shown beside the message in the queue panel. It is optional
    /// because an older writer did not record one; a reader shows "not
    /// recorded" rather than guessing.
    pub fn enqueue_from(&self, text: &str, target: Target, source: Option<&str>) -> Result<Msg> {
        self.ensure_session()?;
        let pending = self.pending()?;
        let mut msg = Msg::new(text)?;
        if let Some(source) = source.filter(|value| !value.trim().is_empty()) {
            msg = msg.with_source(source);
        }
        let ev = crate::inbox::enqueue(&self.opt.session_id, target, &pending, &msg);
        self.opt.log.append(&ev)?;
        self.emit_inbox_inserted(&msg);
        Ok(msg)
    }

    /// Pause or resume delivery for both queues.
    ///
    /// A pause is a log row, not an in-memory switch: a second process sees it,
    /// and a crash between the click and the next claim cannot lose it. It stops
    /// the next claim; it does not cancel a turn that is already running.
    pub fn set_paused(&self, paused: bool) -> Result<()> {
        self.ensure_session()?;
        let pending = self.pending()?;
        if pending.paused == paused {
            return Ok(());
        }
        self.opt
            .log
            .append(&crate::inbox::set_paused(&self.opt.session_id, paused))?;
        Ok(())
    }

    /// Claim the complete batch for one step boundary: every queued next-step
    /// message, plus the head of next-turn when `include_turn` is true.
    pub(super) fn claim_batch(&self, include_turn: bool) -> Result<Vec<(Target, Msg)>> {
        self.drain_external_inbox()?;
        let pending = self.pending()?;
        if pending.paused {
            return Ok(Vec::new());
        }
        self.claim_discarded.store(false, Ordering::SeqCst);
        let mut claimed = Vec::new();
        let steps = pending.next_step.clone();
        if !steps.is_empty() {
            let ev =
                crate::inbox::splice(&self.opt.session_id, Target::NextStep, 0, steps.len(), &[]);
            self.opt.log.append(&ev)?;
            claimed.extend(steps.into_iter().map(|m| (Target::NextStep, m)));
        }
        if include_turn {
            if let Some(head) = pending.next_turn.first().cloned() {
                let ev = crate::inbox::splice(&self.opt.session_id, Target::NextTurn, 0, 1, &[]);
                self.opt.log.append(&ev)?;
                claimed.push((Target::NextTurn, head));
            }
        }
        Ok(claimed)
    }

    /// Return the not-yet-opened claim to the next-turn head, skipping ids that
    /// are already queued in either list.
    fn return_claim(&self, interrupted: bool) -> Result<()> {
        let pending = self.pending()?;
        let claims = if interrupted {
            pending.claim_interrupted.clone()
        } else {
            pending.claim_pending.clone()
        };
        if claims.is_empty() {
            return Ok(());
        }
        let queued: std::collections::HashSet<String> = pending
            .next_turn
            .iter()
            .chain(pending.next_step.iter())
            .map(|m| m.id.clone())
            .collect();
        let missing: Vec<Msg> = claims
            .into_iter()
            .filter(|m| !queued.contains(&m.id))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let ev = crate::inbox::splice(&self.opt.session_id, Target::NextTurn, 0, 0, &missing);
        self.opt.log.append(&ev)?;
        for msg in &missing {
            self.emit_inbox_inserted(msg);
        }
        Ok(())
    }

    /// Called before `turn/end` on an error/cancel path. A clear already
    /// discarded the claim, so nothing is returned.
    pub(super) fn return_claims(&self) -> Result<()> {
        if self.claim_discarded.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.return_claim(false)
    }

    /// Return claims left by an interrupted turn, once per driver start.
    pub(super) fn restore_interrupted(&self) -> Result<()> {
        self.return_claim(true)
    }

    /// Run turns until both queues are empty.
    ///
    /// `next-step` is drained before `next-turn`: a message queued for the next
    /// step was queued when something was running, so it is the more urgent of
    /// the two. Each claimed message becomes exactly one `run`, which keeps the
    /// one-turn-per-prompt invariant the rest of the tree relies on.
    ///
    /// This is synchronous, so `when_idle` is trivially true once it returns —
    /// see `kick` for why that is honest here rather than a stub.
    pub fn kick(&self) -> (Vec<RunResult>, Option<Error>) {
        let mut out = Vec::new();
        if let Err(e) = self.restore_interrupted() {
            return (out, Some(e));
        }
        if let Err(e) = self.ensure_session() {
            return (out, Some(e));
        }
        let previous = self.phase.load(Ordering::SeqCst);
        let _ = self.set_phase(PHASE_RUNNING, true);
        let outcome = loop {
            let claimed = match self.claim_batch(true) {
                Ok(claimed) => claimed,
                Err(e) => break Some(e),
            };
            if claimed.is_empty() {
                break None;
            }
            let (result, err) = self.run_claimed(&claimed);
            let blocked = result.reason == crate::payload::TURN_BLOCKED;
            let empty_turn = crate::is_empty_completion(result.steps, result.reason);
            out.push(result);
            if let Some(e) = err {
                break Some(e);
            }
            // DSH's `turn()` returns false for a blocked rejection or an empty
            // initial turn, which ends this driver rather than spinning.
            if blocked || empty_turn {
                break None;
            }
        };
        let _ = self.set_phase(previous, true);
        (out, outcome)
    }

    /// Run one maintenance job while the loop is between turns.
    ///
    /// DSH refuses maintenance while a turn is running; so do we. The status
    /// rows stay because agent's contract records them (unlike DSH, whose
    /// public status folds maintenance into idle).
    pub fn run_maintenance<F>(&self, job: F) -> Result<()>
    where
        F: FnOnce() -> Result<()>,
    {
        self.run_maintenance_with_cancel(|_| job())
    }

    /// Run one maintenance job with a fresh cancellation token, mirroring
    /// DSH's `runMaintenance(signal => ...)`. [`Agent::cancel`] aborts this
    /// token; a wake that arrives during the window is replayed after the loop
    /// returns to idle, unless the job was disposed or the wake was cleared.
    pub fn run_maintenance_with_cancel<F>(&self, job: F) -> Result<()>
    where
        F: FnOnce(&Cancel) -> Result<()>,
    {
        self.ensure_session()?;
        if self.phase.load(Ordering::SeqCst) != PHASE_IDLE {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "h-agent: phase is {}; maintenance requires idle",
                    self.phase()
                ),
            ));
        }
        let token = Cancel::default();
        *self
            .maintenance_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(token.clone());
        self.wake_requested.store(false, Ordering::SeqCst);
        if let Err(e) = self.set_phase(PHASE_MAINTENANCE, true) {
            *self
                .maintenance_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            return Err(e);
        }
        let out = job(&token);
        *self
            .maintenance_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let _ = self.set_phase(PHASE_IDLE, true);
        let has_pending = self
            .pending()
            .map(|pending| !pending.is_empty())
            .unwrap_or(false);
        if !self.disposed.load(Ordering::SeqCst)
            && self.wake_requested.swap(false, Ordering::SeqCst)
            && has_pending
        {
            let _ = self.kick();
        }
        out
    }

    /// Remove every pending message from both queues by appending one clear
    /// splice per non-empty queue, next-step first. Pausing is not disturbed.
    pub fn clear_inbox(&self) -> Result<usize> {
        self.ensure_session()?;
        self.claim_discarded.store(true, Ordering::SeqCst);
        let pending = self.pending()?;
        let total = pending.next_turn.len() + pending.next_step.len();
        for target in [Target::NextStep, Target::NextTurn] {
            let rows = pending.queue(target);
            if rows.is_empty() {
                continue;
            }
            let ev = crate::inbox::splice_with_outcome(
                &self.opt.session_id,
                target,
                0,
                rows.len(),
                &[],
                Some("canceled"),
            );
            self.opt.log.append(&ev)?;
            for msg in rows {
                self.emit_inbox_discarded(msg);
            }
        }
        Ok(total)
    }

    /// Stop the in-flight turn. By default this also clears the pending inbox
    /// first, matching DSH's `cancel(cause, { keepInbox: false })`; pass
    /// `keep_inbox = true` to preserve queued work. Clearing runs before the
    /// abort so an error path inside the aborted turn cannot put discarded
    /// input back.
    pub fn cancel(&self, cause: Cause, keep_inbox: bool) -> Result<usize> {
        let cleared = if keep_inbox {
            Ok(0)
        } else {
            self.clear_inbox()
        };
        if !keep_inbox {
            self.wake_requested.store(false, Ordering::SeqCst);
        }
        if cause == Cause::Disposed {
            self.disposed.store(true, Ordering::SeqCst);
        }
        self.opt.cancel.cancel_with(cause);
        if let Some(token) = self
            .maintenance_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            token.cancel_with(cause);
        }
        cleared
    }

    /// True when nothing is running.
    pub fn when_idle(&self) -> bool {
        self.phase() == "idle"
    }

    /// Block until the resident loop is idle. A turn already running on another
    /// thread wakes this one when it restores the idle phase.
    pub fn wait_idle(&self) {
        let mut guard = self.idle_lock.lock().unwrap_or_else(|e| e.into_inner());
        while !self.when_idle() {
            guard = self.idle_cv.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }
}
