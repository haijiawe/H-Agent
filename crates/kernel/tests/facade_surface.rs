//! The host-authoring surface, compiled and run through the façade alone.
//!
//! `minimal_agent.rs` proves a turn runs and `host_skeleton.rs` proves tools
//! wire; this file proves the seams a host implements itself (approval, ask,
//! policy, sandbox), the defaults a host applies, and the session-work readers
//! can all be named from `h_agent_kernel::*` without reaching into inner crates.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use h_agent_kernel::*;

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("agent-facade-{tag}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct HostApprover;

impl Approver for HostApprover {
    fn approve(&self, request: ApprovalRequest) -> std::result::Result<bool, String> {
        Ok(request.reason.contains("read"))
    }
}

struct HostAsker;

impl Asker for HostAsker {
    fn ask(&self, request: AskRequest) -> std::result::Result<String, String> {
        Ok(format!("answered: {}", request.question.len()))
    }
}

struct DenyAll;

impl Policy for DenyAll {
    fn decide(&self, _call: &Call) -> (Decision, String) {
        (Decision::Deny, "host policy".to_owned())
    }
}

struct HostSandbox;

impl Sandbox for HostSandbox {
    fn name(&self) -> &str {
        "host-sandbox"
    }

    fn enforcement(&self) -> Enforcement {
        Enforcement::Partial
    }

    fn apply(&self, _command: &mut std::process::Command) -> Result<()> {
        Ok(())
    }
}

struct StubStream;

impl Stream for StubStream {
    fn recv(&mut self) -> Result<Option<Delta>> {
        Ok(None)
    }

    fn close(&mut self) {}
}

struct StubProvider;

impl Provider for StubProvider {
    fn stream(&self, _request: &Request) -> Result<Box<dyn Stream>> {
        Ok(Box::new(StubStream))
    }
}

#[test]
fn host_authoring_seams_and_defaults_are_on_the_facade() {
    let temp = TempDir::new("seams");
    let cfg = Config::defaults();
    let provider: Arc<dyn Provider> = Arc::new(StubProvider);
    let approver: Arc<dyn Approver> = Arc::new(HostApprover);
    let asker: Arc<dyn Asker> = Arc::new(HostAsker);
    let sandbox: Arc<dyn Sandbox> = Arc::new(HostSandbox);
    let policy: Arc<dyn Policy> = Arc::new(DenyAll);

    assert!(!approver.records_own_decision());
    assert_eq!(sandbox.name(), "host-sandbox");
    assert_eq!(sandbox.enforcement(), Enforcement::Partial);
    let _: SandboxPolicy = sandbox.policy();
    let _: Option<Arc<dyn McpAuth>> = None;
    let _: Option<RemoteShell> = None;
    let _: Option<RemoteSandbox> = None;
    let _: Limits = DefaultLimits;
    let _: Decision = Decision::Deny;
    let _ = &policy;
    let _ = &asker;

    let budget: ContextBudget = ContextBudget::default();
    let _: PruneOptions = PruneOptions {
        keep_recent: 2,
        max_output_bytes: 4096,
    };
    let _: Pruned = Pruned::default();
    let _: RunResult = RunResult::default();
    let _: TurnConsumption = TurnConsumption {
        turn: 1,
        status: TurnWork::Empty,
        steps: 0,
        claimed_inputs: 0,
        finished: true,
        end_reason: Some("completed".to_owned()),
    };
    let inbox: Inbox = Inbox::default();
    assert!(inbox.is_empty());
    let _: Target = Target::NextTurn;
    let _: CachePolicy = UNKNOWN;
    let _ = std::mem::size_of::<CacheMode>() + std::mem::size_of::<CacheScope>();
    assert_eq!(budget.window_tokens, 0);

    let meta = SessionMeta::new();
    assert_eq!(meta.display_title(Some("first message")), "first message");

    let lease = SessionLease::acquire(&temp.path, "facade-session").expect("acquire lease");
    lease.ensure_current().expect("lease is current");
    assert!(lease.epoch() >= 1);
    drop(lease);

    let set: WorkbenchSet = builtin_workbenches().expect("builtin workbenches");
    assert!(!set.is_empty());
    let workbench: &Workbench = set
        .workbenches()
        .first()
        .expect("at least one builtin workbench");
    assert!(!workbench.slug.is_empty());

    let _builder = BuildOptions::builder(&cfg, Arc::clone(&provider), "model", &temp.path, ".", "read-only")
        .provider_name("stub")
        .approver(Some(Arc::clone(&approver)))
        .asker(Some(Arc::clone(&asker)))
        .exec_sandbox(Some(Arc::clone(&sandbox)))
        .limits(DefaultLimits)
        .workbench(Some(workbench));

    let log_path = temp.path.join("session.log");
    let store = Store::open(
        &log_path,
        StoreOptions {
            sync_every: 1,
            no_fsync: true,
        },
    )
    .expect("open log");
    let log: Arc<dyn EventLog> = Arc::new(store);
    let mut options = AgentOptions::new(
        provider,
        log,
        "test-model",
        "facade-session",
        ".",
    );
    let defaults = AgentDefaults::new(Config::defaults(), "stub", &temp.path);
    let _: ContextBudget = defaults.context_budget();
    let _: CachePolicy = defaults.cache_policy();
    let _: Option<PruneOptions> = defaults.prune();
    let _ = defaults.prompt_sources();
    defaults.apply(&mut options);

    let capability = CapabilityDescriptor {
        name: "fs_read".to_owned(),
        source: CapabilitySource::Builtin,
        deferred: false,
        policy_class: Some(Class::Read),
    };
    assert_eq!(capability.source, CapabilitySource::Builtin);
}

#[test]
fn consumed_work_is_readable_through_the_facade() {
    let mut start = Event::new("s1", EventType::TURN_START, None);
    start.seq = 1;
    start.turn = 1;
    let mut step = Event::new("s1", EventType::STEP_START, None);
    step.seq = 2;
    step.turn = 1;
    let mut end = Event::new("s1", EventType::TURN_END, None);
    end.seq = 3;
    end.turn = 1;
    let work: ConsumedWork = fold_consumed_work(&[start, step, end]);
    let turn: &TurnConsumption = work.turn(1).expect("turn 1 folded");
    assert_eq!(turn.status, TurnWork::Consumed);
    assert_eq!(turn.steps, 1);
    assert!(is_empty_completion(0, "completed"));
    assert!(!is_empty_completion(1, "completed"));
}

#[test]
fn a_lease_refuses_a_second_holder_through_the_facade() {
    let temp = TempDir::new("lease");
    let first = SessionLease::acquire(&temp.path, "same").expect("first lease");
    let second = SessionLease::acquire(&temp.path, "same");
    assert!(second.is_err(), "a second holder must be refused");
    drop(first);
    let again = SessionLease::acquire(&temp.path, "same").expect("lease released on drop");
    assert!(again.epoch() >= 2);
    let _: &Path = temp.path.as_path();
}