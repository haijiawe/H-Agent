//! Name-to-tool registry, ported from `forge-go/internal/tool/registry.go`.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use agent_evolution_llm::ToolSpec;

use crate::Tool;

/// A concurrent registry with no built-in names. Callers choose what exists.
#[derive(Clone, Default)]
pub struct Registry {
    tools: Arc<RwLock<BTreeMap<String, Arc<dyn Tool>>>>,
}

impl Registry {
    pub fn new(tools: impl IntoIterator<Item = Arc<dyn Tool>>) -> Self {
        let registry = Self::default();
        for tool in tools {
            registry.register_arc(tool);
        }
        registry
    }

    /// Register a concrete tool. Rust has no nil trait object, so the nil case
    /// from Go is structurally impossible.
    pub fn register<T: Tool + 'static>(&self, tool: T) {
        self.register_arc(Arc::new(tool));
    }

    /// Add a tool under the name its own spec declares.
    ///
    /// # Panics
    ///
    /// Panics when the spec name is empty or already registered. Both are
    /// programming errors in the tool list, not user input: a registry that
    /// accepted either would silently shadow a builtin or expose an
    /// unaddressable tool. `Registry::new` calls this for every element.
    pub fn register_arc(&self, tool: Arc<dyn Tool>) {
        let name = tool.spec().name;
        if name.is_empty() {
            panic!("tool: Register: empty Spec().Name()");
        }
        let mut tools = self.tools.write().unwrap_or_else(|err| err.into_inner());
        if tools.contains_key(&name) {
            panic!("duplicate tool name {name:?}");
        }
        tools.insert(name, tool);
    }

    /// Add `tool` or replace the entry already under its name.
    ///
    /// Replacing is for a surface that is refreshed in place — an MCP server
    /// whose `tools/list` changed — not for wiring, where a duplicate is a
    /// mistake. The caller must own the name; passing a builtin's name here
    /// would shadow it.
    pub fn upsert_arc(&self, tool: Arc<dyn Tool>) -> Option<Arc<dyn Tool>> {
        let name = tool.spec().name;
        assert!(!name.is_empty(), "tool: upsert: empty Spec().Name()");
        let mut tools = self.tools.write().unwrap_or_else(|err| err.into_inner());
        tools.insert(name, tool)
    }

    /// Remove one entry by name. Returns the tool that was there, if any.
    pub fn remove(&self, name: &str) -> Option<Arc<dyn Tool>> {
        let mut tools = self.tools.write().unwrap_or_else(|err| err.into_inner());
        tools.remove(name)
    }

    pub fn lookup(&self, name: &str) -> Option<Arc<dyn Tool>> {
        let tools = self.tools.read().unwrap_or_else(|err| err.into_inner());
        tools.get(name).cloned()
    }

    /// Sorted by name because the model sees a stable list.
    pub fn specs(&self) -> Vec<ToolSpec> {
        let tools = self.tools.read().unwrap_or_else(|err| err.into_inner());
        tools.values().map(|tool| tool.spec()).collect()
    }

    /// Whether this registry's tool declares itself safe to overlap. An
    /// unknown name is `false`: the loop then runs that call alone, and the
    /// executor reports the unknown tool the way it always did.
    pub fn parallel_safe(&self, name: &str) -> bool {
        self.lookup(name)
            .map(|tool| tool.parallel_safe())
            .unwrap_or(false)
    }

    pub fn names(&self) -> Vec<String> {
        let tools = self.tools.read().unwrap_or_else(|err| err.into_inner());
        tools.keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        let tools = self.tools.read().unwrap_or_else(|err| err.into_inner());
        tools.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Call, Result};
    use serde_json::json;

    struct Named(&'static str);

    impl Tool for Named {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: self.0.to_string(),
                description: self.0.to_string(),
                schema: json!({"type":"object"}),
            }
        }

        fn call(&self, _call: Call) -> Result {
            Result::ok(self.0)
        }
    }

    #[test]
    fn upsert_replaces_in_place_and_remove_reports_what_left() {
        let registry = Registry::new(vec![Arc::new(Named("a")) as Arc<dyn Tool>]);
        assert!(registry.upsert_arc(Arc::new(Named("a"))).is_some());
        assert_eq!(registry.len(), 1);
        assert!(registry.remove("a").is_some());
        assert!(registry.remove("a").is_none());
        assert!(registry.is_empty());
    }

    #[test]
    #[should_panic(expected = "empty Spec().Name()")]
    fn upsert_rejects_an_empty_name() {
        Registry::default().upsert_arc(Arc::new(Named("")));
    }

    #[test]
    fn names_are_sorted_and_lists_are_copies() {
        let registry = Registry::new(vec![
            Arc::new(Named("z")) as Arc<dyn Tool>,
            Arc::new(Named("a")) as Arc<dyn Tool>,
        ]);
        assert_eq!(registry.names(), vec!["a", "z"]);
        let mut names = registry.names();
        names.clear();
        assert_eq!(registry.names(), vec!["a", "z"]);
    }

    #[test]
    #[should_panic(expected = "duplicate tool name \"a\"")]
    fn duplicate_name_panics() {
        let registry = Registry::new(vec![Arc::new(Named("a")) as Arc<dyn Tool>]);
        registry.register(Named("a"));
    }

    #[test]
    #[should_panic(expected = "empty Spec().Name()")]
    fn empty_name_panics() {
        let registry = Registry::default();
        registry.register(Named(""));
    }

    struct Safe(&'static str);

    impl Tool for Safe {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: self.0.to_string(),
                description: self.0.to_string(),
                schema: json!({"type":"object"}),
            }
        }

        fn call(&self, _call: Call) -> Result {
            Result::ok(self.0)
        }

        fn parallel_safe(&self) -> bool {
            true
        }
    }

    #[test]
    fn parallel_safe_comes_from_the_tool_and_unknown_names_are_not() {
        let registry = Registry::new(vec![
            Arc::new(Safe("s")) as Arc<dyn Tool>,
            Arc::new(Named("w")) as Arc<dyn Tool>,
        ]);
        assert!(registry.parallel_safe("s"));
        assert!(!registry.parallel_safe("w"), "the default must be no");
        assert!(
            !registry.parallel_safe("missing"),
            "an unknown tool is not safe: fail closed"
        );
    }

    /// Every advertised tool is a promise the model can only keep if the spec
    /// is a usable object schema with a real description. A malformed spec is
    /// not a runtime failure a model can recover from, so this is a gate on the
    /// builtin set rather than a per-call error.
    #[test]
    fn builtin_specs_are_well_formed() {
        let registry = Registry::new(crate::builtin::all(&crate::builtin::Options::default()));
        for spec in registry.specs() {
            assert!(!spec.name.trim().is_empty(), "{spec:?}");
            assert!(
                spec.description.trim().len() >= 20,
                "{} has no usable description: {:?}",
                spec.name,
                spec.description
            );
            assert_eq!(
                spec.schema.get("type").and_then(|value| value.as_str()),
                Some("object"),
                "{} is not an object schema: {}",
                spec.name,
                spec.schema
            );
            assert!(
                spec.schema
                    .get("properties")
                    .is_some_and(|value| value.is_object()),
                "{} has no properties object: {}",
                spec.name,
                spec.schema
            );
        }
    }

    /// The declarations themselves are the contract: if someone marks a writer
    /// safe, two side effects race and the log cannot explain the outcome.
    #[test]
    fn builtin_declarations_match_their_side_effects() {
        let registry = Registry::new(crate::builtin::all(&crate::builtin::Options::default()));
        for name in ["fs_read", "fs_glob", "fs_grep", "repo_map", "read_image"] {
            assert!(registry.parallel_safe(name), "{name} only observes");
        }
        for name in [
            "fs_write",
            "fs_edit",
            "fs_apply_patch",
            "checkpoint",
            "shell",
            "todo_write",
        ] {
            assert!(!registry.parallel_safe(name), "{name} has side effects");
        }
    }
    /// A budget a tool will not check is a promise to the operator that nothing
    /// keeps. Only a tool that can stop between units of work gets one; a writer
    /// must not, because half a write is worse than a late one.
    #[test]
    fn only_tools_that_can_stop_between_files_declare_a_deadline() {
        let registry = Registry::new(crate::builtin::all(&crate::builtin::Options::default()));
        for name in ["fs_glob", "fs_grep", "repo_map"] {
            let tool = registry.lookup(name).expect(name);
            assert!(
                tool.timeout().is_some(),
                "{name} walks a tree and can stop between files, so it declares one"
            );
        }
        for name in [
            "fs_read",
            "fs_write",
            "fs_edit",
            "fs_apply_patch",
            "checkpoint",
            "shell",
            "todo_write",
            "present",
        ] {
            let tool = registry.lookup(name).expect(name);
            assert!(
                tool.timeout().is_none(),
                "{name} cannot stop safely, so it must not promise a budget"
            );
        }
    }

    #[test]
    fn lsp_is_a_stateful_process_and_declares_its_own_wait() {
        let options = crate::builtin::Options {
            lsp: Some(crate::lsp::LspOptions {
                servers: vec![crate::lsp::LspServer {
                    name: "fake".into(),
                    language: "rust".into(),
                    command: "fake-lsp".into(),
                    args: Vec::new(),
                    extensions: vec!["rs".into()],
                    timeout_ms: 1000,
                }],
            }),
            ..Default::default()
        };
        let registry = Registry::new(crate::builtin::all(&options));
        let tool = registry.lookup("lsp").expect("lsp");
        assert!(!tool.parallel_safe(), "a language server has process state");
        assert_eq!(tool.timeout(), Some(std::time::Duration::from_secs(60)));
    }

    #[test]
    fn pty_is_stateful_and_has_no_deadline() {
        let options = crate::builtin::Options {
            pty: true,
            ..Default::default()
        };
        let registry = Registry::new(crate::builtin::all(&options));
        let tool = registry.lookup("pty").expect("pty");
        assert!(!tool.parallel_safe(), "a terminal owns one process");
        assert!(
            tool.timeout().is_none(),
            "a write or read must not be killed mid-way by a tool budget"
        );
    }

    #[test]
    fn computer_is_absent_by_default_and_serial_when_enabled() {
        let off = crate::builtin::Options::default();
        assert!(!crate::builtin::names(&off).contains(&"computer".to_string()));

        let on = crate::builtin::Options {
            computer: true,
            ..Default::default()
        };
        let registry = Registry::new(crate::builtin::all(&on));
        let tool = registry.lookup("computer").expect("computer");
        assert!(
            !tool.parallel_safe(),
            "the real pointer is one shared resource"
        );
    }
}
