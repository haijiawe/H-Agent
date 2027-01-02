//! Registry, executor, policy, approvals and the built-in tools.
//!
//! Layer L2. The crate depends only on `h-agent-core`, `h-agent-exec`, `h-agent-llm`,
//! `h-agent-net`, `serde` and `serde_json`. It writes no events: the loop owns the
//! session log.

#![forbid(unsafe_code)]

#[path = "execution/approval.rs"]
pub mod approval;
#[path = "execution/asker.rs"]
pub mod asker;
#[path = "execution/batch.rs"]
pub mod batch;
pub mod builtin;
#[path = "boundary/contract.rs"]
pub mod contract;
#[path = "execution/executor.rs"]
pub mod executor;
#[path = "safety/external_action.rs"]
pub mod external_action;
#[path = "safety/glob.rs"]
pub(crate) mod glob;
pub mod lsp;
#[path = "safety/observation.rs"]
pub mod observation;
#[path = "safety/path.rs"]
pub mod path;
#[path = "safety/policy.rs"]
pub mod policy;
/// Statement-level tool binding: a script's `callTool` becomes a real call.
#[path = "ptc/mod.rs"]
pub mod ptc;
#[path = "safety/receipt.rs"]
pub mod receipt;
#[path = "execution/registry.rs"]
pub mod registry;
#[path = "execution/remote.rs"]
pub mod remote;
#[path = "execution/state.rs"]
pub mod state;
#[path = "execution/truncate.rs"]
pub mod truncate;
#[path = "execution/world.rs"]
pub mod world;

pub use approval::{
    call_target, AllowAll, ApprovalRequest, Approver, Decision, DecisionRecorder, Policy,
    PolicyFunc,
};
pub use asker::{AskOutcome, AskRequest, Asker};
pub use batch::{BatchCall, BATCH_MAX_CALLS, BATCH_TOOL, CODE_BATCH_NESTED, DEFAULT_BATCH_MAX};
pub use builtin::{
    all, dangerous, job_daemon_status, names, prune_jobs, serve_job_daemon, stop_job_daemon,
    AskUserTool, BrowserSessionTool, CandidateInfo, CandidateRankContext, ChartTool,
    CheckpointTool, Dangerous, DataInspectTool, DataQueryTool, EmailConfig, EmailSecurity,
    EmailTool, EnvironmentLoad, EnvironmentManifest, EnvironmentTool, FsApplyPatch, FsEdit, FsGlob,
    FsGrep, FsRead, FsWrite, GoalEndTool, JobDaemonPolicy, JobDaemonStatus, JobTool,
    LlmResearchJudge, LlmResearchPlanner, LspTool, OfficeEditTool, OfficeMergeTool, OfficeReadTool,
    OfficeSplitTool, OfficeWriteTool, Options, PageQualityContext, PageQualityItem, PresentTool,
    PruneReport, PtyTool, ReadImageTool, ReadMediaTool, ReadPdfTool, RemoteBrowserCheck,
    RemoteReadMediaTool, RepoMapTool, ResearchJudge, ResearchPlanContext, ResearchPlanSource,
    ResearchPlanner, ResearchTool, SearchConfig, SearchKind, SearchSource, SessionTrace, ShellTool,
    TodoWriteTool, TranscribeTool, VideoUnderstandTool, WebFetchTool, WebSearchTool, WorktreeTool,
    ALLOWED_MEDIA_TYPES, ASK_CODE_UNANSWERED, CHECKPOINT_BAD_ID, CHECKPOINT_BAD_MANIFEST,
    CHECKPOINT_CORRUPT, CHECKPOINT_DUPLICATE, CHECKPOINT_FAILED, CHECKPOINT_NOT_FOUND,
    CHECKPOINT_OUTSIDE, CHECKPOINT_PARTIAL, CHECKPOINT_TOO_LARGE, CODE_AMBIGUOUS, CODE_ASR_FAILED,
    CODE_ASR_UNAVAILABLE, CODE_BAD_ENVIRONMENT, CODE_BINARY, CODE_CHART_EXISTS, CODE_EMAIL_FAILED,
    CODE_EMAIL_UNAVAILABLE, CODE_OCR_FAILED, CODE_OCR_UNAVAILABLE, CODE_PDF_ENCRYPTED,
    CODE_PDF_MALFORMED, CODE_PDF_PAGE_RANGE, CODE_RENDER_FAILED, CODE_UNSUPPORTED_ENVIRONMENT,
    DEFAULT_PDF_CHARS, ENVIRONMENT_PATH, GOAL_META_KEY, LSP_CODE_BAD_POSITION, LSP_CODE_FAILED,
    LSP_CODE_NO_SERVER, LSP_CODE_UNSUPPORTED, MAX_ATTACH_BYTES, MAX_IMAGE_BYTES, MAX_MEDIA_BYTES,
    MAX_PDF_BYTES, MAX_PDF_CHARS, SESSION_CODE_EXISTS, SESSION_CODE_FAILED, SESSION_CODE_MISSING,
    SESSION_CODE_RUNTIME, SHELL_CODE_BLOCKED, SHELL_CODE_EMPTY_COMMAND, SHELL_CODE_EXEC_FAILED,
    SHELL_CODE_SANDBOX, SHELL_CODE_SANDBOX_DENIED, SHELL_CODE_SANDBOX_FAILED, WEB_CODE_BAD_CONTENT,
};
pub use contract::{
    decode_args, is_edit_tool, Call, Meta, Result, Tool, CODE_CANCELLED, CODE_DENIED,
    CODE_IO_ERROR, CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE, CODE_TIMEOUT, ERR_BAD_ARGS,
};
pub use executor::{
    Executor, ExecutorOptions, ToolMiddleware, CODE_APPROVAL_FAILED, CODE_DENIED_REFUSED,
    CODE_NO_APPROVER, CODE_PANIC, CODE_UNKNOWN_TOOL,
};
pub use external_action::{
    summarize as summarize_external_actions, valid_intent, ActionResult, ActionState,
    ExecuteOutcome, ExternalActions, QueryOutcome, VerifiableConnector,
};
pub use lsp::{LspOptions, LspServer};
pub use path::{is_outside, rel, resolve, PathError};
pub use policy::{
    action_for, approval_request, declared as declared_policy, default_rules, merge, Class, Rule,
    Rules, ACTION_ALLOW, ACTION_ASK, ACTION_DENY,
};
pub use registry::Registry;
pub use remote::{RemoteSandbox, RemoteShell, ERR_REMOTE_ESCALATION, ERR_REMOTE_INVALID};
pub use truncate::{
    effective_limits, truncate, DefaultLimits, Limits, DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES,
};
pub use world::{ExecutionSurface, ExecutionWorld};

