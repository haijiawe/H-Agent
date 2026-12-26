//! The whole skeleton a host stands up, built out of façade names only.
//!
//! `minimal_agent.rs` proves a turn runs and `tool_turn.rs` proves a tool call
//! is recorded. Both hand the agent a `ToolRunner` they wrote themselves, which
//! is the easy half: it says nothing about whether a host can reach the wiring —
//! the part that turns a sandbox mode into a tool set and a policy. That door
//! used to be private to `h_agent_runtime`, so a fork could name every
//! piece of the kernel and still not assemble one.
//!
//! These tests walk through it: `BuildOptions` in, `WiredTools` out, a real
//! `Executor` under the loop, and the policy decides what runs. Nothing below
//! imports a crate other than the façade, so the file is also the compile-time
//! check that assembly needs no hidden dependency.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use h_agent_kernel::{
    build, Acceptance, Agent, AgentOptions, BuildOptions, Call, CallResult, Class,
    CompletionReport, Config, Delta, Dispatch, Event, EventLog, EventType, EventView, Hook,
    HookCall, HookOutcome, Hooks, Host, Message, Outcome, Provider, Request, Result, RunnerChoice,
    Runtime, RuntimeOptions, Store, StoreOptions, Stream, TaskLimits, TaskSpec, Tool, ToolCall,
    ToolCallDelta, ToolResult, ToolRunner, ToolSpec, WiredTools,
};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("agent-skeleton-{tag}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A provider that replays a script: one `Vec<Delta>` per request.
struct Scripted {
    steps: Vec<Vec<Delta>>,
    next: AtomicUsize,
}

impl Scripted {
    /// Call one tool, then answer.
    fn one_call(tool: &str, args: &str) -> Self {
        Self {
            steps: vec![
                vec![
                    Delta {
                        tool_call: Some(ToolCallDelta {
                            index: 0,
                            id: "call-1".to_owned(),
                            name: tool.to_owned(),
                            args_fragment: args.to_owned(),
                        }),
                        ..Delta::default()
                    },
                    Delta {
                        stop_reason: Some("tool_calls".to_owned()),
                        ..Delta::default()
                    },
                ],
                answer(),
            ],
            next: AtomicUsize::new(0),
        }
    }
}

fn answer() -> Vec<Delta> {
    vec![
        Delta {
            text: "done".to_owned(),
            ..Delta::default()
        },
        Delta {
            stop_reason: Some("stop".to_owned()),
            ..Delta::default()
        },
    ]
}

struct Canned {
    deltas: std::vec::IntoIter<Delta>,
}

impl Stream for Canned {
    fn recv(&mut self) -> Result<Option<Delta>> {
        Ok(self.deltas.next())
    }

    fn close(&mut self) {}
}

impl Provider for Scripted {
    fn stream(&self, _request: &Request) -> Result<Box<dyn Stream>> {
        let step = self.next.fetch_add(1, Ordering::Relaxed);
        let deltas = self.steps.get(step).cloned().unwrap_or_else(answer);
        Ok(Box::new(Canned {
            deltas: deltas.into_iter(),
        }))
    }
}

/// The host's own tool: registered through the builder, not by editing `build`.
struct HostTool {
    marker: &'static str,
}

impl Tool for HostTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::of("host_tool", "the host's own tool, added by the builder")
    }

    fn call(&self, call: Call) -> CallResult {
        CallResult::ok(format!("{} {}", self.marker, call.args))
    }
}

fn sandbox(tag: &str) -> (TempDir, TempDir, Config) {
    let root = TempDir::new(tag);
    let data = TempDir::new(&format!("{tag}-data"));
    (root, data, Config::default())
}

fn wired(
    cfg: &Config,
    provider: Scripted,
    data: &Path,
    workspace: &Path,
    mode: &str,
) -> WiredTools {
    build(
        BuildOptions::builder(
            cfg,
            Arc::new(provider),
            "fake-model",
            data,
            workspace.to_string_lossy().to_string(),
            mode,
        )
        .build(),
    )
    .expect("assemble the default tool set")
}

fn runner_of(wired: &WiredTools) -> Arc<dyn ToolRunner> {
    wired.runner()
}

