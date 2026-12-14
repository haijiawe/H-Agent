//! Construction, the inbox, plan mode, and the idle/phase flags.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Mutex;

use agent_evolution_core::{Error, ErrorKind, EventType, Result};
use serde_json::json;

use crate::cancel::Cancel;
use crate::inbox::{Inbox, Msg, Target};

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
        let system_fingerprint = agent_evolution_core::fingerprint(opt.system.as_bytes());
        Ok(Self {
            opt,
            cur_turn: AtomicU32::new(0),
            cur_step: AtomicU32::new(0),
            last_tools: Mutex::new(Vec::new()),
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
    // `kick()` that runs turns until there is nothing left. agent-evolution's loop has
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
            return Ok(());
        }
        let name = match next {
            PHASE_RUNNING => "running",
            PHASE_MAINTENANCE => "maintenance",
            _ => "idle",
        };
        self.emit(0, 0, (EventType::AGENT_STATUS, json!({"phase": name})))
            .map(|_| ())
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

    /// True when nothing is running. A caller that needs "wait until the loop
    /// stops" gets the same answer, because `kick` cannot return while a turn is
    /// in flight.
    pub fn when_idle(&self) -> bool {
        self.phase() == "idle"
    }
}
