//! Bridges the sandbox crate's `Enforcer` onto `agent-evolution-exec`'s `Sandbox` trait.
//!
//! Layer L3. The two traits have the same shape but live in crates that must not
//! know about each other: `agent-evolution-exec` is L1 and deliberately has no sandbox
//! dependency, and `agent-evolution-tool` names only `agent_evolution_exec::Sandbox`. This module
//! is the one place that knows both, so a command started by the `shell` tool or
//! typed into the terminal is confined by the enforcer the host built.
//!
//! It is not optional plumbing. Before this bridge reached the tool set,
//! `--sandbox` reached the policy layer (which decides whether to ask) and the
//! terminal, but every command the `shell` tool started ran with this process's
//! own privileges: the flag named a guarantee the kernel was never given, which
//! is the one thing `agent-evolution-sandbox` exists to prevent.

use std::sync::Arc;

use agent_evolution_core::Result;

/// One enforcer, seen through `agent-evolution-exec`'s trait.
pub struct ExecSandbox {
    enforcer: Arc<dyn agent_evolution_sandbox::Enforcer>,
    /// The policy the enforcer was built from, retained so the tool layer can
    /// derive a one-call policy (an approved `extra_write`) without rebuilding
    /// the base enforcer. `None` for legacy constructors and tests.
    spec: Option<agent_evolution_sandbox::Spec>,
}

impl ExecSandbox {
    pub fn new(enforcer: Arc<dyn agent_evolution_sandbox::Enforcer>) -> Self {
        Self {
            enforcer,
            spec: None,
        }
    }

    /// Attach the policy source. `enforcer` must have been built from the same
    /// `spec`; this is an assertion of provenance, not a second install.
    pub fn with_spec(
        enforcer: Arc<dyn agent_evolution_sandbox::Enforcer>,
        spec: agent_evolution_sandbox::Spec,
    ) -> Self {
        Self {
            enforcer,
            spec: Some(spec),
        }
    }
}

impl agent_evolution_exec::Sandbox for ExecSandbox {
    fn name(&self) -> &str {
        self.enforcer.name()
    }

    fn policy(&self) -> agent_evolution_exec::SandboxPolicy {
        match &self.spec {
            Some(spec) => agent_evolution_exec::SandboxPolicy {
                mode: spec.mode.as_str().to_string(),
                workspace: spec.workspace.clone(),
                extra_write: spec.extra_write.clone(),
                allow_net: spec.allow_net,
            },
            None => agent_evolution_exec::SandboxPolicy::default(),
        }
    }

    fn for_policy(
        &self,
        policy: &agent_evolution_exec::SandboxPolicy,
    ) -> agent_evolution_core::Result<Option<Arc<dyn agent_evolution_exec::Sandbox>>> {
        let Some(base) = &self.spec else {
            return Ok(None);
        };
        let mode = agent_evolution_sandbox::mode_from_str(&policy.mode).ok_or_else(|| {
            agent_evolution_core::Error::new(
                agent_evolution_core::ErrorKind::Invalid,
                format!(
                    "sandbox: invalid per-call mode {:?}: use read-only, workspace-write or full-access",
                    policy.mode
                ),
            )
        })?;
        let mut spec = base.clone();
        spec.mode = mode;
        if !policy.workspace.is_empty() {
            spec.workspace = policy.workspace.clone();
        }
        spec.allow_net = policy.allow_net;
        spec.extra_write = policy.extra_write.clone();
        let enforcer = agent_evolution_sandbox::new(spec, None)?;
        Ok(Some(Arc::new(ExecSandbox::new(Arc::from(enforcer)))))
    }

    fn enforcement(&self) -> agent_evolution_exec::Enforcement {
        match self.enforcer.enforcement() {
            agent_evolution_sandbox::Enforcement::Full => agent_evolution_exec::Enforcement::Full,
            agent_evolution_sandbox::Enforcement::Partial => {
                agent_evolution_exec::Enforcement::Partial
            }
            agent_evolution_sandbox::Enforcement::None => agent_evolution_exec::Enforcement::None,
        }
    }

    fn apply(&self, command: &mut std::process::Command) -> Result<()> {
        self.enforcer.apply(command)
    }

    fn abort_apply(&self) {
        self.enforcer.abort_apply()
    }

    fn after_start(&self, pid: u32) -> Result<()> {
        self.enforcer.after_start(pid)
    }

    fn denial_signatures(&self) -> &'static [&'static str] {
        self.enforcer.denial_signatures()
    }

    fn runner_failure_signatures(&self) -> &'static [&'static str] {
        self.enforcer.runner_failure_signatures()
    }

    fn runner_failure_exit_codes(&self) -> &'static [i32] {
        self.enforcer.runner_failure_exit_codes()
    }

    fn runner_failure_informational_lines(&self) -> &'static [&'static str] {
        self.enforcer.runner_failure_informational_lines()
    }
}

/// The same enforcer, as the handle the tool layer holds.
pub fn tool_sandbox(
    enforcer: Arc<dyn agent_evolution_sandbox::Enforcer>,
) -> Arc<dyn agent_evolution_exec::Sandbox> {
    Arc::new(ExecSandbox::new(enforcer))
}

/// Like [`tool_sandbox`], but remembers the installed policy so a tool can ask
/// for a one-call override (an approved additional writable root) through
/// [`agent_evolution_exec::Sandbox::for_policy`].
pub fn tool_sandbox_with_spec(
    enforcer: Arc<dyn agent_evolution_sandbox::Enforcer>,
    spec: agent_evolution_sandbox::Spec,
) -> Arc<dyn agent_evolution_exec::Sandbox> {
    Arc::new(ExecSandbox::with_spec(enforcer, spec))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Forwards its name and counts applies, so a test can tell that the bridge
    /// called through rather than reporting something of its own.
    struct Fake {
        applies: AtomicUsize,
    }

    impl agent_evolution_sandbox::Enforcer for Fake {
        fn name(&self) -> &str {
            "fake-enforcer"
        }
        fn support(&self) -> agent_evolution_sandbox::Support {
            agent_evolution_sandbox::Support {
                detail: "a test enforcer".to_string(),
                ..agent_evolution_sandbox::Support::default()
            }
        }
        fn apply(&self, _command: &mut std::process::Command) -> Result<()> {
            self.applies.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn close(&self) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_bridge_forwards_to_the_enforcer_it_was_given() {
        let fake = Arc::new(Fake {
            applies: AtomicUsize::new(0),
        });
        let enforcer: Arc<dyn agent_evolution_sandbox::Enforcer> = Arc::clone(&fake) as Arc<_>;
        let bridge = tool_sandbox(enforcer);
        assert_eq!(bridge.name(), "fake-enforcer");
        let mut command = std::process::Command::new("no-such-program");
        bridge.apply(&mut command).expect("the fake always agrees");
        bridge.abort_apply();
        assert_eq!(fake.applies.load(Ordering::SeqCst), 1);
    }

    /// The runner writes the raw command line into one variable name and the
    /// enforcer looks for another; both crates spell the name themselves
    /// because neither may depend on the other. This file is the one place that
    /// sees both, so it is where the two spellings are held together.
    #[test]
    fn the_raw_command_line_variable_is_spelled_the_same_on_both_sides() {
        assert_eq!(
            agent_evolution_exec::RAW_CMDLINE_ENV,
            agent_evolution_sandbox::RAW_CMDLINE_ENV
        );
    }
}
