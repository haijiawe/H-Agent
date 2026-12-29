//! The `memory` tool: what the model can ask the cross-session notebook.
//!
//! The storage itself lives beside the server routes (`h_agent_server::memory_route`)
//! because the UI and the model must read and append the same file. This tool is
//! only the model-facing adapter: it does not invent a second store, and a failed
//! read is a tool error rather than an empty list.

use std::path::PathBuf;
use std::sync::Arc;

use h_agent_config::Config;
use h_agent_llm::ToolSpec;
use h_agent_protocol::{memory_scope, MemoryKind};
use h_agent_tool::{Call, Meta, Result, Tool};
use serde_json::{json, Value};

use crate::memory_retriever::{LexicalRetriever, Retriever};

pub const NAME: &str = "memory";

/// The tool's argument schema, built directly as JSON so there is no text to
/// parse (and therefore no parse failure to handle).
fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {"type": "string", "enum": ["recall", "remember", "forget", "history"]},
            "scope": {"type": "string", "enum": ["project", "global", "session"], "description": "project (default): this workspace only; global: every project; session: only the current conversation, forgotten when it ends (not reachable from another session)."},
            "kind": {"type": "string", "enum": ["fact", "todo"], "description": "Remember: 'fact' (default) for durable preferences/constraints; 'todo' for an explicitly unfinished item a later session should pick up."},
            "text": {"type": "string"},
            "id": {"type": "string"},
            "workspace": {"type": "string"},
            "query": {"type": "string", "description": "For recall: rank live entries by relevance to this text instead of newest-first."},
            "ttlSeconds": {"type": "integer", "minimum": 1, "maximum": 31536000, "description": "Remember: optional lifetime; after it the entry is no longer recalled."}
        },
        "required": ["action"]
    })
}

pub struct MemoryTool {
    data_dir: PathBuf,
    retriever: Arc<dyn Retriever>,
    /// Why the configured retriever was replaced by the lexical one. Kept as a
    /// note on the recall result rather than printed once at startup: the web
    /// host may build several turns, and a note that disappears into stderr is
    /// not evidence an operator can find later.
    retriever_note: Option<String>,
    /// The session that owns this tool instance. Remembered facts carry it as
    /// provenance; the model is not asked to supply a session id it cannot know.
    source_session: Option<String>,
}

impl MemoryTool {
    pub fn new(data_dir: PathBuf) -> Self {
        Self::with_retriever(data_dir, Arc::new(LexicalRetriever))
    }

    /// Build the tool from the operator's configuration.
    pub fn from_config(data_dir: PathBuf, cfg: &Config) -> Self {
        let (retriever, note) = crate::memory_retriever::from_config_with_dir(cfg, Some(&data_dir));
        Self::with_parts(data_dir, retriever, note)
    }

    /// Attach the current session as provenance for every `remember` call.
    pub fn with_source_session(mut self, session: &str) -> Self {
        let trimmed = session.trim();
        self.source_session = (!trimmed.is_empty()).then(|| trimmed.to_string());
        self
    }

    /// The seam tests use; production reaches it through [`MemoryTool::from_config`].
    pub fn with_retriever(data_dir: PathBuf, retriever: Arc<dyn Retriever>) -> Self {
        Self::with_parts(data_dir, retriever, None)
    }

    fn with_parts(
        data_dir: PathBuf,
        retriever: Arc<dyn Retriever>,
        retriever_note: Option<String>,
    ) -> Self {
        Self {
            data_dir,
            retriever,
            retriever_note,
            source_session: None,
        }
    }

    fn workspace<'a>(&self, call: &'a Call, args: &'a Value) -> &'a str {
        args.get("workspace")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(&call.workspace)
    }