/// Open a log with one `session/start` row, the way a host starts a session.
fn open_log(temp: &TempDir) -> (Arc<Store>, String) {
    let store = Store::open(
        temp.join("session.log"),
        StoreOptions {
            sync_every: 1,
            no_fsync: true,
        },
    )
    .expect("open the log");
    let session = "sess-skeleton";
    store
        .append(&Event::new(session, EventType::SESSION_START, None))
        .expect("append session/start");
    (Arc::new(store), session.to_owned())
}

/// Every event's payload as text, so the test can look without naming a JSON type.
fn payloads(store: &Store) -> Vec<(String, String)> {
    store
        .read_all()
        .expect("read the log back")
        .iter()
        .map(|event| {
            (
                event.typ.as_str().to_owned(),
                event
                    .payload
                    .as_ref()
                    .map(|value| value.to_string())
                    .unwrap_or_default(),
            )
        })
        .collect()
}

#[test]
fn the_facade_assembles_a_tool_set_and_the_policy_that_gates_it() {
    let (root, data, cfg) = sandbox("assemble");
    let wired = wired(
        &cfg,
        Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}"),
        &data.path,
        &root.path,
        "read-only",
    );

    let names = wired.names();
    for expected in ["fs_read", "shell", "data_inspect"] {
        assert!(
            names.iter().any(|name| name == expected),
            "the assembled set has no {expected:?}: {names:?}"
        );
    }

    // The catalog is the registry's own view, so a name without a spec would be
    // a tool the model is never told about.
    let catalog = wired.catalog();
    assert!(
        catalog.iter().all(|spec| !spec.name.is_empty()),
        "a catalog entry has no name"
    );
    assert!(
        catalog.len() >= names.len(),
        "the catalog ({}) is shorter than the registry ({})",
        catalog.len(),
        names.len()
    );
}

#[test]
fn a_turn_through_the_facade_runs_a_tool_and_records_the_pair() {
    let (root, data, cfg) = sandbox("read");
    std::fs::write(root.join("a.txt"), "hello skeleton").expect("write the fixture");
    let wired = wired(
        &cfg,
        Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}"),
        &data.path,
        &root.path,
        "read-only",
    );
    let (store, session) = open_log(&data);
    let log: Arc<dyn h_agent_kernel::EventLog> = Arc::clone(&store) as _;

    let mut options = AgentOptions::new(
        Arc::new(Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}")),
        log,
        "fake-model",
        session,
        root.path.to_string_lossy().to_string(),
    );
    options.system = "you are a test".to_owned();
    options.tools = Some(runner_of(&wired));
    let agent = Agent::new(options).expect("build the agent");

    let (result, error) = agent.run("read a.txt");
    assert!(error.is_none(), "the turn failed: {error:?}");
    assert_eq!(result.text, "done");

    let events = payloads(&store);
    let call = events
        .iter()
        .find(|(kind, _)| kind == "tool/call")
        .map(|(_, payload)| payload.clone())
        .expect("an assembled turn records tool/call");
    let outcome = events
        .iter()
        .find(|(kind, _)| kind == "tool/result")
        .map(|(_, payload)| payload.clone())
        .expect("an assembled turn records tool/result");
    assert!(
        call.contains("fs_read") && call.contains("call-1"),
        "tool/call does not name what was called: {call}"
    );
    assert!(
        outcome.contains("call-1") && outcome.contains("hello skeleton"),
        "tool/result does not carry what the tool returned: {outcome}"
    );
}

#[test]
fn the_same_node_denies_a_write_it_was_not_given_a_rule_for() {
    let (root, data, cfg) = sandbox("write");
    let target = root.join("b.txt");
    let wired = wired(
        &cfg,
        Scripted::one_call("fs_write", "{\"path\":\"b.txt\",\"content\":\"x\"}"),
        &data.path,
        &root.path,
        "read-only",
    );
    let (store, session) = open_log(&data);
    let log: Arc<dyn h_agent_kernel::EventLog> = Arc::clone(&store) as _;

    let mut options = AgentOptions::new(
        Arc::new(Scripted::one_call(
            "fs_write",
            "{\"path\":\"b.txt\",\"content\":\"x\"}",
        )),
        log,
        "fake-model",
        session,
        root.path.to_string_lossy().to_string(),
    );
    options.tools = Some(runner_of(&wired));
    let agent = Agent::new(options).expect("build the agent");

    let (_result, error) = agent.run("write b.txt");
    assert!(
        error.is_none(),
        "a denied tool is a tool result, not a failed turn: {error:?}"
    );

    let denied = payloads(&store)
        .into_iter()
        .filter(|(kind, _)| kind == "tool/result")
        .any(|(_, payload)| payload.contains("denied"));
    assert!(denied, "read-only did not deny fs_write");
    assert!(
        !target.exists(),
        "the tool wrote the file before the policy could refuse"
    );
}

