//! Construction, the inbox, plan mode, and the idle/phase flags.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Mutex;

use haijiawe_core::{Error, ErrorKind, EventType, Result};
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
            return Err(Error::new(ErrorKind::Invalid, "agent: Model is required"));
        }
        if opt.session_id.is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "agent: SessionID is required",
            ));
        }
        if opt.max_steps == 0 {
            return Err(Error::new(
                ErrorKind::Invalid,
                "agent: MaxSteps must be positive",
            ));
        }
        let system_fingerprint = haijiawe_core::fingerprint(opt.system.as_bytes());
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
            phase: AtomicU8::new(PHASE_IDLE),
            folded: Mutex::new(None),
            inbox: Mutex::new(InboxCursor::new()),
            system_fingerprint,
            system_checked: AtomicBool::new(false),
            image_offloads: Mutex::new(None),
            last_system: Mutex::new(String::new()),
        })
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
            .emit(0, 0, (EventType::AGENT_STATUS, json!({"phase": name})))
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
                "agent: Model is required when selecting a model",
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
                "agent: Provider is required when selecting a provider",
            ));
        }
        if model.trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "agent: Model is required when selecting a model",
            ));
        }
        if provider != self.opt.provider_name && !self.opt.providers.contains_key(&provider) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("agent: provider {provider:?} is not registered"),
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
    ) -> std::sync::Arc<dyn haijiawe_llm::Provider> {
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
        let msg = self.enqueue(text, Target::NextTurn)?;
        self.wake();
        Ok(msg)
    }

    /// Queue a next-step steering message and wake the drainer if idle.
    pub fn steer(self: &std::sync::Arc<Self>, text: &str) -> Result<Msg> {
        let msg = self.enqueue(text, Target::NextStep)?;
        self.wake();
        Ok(msg)
    }

    /// Queue a next-step injection without waking an idle agent.
    pub fn inject(&self, text: &str) -> Result<Msg> {
        self.enqueue(text, Target::NextStep)
    }

    /// Ensure one background drainer will run queued input once the agent is
    /// idle. Cheap to call repeatedly; only one thread drains at a time.
    pub fn wake(self: &std::sync::Arc<Self>) {
        if self.driver_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = std::sync::Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("haijiawe-agent-wake".into())
            .spawn(move || me.drain_queue());
        if spawned.is_err() {
            self.driver_running.store(false, Ordering::SeqCst);
        }
    }

    fn drain_queue(&self) {
        loop {
            self.wait_idle();
            let has_pending = self
                .pending()
                .map(|pending| !pending.is_empty())
                .unwrap_or(false);
            if has_pending {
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
                if !raced {
                    break;
                }
                if self.driver_running.swap(true, Ordering::SeqCst) {
                    break;
                }
            }
        }
    }

    /// The pending queues, folded out of the log.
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

    /// Take the head of a queue out of the log.
    pub(super) fn claim(&self, target: Target) -> Result<Option<Msg>> {
        let pending = self.pending()?;
        if pending.paused {
            return Ok(None);
        }
        let Some(head) = pending.queue(target).first().cloned() else {
            return Ok(None);
        };
        let ev = crate::inbox::splice(&self.opt.session_id, target, 0, 1, &[]);
        self.opt.log.append(&ev)?;
        Ok(Some(head))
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
        loop {
            let target = match self.claim(Target::NextStep) {
                Ok(Some(msg)) => {
                    let (result, err) = self.run(&msg.text);
                    let rejected = result.steps == 0 && err.is_some();
                    if rejected {
                        if let Err(requeue) = self.requeue_front(Target::NextStep, &msg) {
                            out.push(result);
                            return (out, Some(requeue));
                        }
                    }
                    out.push(result);
                    if let Some(e) = err {
                        return (out, Some(e));
                    }
                    continue;
                }
                Ok(None) => Target::NextTurn,
                Err(e) => return (out, Some(e)),
            };
            match self.claim(target) {
                Ok(Some(msg)) => {
                    let (result, err) = self.run(&msg.text);
                    let rejected = result.steps == 0 && err.is_some();
                    if rejected {
                        if let Err(requeue) = self.requeue_front(target, &msg) {
                            out.push(result);
                            return (out, Some(requeue));
                        }
                    }
                    out.push(result);
                    if let Some(e) = err {
                        return (out, Some(e));
                    }
                }
                Ok(None) => return (out, None),
                Err(e) => return (out, Some(e)),
            }
        }
    }

    /// Run one maintenance job while the loop is between turns.
    ///
    /// DSH's maintenance phase exists so background work (compaction, indexing)
    /// can happen without a model turn in flight. Here the job is a plain
    /// closure, and the phase is recorded on the log because unlike a turn, a
    /// maintenance window is something a reader has no other way to see: without
    /// agent/status an unexplained gap between two turns is indistinguishable
    /// from a slow provider.
    pub fn run_maintenance<F>(&self, job: F) -> Result<()>
    where
        F: FnOnce() -> Result<()>,
    {
        self.ensure_session()?;
        self.set_phase(PHASE_MAINTENANCE, true)?;
        let out = job();
        let _ = self.set_phase(PHASE_IDLE, true);
        out
    }

    /// Reinsert a claimed message at the head of its queue. Used when a step
    /// never opened because `pre-step` rejected the turn.
    pub(super) fn requeue_front(&self, target: Target, msg: &Msg) -> Result<()> {
        self.ensure_session()?;
        let _pending = self.pending()?;
        let ev = crate::inbox::splice(
            &self.opt.session_id,
            target,
            0,
            0,
            std::slice::from_ref(msg),
        );
        self.opt.log.append(&ev)?;
        Ok(())
    }

    /// Remove every pending message from both queues by appending one clear
    /// splice per non-empty queue. Pausing is not disturbed.
    pub fn clear_inbox(&self) -> Result<usize> {
        self.ensure_session()?;
        let pending = self.pending()?;
        let total = pending.next_turn.len() + pending.next_step.len();
        for ev in crate::inbox::clear(&self.opt.session_id, &pending) {
            self.opt.log.append(&ev)?;
        }
        Ok(total)
    }

    /// Stop the in-flight turn. By default this also clears the pending inbox,
    /// matching DSH's `cancel(cause, { keepInbox: false })`; pass
    /// `keep_inbox = true` to preserve queued work.
    pub fn cancel(&self, cause: Cause, keep_inbox: bool) -> Result<usize> {
        self.opt.cancel.cancel_with(cause);
        if keep_inbox {
            Ok(0)
        } else {
            self.clear_inbox()
        }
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