    fn recall(&self, args: &Value, scope: &str, workspace: &str) -> Result {
        let mut list = match h_agent_server::memory_route::report(&self.data_dir, scope, workspace)
        {
            Ok(list) => list,
            Err(problem) => return problem_result(problem),
        };
        let mut meta = Meta::new();
        meta.insert("recallCount".into(), json!(list.entries.len()));
        let mut ranked = false;
        if let Some(query) = args.get("query").and_then(Value::as_str) {
            if !query.trim().is_empty() {
                ranked = true;
                meta.insert("recallQuery".into(), json!(query));
                match self.retriever.rank(&mut list.entries, query) {
                    Ok(()) => {
                        meta.insert("retrieval".into(), json!(self.retriever.label()));
                    }
                    Err(error) => {
                        // A broken embedding endpoint is a reason to give the
                        // lexical answer, not a reason to make the notebook
                        // unreadable. The fallback is recorded so the operator
                        // can see the feature did not participate.
                        rank(&mut list.entries, query);
                        meta.insert("retrieval".into(), json!("lexical-fallback"));
                        meta.insert("retrievalError".into(), json!(short(&error)));
                    }
                }
            }
        }
        meta.insert(
            "recallOrder".into(),
            json!(if ranked { "relevance" } else { "newest-first" }),
        );
        if let Some(note) = &self.retriever_note {
            meta.insert("retrievalNote".into(), json!(short(note)));
        }
        match serde_json::to_string(&list) {
            Ok(text) => {
                let mut result = Result::ok(text);
                result.meta = meta;
                result
            }
            Err(error) => Result::error("memory_encode", format!("memory list: {error}")),
        }
    }
}

impl Tool for MemoryTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: NAME.to_string(),
            description: "Read or update the cross-session notebook. `recall` lists current entries, \
                          optionally ranked by a `query` (corrected and forgotten facts are excluded); \
                          `history` shows current plus historical corrected/forgotten entries with their \
                          scope, source session, confidence and correction link for one scope/workspace; \
                          `remember` appends one, returns the existing entry when the same fact is \
                          already stored in that scope and workspace, or replaces a near-duplicate when \
                          the new text is more specific or changes one value (the new entry carries \
                          `supersedes` and the old fact immediately stops being current); `forget` removes \
                          one by id. `kind: 'todo'` marks an explicitly unfinished item that a later \
                          session should pick up (default is a durable fact); recall and history \
                          return it. Project scope needs the session workspace and never leaks into \
                          another workspace; global scope is shared by every \
                          project; session scope is a short-lived scratchpad visible only inside the \
                          current conversation (its id is filled in for you). Optional `ttlSeconds` \
                          makes a remembered fact expire instead of living forever. \
                          Store durable preferences and constraints, never secrets or tokens."
                .to_string(),
            schema: schema(),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args = &call.args;
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("recall")
            .trim();
        let scope = args
            .get("scope")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(memory_scope::PROJECT);
        // A session-scoped entry belongs to the conversation this tool instance
        // was built for; the caller cannot point it at another session.
        let workspace: &str = if scope == memory_scope::SESSION {
            match self.source_session.as_deref() {
                Some(session) => session,
                None => {
                    return Result::error(
                        "bad_args",
                        "session-scoped memory needs an active session".to_string(),
                    )
                }
            }
        } else {
            self.workspace(&call, args)
        };
        let outcome: std::result::Result<(String, Meta), h_agent_server::memory_route::Problem> =
            match action {
                "recall" => return self.recall(args, scope, workspace),
                "history" => h_agent_server::memory_route::review(&self.data_dir, scope, workspace)
                    .and_then(|review| {
                        let mut meta = Meta::new();
                        meta.insert("currentCount".into(), json!(review.current.len()));
                        meta.insert("historyCount".into(), json!(review.history.len()));
                        serde_json::to_string(&review)
                            .map(|text| (text, meta))
                            .map_err(|error| {
                                h_agent_server::memory_route::Problem::Encode(error.to_string())
                            })
                    }),
                "remember" => {
                    let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                    let kind = match args.get("kind").and_then(Value::as_str) {
                        None | Some("") => None,
                        Some(value) => match MemoryKind::parse(value) {
                            Some(MemoryKind::Fact) => None,
                            Some(kind) => Some(kind),
                            None => {
                                return Result::error(
                                    "bad_args",
                                    "kind must be 'fact' or 'todo'".to_string(),
                                )
                            }
                        },
                    };
                    let ttl = match args.get("ttlSeconds") {
                        None | Some(Value::Null) => None,
                        Some(value) => match value.as_u64() {
                            Some(seconds) => Some(seconds),
                            None => {
                                return Result::error(
                                    "bad_args",
                                    "ttlSeconds must be a positive integer".to_string(),
                                )
                            }
                        },
                    };
                    h_agent_server::memory_route::remember_with_expiry(
                        &self.data_dir,
                        scope,
                        workspace,
                        text,
                        now_ms(),
                        &h_agent_server::memory_route::Provenance {
                            source_session: self.source_session.clone(),
                            confidence: None,
                            kind,
                        },
                        ttl,
                    )
                    .and_then(|entry| {
                        serde_json::to_string(&entry)
                            .map(|text| (text, Meta::new()))
                            .map_err(|error| {
                                h_agent_server::memory_route::Problem::Encode(error.to_string())
                            })
                    })
                }
                "forget" => {
                    let id = args.get("id").and_then(Value::as_str).unwrap_or("");
                    h_agent_server::memory_route::forget(&self.data_dir, id, now_ms()).and_then(
                        |row| {
                            serde_json::to_string(&row)
                                .map(|text| (text, Meta::new()))
                                .map_err(|error| {
                                    h_agent_server::memory_route::Problem::Encode(error.to_string())
                                })
                        },
                    )
                }
                other => {
                    return Result::error(
                        "bad_args",
                        format!(
                        "unknown memory action {other:?}; use recall, history, remember or forget"
                    ),
                    )
                }
            };
        match outcome {
            Ok((text, meta)) => {
                let mut result = Result::ok(text);
                result.meta = meta;
                result
            }
            Err(problem) => problem_result(problem),
        }
    }
}