#[test]
fn a_host_adds_its_own_tool_with_a_class_and_the_policy_gates_it() {
    let (root, data, cfg) = sandbox("extra");

    // Read class: read-only lets it run.
    let allowed = build(
        BuildOptions::builder(
            &cfg,
            Arc::new(Scripted::one_call("host_tool", "{}")),
            "fake-model",
            &data.path,
            root.path.to_string_lossy().to_string(),
            "read-only",
        )
        .tool(
            Arc::new(HostTool {
                marker: "the host tool ran",
            }),
            Class::Read,
        )
        .build(),
    )
    .expect("assemble with a host tool");
    assert!(allowed.names().iter().any(|name| name == "host_tool"));

    let (store, session) = open_log(&data);
    let log: Arc<dyn h_agent_kernel::EventLog> = Arc::clone(&store) as _;
    let mut options = AgentOptions::new(
        Arc::new(Scripted::one_call("host_tool", "{}")),
        log,
        "fake-model",
        session,
        root.path.to_string_lossy().to_string(),
    );
    options.tools = Some(runner_of(&allowed));
    let agent = Agent::new(options).expect("build the agent");
    let (result, error) = agent.run("use your own tool");
    assert!(error.is_none(), "the turn failed: {error:?}");
    assert_eq!(result.text, "done");
    assert!(
        payloads(&store)
            .iter()
            .any(|(kind, payload)| kind == "tool/result" && payload.contains("the host tool ran")),
        "the host's tool did not run"
    );

    // Write class in the same mode: registered, advertised, and refused. This is
    // the failure mode the class argument exists to make impossible-by-accident:
    // a tool that appears in the catalog and answers every call with `denied`.
    let refused = build(
        BuildOptions::builder(
            &cfg,
            Arc::new(Scripted::one_call("host_tool", "{}")),
            "fake-model",
            &data.path,
            root.path.to_string_lossy().to_string(),
            "read-only",
        )
        .tool(
            Arc::new(HostTool {
                marker: "the host tool ran",
            }),
            Class::Write,
        )
        .build(),
    )
    .expect("assemble with a write-class host tool");
    assert!(refused.names().iter().any(|name| name == "host_tool"));

    let (store, session) = open_log(&data);
    let log: Arc<dyn h_agent_kernel::EventLog> = Arc::clone(&store) as _;
    let mut options = AgentOptions::new(
        Arc::new(Scripted::one_call("host_tool", "{}")),
        log,
        "fake-model",
        session,
        root.path.to_string_lossy().to_string(),
    );
    options.tools = Some(runner_of(&refused));
    let agent = Agent::new(options).expect("build the agent");
    let (_result, error) = agent.run("use your own tool");
    assert!(error.is_none(), "the turn failed: {error:?}");
    let recorded = payloads(&store);
    assert!(
        recorded
            .iter()
            .any(|(kind, payload)| kind == "tool/result" && payload.contains("denied")),
        "a Write-class host tool was allowed in read-only: {recorded:?}"
    );
}

#[test]
fn the_facade_runner_repeats_the_configs_auto_verify_instead_of_dropping_it() {
    // Same config expression the CLI uses, read back through the runner a
    // façade host actually gets. Before this, `runner()` answered `None` here
    // while the subagent paths answered `Some` — a host and the CLI diverged on
    // the same config file, and only hosts felt it.
    let (root, data, mut cfg) = sandbox("verify-on");
    cfg.verify.after_edit = true;
    cfg.verify.only = "lint".to_owned();
    let on = wired(
        &cfg,
        Scripted::one_call("fs_read", "{}"),
        &data.path,
        &root.path,
        "read-only",
    );
    assert_eq!(on.auto_verify(), Some("lint"));
    assert_eq!(
        on.runner().auto_verify().as_deref(),
        Some("lint"),
        "the runner the loop gets dropped the config's auto verify"
    );

    let (root, data, mut cfg) = sandbox("verify-off");
    cfg.verify.after_edit = false;
    let off = wired(
        &cfg,
        Scripted::one_call("fs_read", "{}"),
        &data.path,
        &root.path,
        "read-only",
    );
    assert_eq!(off.auto_verify(), None);
    assert_eq!(off.runner().auto_verify(), None);
}

