//! One pass over the log, many independent projection cells.
//!
//! A projection unit is a pure state machine over committed events. It names
//! itself and its state version, has a default state for a fresh log, and
//! consumes one event at a time. Readers register only the units they need;
//! the registry feeds each event once, skips repeated sequence numbers per
//! cell, and isolates failures so one broken unit never stops the others.
//!
//! This is deliberately small. There is no dynamic loading and no event
//! vocabulary of its own: the units already own the decoding and the domain
//! rules, and this module only provides the shared cursor and dispatch.

use std::any::{Any, TypeId};

use h_agent_core::{Error, Event, Result};

/// One domain projection over committed session events.
pub trait Projection: Default + Send + Sync + 'static {
    /// Stable identity used in diagnostics and snapshots.
    const KEY: &'static str;
    /// Bumped only when the same log now folds to a different state shape.
    const VERSION: u32;

    /// Apply one new event. Returning an error marks this cell failed while
    /// leaving every other cell free to continue.
    fn apply(&mut self, event: &Event) -> Result<()>;
    /// Notified before this cell skips a repeated sequence number. Units that
    /// keep their own duplicate counter override this; the default is a no-op.
    fn on_duplicate(&mut self, _event: &Event) {}
}

/// Per-cell counters exposed for diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectionStats {
    pub key: &'static str,
    pub version: u32,
    pub observed_seq: u64,
    pub applied: u64,
    pub skipped: u64,
    pub failed: u64,
    pub last_error: Option<String>,
}

trait ErasedProjection: Send + Sync {
    fn key(&self) -> &'static str;
    fn version(&self) -> u32;
    fn observed_seq(&self) -> u64;
    fn apply(&mut self, event: &Event) -> Result<()>;
    fn reset(&mut self);
    fn stats(&self) -> ProjectionStats;
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

struct Cell<P: Projection> {
    state: P,
    observed_seq: u64,
    applied: u64,
    skipped: u64,
    failed: u64,
    last_error: Option<String>,
}

impl<P: Projection> Default for Cell<P> {
    fn default() -> Self {
        Self {
            state: P::default(),
            observed_seq: 0,
            applied: 0,
            skipped: 0,
            failed: 0,
            last_error: None,
        }
    }
}

impl<P: Projection> ErasedProjection for Cell<P> {
    fn key(&self) -> &'static str {
        P::KEY
    }

    fn version(&self) -> u32 {
        P::VERSION
    }

    fn observed_seq(&self) -> u64 {
        self.observed_seq
    }

    fn apply(&mut self, event: &Event) -> Result<()> {
        if event.seq != 0 && event.seq <= self.observed_seq {
            self.skipped = self.skipped.saturating_add(1);
            self.state.on_duplicate(event);
            return Ok(());
        }
        match self.state.apply(event) {
            Ok(()) => {
                self.applied = self.applied.saturating_add(1);
                if event.seq > self.observed_seq {
                    self.observed_seq = event.seq;
                }
                Ok(())
            }
            Err(error) => {
                self.failed = self.failed.saturating_add(1);
                self.last_error = Some(error.message().to_string());
                Err(error)
            }
        }
    }

    fn reset(&mut self) {
        *self = Self::default();
    }

    fn stats(&self) -> ProjectionStats {
        ProjectionStats {
            key: P::KEY,
            version: P::VERSION,
            observed_seq: self.observed_seq,
            applied: self.applied,
            skipped: self.skipped,
            failed: self.failed,
            last_error: self.last_error.clone(),
        }
    }

    fn as_any(&self) -> &dyn Any {
        &self.state
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        &mut self.state
    }
}

/// A set of independent projection cells fed by one event stream.
#[derive(Default)]
pub struct ProjectionRegistry {
    cells: Vec<Box<dyn ErasedProjection>>,
}

