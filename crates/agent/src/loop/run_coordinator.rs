//! In-flight runs keyed by an id, with one cancellation callback per run.
//!
//! This lives in the agent crate (not a host crate) so the turn loop, the
//! subagent runner and HTTP surfaces share one active-run table instead of
//! each keeping a private map and its own insert/remove/cancel-all loop.

use std::collections::HashMap;
use std::sync::Mutex;

struct ActiveRun<T> {
    handle: T,
    cancel: Box<dyn Fn() + Send + Sync>,
}

/// Active runs keyed by an id (usually a session id or a call id).
pub struct RunCoordinator<T> {
    runs: Mutex<HashMap<String, ActiveRun<T>>>,
}

impl<T> Default for RunCoordinator<T> {
    fn default() -> Self {
        Self {
            runs: Mutex::new(HashMap::new()),
        }
    }
}

impl<T> RunCoordinator<T> {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, ActiveRun<T>>> {
        self.runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Register one run. Returns the previous handle if the id was active.
    pub fn register(
        &self,
        id: impl Into<String>,
        handle: T,
        cancel: impl Fn() + Send + Sync + 'static,
    ) -> Option<T> {
        self.lock()
            .insert(
                id.into(),
                ActiveRun {
                    handle,
                    cancel: Box::new(cancel),
                },
            )
            .map(|previous| previous.handle)
    }

    /// Forget a finished run and return its handle.
    pub fn remove(&self, id: &str) -> Option<T> {
        self.lock().remove(id).map(|run| run.handle)
    }

    /// Forget a run only when its handle still satisfies `matches`.
    ///
    /// A worker that finishes late must not remove a newer registration under
    /// the same key; callers store a generation or turn number in the handle
    /// and compare it here while the table is locked.
    pub fn remove_if(&self, id: &str, matches: impl FnOnce(&T) -> bool) -> Option<T> {
        let mut runs = self.lock();
        if runs.get(id).is_some_and(|run| matches(&run.handle)) {
            runs.remove(id).map(|run| run.handle)
        } else {
            None
        }
    }

    /// Whether this id currently has an active run.
    pub fn contains(&self, id: &str) -> bool {
        self.lock().contains_key(id)
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Ask one run to cancel. Returns whether the id was active.
    pub fn cancel(&self, id: &str) -> bool {
        let runs = self.lock();
        match runs.get(id) {
            Some(run) => {
                (run.cancel)();
                true
            }
            None => false,
        }
    }

    /// Ask every active run to cancel. Returns how many were asked.
    pub fn cancel_all(&self) -> usize {
        let runs = self.lock();
        for run in runs.values() {
            (run.cancel)();
        }
        runs.len()
    }

    /// Stop every run with a caller-chosen action, keeping the returned handles
    /// intact for hosts that apply a different cause to each token.
    pub fn for_each(&self, mut action: impl FnMut(&T)) -> usize {
        let runs = self.lock();
        for run in runs.values() {
            action(&run.handle);
        }
        runs.len()
    }
}

impl<T: Clone> RunCoordinator<T> {
    /// Clone one active handle out without disturbing the registration.
    pub fn get(&self, id: &str) -> Option<T> {
        self.lock().get(id).map(|run| run.handle.clone())
    }

    /// Clone every active handle in id order, for shutdown diagnostics.
    pub fn handles(&self) -> Vec<T> {
        let runs = self.lock();
        let mut ids: Vec<&String> = runs.keys().collect();
        ids.sort();
        ids.into_iter()
            .filter_map(|id| runs.get(id).map(|run| run.handle.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn register_remove_and_cancel_use_the_same_key() {
        let coordinator: RunCoordinator<u32> = RunCoordinator::new();
        let cancelled = Arc::new(AtomicUsize::new(0));
        let flag = Arc::clone(&cancelled);
        coordinator.register("s1", 7, move || {
            flag.fetch_add(1, Ordering::SeqCst);
        });
        assert!(coordinator.contains("s1"));
        assert_eq!(coordinator.get("s1"), Some(7));
        assert!(coordinator.cancel("s1"));
        assert!(coordinator.cancel("s1"));
        assert_eq!(coordinator.cancel_all(), 1);
        assert_eq!(cancelled.load(Ordering::SeqCst), 3);
        assert_eq!(coordinator.remove("s1"), Some(7));
        assert!(coordinator.is_empty());
        assert!(!coordinator.cancel("s1"));
    }

    #[test]
    fn remove_if_keeps_a_newer_run_registered_under_the_same_key() {
        let coordinator: RunCoordinator<u32> = RunCoordinator::new();
        coordinator.register("s1", 1, || {});
        coordinator.register("s1", 2, || {});
        assert_eq!(coordinator.remove_if("s1", |run| *run == 1), None);
        assert_eq!(coordinator.get("s1"), Some(2));
        assert_eq!(coordinator.remove_if("s1", |run| *run == 2), Some(2));
        assert!(coordinator.is_empty());
    }
}