#[test]
fn a_host_built_from_the_facade_runs_a_turn_with_its_own_runtime() {
    let (root, data, cfg) = sandbox("host");
    std::fs::write(root.join("a.txt"), "skeleton host").expect("write the fixture");
    let (store, session) = open_log(&data);
    let log: Arc<dyn EventLog> = Arc::clone(&store) as _;
    let workspace = root.path.to_string_lossy().to_string();

    let runtime_options = RuntimeOptions::builder(
        &cfg,
        Arc::new(Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}")),
        "fake-model",
        &data.path,
        workspace.clone(),
        "read-only",
    )
    .build();
    let mut agent_options = AgentOptions::new(
        Arc::new(Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}")),
        log,
        "fake-model",
        session,
        workspace,
    );
    agent_options.system = "you are a test".to_owned();

    // `Host::from_options` is the documented one-liner: it builds the runtime,
    // fills an empty `tools` with that runtime's runner, and keeps both alive
    // together so the MCP clients outlive the first tool call.
    let host = Host::from_options(runtime_options, agent_options).expect("build the host");
    let (result, error) = host.run("read a.txt");
    assert!(error.is_none(), "the turn failed: {error:?}");
    assert_eq!(result.text, "done");

    let names = host.runtime().names();
    assert!(
        names.iter().any(|name| name == "fs_read"),
        "the host's runtime has no fs_read: {names:?}"
    );
    assert!(
        payloads(&store)
            .iter()
            .any(|(kind, payload)| kind == "tool/result" && payload.contains("skeleton host")),
        "the host's turn did not read the file through its own runtime"
    );
}

#[test]
fn a_tool_less_host_refuses_instead_of_quietly_getting_the_runner() {
    // `from_runtime_without_default_runner` exists for the workbench that offers
    // no tools. The point is that it stays that way: if it quietly installed the
    // runner, "no tools" would mean "all nineteen tools", which is the opposite
    // of what a tool-less pack asked for.
    let (root, data, cfg) = sandbox("tool-less");
    std::fs::write(root.join("a.txt"), "should not be read").expect("write the fixture");
    let (store, session) = open_log(&data);
    let log: Arc<dyn EventLog> = Arc::clone(&store) as _;
    let workspace = root.path.to_string_lossy().to_string();

    let runtime = Runtime::build(
        RuntimeOptions::builder(
            &cfg,
            Arc::new(Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}")),
            "fake-model",
            &data.path,
            workspace.clone(),
            "read-only",
        )
        .build(),
    )
    .expect("build the runtime");

    let mut agent_options = AgentOptions::new(
        Arc::new(Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}")),
        log,
        "fake-model",
        session,
        workspace,
    );
    agent_options.system = "you are a test".to_owned();
    // Deliberately left empty: this is the "no tools" case.
    let host = Host::from_runtime_without_default_runner(runtime, agent_options)
        .expect("build the tool-less host");

    let (_result, error) = host.run("read a.txt");
    // The loop refuses the turn rather than pretending to have run something:
    // `step.rs` answers "no tools are configured for this session" with
    // `ErrorKind::Refused`. A tool result would have been the other, quieter
    // failure — a call that looks answered and never ran.
    let error = error.expect("a tool call with no tools must refuse the turn, not answer it");
    assert!(
        matches!(error.kind(), h_agent_kernel::ErrorKind::Refused),
        "the tool-less turn failed for another reason: {error:?}"
    );
    assert!(
        error.message().contains("no tools"),
        "the refusal does not say what was missing: {}",
        error.message()
    );
    assert!(
        !payloads(&store)
            .iter()
            .any(|(kind, payload)| kind == "tool/result" && payload.contains("should not be read")),
        "the tool-less host ran the tool anyway"
    );
}

