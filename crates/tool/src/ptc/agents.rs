//! Letting a script start child agents.
//!
//! A script's value is one decision replacing many calls; fanning work out to
//! several agents is the same shape, one level up. What this module owns is only
//! the seam: a script asks for an agent, and whatever the host wired answers.
//!
//! Three things are deliberately not here: the runner (the wiring supplies one,
//! and it is the same runner `team` and `workflow` use, so a script cannot reach
//! a second, weaker child path), the log (the loop is the only writer, and a row
//! per agent is what the tool hands back), and policy (an agent costs what it
//! costs because the runner's own tool gate decides, exactly as a handwritten
//! delegation does).
//!
//! Nothing here is a background daemon. `background` in a spec starts the agent
//! on a thread and lets the script keep going, but the tool still waits for every
//! live job before it returns: a script may parallelise inside its own call, and
//! may not outlive the turn that started it.

use std::sync::{Arc, Mutex};

/// What a script asked for, decoded and shape-checked by the host.
///
/// `deny_unknown_fields` at the JSON edge is what makes a typo a refusal instead
/// of a silently ignored option: a script that wrote `tsk` instead of `task`
/// would otherwise start an agent with no task and look like it worked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentSpec {
    /// A short name for this agent, used in rows and in the reply. Empty means
    /// the host names it by position.
    pub name: String,
    /// What this agent is asked to do.
    pub prompt: String,
    /// Tool allow-list for the child. `Some([])` means no tools; `None` means
    /// the runner decides.
    pub tools: Option<Vec<String>>,
    /// Persona name recorded on the child, when the runner has a roster.
    pub persona: String,
    /// Run the child in a fresh worktree.
    pub isolate: bool,
}

/// What an agent answered.
///
/// `ok: false` is a fact about the agent, not a failure of the runner: a small
/// error means the runner itself could not start one, and the note says which.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentRun {
    pub ok: bool,
    pub note: String,
    pub text: String,
}

/// The one seam between this crate and whatever starts an agent.
///
/// `Send + Sync` because a script may start several at once, and the threads
/// that run them all hold the same value.
pub trait ScriptAgents: Send + Sync {
    /// Run one agent to completion.
    ///
    /// `Err` means the host could not run an agent at all (no runner, no
    /// provider); a child that ran and did badly is `Ok(AgentRun { ok: false })`.
    fn run(&self, spec: &AgentSpec) -> Result<AgentRun, String>;
}

/// The one-shot slot the wiring fills once it has a runner.
pub type AgentSlot = Arc<Mutex<Option<Arc<dyn ScriptAgents>>>>;

/// Give the script tool the runner its `agent()` calls use.
pub fn install_agents(slot: &AgentSlot, agents: Arc<dyn ScriptAgents>) {
    match slot.lock() {
        Ok(mut guard) => *guard = Some(agents),
        Err(poisoned) => *poisoned.into_inner() = Some(agents),
    }
}

/// Read the slot without panicking on a poisoned lock.
pub fn installed_agents(slot: &AgentSlot) -> Option<Arc<dyn ScriptAgents>> {
    match slot.lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    impl ScriptAgents for Echo {
        fn run(&self, spec: &AgentSpec) -> Result<AgentRun, String> {
            Ok(AgentRun {
                ok: true,
                note: spec.name.clone(),
                text: spec.prompt.clone(),
            })
        }
    }

    #[test]
    fn an_unfilled_slot_answers_nothing_rather_than_an_empty_agent() {
        let slot: AgentSlot = Arc::new(Mutex::new(None));
        assert!(installed_agents(&slot).is_none());
        install_agents(&slot, Arc::new(Echo));
        let agents = installed_agents(&slot).expect("filled");
        let run = agents
            .run(&AgentSpec {
                name: "scout".into(),
                prompt: "look".into(),
                ..AgentSpec::default()
            })
            .expect("ran");
        assert_eq!(run.note, "scout");
        assert_eq!(run.text, "look");
    }
}
