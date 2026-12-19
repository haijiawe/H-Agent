//! Root-only PTC presentation.
//!
//! In root mode the model sees one tool, `run_script`. The wrapped runner still
//! owns the whole registry, so a script's `tools.<name>(args)` calls reach every
//! tool the workbench allowed; what changes is only the array advertised to the
//! model. A direct call to any other name is refused here as well, because the
//! tool array is a request-side hint, not a gate.

use std::sync::Arc;

use h_agent_llm::{ToolCall, ToolSpec};

use crate::tool::{ToolInterceptor, ToolResult, ToolRunner};

/// The one tool root mode advertises.
pub const ROOT_TOOL: &str = "run_script";

/// Code on the refusal for a direct call in root mode.
pub const CODE_ROOT_ONLY: &str = "root_ptc_tool_refused";

/// Wraps a full runner and advertises only `run_script`.
pub struct PtcRootRunner {
    inner: Arc<dyn ToolRunner>,
    script: ToolSpec,
}

impl PtcRootRunner {
    /// Wrap `inner`. Returns `None` when the runner has no `run_script`, so a
    /// caller configured for root mode cannot silently present an empty or a
    /// full tool surface.
    pub fn new(inner: Arc<dyn ToolRunner>) -> Option<Self> {
        let script = inner
            .specs()
            .into_iter()
            .find(|spec| spec.name == ROOT_TOOL)?;
        Some(Self { inner, script })
    }

    fn refuse(&self, call: &ToolCall) -> ToolResult {
        ToolResult {
            output: format!(
                "PTC root mode exposes only {ROOT_TOOL}; tool {:?} is available inside a script as tools.{}(args).",
                call.name, call.name
            ),
            is_error: true,
            code: CODE_ROOT_ONLY.to_string(),
            ..ToolResult::default()
        }
    }

    fn intercept(&self, call: &ToolCall) -> Option<h_agent_core::Result<ToolResult>> {
        (call.name != ROOT_TOOL).then(|| Ok(self.refuse(call)))
    }
}

impl ToolRunner for PtcRootRunner {
    fn supports_tool_interceptor(&self) -> bool {
        self.inner.supports_tool_interceptor()
    }

    fn with_tool_interceptor(
        &self,
        interceptor: Arc<dyn ToolInterceptor>,
    ) -> Option<Arc<dyn ToolRunner>> {
        let inner = self.inner.with_tool_interceptor(interceptor)?;
        Some(Arc::new(PtcRootRunner {
            inner,
            script: self.script.clone(),
        }))
    }

    fn specs(&self) -> Vec<ToolSpec> {
        vec![self.script.clone()]
    }

    fn run(&self, call: ToolCall) -> h_agent_core::Result<ToolResult> {
        if let Some(result) = self.intercept(&call) {
            return result;
        }
        self.inner.run(call)
    }

    fn run_in(&self, call: ToolCall, workspace: &str) -> h_agent_core::Result<ToolResult> {
        if let Some(result) = self.intercept(&call) {
            return result;
        }
        self.inner.run_in(call, workspace)
    }

    fn auto_verify(&self) -> Option<String> {
        self.inner.auto_verify()
    }

    fn parallel_safe(&self, name: &str) -> bool {
        name == ROOT_TOOL && self.inner.parallel_safe(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Fake {
        specs: Vec<ToolSpec>,
        calls: std::sync::Mutex<Vec<String>>,
    }

    impl ToolRunner for Fake {
        fn specs(&self) -> Vec<ToolSpec> {
            self.specs.clone()
        }

        fn run(&self, call: ToolCall) -> h_agent_core::Result<ToolResult> {
            self.calls
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(call.name.clone());
            Ok(ToolResult {
                output: format!("ran {}", call.name),
                ..ToolResult::default()
            })
        }

        fn parallel_safe(&self, _name: &str) -> bool {
            true
        }
    }

    fn spec(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.to_string(),
            description: format!("{name} tool"),
            schema: json!({"type": "object"}),
        }
    }

    fn fake() -> Arc<Fake> {
        Arc::new(Fake {
            specs: vec![spec("fs_read"), spec("shell"), spec(ROOT_TOOL)],
            calls: std::sync::Mutex::new(Vec::new()),
        })
    }

    #[test]
    fn root_runner_advertises_only_run_script() {
        let runner = PtcRootRunner::new(fake()).expect("root runner");
        let names: Vec<String> = runner.specs().into_iter().map(|s| s.name).collect();
        assert_eq!(names, vec![ROOT_TOOL.to_string()]);
        assert!(runner.parallel_safe(ROOT_TOOL));
        assert!(!runner.parallel_safe("fs_read"));
    }

    #[test]
    fn root_runner_refuses_direct_tools_without_calling_the_inner_runner() {
        let inner = fake();
        let runner = PtcRootRunner::new(inner.clone()).expect("root runner");
        let result = runner
            .run(ToolCall {
                id: "c1".into(),
                name: "shell".into(),
                args: json!({"command": "echo hi"}),
            })
            .expect("result");
        assert!(result.is_error);
        assert_eq!(result.code, CODE_ROOT_ONLY);
        assert!(
            result.output.contains("tools.shell(args)"),
            "{}",
            result.output
        );
        assert!(
            inner
                .calls
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_empty(),
            "a direct call in root mode must not reach the tool"
        );
    }

    #[test]
    fn root_runner_delegates_run_script() {
        let inner = fake();
        let runner = PtcRootRunner::new(inner.clone()).expect("root runner");
        let result = runner
            .run(ToolCall {
                id: "c2".into(),
                name: ROOT_TOOL.into(),
                args: json!({"script": "tools.fs_read({path: 'a.txt'})"}),
            })
            .expect("result");
        assert!(!result.is_error);
        assert_eq!(result.output, "ran run_script");
        assert_eq!(
            inner
                .calls
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .as_slice(),
            ["run_script"]
        );
    }

    #[test]
    fn root_runner_requires_run_script_in_the_wrapped_runner() {
        let inner: Arc<dyn ToolRunner> = Arc::new(Fake {
            specs: vec![spec("fs_read")],
            calls: std::sync::Mutex::new(Vec::new()),
        });
        assert!(PtcRootRunner::new(inner).is_none());
    }
}