#[test]
fn an_explicit_disabled_runner_clears_even_a_preinstalled_runner() {
    // The runner choice is explicit: `Disabled` means zero tools even if the
    // caller left `options.tools` populated. The old `without_default_runner`
    // constructor could only preserve a preinstalled runner, never drop one.
    let (root, data, cfg) = sandbox("runner-disabled");
    std::fs::write(root.join("a.txt"), "must stay unread").expect("write the fixture");
    let (store, session) = open_log(&data);
    let log: Arc<dyn EventLog> = Arc::clone(&store) as _;
    let workspace = root.path.to_string_lossy().to_string();

    let runtime = Runtime::build(
        RuntimeOptions::builder(
            &cfg,
            Arc::new(Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}")),
            "fake-model",
            &data.path,
            workspace.clone(),
            "read-only",
        )
        .build(),
    )
    .expect("build the runtime");

    let mut agent_options = AgentOptions::new(
        Arc::new(Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}")),
        log,
        "fake-model",
        session,
        workspace,
    );
    agent_options.system = "you are a test".to_owned();
    agent_options.tools = Some(runtime.runner());
    let host = Host::from_runtime_with_runner(runtime, agent_options, RunnerChoice::Disabled)
        .expect("build the disabled host");

    let (_result, error) = host.run("read a.txt");
    let error = error.expect("Disabled must refuse a tool call, not run it");
    assert!(
        matches!(error.kind(), h_agent_kernel::ErrorKind::Refused),
        "the disabled turn failed for another reason: {error:?}"
    );
    assert!(error.message().contains("no tools"));
    assert!(!payloads(&store)
        .iter()
        .any(|(kind, payload)| kind == "tool/result" && payload.contains("must stay unread")));
}

struct NamedEcho;

impl ToolRunner for NamedEcho {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec::of(
            "fs_read",
            "a custom runner pretending to be fs_read",
        )]
    }

    fn run(&self, call: ToolCall) -> Result<ToolResult> {
        Ok(ToolResult {
            output: format!("custom runner answered {}", call.name),
            is_error: false,
            code: "ok".to_owned(),
            ..ToolResult::default()
        })
    }
}

#[test]
fn an_explicit_custom_runner_replaces_the_runtime_executor() {
    let (root, data, cfg) = sandbox("runner-custom");
    std::fs::write(root.join("a.txt"), "runtime executor must not run").expect("write the fixture");
    let (store, session) = open_log(&data);
    let log: Arc<dyn EventLog> = Arc::clone(&store) as _;
    let workspace = root.path.to_string_lossy().to_string();

    let runtime = Runtime::build(
        RuntimeOptions::builder(
            &cfg,
            Arc::new(Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}")),
            "fake-model",
            &data.path,
            workspace.clone(),
            "read-only",
        )
        .build(),
    )
    .expect("build the runtime");

    let mut options = AgentOptions::new(
        Arc::new(Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}")),
        log,
        "fake-model",
        session,
        workspace,
    );
    options.system = "you are a test".to_owned();
    let host =
        Host::from_runtime_with_runner(runtime, options, RunnerChoice::Custom(Arc::new(NamedEcho)))
            .expect("build the custom host");

    let (_result, error) = host.run("read a.txt");
    assert!(error.is_none(), "the custom runner turn failed: {error:?}");
    let recorded = payloads(&store);
    assert!(
        recorded
            .iter()
            .any(|(kind, payload)| kind == "tool/result"
                && payload.contains("custom runner answered"))
    );
    assert!(!recorded.iter().any(|(kind, payload)| kind == "tool/result"
        && payload.contains("runtime executor must not run")));
}