impl ProjectionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one unit. Registering the same type twice keeps it registered
    /// exactly once, so replaying setup code cannot double-apply events.
    pub fn register<P: Projection>(&mut self) -> &mut Self {
        self.register_with(P::default())
    }

    /// Register one unit with its initial state already chosen.
    pub fn register_with<P: Projection>(&mut self, state: P) -> &mut Self {
        if self.index_of::<P>().is_none() {
            self.cells.push(Box::new(Cell {
                state,
                ..Cell::default()
            }));
        }
        self
    }

    pub fn contains<P: Projection>(&self) -> bool {
        self.index_of::<P>().is_some()
    }

    fn index_of<P: Projection>(&self) -> Option<usize> {
        let wanted: TypeId = TypeId::of::<P>();
        self.cells
            .iter()
            .position(|cell| cell.as_any().type_id() == wanted)
    }

    pub fn get<P: Projection>(&self) -> Option<&P> {
        let index = self.index_of::<P>()?;
        self.cells[index].as_any().downcast_ref::<P>()
    }

    pub fn get_mut<P: Projection>(&mut self) -> Option<&mut P> {
        let index = self.index_of::<P>()?;
        self.cells[index].as_any_mut().downcast_mut::<P>()
    }

    pub fn observed_seq<P: Projection>(&self) -> Option<u64> {
        let index = self.index_of::<P>()?;
        Some(self.cells[index].observed_seq())
    }

    /// Feed one event to every registered cell in registration order.
    ///
    /// Every cell sees the event even when an earlier cell fails. The first
    /// failure is returned after the pass, so a caller that requires a strict
    /// fold can stop while lossy readers still get the state they asked for.
    pub fn apply(&mut self, event: &Event) -> Result<()> {
        let mut first_error: Option<Error> = None;
        for cell in &mut self.cells {
            if let Err(error) = cell.apply(event) {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Reset every cell to its initial state and cursor.
    pub fn reset(&mut self) {
        for cell in &mut self.cells {
            cell.reset();
        }
    }

    pub fn stats(&self) -> Vec<ProjectionStats> {
        self.cells.iter().map(|cell| cell.stats()).collect()
    }

    /// True when at least one cell failed on a past event.
    pub fn has_failures(&self) -> bool {
        self.cells.iter().any(|cell| cell.stats().failed > 0)
    }

    pub fn keys(&self) -> Vec<(&'static str, u32)> {
        self.cells
            .iter()
            .map(|cell| (cell.key(), cell.version()))
            .collect()
    }
}

impl std::fmt::Debug for ProjectionRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectionRegistry")
            .field("keys", &self.keys())
            .finish()
    }
}

/// Session metadata unit: title parts, model, modes, workspace, end state and
/// the duplicate-sequence counter used by every reader.
impl Projection for super::meta::SessionMeta {
    const KEY: &'static str = "session-meta";
    const VERSION: u32 = 1;

    fn apply(&mut self, event: &Event) -> Result<()> {
        if self.is_duplicate(event) {
            return Ok(());
        }
        super::meta::SessionMeta::apply(self, event)?;
        Ok(())
    }

    fn on_duplicate(&mut self, event: &Event) {
        let _ = self.is_duplicate(event);
    }
}

/// Turn lifecycle unit: accepts turn/step/session boundaries.
impl Projection for super::fold::TurnState {
    const KEY: &'static str = "turn-state";
    const VERSION: u32 = 1;

    fn apply(&mut self, event: &Event) -> Result<()> {
        self.observe_turn(event);
        Ok(())
    }
}

/// Approval unit: requests, decisions and pending removal.
impl Projection for super::fold::ApprovalProjection {
    const KEY: &'static str = "approvals";
    const VERSION: u32 = 1;

    fn apply(&mut self, event: &Event) -> Result<()> {
        self.observe(event);
        Ok(())
    }
}

/// Usage unit: assistant message usage parts and running totals.
impl Projection for super::fold::UsageProjection {
    const KEY: &'static str = "usage";
    const VERSION: u32 = 1;

    fn apply(&mut self, event: &Event) -> Result<()> {
        self.record_message(event);
        Ok(())
    }
}

