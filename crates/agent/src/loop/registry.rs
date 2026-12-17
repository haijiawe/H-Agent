//! A live registry of resident agents, and the owner-scoped factory that
//! creates them.
//!
//! The loop itself is deliberately single-agent: one `Agent` owns one log and
//! one turn at a time. A resident host still needs to find an agent by session
//! id, create it once, resume it after a restart, and release it without
//! leaving a background turn running. This registry is that map; it adds no
//! new session facts, because the session log remains the source of truth and
//! an entry can always be rebuilt from it.
//!
//! [`AgentFactory`] adds the lifecycle the bare map lacks: a handle remembers
//! which owner created the entry, setup is published only after it succeeds,
//! cancellation during setup never leaves a half-built entry behind, and
//! [`CreateMode::Restore`] reapplies the model selection recorded in the log
//! without writing a duplicate selection row.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use h_agent_core::{Error, ErrorKind, Result};
use serde_json::Value;

use crate::agent::{Agent, ModelSelection};
use crate::cancel::{Cancel, Cause};
use crate::err::cancelled_error;
use crate::tool::EventLog;

struct Entry {
    agent: Arc<Agent>,
    owner: Option<String>,
}

/// In-process agents keyed by session id.
#[derive(Default)]
pub struct AgentRegistry {
    entries: Mutex<HashMap<String, Entry>>,
}

impl AgentRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Insert an already built agent. Replacing an entry returns the previous
    /// handle; callers that need the old agent stopped must release it first.
    pub fn insert(&self, session_id: impl Into<String>, agent: Arc<Agent>) -> Option<Arc<Agent>> {
        self.lock()
            .insert(
                session_id.into(),
                Entry {
                    agent,
                    owner: None,
                },
            )
            .map(|entry| entry.agent)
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
            return Ok(Arc::clone(&existing.agent));
        }
        entries.insert(
            session_id.to_string(),
            Entry {
                agent: Arc::clone(&agent),
                owner: None,
            },
        );
        Ok(agent)
    }

    /// The live handle for a session, if one is registered.
    pub fn get(&self, session_id: &str) -> Option<Arc<Agent>> {
        self.lock().get(session_id).map(|e| Arc::clone(&e.agent))
    }

    /// Remove and return a handle without stopping it.
    pub fn remove(&self, session_id: &str) -> Option<Arc<Agent>> {
        self.lock().remove(session_id).map(|entry| entry.agent)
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

    fn get_owned(&self, owner: &str, session_id: &str) -> Option<Arc<Agent>> {
        self.lock()
            .get(session_id)
            .filter(|entry| entry.owner.as_deref() == Some(owner))
            .map(|entry| Arc::clone(&entry.agent))
    }

    fn insert_owned(&self, owner: &str, session_id: &str, agent: Arc<Agent>) -> Result<()> {
        let mut entries = self.lock();
        if entries.contains_key(session_id) {
            return Err(Error::new(
                ErrorKind::Conflict,
                format!("agent registry: session {session_id:?} is already live"),
            ));
        }
        entries.insert(
            session_id.to_string(),
            Entry {
                agent,
                owner: Some(owner.to_string()),
            },
        );
        Ok(())
    }

    /// Remove an entry only if it still belongs to `owner` and is the same
    /// agent instance. A stale handle must never dispose a replacement.
    fn remove_owned(
        &self,
        owner: &str,
        session_id: &str,
        agent: &Arc<Agent>,
    ) -> Result<Option<Arc<Agent>>> {
        let mut entries = self.lock();
        let Some(entry) = entries.get(session_id) else {
            return Ok(None);
        };
        if entry.owner.as_deref() != Some(owner) {
            return Err(Error::new(
                ErrorKind::Conflict,
                format!("agent registry: session {session_id:?} is owned by another owner"),
            ));
        }
        if !Arc::ptr_eq(&entry.agent, agent) {
            return Ok(None);
        }
        Ok(entries.remove(session_id).map(|entry| entry.agent))
    }

    fn owner_of(&self, session_id: &str) -> Option<String> {
        self.lock().get(session_id).and_then(|e| e.owner.clone())
    }
}

