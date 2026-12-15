//! Bridges the sandbox crate's `Enforcer` onto `haijiawe-exec`'s `Sandbox` trait.
//!
//! Layer L3. The two traits have the same shape but live in crates that must not
//! know about each other: `haijiawe-exec` is L1 and deliberately has no sandbox
//! dependency, and `haijiawe-tool` names only `haijiawe_exec::Sandbox`. This module
//! is the one place that knows both, so a command started by the `shell` tool or
//! typed into the terminal is confined by the enforcer the host built.
//!
//! It is not optional plumbing. Before this bridge reached the tool set,
//! `--sandbox` reached the policy layer (which decides whether to ask) and the
//! terminal, but every command the `shell` tool started ran with this process's
//! own privileges: the flag named a guarantee the kernel was never given, which
//! is the one thing `haijiawe-sandbox` exists to prevent.

use std::sync::Arc;

use haijiawe_core::Result;

/// One enforcer, seen through `haijiawe-exec`'s trait.
pub struct ExecSandbox {
    enforcer: Arc<dyn haijiawe_sandbox::Enforcer>,
    /// The policy the enforcer was built from, retained so the tool layer can
    /// derive a one-call policy (an approved `extra_write`) without rebuilding
    /// the base enforcer. `None` for legacy constructors and tests.
    spec: Option<haijiawe_sandbox::Spec>,
}

impl ExecSandbox {
    pub fn new(enforcer: Arc<dyn haijiawe_sandbox::Enforcer>) -> Self {
        Self {
            enforcer,
            spec: None,
        }
    }

    /// Attach the policy source. `enforcer` must have been built from the same
    /// `spec`; this is an assertion of provenance, not a second install.
    pub fn with_spec(
        enforcer: Arc<dyn haijiawe_sandbox::Enforcer>,
        spec: haijiawe_sandbox::Spec,
    ) -> Self {
        Self {
            enforcer,
            spec: Some(spec),
        }
    }
}

impl haijiawe_exec::Sandbox for ExecSandbox {
    fn name(&self) -> &str {
        self.enforcer.name()
    }

    fn policy(&self) -> haijiawe_exec::SandboxPolicy {
        match &self.spec {
            Some(spec) => haijiawe_exec::SandboxPolicy {
                mode: spec.mode.as_str().to_string(),
                workspace: spec.workspace.clone(),
                extra_write: spec.extra_write.clone(),
                allow_net: spec.allow_net,
            },
            None => haijiawe_exec::SandboxPolicy::default(),
        }
    }

    fn for_policy(
        &self,
        policy: &haijiawe_exec::SandboxPolicy,
    ) -> haijiawe_core::Result<Option<Arc<dyn haijiawe_exec::Sandbox>>> {
        let Some(base) = &self.spec else {
            return Ok(None);
        };
        let mode = haijiawe_sandbox::mode_from_str(&policy.mode).ok_or_else(|| {
            haijiawe_core::Error::new(
                haijiawe_core::ErrorKind::Invalid,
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
        let enforcer = haijiawe_sandbox::new(spec, None)?;
        Ok(Some(Arc::new(ExecSandbox::new(Arc::from(enforcer)))))
    }

    fn enforcement(&self) -> haijiawe_exec::Enforcement {
        match self.enforcer.enforcement() {
            haijiawe_sandbox::Enforcement::Full => haijiawe_exec::Enforcement::Full,
            haijiawe_sandbox::Enforcement::Partial => haijiawe_exec::Enforcement::Partial,
            haijiawe_sandbox::Enforcement::None => haijiawe_exec::Enforcement::None,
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
    enforcer: Arc<dyn haijiawe_sandbox::Enforcer>,
) -> Arc<dyn haijiawe_exec::Sandbox> {
    Arc::new(ExecSandbox::new(enforcer))
}

/// Like [`tool_sandbox`], but remembers the installed policy so a tool can ask
/// for a one-call override (an approved additional writable root) through
/// [`haijiawe_exec::Sandbox::for_policy`].
pub fn tool_sandbox_with_spec(
    enforcer: Arc<dyn haijiawe_sandbox::Enforcer>,
    spec: haijiawe_sandbox::Spec,
) -> Arc<dyn haijiawe_exec::Sandbox> {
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

    impl haijiawe_sandbox::Enforcer for Fake {
        fn name(&self) -> &str {
            "fake-enforcer"
        }
        fn support(&self) -> haijiawe_sandbox::Support {
            haijiawe_sandbox::Support {
                detail: "a test enforcer".to_string(),
                ..haijiawe_sandbox::Support::default()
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
        let enforcer: Arc<dyn haijiawe_sandbox::Enforcer> = Arc::clone(&fake) as Arc<_>;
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
            haijiawe_exec::RAW_CMDLINE_ENV,
            haijiawe_sandbox::RAW_CMDLINE_ENV
        );
    }

    #[test]
    fn the_isolated_environment_marker_is_spelled_the_same_on_both_sides() {
        assert_eq!(
            haijiawe_exec::ENV_ISOLATED_ENV,
            haijiawe_sandbox::ENV_ISOLATED_ENV
        );
    }
}