#[cfg(test)]
fn invalid_key(message: &str) -> Error {
    Error::new(h_agent_core::ErrorKind::Invalid, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_core::EventType;
    use serde_json::json;

    #[derive(Default)]
    struct Counter {
        seen: Vec<u64>,
    }

    impl Projection for Counter {
        const KEY: &'static str = "counter";
        const VERSION: u32 = 1;

        fn apply(&mut self, event: &Event) -> Result<()> {
            self.seen.push(event.seq);
            Ok(())
        }
    }

    #[derive(Default)]
    struct Broken;

    impl Projection for Broken {
        const KEY: &'static str = "broken";
        const VERSION: u32 = 1;

        fn apply(&mut self, event: &Event) -> Result<()> {
            if event.seq == 2 {
                return Err(invalid_key("boom"));
            }
            Ok(())
        }
    }

    fn event(seq: u64, typ: EventType, payload: serde_json::Value) -> Event {
        let mut event = Event::new("s_test", typ, Some(payload));
        event.seq = seq;
        event
    }

    #[test]
    fn one_pass_feeds_every_cell_and_skips_duplicate_seqs_per_cell() {
        let mut registry = ProjectionRegistry::new();
        registry
            .register::<Counter>()
            .register::<super::super::fold::ApprovalProjection>();

        let first = event(1, EventType::TURN_START, json!({"number": 1}));
        let duplicate = first.clone();
        let second = event(2, EventType::STEP_START, json!({}));
        registry.apply(&first).expect("first");
        registry.apply(&duplicate).expect("duplicate");
        registry.apply(&second).expect("second");

        let counter = registry.get::<Counter>().expect("counter");
        assert_eq!(counter.seen, vec![1, 2]);
        assert_eq!(registry.observed_seq::<Counter>(), Some(2));
        let stats = registry.stats();
        let counter_stats = stats
            .iter()
            .find(|item| item.key == "counter")
            .expect("stats");
        assert_eq!(counter_stats.applied, 2);
        assert_eq!(counter_stats.skipped, 1);
    }

    #[test]
    fn a_failing_cell_does_not_stop_the_others() {
        let mut registry = ProjectionRegistry::new();
        registry.register::<Broken>().register::<Counter>();
        let one = event(1, EventType::STEP_START, json!({}));
        let two = event(2, EventType::STEP_START, json!({}));
        registry.apply(&one).expect("first");
        assert!(registry.apply(&two).is_err());
        let counter = registry.get::<Counter>().expect("counter");
        assert_eq!(counter.seen, vec![1, 2]);
        assert!(registry.has_failures());
        let broken = registry
            .stats()
            .into_iter()
            .find(|item| item.key == "broken")
            .expect("broken stats");
        assert_eq!(broken.failed, 1);
        assert_eq!(broken.observed_seq, 1);
        assert_eq!(broken.last_error.as_deref(), Some("boom"));
    }

    #[test]
    fn session_meta_folds_through_the_registry_with_the_same_duplicate_count() {
        let events = vec![
            event(
                1,
                EventType::SESSION_START,
                json!({"model": "m1", "workspace": "/w", "approve": "ask"}),
            ),
            event(2, EventType::SESSION_RENAMED, json!({"title": "first"})),
            event(2, EventType::SESSION_RENAMED, json!({"title": "first"})),
            event(3, EventType::MODEL_SELECTION, json!({"model": "m2"})),
            event(4, EventType::SESSION_END, json!({"reason": "done"})),
        ];

        let mut registry = ProjectionRegistry::new();
        registry.register::<super::super::meta::SessionMeta>();
        for row in &events {
            registry.apply(row).expect("apply");
        }
        let meta = registry
            .get::<super::super::meta::SessionMeta>()
            .expect("session meta cell");
        assert_eq!(meta.model, "m2");
        assert_eq!(meta.renamed_to, "first");
        assert_eq!(meta.workspace, "/w");
        assert!(meta.ended);
        assert_eq!(meta.end_reason, "done");
        assert_eq!(meta.duplicates, 1);
        assert_eq!(
            registry.observed_seq::<super::super::meta::SessionMeta>(),
            Some(4)
        );

        let mut direct = super::super::meta::SessionMeta::new();
        for row in &events {
            if !direct.is_duplicate(row) {
                direct.apply(row).expect("direct apply");
            }
        }
        assert_eq!(meta, &direct);
        assert_eq!(registry.keys(), vec![("session-meta", 1)]);
    }

    #[test]
    fn registering_twice_and_resetting_keep_one_clean_cell() {
        let mut registry = ProjectionRegistry::new();
        registry.register::<Counter>().register::<Counter>();
        assert_eq!(registry.keys(), vec![("counter", 1)]);
        registry
            .apply(&event(1, EventType::STEP_START, json!({})))
            .expect("apply");
        registry.reset();
        let counter = registry.get::<Counter>().expect("counter");
        assert!(counter.seen.is_empty());
        assert_eq!(registry.observed_seq::<Counter>(), Some(0));
        assert!(!registry.has_failures());
    }
}
