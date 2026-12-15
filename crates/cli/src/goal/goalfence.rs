//! The goal race fence: re-check a reservation against the log at a checkpoint.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use haijiawe_agent::{Hook, HookCall, HookOutcome};
use haijiawe_core::{Error, ErrorKind};
use haijiawe_goal::{fence_goal, FenceOutcome, Goal, GoalFold, Reservation};
use haijiawe_session::Store;

/// A resident goal fold over one log.
///
/// The goal itself lives in the log. This remembers the prefix already folded
/// and the queue that prefix produced, so a steady-state fence reads only the
/// rows appended since the previous step instead of the whole session.
#[derive(Default)]
struct GoalWatch {
    fold: GoalFold,
    offset: Option<u64>,
}

impl GoalWatch {
    fn goal(&mut self, path: &Path) -> haijiawe_core::Result<Option<Goal>> {
        if !path.exists() {
            self.fold = GoalFold::new();
            self.offset = None;
            return Ok(None);
        }
        let store = Store::open(path, haijiawe_session::store::configured())?;
        if let Some(offset) = self.offset {
            let tail = store.tail_offset()?;
            if tail == offset {
                return Ok(self.fold.goal().cloned());
            }
            if tail < offset {
                self.fold = GoalFold::new();
                self.offset = Some(0);
            }
            let start = self.offset.unwrap_or(0);
            let mut fold = self.fold.clone();
            let next = store.read_after(start, |event| {
                fold.push(event);
                Ok(())
            })?;
            self.fold = fold;
            self.offset = Some(next);
            return Ok(self.fold.goal().cloned());
        }
        let mut fold = GoalFold::new();
        let next = store.read_after(0, |event| {
            fold.push(event);
            Ok(())
        })?;
        self.fold = fold;
        self.offset = Some(next);
        Ok(self.fold.goal().cloned())
    }
}

/// Build a `pre-step` hook that fences a continuation round.
///
/// The hook runs before every model step of the round. It re-reads the session
/// log (the single truth) and compares it to the reservation the loop opened the
/// round with. A mismatch returns an error, which the agent loop records as
/// `hook_failed` and aborts the step — so a round that was superseded, or whose
/// goal ended or was cancelled, stops before the next model call rather than
/// after it.
pub fn hook(log: &Path, reservation: Reservation) -> Hook {
    let log: PathBuf = log.to_path_buf();
    let watch = Mutex::new(GoalWatch::default());
    Hook::new("goal-fence", move |call: &HookCall<'_>| {
        if matches!(call, HookCall::PreStep { .. }) {
            let mut watch = match watch.lock() {
                Ok(watch) => watch,
                Err(poisoned) => poisoned.into_inner(),
            };
            let goal = watch.goal(&log).map_err(|e| {
                Error::new(
                    ErrorKind::Io,
                    format!("goal fence: cannot read the log: {}", e.message()),
                )
            })?;
            match fence_goal(goal, &reservation) {
                FenceOutcome::Valid => {}
                FenceOutcome::Ended { status } => {
                    return Err(Error::new(
                        ErrorKind::Conflict,
                        format!(
                            "goal {} is {}; stopping this round",
                            reservation.goal_id,
                            status.as_str()
                        ),
                    ));
                }
                FenceOutcome::Stale { revision, rounds } => {
                    return Err(Error::new(
                            ErrorKind::Conflict,
                            format!(
                                "goal {} was advanced by another entry (revision {revision}, round {}); this round is stale",
                                reservation.goal_id,
                                rounds + 1
                            ),
                        ));
                }
            }
        }
        Ok(HookOutcome::Unchanged)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use haijiawe_goal::{goal_continued, goal_created, goal_ended, Goal, StopReason};

    fn log_with(label: &str, events: &[haijiawe_core::Event]) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("haijiawe-goalfence-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("s.jsonl");
        let store = haijiawe_session::Store::open(&path, haijiawe_session::store::configured())
            .expect("open store");
        for event in events {
            store.append(event).expect("append");
        }
        path
    }

    fn reservation(goal: &Goal) -> Reservation {
        Reservation {
            goal_id: goal.id.clone(),
            revision: goal.revision,
            round: goal.rounds,
        }
    }

    #[test]
    fn a_current_round_passes_the_fence() {
        let goal = Goal::new("g1", "keep going", 3);
        let path = log_with("valid", &[goal_created("s", &goal)]);
        let mut hooks = haijiawe_agent::Hooks::none();
        hooks.push(hook(&path, reservation(&goal)));
        let (messages, changed) = hooks
            .run_pre_step(1, 1, Vec::new())
            .expect("valid round passes");
        assert!(messages.is_empty());
        assert!(changed.is_empty());
    }

    #[test]
    fn a_goal_advanced_after_the_first_step_is_seen_by_the_cursor() {
        let goal = Goal::new("g1", "keep going", 3);
        let path = log_with("advanced", &[goal_created("s", &goal)]);
        let mut hooks = haijiawe_agent::Hooks::none();
        hooks.push(hook(&path, reservation(&goal)));
        hooks
            .run_pre_step(1, 1, Vec::new())
            .expect("the first step sees the current goal");

        let store = haijiawe_session::Store::open(&path, haijiawe_session::store::configured())
            .expect("open store");
        store
            .append(&goal_continued("s", &goal, 1))
            .expect("another entrant advances the goal");

        let err = hooks
            .run_pre_step(1, 2, Vec::new())
            .expect_err("the cursor must see the appended continuation");
        assert_eq!(err.kind(), haijiawe_core::ErrorKind::Invalid);
        assert!(err.message().contains("stale"), "{}", err.message());
    }

    #[test]
    fn an_ended_goal_stops_the_round_at_the_next_step() {
        let goal = Goal::new("g1", "keep going", 3);
        let created = goal_created("s", &goal);
        let ended = goal_ended("s", &goal, StopReason::Cancelled, None);
        let path = log_with("ended", &[created, ended]);
        let mut hooks = haijiawe_agent::Hooks::none();
        hooks.push(hook(&path, reservation(&goal)));
        let err = hooks
            .run_pre_step(1, 1, Vec::new())
            .expect_err("ended goal must fence");
        // `Hooks` re-wraps a hook error as `hook_failed` (ErrorKind::Invalid) with the
        // hook's name; the goal verdict is still in the message.
        assert_eq!(err.kind(), haijiawe_core::ErrorKind::Invalid);
        assert!(err.message().contains("goal-fence"));
        assert!(err.message().contains("cancelled"));
    }
}