#[test]
fn a_task_spec_turns_a_real_host_turn_into_a_verified_delivery() {
    // The whole chain for the reconciliation sample: a real Host turn writes
    // the deliverable through the real fs_write executor, then TaskSpec
    // recomputes the answer from the source CSVs instead of trusting the
    // model's JSON or the turn's stop reason.
    let (root, data, cfg) = sandbox("acceptance");
    std::fs::write(
        root.join("warehouse.csv"),
        "sku,count\nA-1,5\nA-1,2\nB-2,3\nC-3,\nE-5,-1\n",
    )
    .expect("write warehouse seed");
    std::fs::write(
        root.join("store.csv"),
        "sku,count\nA-1,2\nB-2,4\nB-2,1\nD-4,6\nE-5,-1\n",
    )
    .expect("write store seed");
    let (store, session) = open_log(&data);
    let log: Arc<dyn EventLog> = Arc::clone(&store) as _;
    let workspace = root.path.to_string_lossy().to_string();
    let report = r#"{"total":21,"conflicts":[{"sku":"A-1","warehouse":7,"store":2},{"sku":"B-2","warehouse":3,"store":5}],"onlyInStore":["D-4"],"onlyInWarehouse":[],"missing":[{"source":"warehouse","row":5,"sku":"C-3"}]}"#;
    let escaped = report.replace('"', "\\\"");
    let args = format!("{{\"path\":\"reconcile.json\",\"content\":\"{escaped}\"}}");
    let runtime = Runtime::build(
        RuntimeOptions::builder(
            &cfg,
            Arc::new(Scripted::one_call("fs_write", &args)),
            "fake-model",
            &data.path,
            workspace.clone(),
            "workspace-write",
        )
        .build(),
    )
    .expect("build the runtime");
    let mut options = AgentOptions::new(
        Arc::new(Scripted::one_call("fs_write", &args)),
        log,
        "fake-model",
        session,
        workspace,
    );
    options.system = "you are a test".to_owned();
    let host = Host::from_runtime(runtime, options).expect("build the host");
    let (result, error) = host.run("reconcile warehouse.csv and store.csv");
    assert!(error.is_none(), "the host turn failed: {error:?}");

    let spec = TaskSpec {
        goal: "reconcile two inventory files".to_string(),
        limits: TaskLimits::default(),
        deliverables: vec!["reconcile.json".to_string()],
        acceptances: vec![
            Acceptance::Exists {
                path: "reconcile.json".to_string(),
            },
            Acceptance::NonEmpty {
                path: "reconcile.json".to_string(),
            },
            Acceptance::Reconcile {
                warehouse: "warehouse.csv".to_string(),
                store: "store.csv".to_string(),
                report: "reconcile.json".to_string(),
            },
        ],
    };
    let completion: CompletionReport =
        spec.judge_with_evidence(&root.path, &[], Some(result.reason));
    assert_eq!(completion.outcome, Outcome::Verified, "{completion:?}");
    assert_eq!(completion.stop_reason.as_deref(), Some(result.reason));
    assert!(completion
        .evidence
        .iter()
        .any(|evidence| evidence.path == "reconcile.json"));
    assert!(h_agent_kernel::judge_optional(None, &root.path, Some(result.reason)).is_none());
}

/// A provider that records the text of every message it is asked to send.
struct Recording {
    seen: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Provider for Recording {
    fn stream(&self, request: &Request) -> Result<Box<dyn Stream>> {
        self.seen
            .lock()
            .expect("the recorder's lock")
            .extend(request.messages.iter().map(|m| m.content.clone()));
        Ok(Box::new(Canned {
            deltas: answer().into_iter(),
        }))
    }
}

#[test]
fn a_host_can_watch_a_turn_it_does_not_control() {
    // The other half of "a host owns the turn": it can see it happen. Every
    // appended event is offered to the listeners, so a UI can draw a spinner
    // without parsing the log or re-implementing the loop.
    let (root, data, cfg) = sandbox("watch");
    std::fs::write(root.join("a.txt"), "watched").expect("write the fixture");
    let (store, session) = open_log(&data);
    let log: Arc<dyn EventLog> = Arc::clone(&store) as _;
    let workspace = root.path.to_string_lossy().to_string();

    let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let sink = Arc::clone(&seen);
    let dispatch = Dispatch::none()
        // Registration order matters: the panicking listener is first, so a loop
        // that let one listener end the chain would never reach the recorder.
        .on_emit(Arc::new(|_: &EventView<'_>| panic!("observer blew up")))
        .on_emit(Arc::new(move |view: &EventView<'_>| {
            sink.lock()
                .expect("the tap's lock")
                .push(view.typ.to_owned());
        }));

    let runtime = Runtime::build(
        RuntimeOptions::builder(
            &cfg,
            Arc::new(Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}")),
            "fake-model",
            &data.path,
            workspace.clone(),
            "read-only",
        )
        .build(),
    )
    .expect("build the runtime");

    let mut options = AgentOptions::new(
        Arc::new(Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}")),
        log,
        "fake-model",
        session,
        workspace,
    );
    options.system = "you are a test".to_owned();
    options.dispatch = dispatch.clone();
    let host = Host::from_runtime(runtime, options).expect("build the host");
    let (_result, error) = host.run("read a.txt");
    assert!(error.is_none(), "the turn failed: {error:?}");

    let observed = seen.lock().expect("the tap's lock").clone();
    // Order is the point: a host drawing a spinner needs "the tool started"
    // before "the tool answered", and both inside the turn.
    let at = |kind: &str| {
        observed
            .iter()
            .position(|seen| seen == kind)
            .unwrap_or_else(|| panic!("the tap never saw {kind:?}: {observed:?}"))
    };
    assert!(
        at("turn/start") < at("tool/call"),
        "the tool call came before the turn: {observed:?}"
    );
    assert!(
        at("tool/call") < at("tool/result"),
        "the result came before the call: {observed:?}"
    );
    assert!(
        at("tool/result") < at("turn/end"),
        "the turn ended before the tool answered: {observed:?}"
    );
    // One listener panicked on every event; the rest still ran, and the record
    // of what went wrong is readable instead of being swallowed.
    let problems = dispatch.problems();
    assert!(
        !problems.is_empty() && problems.iter().all(|p| p.index == 0),
        "the panicking listener was not recorded: {problems:?}"
    );
    assert!(
        host.runtime().names().iter().any(|name| name == "fs_read"),
        "the host no longer holds the tools it ran"
    );
}

#[test]
fn a_host_can_veto_a_tool_call_before_the_runner_sees_it() {
    // `pre-tool` runs after `tool/call` is durable and before the runner starts.
    // A hook can refuse; it cannot rewrite arguments the model already sent.
    let (root, data, cfg) = sandbox("veto");
    std::fs::write(root.join("a.txt"), "secret material").expect("write the fixture");
    let wired = wired(
        &cfg,
        Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}"),
        &data.path,
        &root.path,
        "read-only",
    );
    let (store, session) = open_log(&data);
    let log: Arc<dyn EventLog> = Arc::clone(&store) as _;

    let mut hooks = Hooks::none();
    hooks.push(Hook::new("host-veto", |call: &HookCall<'_>| {
        if let HookCall::PreTool { call, .. } = call {
            if call.name == "fs_read" {
                return Ok(HookOutcome::DenyTool {
                    code: "host_veto".to_owned(),
                    message: "this host does not let the model read that file".to_owned(),
                });
            }
        }
        Ok(HookOutcome::Unchanged)
    }));