/// Data needed to create or restore an agent under a stable session id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentData {
    pub session_id: String,
    /// The model to use on create, or the recorded model to restore.
    pub model: String,
    /// The provider recorded with the selection, when the log has one.
    pub provider: Option<String>,
}

impl AgentData {
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            model: String::new(),
            provider: None,
        }
    }

    /// Fold the recorded selection out of a log. `session/start` supplies the
    /// initial model and the last `model/selection` row wins, mirroring what a
    /// resumed resident host should show.
    pub fn from_log(log: &dyn EventLog, session_id: impl Into<String>) -> Result<Self> {
        let mut data = Self::new(session_id);
        for event in log.read_all()? {
            let Some(payload) = event.payload.as_ref().and_then(Value::as_object) else {
                continue;
            };
            if event.typ == "session/start" || event.typ == "model/selection" {
                if let Some(model) = payload.get("model").and_then(Value::as_str) {
                    data.model = model.to_string();
                }
                if let Some(provider) = payload.get("provider").and_then(Value::as_str) {
                    data.provider = Some(provider.to_string());
                }
            }
        }
        Ok(data)
    }
}

/// Whether a factory call starts a new session or restores an existing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateMode {
    Create,
    Restore,
}

/// An owner-scoped handle to one live agent. Dropping the handle disposes the
/// entry it created; a stale handle cannot remove a different owner's agent or
/// a newer replacement under the same session id.
pub struct AgentHandle {
    owner: String,
    session_id: String,
    agent: Arc<Agent>,
    registry: Arc<AgentRegistry>,
    disposed: AtomicBool,
}

impl std::fmt::Debug for AgentHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentHandle")
            .field("owner", &self.owner)
            .field("session_id", &self.session_id)
            .field("disposed", &self.is_disposed())
            .finish()
    }
}

impl AgentHandle {
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn agent(&self) -> &Arc<Agent> {
        &self.agent
    }

    pub fn is_disposed(&self) -> bool {
        self.disposed.load(Ordering::SeqCst)
    }

    /// Dispose the owned entry, stopping any running turn with the disposed
    /// cause. Idempotent.
    pub fn dispose(&self) -> Result<Option<Arc<Agent>>> {
        if self.disposed.swap(true, Ordering::SeqCst) {
            return Ok(None);
        }
        let removed = self
            .registry
            .remove_owned(&self.owner, &self.session_id, &self.agent)?;
        if let Some(agent) = &removed {
            let _ = agent.cancel(Cause::Disposed, false);
        }
        Ok(removed)
    }
}

impl Drop for AgentHandle {
    fn drop(&mut self) {
        let _ = self.dispose();
    }
}

/// Owner-scoped agent lifecycle on top of an [`AgentRegistry`].
///
/// The owner label is opaque to the kernel: a host may use a user id, a
/// connection id, or a workspace key. It exists so one owner's stale handle
/// cannot release another owner's agent.
#[derive(Clone)]
pub struct AgentFactory {
    owner: String,
    registry: Arc<AgentRegistry>,
}

