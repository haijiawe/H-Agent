//! A live registry of resident agents.
//!
//! The loop itself is deliberately single-agent: one `Agent` owns one log and
//! one turn at a time. A resident host still needs to find an agent by session
//! id, create it once, resume it after a restart, and release it without
//! leaving a background turn running. This registry is that map; it adds no
//! new session facts, because the session log remains the source of truth and
//! an entry can always be rebuilt from it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use haijiawe_core::{Error, ErrorKind, Result};

use crate::agent::Agent;
use crate::cancel::Cause;

/// In-process agents keyed by session id.
#[derive(Default)]
pub struct AgentRegistry {
    entries: Mutex<HashMap<String, Arc<Agent>>>,
}

impl AgentRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Agent>>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Insert an already built agent. Replacing an entry returns the previous
    /// handle; callers that need the old agent stopped must release it first.
    pub fn insert(&self, session_id: impl Into<String>, agent: Arc<Agent>) -> Option<Arc<Agent>> {
        self.lock().insert(session_id.into(), agent)
    }

    /// Build and register an agent only when the session is not already live.
    pub fn create<F>(&self, session_id: &str, build: F) -> Result<Arc<Agent>>
    where
        F: FnOnce() -> Result<Agent>,
    {
        if let Some(existing) = self.get(session_id) {
            return Ok(existing);
        }
        let agent = Arc::new(build()?);
        let mut entries = self.lock();
        if let Some(existing) = entries.get(session_id) {
            return Ok(Arc::clone(existing));
        }
        entries.insert(session_id.to_string(), Arc::clone(&agent));
        Ok(agent)
    }

    /// The live handle for a session, if one is registered.
    pub fn get(&self, session_id: &str) -> Option<Arc<Agent>> {
        self.lock().get(session_id).cloned()
    }

    /// Remove and return a handle without stopping it.
    pub fn remove(&self, session_id: &str) -> Option<Arc<Agent>> {
        self.lock().remove(session_id)
    }

    /// Stop the agent (disposed cause, queue cleared) and remove it from the
    /// registry. Returns `None` when the session was not registered.
    pub fn dispose(&self, session_id: &str) -> Result<Option<Arc<Agent>>> {
        let Some(agent) = self.remove(session_id) else {
            return Ok(None);
        };
        let _ = agent.cancel(Cause::Disposed, false);
        Ok(Some(agent))
    }

    /// Live session ids in insertion order is not promised; callers that care
    /// about rendering order sort the result.
    pub fn ids(&self) -> Vec<String> {
        self.lock().keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// Register under a session id that must be non-empty. A caller that
    /// passed an empty id is a bug in the host, not a session fact.
    pub fn require_id(session_id: &str) -> Result<()> {
        if session_id.trim().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "agent registry: session id is required",
            ));
        }
        Ok(())
    }
}