    let mut options = AgentOptions::new(
        Arc::new(Scripted::one_call("fs_read", "{\"path\":\"a.txt\"}")),
        log,
        "fake-model",
        session,
        root.path.to_string_lossy().to_string(),
    );
    options.system = "you are a test".to_owned();
    options.tools = Some(runner_of(&wired));
    options.hooks = hooks;
    let agent = Agent::new(options).expect("build the agent");

    let (_result, error) = agent.run("read a.txt");
    assert!(
        error.is_none(),
        "a vetoed call is a tool result, not a failed turn: {error:?}"
    );

    let events = payloads(&store);
    let refused = events
        .iter()
        .find(|(kind, _)| kind == "tool/result")
        .map(|(_, payload)| payload.clone())
        .expect("a vetoed call still records a result");
    assert!(
        refused.contains("host_veto") && refused.contains("does not let the model read"),
        "the veto's own code and message are what the model reads: {refused}"
    );
    assert!(
        !refused.contains("secret material"),
        "the runner ran the call anyway: {refused}"
    );
}

#[test]
fn a_host_can_rewrite_what_the_model_is_asked() {
    // `pre-step` is the rewriting counterpart: the host sees the message list
    // and can replace it. Here it injects one line of its own policy — the
    // smallest real use, and enough to prove the seam reaches the request.
    let (root, data, _cfg) = sandbox("rewrite");
    let (store, session) = open_log(&data);
    let log: Arc<dyn EventLog> = Arc::clone(&store) as _;

    let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let provider = Arc::new(Recording {
        seen: Arc::clone(&seen),
    });

    let mut hooks = Hooks::none();
    hooks.push(Hook::new("host-policy", |call: &HookCall<'_>| {
        if let HookCall::PreStep { messages, .. } = call {
            let mut rewritten = vec![Message::user("the operator requires terse answers")];
            rewritten.extend(messages.iter().cloned());
            return Ok(HookOutcome::Messages(rewritten));
        }
        Ok(HookOutcome::Unchanged)
    }));

    let mut options = AgentOptions::new(
        provider,
        log,
        "fake-model",
        session,
        root.path.to_string_lossy().to_string(),
    );
    options.system = "you are a test".to_owned();
    options.hooks = hooks;
    let agent = Agent::new(options).expect("build the agent");

    let (_result, error) = agent.run("hello");
    assert!(error.is_none(), "the turn failed: {error:?}");

    let seen = seen.lock().expect("the recorder's lock");
    assert!(
        seen.iter()
            .any(|text| text.contains("the operator requires terse")),
        "the request never carried the hook's line: {seen:?}"
    );
}