impl AgentFactory {
    pub fn new(owner: impl Into<String>, registry: Arc<AgentRegistry>) -> Self {
        Self {
            owner: owner.into(),
            registry,
        }
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn registry(&self) -> &Arc<AgentRegistry> {
        &self.registry
    }

    /// Look up a session owned by this factory.
    pub fn get(&self, session_id: &str) -> Option<Arc<Agent>> {
        self.registry.get_owned(&self.owner, session_id)
    }

    /// The owner recorded for a session, if any.
    pub fn owner_of(&self, session_id: &str) -> Option<String> {
        self.registry.owner_of(session_id)
    }

    /// Create and publish an agent. Setup runs before publication; if it
    /// fails, or if `cancel` is raised before or during it, nothing is
    /// published and any built agent is disposed.
    pub fn create<F>(&self, session_id: &str, setup: F) -> Result<AgentHandle>
    where
        F: FnOnce(&Cancel) -> Result<Agent>,
    {
        self.create_with_cancel(session_id, Cancel::default(), setup)
    }

    pub fn create_with_cancel<F>(
        &self,
        session_id: &str,
        cancel: Cancel,
        setup: F,
    ) -> Result<AgentHandle>
    where
        F: FnOnce(&Cancel) -> Result<Agent>,
    {
        let data = AgentData::new(session_id);
        self.create_from_data(data, CreateMode::Create, cancel, setup)
    }

    /// Restore an existing session: create the agent, reapply the logged
    /// model/provider selection without emitting another selection row, then
    /// publish it.
    pub fn resume<F>(&self, data: AgentData, setup: F) -> Result<AgentHandle>
    where
        F: FnOnce(&Cancel) -> Result<Agent>,
    {
        self.create_from_data(data, CreateMode::Restore, Cancel::default(), setup)
    }

    pub fn create_from_data<F>(
        &self,
        data: AgentData,
        mode: CreateMode,
        cancel: Cancel,
        setup: F,
    ) -> Result<AgentHandle>
    where
        F: FnOnce(&Cancel) -> Result<Agent>,
    {
        AgentRegistry::require_id(&data.session_id)?;
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        if self.registry.owner_of(&data.session_id).is_some()
            || self.registry.get(&data.session_id).is_some()
        {
            return Err(Error::new(
                ErrorKind::Conflict,
                format!(
                    "agent factory: session {:?} is already live",
                    data.session_id
                ),
            ));
        }

        let built = match setup(&cancel) {
            Ok(agent) => agent,
            Err(error) => {
                if cancel.is_cancelled() {
                    return Err(cancelled_error());
                }
                return Err(error);
            }
        };
        if cancel.is_cancelled() {
            let _ = built.cancel(Cause::Disposed, false);
            return Err(cancelled_error());
        }
        if mode == CreateMode::Restore && !data.model.trim().is_empty() {
            let selection = ModelSelection {
                provider: data.provider.clone(),
                model: data.model.clone(),
                reasoning_effort: None,
                max_tokens: None,
            };
            if let Err(error) = built.restore_selection(selection) {
                let _ = built.cancel(Cause::Disposed, false);
                return Err(error);
            }
        }

        let agent = Arc::new(built);
        if let Err(error) = self
            .registry
            .insert_owned(&self.owner, &data.session_id, Arc::clone(&agent))
        {
            let _ = agent.cancel(Cause::Disposed, false);
            return Err(error);
        }
        Ok(AgentHandle {
            owner: self.owner.clone(),
            session_id: data.session_id,
            agent,
            registry: Arc::clone(&self.registry),
            disposed: AtomicBool::new(false),
        })
    }

    /// Dispose a session only if it belongs to this factory's owner.
    pub fn dispose(&self, session_id: &str) -> Result<Option<Arc<Agent>>> {
        let mut entries = self.registry.lock();
        let Some(entry) = entries.get(session_id) else {
            return Ok(None);
        };
        if entry.owner.as_deref() != Some(self.owner.as_str()) {
            return Err(Error::new(
                ErrorKind::Conflict,
                format!("agent factory: session {session_id:?} is owned by another owner"),
            ));
        }
        let removed = entries.remove(session_id).map(|entry| entry.agent);
        drop(entries);
        if let Some(agent) = &removed {
            let _ = agent.cancel(Cause::Disposed, false);
        }
        Ok(removed)
    }

    /// Dispose every session owned by this factory.
    pub fn dispose_all(&self) -> Vec<Arc<Agent>> {
        let mut entries = self.registry.lock();
        let ids: Vec<String> = entries
            .iter()
            .filter(|(_, entry)| entry.owner.as_deref() == Some(self.owner.as_str()))
            .map(|(id, _)| id.clone())
            .collect();
        let removed: Vec<Arc<Agent>> = ids
            .into_iter()
            .filter_map(|id| entries.remove(&id).map(|entry| entry.agent))
            .collect();
        drop(entries);
        for agent in &removed {
            let _ = agent.cancel(Cause::Disposed, false);
        }
        removed
    }
}