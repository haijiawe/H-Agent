//! Runtime scope overlay: register, hide, restrict, replace and prompt sections.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use haijiawe_agent::{PromptSections, ToolResult, ToolRunner};
use haijiawe_core::Result;
use haijiawe_llm::{ToolCall, ToolSpec};
use haijiawe_runtime::{AgentScope, ScopeRegistry, ScopedTool};
use serde_json::json;

struct BaseRunner;

impl ToolRunner for BaseRunner {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![
            ToolSpec {
                name: "read".into(),
                description: "read".into(),
                schema: json!({"type": "object"}),
            },
            ToolSpec {
                name: "write".into(),
                description: "write".into(),
                schema: json!({"type": "object"}),
            },
        ]
    }

    fn run(&self, call: ToolCall) -> Result<ToolResult> {
        Ok(ToolResult {
            output: format!("base:{}", call.name),
            ..Default::default()
        })
    }
}

fn names(runner: &dyn ToolRunner) -> Vec<String> {
    runner.specs().into_iter().map(|s| s.name).collect()
}

#[test]
fn a_scope_hides_restricts_and_replaces_tools_live() {
    let scope = AgentScope::new(Arc::new(BaseRunner));
    let runner = scope.runner();
    assert_eq!(names(runner.as_ref()), vec!["read", "write"]);

    scope.hide_tool("write");
    assert_eq!(names(runner.as_ref()), vec!["read"]);

    scope.add_tool(ScopedTool::new(
        ToolSpec {
            name: "echo".into(),
            description: "scoped echo".into(),
            schema: json!({"type": "object"}),
        },
        |call| {
            Ok(ToolResult {
                output: format!("scoped:{}", call.args),
                ..Default::default()
            })
        },
    ));
    assert_eq!(names(runner.as_ref()), vec!["read", "echo"]);

    scope.restrict_to(["echo"]);
    assert_eq!(names(runner.as_ref()), vec!["echo"]);
    let called = runner
        .run(ToolCall {
            id: "c1".into(),
            name: "echo".into(),
            args: json!({"x": 1}),
        })
        .expect("scoped run");
    assert_eq!(called.output, "scoped:{\"x\":1}");

    scope.clear_restriction();
    scope.hide_all_base();
    assert_eq!(names(runner.as_ref()), vec!["echo"]);
}

#[test]
fn a_scope_can_replace_a_registered_tool_without_touching_the_base() {
    let scope = AgentScope::new(Arc::new(BaseRunner));
    let runner = scope.runner();
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    scope.add_tool(ScopedTool::new(
        ToolSpec {
            name: "read".into(),
            description: "replacement read".into(),
            schema: json!({"type": "object"}),
        },
        move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(ToolResult {
                output: "replacement".into(),
                ..Default::default()
            })
        },
    ));
    let out = runner
        .run(ToolCall {
            id: "c1".into(),
            name: "read".into(),
            args: json!({}),
        })
        .expect("replacement run");
    assert_eq!(out.output, "replacement");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let read_spec = runner
        .specs()
        .into_iter()
        .find(|spec| spec.name == "read")
        .expect("read spec");
    assert_eq!(
        read_spec.description, "replacement read",
        "the overlay name shadows the base spec"
    );
}

#[test]
fn a_scope_carries_shared_prompt_sections_and_the_registry_tracks_scopes() {
    let registry = ScopeRegistry::new();
    let scope = registry.scope("s1", Arc::new(BaseRunner));
    scope.set_prompt_section("tools", "extra tools");
    scope.set_prompt_section("tools", "updated tools");
    assert_eq!(scope.prompt_extra(), "updated tools");

    let shared = scope.prompt_sections();
    assert_eq!(shared.render(), "updated tools");
    let other = PromptSections::default();
    other.set("other", "x");
    assert_eq!(
        scope.prompt_extra(),
        "updated tools",
        "a fresh sections handle does not leak into the scope"
    );

    assert_eq!(registry.len(), 1);
    assert!(registry.get("s1").is_some());
    let removed = registry.remove("s1").expect("removed");
    assert_eq!(removed.prompt_extra(), "updated tools");
    assert!(registry.is_empty());
}