fn problem_result(problem: h_agent_server::memory_route::Problem) -> Result {
    let (code, message) = match problem {
        h_agent_server::memory_route::Problem::Invalid(message) => ("bad_args", message),
        h_agent_server::memory_route::Problem::Unknown(id) => {
            ("not_found", format!("no live memory with id {id:?}"))
        }
        h_agent_server::memory_route::Problem::Corrupt(message) => ("memory_corrupt", message),
        h_agent_server::memory_route::Problem::Io(message) => ("memory_io", message),
        h_agent_server::memory_route::Problem::Encode(message) => ("memory_encode", message),
    };
    Result::error(code, message)
}

fn short(text: &str) -> String {
    if text.chars().count() <= 400 {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(400).collect();
        out.push('…');
        out
    }
}

fn now_ms() -> i64 {
    h_agent_core::now_millis()
}

/// The lexical scorer lives in `memory_retriever`; this re-export keeps the
/// system-prompt composer and the existing tests on one implementation.
pub use crate::memory_retriever::rank;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-memory-tool-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn remember_then_recall_and_forget_round_trip() {
        let dir = scratch("roundtrip");
        let tool = MemoryTool::new(dir.clone());
        let workspace = dir.join("project");
        fs::create_dir_all(&workspace).expect("workspace");

        let remembered = tool.call(Call::new(
            "c1",
            NAME,
            json!({"action": "remember", "scope": "project", "text": "the build uses MSVC"}),
            workspace.to_string_lossy().to_string(),
        ));
        assert!(!remembered.is_error, "{}", remembered.output);

        let recalled = tool.call(Call::new(
            "c2",
            NAME,
            json!({"action": "recall", "scope": "project"}),
            workspace.to_string_lossy().to_string(),
        ));
        assert!(!recalled.is_error, "{}", recalled.output);
        assert!(recalled.output.contains("the build uses MSVC"));

        let id: Value = serde_json::from_str(&remembered.output).expect("entry");
        let id = id.get("id").and_then(Value::as_str).expect("id");
        let forgotten = tool.call(Call::new(
            "c3",
            NAME,
            json!({"action": "forget", "id": id}),
            workspace.to_string_lossy().to_string(),
        ));
        assert!(!forgotten.is_error, "{}", forgotten.output);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remember_accepts_a_ttl_and_rejects_a_bad_one() {
        let dir = scratch("ttl");
        let tool = MemoryTool::new(dir.clone());
        let stored = tool.call(Call::new(
            "c1",
            NAME,
            json!({"action": "remember", "scope": "global", "text": "release freeze ends Monday", "ttlSeconds": 3600}),
            dir.to_string_lossy().to_string(),
        ));
        assert!(!stored.is_error, "{}", stored.output);
        let entry: Value = serde_json::from_str(&stored.output).expect("entry");
        let expires_at = entry
            .get("expiresAt")
            .and_then(Value::as_i64)
            .expect("expiresAt");
        assert!(expires_at > entry["ts"].as_i64().unwrap_or(0));

        let rejected = tool.call(Call::new(
            "c2",
            NAME,
            json!({"action": "remember", "scope": "global", "text": "bad", "ttlSeconds": 0}),
            dir.to_string_lossy().to_string(),
        ));
        assert!(rejected.is_error, "{}", rejected.output);
        let rejected_type = tool.call(Call::new(
            "c3",
            NAME,
            json!({"action": "remember", "scope": "global", "text": "bad", "ttlSeconds": "soon"}),
            dir.to_string_lossy().to_string(),
        ));
        assert!(rejected_type.is_error, "{}", rejected_type.output);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recalled_memory_reaches_the_system_prompt_and_forget_removes_it() {
        let dir = scratch("prompt");
        let workspace = dir.join("project");
        fs::create_dir_all(&workspace).expect("workspace");
        let tool = MemoryTool::new(dir.clone());
        let remembered = tool.call(Call::new(
            "c5",
            NAME,
            json!({"action": "remember", "scope": "project", "text": "prefers tabs"}),
            workspace.to_string_lossy().to_string(),
        ));
        assert!(!remembered.is_error, "{}", remembered.output);
        let system = crate::memory_prompt::system_with_memory(
            None,
            "base",
            &dir,
            &workspace.to_string_lossy(),
        );
        assert!(system.contains("prefers tabs"), "{system}");

        let id: Value = serde_json::from_str(&remembered.output).expect("entry");
        let id = id.get("id").and_then(Value::as_str).expect("id");
        let forgotten = tool.call(Call::new(
            "c6",
            NAME,
            json!({"action": "forget", "id": id}),
            workspace.to_string_lossy().to_string(),
        ));
        assert!(!forgotten.is_error, "{}", forgotten.output);
        let system = crate::memory_prompt::system_with_memory(
            None,
            "base",
            &dir,
            &workspace.to_string_lossy(),
        );
        assert!(!system.contains("prefers tabs"), "{system}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remember_carries_the_tool_session_and_recall_explains_the_order() {
        let dir = scratch("provenance");
        let tool = MemoryTool::new(dir.clone()).with_source_session("sess-42");
        let remembered = tool.call(Call::new(
            "c1",
            NAME,
            json!({"action": "remember", "scope": "global", "text": "prefers tabs"}),
            ".",
        ));
        assert!(!remembered.is_error, "{}", remembered.output);
        let entry: Value = serde_json::from_str(&remembered.output).expect("entry");
        assert_eq!(entry["sourceSession"], "sess-42");

        let recalled = tool.call(Call::new(
            "c2",
            NAME,
            json!({"action": "recall", "scope": "global", "query": "tabs"}),
            ".",
        ));
        assert!(!recalled.is_error, "{}", recalled.output);
        assert_eq!(recalled.meta["recallOrder"], "relevance");
        assert_eq!(recalled.meta["recallQuery"], "tabs");
        assert_eq!(recalled.meta["recallCount"], 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recall_query_ranks_the_relevant_fact_first() {
        let entries = vec![
            h_agent_protocol::MemoryEntry {
                v: 1,
                seq: 1,
                id: "a".into(),
                ts: 1,
                scope: "project".into(),
                workspace: "/w".into(),
                text: "the build uses MSVC".into(),
                supersedes: None,
                source_session: None,
                confidence: None,
                expires_at: None,
                kind: None,
            },
            h_agent_protocol::MemoryEntry {
                v: 1,
                seq: 2,
                id: "b".into(),
                ts: 2,
                scope: "project".into(),
                workspace: "/w".into(),
                text: "deploy on Fridays is forbidden".into(),
                supersedes: None,
                source_session: None,
                confidence: None,
                expires_at: None,
                kind: None,
            },
        ];
        let mut ranked = entries;
        rank(&mut ranked, "which compiler for the build?");
        assert_eq!(ranked[0].id, "a");
    }

    #[test]
    fn a_broken_memory_file_is_an_error_not_an_empty_list() {
        let dir = scratch("broken");
        let path = h_agent_server::memory_route::path(&dir);
        fs::create_dir_all(path.parent().expect("parent")).expect("memory dir");
        fs::write(&path, "{bad}\n").expect("write corrupt memory");
        let tool = MemoryTool::new(dir.clone());
        let result = tool.call(Call::new(
            "c4",
            NAME,
            json!({"action": "recall", "scope": "global"}),
            "",
        ));
        assert!(result.is_error);
        assert_eq!(result.code, "memory_corrupt");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrected_facts_are_not_recalled_as_current_but_history_explains_the_change() {
        let dir = scratch("corrected");
        let workspace_a = dir.join("project-a");
        let workspace_b = dir.join("project-b");
        fs::create_dir_all(&workspace_a).expect("workspace a");
        fs::create_dir_all(&workspace_b).expect("workspace b");
        let tool = MemoryTool::new(dir.clone()).with_source_session("sess-1");
        for text in ["测试日志写到 E:\\old-logs", "测试日志写到 E:\\new-logs"] {
            let result = tool.call(Call::new(
                "c1",
                NAME,
                json!({"action": "remember", "scope": "project", "text": text}),
                workspace_a.to_string_lossy().to_string(),
            ));
            assert!(!result.is_error, "{}", result.output);
        }

        let recalled = tool.call(Call::new(
            "c2",
            NAME,
            json!({"action": "recall", "scope": "project"}),
            workspace_a.to_string_lossy().to_string(),
        ));
        assert!(!recalled.is_error, "{}", recalled.output);
        assert!(recalled.output.contains("new-logs"), "{}", recalled.output);
        assert!(!recalled.output.contains("old-logs"), "{}", recalled.output);

        let history = tool.call(Call::new(
            "c3",
            NAME,
            json!({"action": "history", "scope": "project"}),
            workspace_a.to_string_lossy().to_string(),
        ));
        assert!(!history.is_error, "{}", history.output);
        assert_eq!(history.meta["currentCount"], 1);
        assert_eq!(history.meta["historyCount"], 1);
        let view: Value = serde_json::from_str(&history.output).expect("review");
        assert_eq!(
            view["current"][0]["entry"]["text"],
            "测试日志写到 E:\\new-logs"
        );
        assert_eq!(view["current"][0]["entry"]["sourceSession"], "sess-1");
        assert_eq!(view["history"][0]["state"], "corrected");
        assert_eq!(
            view["history"][0]["entry"]["text"],
            "测试日志写到 E:\\old-logs"
        );
        assert_eq!(
            view["history"][0]["supersededBy"],
            view["current"][0]["entry"]["id"]
        );

        let other = tool.call(Call::new(
            "c4",
            NAME,
            json!({"action": "history", "scope": "project"}),
            workspace_b.to_string_lossy().to_string(),
        ));
        assert!(!other.is_error, "{}", other.output);
        assert_eq!(other.meta["currentCount"], 0);
        assert_eq!(other.meta["historyCount"], 0);
        assert!(!other.output.contains("new-logs"), "{}", other.output);
        assert!(!other.output.contains("old-logs"), "{}", other.output);
        let _ = fs::remove_dir_all(&dir);
    }

    struct ReverseRetriever;

    impl Retriever for ReverseRetriever {
        fn rank(
            &self,
            entries: &mut [h_agent_protocol::MemoryEntry],
            _query: &str,
        ) -> std::result::Result<(), String> {
            entries.reverse();
            Ok(())
        }

        fn label(&self) -> &'static str {
            "reverse"
        }
    }

    struct BrokenRetriever;

    impl Retriever for BrokenRetriever {
        fn rank(
            &self,
            _entries: &mut [h_agent_protocol::MemoryEntry],
            _query: &str,
        ) -> std::result::Result<(), String> {
            Err("embedding endpoint offline".to_string())
        }

        fn label(&self) -> &'static str {
            "embedding"
        }
    }

    #[test]
    fn recall_uses_the_configured_retriever_and_records_it() {
        let dir = scratch("retriever");
        let workspace = dir.join("project");
        fs::create_dir_all(&workspace).expect("workspace");
        let tool = MemoryTool::with_retriever(dir.clone(), Arc::new(ReverseRetriever));
        for (call, text) in [("c1", "first fact"), ("c2", "second fact")] {
            let result = tool.call(Call::new(
                call,
                NAME,
                json!({"action": "remember", "scope": "project", "text": text}),
                workspace.to_string_lossy().to_string(),
            ));
            assert!(!result.is_error, "{}", result.output);
        }

        let recalled = tool.call(Call::new(
            "c3",
            NAME,
            json!({"action": "recall", "scope": "project", "query": "fact"}),
            workspace.to_string_lossy().to_string(),
        ));
        assert!(!recalled.is_error, "{}", recalled.output);
        assert_eq!(recalled.meta.get("retrieval"), Some(&json!("reverse")));
        let list: h_agent_protocol::MemoryList =
            serde_json::from_str(&recalled.output).expect("memory list");
        assert_eq!(list.entries[0].text, "second fact");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_retriever_falls_back_to_lexical_and_says_why() {
        let dir = scratch("retriever-fallback");
        let workspace = dir.join("project");
        fs::create_dir_all(&workspace).expect("workspace");
        let tool = MemoryTool::with_retriever(dir.clone(), Arc::new(BrokenRetriever));
        for (call, text) in [
            ("c1", "deploy on Fridays is forbidden"),
            ("c2", "the build uses MSVC"),
        ] {
            let result = tool.call(Call::new(
                call,
                NAME,
                json!({"action": "remember", "scope": "project", "text": text}),
                workspace.to_string_lossy().to_string(),
            ));
            assert!(!result.is_error, "{}", result.output);
        }

        let recalled = tool.call(Call::new(
            "c3",
            NAME,
            json!({"action": "recall", "scope": "project", "query": "which compiler for the build?"}),
            workspace.to_string_lossy().to_string(),
        ));
        assert!(!recalled.is_error, "{}", recalled.output);
        assert_eq!(
            recalled.meta.get("retrieval"),
            Some(&json!("lexical-fallback"))
        );
        assert!(
            recalled
                .meta
                .get("retrievalError")
                .and_then(Value::as_str)
                .is_some_and(|value| value.contains("offline")),
            "{:?}",
            recalled.meta
        );
        let list: h_agent_protocol::MemoryList =
            serde_json::from_str(&recalled.output).expect("memory list");
        assert_eq!(list.entries[0].text, "the build uses MSVC");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_scope_is_private_to_the_conversation_that_wrote_it() {
        let dir = scratch("session-scope");
        let workspace = dir.join("project");
        fs::create_dir_all(&workspace).expect("workspace");
        let workspace = workspace.to_string_lossy().to_string();
        let first = MemoryTool::new(dir.clone()).with_source_session("sess-a");
        let second = MemoryTool::new(dir.clone()).with_source_session("sess-b");

        // Even if the model names some other workspace, a session entry stays
        // under the session that owns this tool instance.
        let stored = first.call(Call::new(
            "c1",
            NAME,
            json!({"action": "remember", "scope": "session", "workspace": "sess-b", "text": "draft plan is B"}),
            workspace.clone(),
        ));
        assert!(!stored.is_error, "{}", stored.output);
        let entry: h_agent_protocol::MemoryEntry =
            serde_json::from_str(&stored.output).expect("entry");
        assert_eq!(entry.scope, memory_scope::SESSION);
        assert_eq!(entry.workspace, "sess-a");

        let own = first.call(Call::new(
            "c2",
            NAME,
            json!({"action": "recall", "scope": "session"}),
            workspace.clone(),
        ));
        assert!(!own.is_error, "{}", own.output);
        assert!(own.output.contains("draft plan is B"), "{}", own.output);

        let other = second.call(Call::new(
            "c3",
            NAME,
            json!({"action": "recall", "scope": "session"}),
            workspace.clone(),
        ));
        assert!(!other.is_error, "{}", other.output);
        assert_eq!(other.meta["recallCount"], 0, "{}", other.output);
        assert!(
            !other.output.contains("draft plan is B"),
            "{}",
            other.output
        );
        for scope in ["global", "project"] {
            let outside = first.call(Call::new(
                "c4",
                NAME,
                json!({"action": "recall", "scope": scope}),
                workspace.clone(),
            ));
            assert!(!outside.is_error, "{}", outside.output);
            assert!(
                !outside.output.contains("draft plan is B"),
                "{}",
                outside.output
            );
        }

        let history = first.call(Call::new(
            "c5",
            NAME,
            json!({"action": "history", "scope": "session"}),
            workspace.clone(),
        ));
        assert!(!history.is_error, "{}", history.output);
        assert_eq!(history.meta["currentCount"], 1);

        let detached = MemoryTool::new(dir.clone());
        let refused = detached.call(Call::new(
            "c6",
            NAME,
            json!({"action": "remember", "scope": "session", "text": "orphan"}),
            workspace.clone(),
        ));
        assert!(refused.is_error);
        assert_eq!(refused.code, "bad_args");
        assert!(
            refused.output.contains("active session"),
            "{}",
            refused.output
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remember_accepts_a_todo_kind_and_rejects_an_unknown_one() {
        let dir = scratch("kind");
        let workspace = dir.join("project");
        fs::create_dir_all(&workspace).expect("workspace");
        let tool = MemoryTool::new(dir.clone()).with_source_session("sess-1");
        let stored = tool.call(Call::new(
            "c1",
            NAME,
            json!({"action": "remember", "scope": "project", "kind": "todo", "text": "把剩下的导出做完"}),
            workspace.to_string_lossy().to_string(),
        ));
        assert!(!stored.is_error, "{}", stored.output);
        let entry: h_agent_protocol::MemoryEntry =
            serde_json::from_str(&stored.output).expect("entry");
        assert_eq!(entry.kind, Some(h_agent_protocol::MemoryKind::Todo));

        let fact = tool.call(Call::new(
            "c2",
            NAME,
            json!({"action": "remember", "scope": "project", "text": "构建使用 MSVC"}),
            workspace.to_string_lossy().to_string(),
        ));
        assert!(!fact.is_error, "{}", fact.output);
        assert!(!fact.output.contains("\"kind\""), "{}", fact.output);

        let recalled = tool.call(Call::new(
            "c3",
            NAME,
            json!({"action": "recall", "scope": "project"}),
            workspace.to_string_lossy().to_string(),
        ));
        assert!(!recalled.is_error, "{}", recalled.output);
        assert!(
            recalled.output.contains("\"kind\":\"todo\""),
            "{}",
            recalled.output
        );

        let bad = tool.call(Call::new(
            "c4",
            NAME,
            json!({"action": "remember", "scope": "project", "kind": "later", "text": "bad"}),
            workspace.to_string_lossy().to_string(),
        ));
        assert!(bad.is_error);
        assert_eq!(bad.code, "bad_args");
        assert!(bad.output.contains("fact"), "{}", bad.output);
        let list = h_agent_server::memory_route::report(
            &dir,
            memory_scope::PROJECT,
            &workspace.to_string_lossy(),
        )
        .expect("report");
        assert_eq!(list.entries.len(), 2, "rejected kind wrote nothing");
        let _ = fs::remove_dir_all(&dir);
    }
}