/// A deliberately local shape mirroring the agent crate's `ToolRunner`. The
/// agent is written concurrently and this crate must not depend on it; a small
/// adapter test below proves `Executor` satisfies the same specs/run contract.
#[cfg(test)]
trait ToolRunner {
    fn specs(&self) -> Vec<h_agent_llm::ToolSpec>;
    fn run(&self, call: Call) -> Result;
}

#[cfg(test)]
impl ToolRunner for Executor {
    fn specs(&self) -> Vec<h_agent_llm::ToolSpec> {
        Executor::specs(self)
    }

    fn run(&self, call: Call) -> Result {
        Executor::run(self, call)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;

    struct Echo;

    impl Tool for Echo {
        fn spec(&self) -> h_agent_llm::ToolSpec {
            h_agent_llm::ToolSpec {
                name: "echo".into(),
                description: "Echo the text argument".into(),
                schema: json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}),
            }
        }

        fn call(&self, call: Call) -> Result {
            Result::ok(
                call.args
                    .get("text")
                    .and_then(|value| value.as_str())
                    .unwrap_or(""),
            )
        }
    }

    struct ProgressEcho;

    impl Tool for ProgressEcho {
        fn spec(&self) -> h_agent_llm::ToolSpec {
            h_agent_llm::ToolSpec {
                name: "progress_echo".into(),
                description: "Emit a progress meta row".into(),
                schema: json!({"type":"object"}),
            }
        }

        fn call(&self, _call: Call) -> Result {
            let mut result = Result::ok("reported");
            result.meta.insert(
                "progress".to_string(),
                json!({"text": "nested", "percent": 33}),
            );
            result
        }
    }

    #[test]
    fn batch_forwards_nested_progress_meta_to_the_loop() {
        let registry = Registry::new(vec![Arc::new(ProgressEcho) as Arc<dyn Tool>]);
        let executor = Executor::from_registry(
            registry,
            ExecutorOptions {
                batch_max: 4,
                ..Default::default()
            },
        );
        let result = executor.run(Call::new(
            "b-progress",
            crate::batch::BATCH_TOOL,
            json!({"calls":[{"tool":"progress_echo","args":{}}]}),
            ".",
        ));
        assert!(!result.is_error, "{}", result.output);
        let rows = result
            .meta
            .get("progress")
            .and_then(|value| value.as_array())
            .expect("progress array");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get("text"), Some(&json!("nested")));
    }

    #[test]
    fn registry_satisfies_generic_specs_and_run_shape() {
        let registry = Registry::new(vec![Arc::new(Echo) as Arc<dyn Tool>]);
        let executor = Executor::from_registry(registry, ExecutorOptions::default());
        let runner: &dyn ToolRunner = &executor;
        assert_eq!(runner.specs().len(), 1);
        let result = runner.run(Call::new("c1", "echo", json!({"text":"hello"}), "."));
        assert_eq!(result.output, "hello");
    }

    #[test]
    fn remote_file_mode_replaces_the_local_path_tools_without_mixing() {
        let remote = RemoteShell::new("deploy@host", "/srv/repo").expect("valid remote");
        let options = Options {
            limits: DefaultLimits,
            remote_fs: Some(remote),
            ..Default::default()
        };
        assert_eq!(
            names(&options),
            vec![
                "environment",
                "fs_edit",
                "fs_glob",
                "fs_grep",
                "fs_read",
                "fs_write",
                "present",
                "progress",
                "read_image",
                "read_media",
                "shell",
                "todo_write",
                "verify",
                "worktree"
            ]
        );
    }

    #[test]
    fn a_probed_remote_browser_adds_one_more_tool_without_a_local_one() {
        let remote = RemoteShell::new("deploy@host", "/srv/repo").expect("valid remote");
        let options = Options {
            limits: DefaultLimits,
            remote_fs: Some(remote),
            remote_browser: true,
            ..Default::default()
        };
        let names = names(&options);
        assert!(names.contains(&"browser_check".to_string()), "{names:?}");
        assert_eq!(names.len(), 15, "{names:?}");
    }

    #[test]
    fn every_turn_gets_the_same_twenty_seven_tools_and_goals_add_one_more() {
        // "A turn" means no goal, no network, no process runner. The list is
        // sorted so a reviewer can diff it against the document.
        let registry = Registry::new(all(&Options::new(DefaultLimits)));
        assert_eq!(
            registry.names(),
            vec![
                "chart",
                "checkpoint",
                "data_inspect",
                "data_query",
                "environment",
                "fs_apply_patch",
                "fs_edit",
                "fs_glob",
                "fs_grep",
                "fs_read",
                "fs_write",
                "office_edit",
                "office_merge",
                "office_read",
                "office_split",
                "office_write",
                "present",
                "progress",
                "read_image",
                "read_media",
                "read_pdf",
                "repo_map",
                "shell",
                "todo_write",
                "verify",
                "video_understand",
                "worktree"
            ]
        );

        let mut options = Options::new(DefaultLimits);
        options.goal = true;
        assert_eq!(
            Registry::new(all(&options)).names(),
            vec![
                "chart",
                "checkpoint",
                "data_inspect",
                "data_query",
                "environment",
                "fs_apply_patch",
                "fs_edit",
                "fs_glob",
                "fs_grep",
                "fs_read",
                "fs_write",
                "goal_end",
                "office_edit",
                "office_merge",
                "office_read",
                "office_split",
                "office_write",
                "present",
                "progress",
                "read_image",
                "read_media",
                "read_pdf",
                "repo_map",
                "shell",
                "todo_write",
                "verify",
                "video_understand",
                "worktree"
            ]
        );
    }

    #[test]
    fn final_answer_is_eval_only_not_a_chat_tool() {
        let chat = Options::new(DefaultLimits);
        assert!(!names(&chat).contains(&"final_answer".to_string()));
        let mut eval = Options::new(DefaultLimits);
        eval.final_answer = true;
        assert!(names(&eval).contains(&"final_answer".to_string()));
    }

    #[test]
    fn lsp_requires_an_explicit_operator_configuration() {
        let mut options = Options::new(DefaultLimits);
        assert!(!names(&options).contains(&"lsp".to_string()));
        options.lsp = Some(LspOptions {
            servers: vec![LspServer {
                name: "fake".into(),
                language: "rust".into(),
                command: "fake-lsp".into(),
                args: Vec::new(),
                extensions: vec!["rs".into()],
                timeout_ms: 1000,
            }],
        });
        let configured = names(&options);
        assert!(configured.contains(&"lsp".to_string()), "{configured:?}");
        assert_eq!(configured.len(), 28);
    }

    #[test]
    fn browser_check_is_a_capability_not_a_default() {
        let mut options = Options::new(DefaultLimits);
        assert!(!names(&options).contains(&"browser_check".to_string()));
        options.browser = true;
        let with_browser = names(&options);
        assert!(with_browser.contains(&"browser_check".to_string()));
        assert!(with_browser.contains(&"browser_session".to_string()));
        assert_eq!(with_browser.len(), 29);
    }

    #[test]
    fn pty_is_a_full_access_capability_not_a_default() {
        let mut options = Options::new(DefaultLimits);
        assert!(!names(&options).contains(&"pty".to_string()));
        options.pty = true;
        let with_pty = names(&options);
        assert!(with_pty.contains(&"pty".to_string()));
        assert_eq!(with_pty.len(), 28);
    }

    #[test]
    fn transcribe_requires_a_configured_asr_command() {
        let mut options = Options::new(DefaultLimits);
        assert!(!names(&options).contains(&"transcribe".to_string()));
        options.asr = true;
        let with_asr = names(&options);
        assert!(with_asr.contains(&"transcribe".to_string()));
        assert_eq!(with_asr.len(), 28);
    }

    #[test]
    fn image_gen_requires_a_configured_image_command() {
        let mut options = Options::new(DefaultLimits);
        assert!(!names(&options).contains(&"image_gen".to_string()));
        options.image_gen = true;
        let with_image = names(&options);
        assert!(with_image.contains(&"image_gen".to_string()));
        assert_eq!(with_image.len(), 28);
    }

    #[test]
    fn email_requires_a_configured_account() {
        let mut options = Options::new(DefaultLimits);
        assert!(!names(&options).contains(&"email".to_string()));
        options.email = Some(EmailConfig {
            address: "user@example.com".into(),
            password: "secret".into(),
            oauth_token: None,
            oauth_refresh: None,
            imap_host: Some("imap.example.com".into()),
            imap_port: 993,
            imap_security: EmailSecurity::ImplicitTls,
            smtp_host: None,
            smtp_port: 465,
            smtp_security: EmailSecurity::ImplicitTls,
            ca_file: None,
        });
        let with_email = names(&options);
        assert!(with_email.contains(&"email".to_string()));
        assert_eq!(with_email.len(), 28);
    }

    #[test]
    fn session_trace_is_absent_without_a_log_and_adds_one_with_it() {
        let options = Options::new(DefaultLimits);
        assert!(!names(&options).contains(&"session_trace".to_string()));
        assert!(!names(&options).contains(&"session_summary".to_string()));
        assert!(!names(&options).contains(&"session_find".to_string()));
        assert_eq!(names(&options).len(), 27);

        let mut options = Options::new(DefaultLimits);
        options.session_log = Some(std::path::PathBuf::from("s.jsonl"));
        let with_log = names(&options);
        assert!(
            with_log.contains(&"session_trace".to_string()),
            "{with_log:?}"
        );
        // The row reader and the counter arrive together: both are read-only
        // folds of the same log, and there is no state in which one is true.
        assert!(
            with_log.contains(&"session_summary".to_string()),
            "{with_log:?}"
        );
        assert_eq!(with_log.len(), 30, "{with_log:?}");
    }

    /// `goal_end` is the model's half of a conversation with the turn loop. With
    /// no loop there is nobody to hear it, so the tool is not offered — a tool
    /// that cannot have its effect must not be able to claim it did.
    #[test]
    fn goal_end_is_absent_without_an_open_goal() {
        let options = Options::new(DefaultLimits);
        assert!(!names(&options).contains(&"goal_end".to_string()));
        assert!(!Registry::new(all(&options))
            .names()
            .contains(&"goal_end".to_string()));
    }

    /// A question tool with nobody to answer it is a tool that can only lie, so
    /// it is absent from the set rather than present and failing.
    #[test]
    fn ask_user_question_exists_only_where_a_person_can_answer() {
        struct Fixed(&'static str);
        impl crate::Asker for Fixed {
            fn ask(&self, request: crate::AskRequest) -> std::result::Result<String, String> {
                Ok(format!("{}{}", self.0, request.question.len()))
            }
        }

        let options = Options::new(DefaultLimits);
        assert!(!names(&options).contains(&"ask_user_question".to_string()));
        assert!(!Registry::new(all(&options))
            .names()
            .contains(&"ask_user_question".to_string()));

        let mut options = Options::new(DefaultLimits);
        options.asker = Some(Arc::new(Fixed("db:")));
        let registry = Registry::new(all(&options));
        assert!(registry.names().contains(&"ask_user_question".to_string()));

        let executor = Executor::from_registry(registry, ExecutorOptions::default());
        let runner: &dyn ToolRunner = &executor;
        let result = runner.run(Call::new(
            "c9",
            "ask_user_question",
            json!({"question": "which db?"}),
            ".",
        ));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.output, "db:9");
    }

    /// The platform tools appear only when their capability is configured, so a
    /// caller can read the tool list and know what this turn can actually do.
    /// A sandbox that records being asked to confine a command.
    ///
    /// The bug this guards against is not a wrong restriction but an absent one:
    /// the shell tool used to be built with no sandbox at all, so `--sandbox`
    /// decided which calls were asked about and nothing about what ran.
    struct CountingSandbox(Arc<std::sync::atomic::AtomicUsize>);

    impl h_agent_exec::Sandbox for CountingSandbox {
        fn name(&self) -> &str {
            "counting"
        }
        fn apply(&self, _command: &mut std::process::Command) -> h_agent_core::Result<()> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn the_shell_tool_is_given_the_sandbox_the_host_built() {
        let applies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut options = Options::new(DefaultLimits);
        options.sandbox = Some(Arc::new(CountingSandbox(Arc::clone(&applies))));
        let registry = Registry::new(all(&options));

        let spec = registry
            .specs()
            .into_iter()
            .find(|spec| spec.name == "shell")
            .expect("the shell tool is in the set");
        assert!(
            spec.description.contains("counting"),
            "the shell tool must describe the enforcer it will submit to: {}",
            spec.description
        );

        let tool = registry.lookup("shell").expect("shell");
        let dir = std::env::temp_dir().to_string_lossy().into_owned();
        let result = tool.call(Call::new(
            "c1",
            "shell",
            json!({"command": "echo sandboxed"}),
            dir,
        ));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(
            applies.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the command must be submitted to the enforcer exactly once"
        );
        assert_eq!(
            result.meta.get("sandbox").and_then(|value| value.as_str()),
            Some("counting")
        );
    }

    #[test]
    fn jobs_require_an_enforcer_and_are_not_a_default() {
        let bare = names(&Options::new(DefaultLimits));
        assert!(!bare.contains(&"job".to_string()));

        let mut options = Options::new(DefaultLimits);
        options.sandbox = Some(Arc::new(CountingSandbox(Arc::new(
            std::sync::atomic::AtomicUsize::new(0),
        ))));
        let confined = names(&options);
        assert!(
            confined.contains(&"job".to_string()),
            "a sandboxed host gets the background job tool: {confined:?}"
        );
    }

    #[test]
    fn configured_capabilities_add_tools_rather_than_enabling_them() {
        // `present` is registered even with no data directory: it degrades to
        // the workspace and reports that, which is better than disappearing.
        let options = Options::new(DefaultLimits);
        let bare = names(&options);
        assert!(bare.contains(&"present".to_string()));
        assert!(!bare.contains(&"web_fetch".to_string()));

        let mut options = Options::new(DefaultLimits);
        let client = std::sync::Arc::new(
            h_agent_net::Client::new(h_agent_net::ClientOptions::default()).expect("client"),
        );
        options.net = Some(std::sync::Arc::clone(&client));
        let with_fetch = names(&options);
        assert!(with_fetch.contains(&"web_fetch".to_string()));
        assert!(!with_fetch.contains(&"web_search".to_string()));

        options.search = Some(SearchConfig {
            kind: SearchKind::Json,
            endpoint: "https://example.invalid/search".to_string(),
            key: String::new(),
            fallbacks: Vec::new(),
        });
        let with_search = names(&options);
        assert!(with_search.contains(&"web_search".to_string()));
    }
    /// A tool that declares a budget and reports whether the executor stamped
    /// it, so the plumbing is checked from the tool side — where a real tool
    /// reads it — and not from the field it happens to live in.
    struct Budgeted {
        budget: Option<std::time::Duration>,
    }

    impl Tool for Budgeted {
        fn spec(&self) -> h_agent_llm::ToolSpec {
            h_agent_llm::ToolSpec {
                name: "budgeted".into(),
                description: "Report the deadline it was given".into(),
                schema: json!({"type":"object","properties":{}}),
            }
        }

        fn timeout(&self) -> Option<std::time::Duration> {
            self.budget
        }

        fn call(&self, call: Call) -> Result {
            match call.remaining() {
                Some(left) => Result::ok(format!(
                    "budget:{:?}:{}",
                    self.budget,
                    left <= self.budget.expect("declared")
                )),
                None => Result::ok("budget:none".to_string()),
            }
        }
    }

    fn run_budgeted(budget: Option<std::time::Duration>) -> String {
        let registry = Registry::new(vec![Arc::new(Budgeted { budget }) as Arc<dyn Tool>]);
        let executor = Executor::from_registry(registry, ExecutorOptions::default());
        executor
            .run(Call::new("c1", "budgeted", json!({}), "."))
            .output
    }

    #[test]
    fn a_declared_budget_reaches_the_tool_as_a_deadline() {
        let seen = run_budgeted(Some(std::time::Duration::from_secs(5)));
        assert!(seen.starts_with("budget:Some(5s):true"), "{seen}");
    }

    #[test]
    fn a_tool_that_declares_no_budget_gets_no_deadline() {
        assert_eq!(run_budgeted(None), "budget:none");
    }

    #[test]
    fn the_deadline_never_enters_the_serialized_call() {
        // A call that gets recorded or replayed must not carry a moment that has
        // already passed: the JSON is the request the model made, nothing else.
        let bounded = Call::new("c1", "echo", json!({"text":"hello"}), ".")
            .with_budget(std::time::Duration::from_secs(5));
        let json = serde_json::to_value(&bounded).expect("serialize");
        assert!(json.get("deadline").is_none(), "{json}");
        let back: Call = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back.deadline, None);
        assert_eq!(back.id, bounded.id);
        assert_eq!(back.args, bounded.args);
    }

    /// Returns exactly `bytes` bytes so the spill boundary is arithmetic, not
    /// guesswork.
    struct Big {
        bytes: usize,
    }

    impl Tool for Big {
        fn spec(&self) -> h_agent_llm::ToolSpec {
            h_agent_llm::ToolSpec {
                name: "big".into(),
                description: "Return a long line".into(),
                schema: json!({"type":"object","properties":{}}),
            }
        }

        fn call(&self, _call: Call) -> Result {
            Result::ok("x".repeat(self.bytes))
        }
    }

    fn temp_workspace(tag: &str) -> String {
        let dir = std::env::temp_dir().join(format!("agent-spill-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp workspace");
        dir.to_string_lossy().into_owned()
    }

    fn run_big(bytes: usize, spill_bytes: usize, workspace: String) -> (Result, String) {
        let registry = Registry::new(vec![Arc::new(Big { bytes }) as Arc<dyn Tool>]);
        let executor = Executor::from_registry(
            registry,
            ExecutorOptions {
                spill_bytes,
                ..Default::default()
            },
        );
        let result = executor.run(Call::new("c1", "big", json!({}), workspace.clone()));
        (result, workspace)
    }

    #[test]
    fn a_large_output_is_written_to_the_workspace_and_referenced() {
        // The reference has to be a path fs_read will accept, so the file must be
        // inside the workspace — this asserts both halves in one place.
        let (result, workspace) = run_big(5_000, 1_000, temp_workspace("over"));
        let relative = result
            .meta
            .get("spillPath")
            .and_then(|value| value.as_str())
            .expect("spillPath")
            .to_string();
        let on_disk = std::fs::read_to_string(std::path::Path::new(&workspace).join(&relative))
            .expect("the spilled file is where the meta says");
        assert_eq!(on_disk.len(), 5_000, "the file keeps every byte");
        assert!(result.output.contains(&relative), "{}", result.output);
        assert!(result.output.contains("spilled"), "{}", result.output);
        assert!(
            result.output.len() < 5_000,
            "the transcript got the preview"
        );
        assert_eq!(
            result
                .meta
                .get("spillBytes")
                .and_then(|value| value.as_u64()),
            Some(5_000)
        );
    }

    #[test]
    fn an_output_under_the_threshold_is_left_alone() {
        let (result, workspace) = run_big(500, 1_000, temp_workspace("under"));
        assert!(result.meta.get("spillPath").is_none());
        assert_eq!(result.output.len(), 500);
        assert!(
            !std::path::Path::new(&workspace)
                .join(crate::executor::SPILL_DIR)
                .exists(),
            "nothing is written when nothing had to be"
        );
    }

    #[test]
    fn the_wired_threshold_is_below_what_the_tools_would_drop_anyway() {
        // Builtins shorten their own output to truncate::DEFAULT_MAX_BYTES before
        // the executor runs. A spill threshold at or above that would never fire
        // while the bytes it was meant to save were already gone.
        assert!(
            crate::executor::DEFAULT_SPILL_BYTES < crate::truncate::DEFAULT_MAX_BYTES as usize,
            "a spilled file can only rescue bytes a tool has not dropped yet"
        );
    }

    struct Mixed {
        text: String,
    }

    impl Tool for Mixed {
        fn spec(&self) -> h_agent_llm::ToolSpec {
            h_agent_llm::ToolSpec {
                name: "big".into(),
                description: "Return mixed-width text".into(),
                schema: json!({"type":"object","properties":{}}),
            }
        }

        fn call(&self, _call: Call) -> Result {
            Result::ok(self.text.clone())
        }
    }

    #[test]
    fn a_spilled_preview_keeps_head_and_tail_at_the_configured_unicode_safe_budget() {
        let text = format!("HEAD{}-TAIL", "中".repeat(1_000));
        let workspace = temp_workspace("head-tail");
        let executor = Executor::from_registry(
            Registry::new(vec![Arc::new(Mixed { text: text.clone() }) as Arc<dyn Tool>]),
            ExecutorOptions {
                workspace: workspace.clone(),
                spill_bytes: 1_000,
                spill_preview_bytes: 240,
                ..Default::default()
            },
        );
        let result = executor.run(Call::new("c1", "big", json!({}), workspace.clone()));
        assert_eq!(
            result
                .meta
                .get("spillPreviewBytes")
                .and_then(|v| v.as_u64()),
            Some(240)
        );
        assert_eq!(
            result.meta.get("spillBytes").and_then(|v| v.as_u64()),
            Some(text.len() as u64)
        );
        assert!(result.output.starts_with("HEAD"), "{}", result.output);
        assert!(result.output.contains("-TAIL"), "{}", result.output);
        assert!(
            result.output.contains("bytes omitted from the middle"),
            "{}",
            result.output
        );
        let relative = result
            .meta
            .get("spillPath")
            .and_then(|v| v.as_str())
            .expect("spillPath");
        let on_disk = std::fs::read_to_string(std::path::Path::new(&workspace).join(relative))
            .expect("spill file");
        assert_eq!(on_disk, text, "the file keeps every original character");
    }

    #[test]
    fn zero_spill_bytes_disables_spilling_even_with_a_preview_budget() {
        let workspace = temp_workspace("disabled");
        let executor = Executor::from_registry(
            Registry::new(vec![Arc::new(Big { bytes: 5_000 }) as Arc<dyn Tool>]),
            ExecutorOptions {
                workspace: workspace.clone(),
                spill_bytes: 0,
                spill_preview_bytes: 240,
                ..Default::default()
            },
        );
        let result = executor.run(Call::new("c1", "big", json!({}), workspace.clone()));
        assert!(result.meta.get("spillPath").is_none());
        assert_eq!(result.output.len(), 5_000);
        assert!(!std::path::Path::new(&workspace)
            .join(crate::executor::SPILL_DIR)
            .exists());
    }

    #[test]
    fn the_wired_threshold_catches_an_output_the_executor_would_truncate() {
        // 40 KiB is under the 64 KiB truncation cap, so today it would reach the
        // transcript whole; with the wired threshold it is saved instead and only
        // the preview stays inline.
        let (result, workspace) = run_big(
            40_000,
            crate::executor::DEFAULT_SPILL_BYTES,
            temp_workspace("wired"),
        );
        let relative = result
            .meta
            .get("spillPath")
            .and_then(|value| value.as_str())
            .expect("spillPath")
            .to_string();
        let on_disk = std::fs::read_to_string(std::path::Path::new(&workspace).join(&relative))
            .expect("the spilled file is there");
        assert_eq!(on_disk.len(), 40_000);
        assert!(result.output.len() < crate::executor::SPILL_PREVIEW_BYTES + 512);
    }

    #[test]
    fn a_failed_spill_keeps_the_output_and_says_so() {
        // A workspace that is a regular file cannot hold the spill directory. The
        // model must still get the output it was going to get, plus the reason.
        let file = std::env::temp_dir().join(format!("agent-spill-blocker-{}", std::process::id()));
        std::fs::write(&file, b"not a directory").expect("blocker");
        let (result, _) = run_big(5_000, 1_000, file.to_string_lossy().into_owned());
        assert!(result.meta.get("spillError").is_some(), "{:?}", result.meta);
        assert!(result.meta.get("spillPath").is_none());
        assert_eq!(result.output.len(), 5_000, "the full output survives");
    }

    // ---- batch -----------------------------------------------------------

    fn batch_executor(max: usize) -> Executor {
        let registry = Registry::new(vec![Arc::new(Echo) as Arc<dyn Tool>]);
        Executor::from_registry(
            registry,
            ExecutorOptions {
                batch_max: max,
                ..Default::default()
            },
        )
    }

    /// One call in, several results out, in the order the model wrote them.
    #[test]
    fn a_batch_runs_every_nested_call_and_labels_the_results() {
        let executor = batch_executor(crate::batch::BATCH_MAX_CALLS);
        let result = executor.run(Call::new(
            "b1",
            crate::batch::BATCH_TOOL,
            json!({"calls":[{"tool":"echo","args":{"text":"first"}},{"tool":"echo","args":{"text":"second"}}]}),
            ".",
        ));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(
            result.meta.get("batchCalls").and_then(|v| v.as_u64()),
            Some(2)
        );
        let first = result.output.find("first").expect("first result");
        let second = result.output.find("second").expect("second result");
        assert!(
            first < second,
            "results keep the order they were written in"
        );
        assert!(result.output.contains("calls[0]: echo (ok=true)"));
        assert!(result.output.contains("calls[1]: echo (ok=true)"));
    }

    /// No budget means no tool: an executor that refuses every batch is a tool
    /// that only exists to fail.
    #[test]
    fn batch_is_refused_when_the_executor_was_not_wired_for_it() {
        let executor = batch_executor(0);
        assert!(!executor
            .specs()
            .iter()
            .any(|spec| spec.name == crate::batch::BATCH_TOOL));
        let result = executor.run(Call::new(
            "b2",
            crate::batch::BATCH_TOOL,
            json!({"calls":[{"tool":"echo","args":{"text":"x"}}]}),
            ".",
        ));
        assert!(result.is_error);
        assert_eq!(result.code, crate::batch::CODE_BATCH_NESTED);
    }

    #[test]
    fn the_batch_spec_appears_only_when_the_tool_does() {
        assert!(!batch_executor(0)
            .specs()
            .iter()
            .any(|spec| spec.name == crate::batch::BATCH_TOOL));
        assert!(batch_executor(4)
            .specs()
            .iter()
            .any(|spec| spec.name == crate::batch::BATCH_TOOL));
    }

    /// A bad shape is the model mistake, and must come back as one.
    #[test]
    fn malformed_batches_are_refused_as_bad_arguments() {
        let executor = batch_executor(4);
        for args in [
            json!({}),
            json!({"calls":[]}),
            json!({"calls":[{"args":{}}]}),
        ] {
            let result = executor.run(Call::new("b3", crate::batch::BATCH_TOOL, args.clone(), "."));
            assert!(result.is_error, "{} should be refused", args);
            assert_eq!(result.code, crate::ERR_BAD_ARGS, "{}", result.output);
        }
    }

    #[test]
    fn a_batch_call_inside_a_batch_is_refused_instead_of_recursing() {
        let executor = batch_executor(4);
        let result = executor.run(Call::new(
            "b4",
            crate::batch::BATCH_TOOL,
            json!({"calls":[{"tool":"batch","args":{"calls":[]}}]}),
            ".",
        ));
        assert!(result.is_error);
        assert_eq!(result.code, crate::ERR_BAD_ARGS);
        assert!(
            result.output.contains("nesting is refused"),
            "{}",
            result.output
        );
    }

    /// One broken nested call is one broken result, not a dead batch.
    #[test]
    fn a_failing_nested_call_does_not_cancel_the_others() {
        let executor = batch_executor(4);
        let result = executor.run(Call::new(
            "b5",
            crate::batch::BATCH_TOOL,
            json!({"calls":[{"tool":"no_such_tool","args":{}},{"tool":"echo","args":{"text":"still here"}}]}),
            ".",
        ));
        assert!(!result.is_error);
        assert!(
            result.output.contains("calls[0]: no_such_tool (ok=false"),
            "{}",
            result.output
        );
        assert!(result.output.contains("still here"), "{}", result.output);
    }
}
