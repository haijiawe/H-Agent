//! One streamed turn: budgets, heartbeats and rendering.

use super::*;

pub(super) struct DeltaState {
    pub(super) buffer: Vec<u8>,
    pub(super) wrote: bool,
    pub(super) last_step: u32,
}

/// The JSON shape the chat surface has always reported. The fold itself lives
/// in `h_agent_agent`; this type only names its fields for the wire.
#[derive(serde::Serialize)]
pub(super) struct ChatApproval {
    #[serde(rename = "callId")]
    pub(super) call_id: String,
    pub(super) tool: String,
    pub(super) decision: String,
    pub(super) target: String,
    pub(super) reason: String,
}

impl From<h_agent_agent::TurnApproval> for ChatApproval {
    fn from(value: h_agent_agent::TurnApproval) -> Self {
        Self {
            call_id: value.call_id,
            tool: value.tool,
            decision: value.decision,
            target: value.target,
            reason: value.reason,
        }
    }
}

/// How often a long turn says it is still alive, when it asks the operator to
/// land the work, and when it says the turn already counts as long. All three
/// are advisory: nothing here cancels a call, because a budget that silently
/// kills a write is worse than a turn that runs long.
pub(super) const TURN_HEARTBEAT_MS: u64 = 15_000;
pub(super) const TURN_CHECKPOINT_MS: u64 = 60_000;
/// The same two minutes `agent habit` counts as a long turn. The checkpoint
/// asks for a decision; this one says the review will see the turn as long, so
/// the operator hears the threshold during the turn instead of in the next
/// habit brief.
pub(super) const TURN_LANDING_MS: u64 = 120_000;

/// The visible half of one turn's time budget. It is a pure state machine so a
/// test can drive it without sleeping for a minute.
pub(super) struct TurnBudget {
    pub(super) turn: u32,
    pub(super) step: u32,
    pub(super) tool: String,
    pub(super) next_ms: u64,
    pub(super) checkpointed: bool,
    pub(super) landed: bool,
}

pub(super) enum BudgetNotice {
    Heartbeat,
    Checkpoint,
    Landing,
}

impl TurnBudget {
    pub(super) fn new() -> Self {
        Self {
            turn: 0,
            step: 0,
            tool: String::new(),
            next_ms: TURN_HEARTBEAT_MS,
            checkpointed: false,
            landed: false,
        }
    }

    pub(super) fn observe(&mut self, view: &h_agent_agent::EventView<'_>) {
        if view.turn > 0 {
            self.turn = view.turn;
        }
        if view.step > 0 {
            self.step = view.step;
        }
        if view.is(&EventType::TOOL_CALL) {
            if let Some(tool) = view
                .payload
                .and_then(|payload| payload.get("tool"))
                .and_then(|value| value.as_str())
            {
                self.tool = tool.to_string();
            }
        } else if view.is(&EventType::TOOL_RESULT) {
            // The next step has not started yet; do not claim a tool is still
            // running when its result has already landed.
            self.tool.clear();
        }
    }

    pub(super) fn poll(&mut self, elapsed_ms: u64) -> Option<(BudgetNotice, String)> {
        // The two one-shot thresholds are deadlines, not ticks: a heartbeat that
        // happened to fire just before 120s must not push the landing notice a
        // whole interval past the threshold the habit review counts.
        let checkpoint = !self.checkpointed && elapsed_ms >= TURN_CHECKPOINT_MS;
        if checkpoint {
            self.checkpointed = true;
        }
        let landing = !self.landed && elapsed_ms >= TURN_LANDING_MS;
        if landing {
            self.landed = true;
        }
        if !landing && !checkpoint && elapsed_ms < self.next_ms {
            return None;
        }
        let seconds = elapsed_ms / 1000;
        let tool = if self.tool.is_empty() {
            "-"
        } else {
            self.tool.as_str()
        };
        let (notice, text) = match (landing, checkpoint) {
            (true, _) => (
                BudgetNotice::Landing,
                format!(
                    "h-agent chat: LANDING elapsed={seconds}s turn={} step={} tool={tool}: this turn already counts as a long turn (>= {}s); stop starting new steps and report, or end the turn now (no deadline will cancel it)",
                    self.turn,
                    self.step,
                    TURN_LANDING_MS / 1000
                ),
            ),
            (false, true) => (
                BudgetNotice::Checkpoint,
                format!(
                    "h-agent chat: CHECKPOINT elapsed={seconds}s turn={} step={} tool={tool}: land the work before starting another step (no deadline will cancel the turn)",
                    self.turn, self.step
                ),
            ),
            (false, false) => (
                BudgetNotice::Heartbeat,
                format!(
                    "h-agent chat: elapsed={seconds}s turn={} step={} tool={tool} (checkpoint at {}s)",
                    self.turn,
                    self.step,
                    TURN_CHECKPOINT_MS / 1000
                ),
            ),
        };
        self.next_ms = elapsed_ms.saturating_add(TURN_HEARTBEAT_MS);
        Some((notice, text))
    }

    pub(super) fn checkpointed(&self) -> bool {
        self.checkpointed
    }

    pub(super) fn landed(&self) -> bool {
        self.landed
    }
}

/// A background reporter for one turn. It is created only for an interactive
/// stderr, so JSON reports and captured test output stay byte-for-byte quiet.
pub(super) struct TurnWatch {
    pub(super) state: Arc<Mutex<TurnBudget>>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) handle: Option<thread::JoinHandle<()>>,
    pub(super) started: Instant,
    pub(super) enabled: bool,
}

impl TurnWatch {
    pub(super) fn start(enabled: bool) -> Self {
        let started = Instant::now();
        let state = Arc::new(Mutex::new(TurnBudget::new()));
        let stop = Arc::new(AtomicBool::new(false));
        if !enabled {
            return Self {
                state,
                stop,
                handle: None,
                started,
                enabled,
            };
        }
        let handle = {
            let state = Arc::clone(&state);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(250));
                    let elapsed = started.elapsed().as_millis() as u64;
                    let notice = {
                        let mut budget = state.lock().unwrap_or_else(|e| e.into_inner());
                        budget.poll(elapsed)
                    };
                    if let Some((_, line)) = notice {
                        let mut stderr = std::io::stderr().lock();
                        let _ = writeln!(stderr, "{line}");
                        let _ = stderr.flush();
                    }
                }
            })
        };
        Self {
            state,
            stop,
            handle: Some(handle),
            started,
            enabled,
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(super) fn listener(&self) -> Option<h_agent_agent::dispatch::Listener> {
        if !self.enabled {
            return None;
        }
        let state = Arc::clone(&self.state);
        Some(Arc::new(move |view: &h_agent_agent::EventView<'_>| {
            let mut budget = state.lock().unwrap_or_else(|e| e.into_inner());
            budget.observe(view);
        }))
    }

    /// Stop the reporter and print the final elapsed time. The join is what
    /// guarantees no heartbeat can appear after the turn summary.
    pub(super) fn finish(mut self) {
        if !self.enabled {
            return;
        }
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let (checkpointed, landed) = {
            let budget = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (budget.checkpointed(), budget.landed())
        };
        let _ = writeln!(
            std::io::stderr(),
            "h-agent chat: elapsed={}s total checkpoint={} landing={}",
            self.started.elapsed().as_secs(),
            if checkpointed { "yes" } else { "no" },
            if landed { "yes" } else { "no" }
        );
    }
}

/// The independent inputs of one turn. Grouping them keeps the step helpers to
/// one borrowed value instead of a parameter per field.
struct TurnInputs<'a> {
    opts: &'a ChatOptions,
    cfg: &'a Config,
    prompt: &'a str,
    model: &'a str,
    session_id: &'a str,
    sandbox: SandboxMode,
    workspace: &'a str,
    approve: ApproveMode,
    goal_open: bool,
    cancel: h_agent_agent::Cancel,
    fence: Option<h_agent_goal::Reservation>,
    turn_attempt: u32,
    retry_of: u32,
}

/// What the remote flag pair becomes before a turn starts.
type TurnRemote = (
    Option<h_agent_tool::RemoteShell>,
    Option<h_agent_tool::RemoteSandbox>,
);

/// The approval and question surfaces a turn installs, if any.
type TurnApprovers = (
    Option<Arc<dyn Approver>>,
    Option<Arc<dyn h_agent_tool::Asker>>,
);

/// Everything the output half of a turn reports. Keeping it one value stops
/// the renderer from growing a parameter per wire field.
struct TurnReport<'a> {
    json: bool,
    result: &'a h_agent_agent::RunResult,
    facts: &'a h_agent_agent::TurnFacts,
    approvals: &'a [ChatApproval],
    appended: u64,
    tool_names: &'a [String],
    delta: &'a Arc<Mutex<DeltaState>>,
}

/// What a turn has resolved before an agent can be built.
struct TurnSetup {
    packs: crate::workbenches::Packs,
    remote: Option<h_agent_tool::RemoteShell>,
    remote_sandbox: Option<h_agent_tool::RemoteSandbox>,
    provider: Arc<dyn h_agent_llm::Provider>,
    provider_name: String,
    spec: SandboxSpec,
    enforcer: Arc<dyn h_agent_sandbox::Enforcer>,
    data_dir: PathBuf,
    log_path: PathBuf,
    store: Arc<Store>,
    before_seq: u64,
    slug: String,
    /// The model this definition pins, or the process model when it pins none.
    model: String,
    system: String,
    approver: Option<Arc<dyn Approver>>,
    asker: Option<Arc<dyn h_agent_tool::Asker>>,
}

/// Execute one agent turn over the real provider and log, then report it.
/// The parameter list is the public turn boundary; callers already pass these
/// values separately and the input struct is built once at the top.
#[allow(clippy::too_many_arguments)]
pub(super) fn execute_turn(
    opts: &ChatOptions,
    cfg: &Config,
    prompt: &str,
    model: &str,
    session_id: &str,
    sandbox: SandboxMode,
    workspace: &str,
    approve: ApproveMode,
    goal_open: bool,
    cancel: h_agent_agent::Cancel,
    fence: Option<h_agent_goal::Reservation>,
    turn_attempt: u32,
    retry_of: u32,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> std::result::Result<i32, i32> {
    let inputs = TurnInputs {
        opts,
        cfg,
        prompt,
        model,
        session_id,
        sandbox,
        workspace,
        approve,
        goal_open,
        cancel,
        fence,
        turn_attempt,
        retry_of,
    };
    let setup = prepare_turn(&inputs, stderr)?;
    run_prepared_turn(&inputs, &setup, stdout, stderr)
}

fn prepare_turn(
    inputs: &TurnInputs<'_>,
    stderr: &mut dyn Write,
) -> std::result::Result<TurnSetup, i32> {
    let (packs, fallback) = prepare_packs(inputs, stderr)?;
    let (remote, remote_sandbox) = prepare_remote(inputs, stderr)?;
    let (spec, enforcer) = prepare_sandbox(inputs, stderr)?;
    let (provider, provider_name) = build_provider(inputs, stderr)?;
    let (data_dir, log_path, store) = open_turn_log(inputs, stderr)?;
    let before_seq = resume_before_turn(inputs, &store, &provider, stderr)?;
    let (approver, asker) = prepare_approvers(inputs, &store);
    let (slug, system) =
        resolve_turn_system(inputs, &packs, &fallback, &data_dir, &log_path, stderr)?;
    // A definition may pin a model. An empty field is "follow the process", and
    // the pack is already resolved here so the turn header, the runtime and the
    // agent loop all send the same name.
    let model = packs
        .set()
        .get(&slug)
        .and_then(|pack| pack.model.clone())
        .filter(|model| !model.trim().is_empty())
        .unwrap_or_else(|| inputs.model.to_string());
    Ok(TurnSetup {
        packs,
        remote,
        remote_sandbox,
        provider,
        provider_name,
        spec,
        enforcer,
        data_dir,
        log_path,
        store,
        before_seq,
        slug,
        model,
        system,
        approver,
        asker,
    })
}

fn prepare_packs(
    inputs: &TurnInputs<'_>,
    stderr: &mut dyn Write,
) -> std::result::Result<(crate::workbenches::Packs, String), i32> {
    // Which pack this turn runs under. The flag is refused here, before the
    // sessions directory exists: a usage error must not leave a log behind
    // (cli.md §2.3, exit 2). The log is folded further down, once its path is
    // known, because a pack recorded there wins over the flag.
    let packs = crate::workbenches::load(inputs.cfg);
    for note in packs.notes() {
        let _ = writeln!(stderr, "h-agent chat: {note}");
    }
    let asked = inputs.opts.workbench.trim();
    let set = packs.set();
    if !asked.is_empty() && set.get(asked).is_none() {
        let known: Vec<&str> = set
            .workbenches()
            .iter()
            .map(|pack| pack.slug.as_str())
            .collect();
        let _ = writeln!(
            stderr,
            "h-agent chat: unknown --workbench {asked:?}: this build offers {}",
            known.join(", ")
        );
        return Err(EXIT_USAGE);
    }
    let fallback = if asked.is_empty() {
        crate::workbenches::DEFAULT_SLUG.to_string()
    } else {
        asked.to_string()
    };
    Ok((packs, fallback))
}

fn prepare_remote(
    inputs: &TurnInputs<'_>,
    stderr: &mut dyn Write,
) -> std::result::Result<TurnRemote, i32> {
    let remote = match crate::remote::resolve(
        crate::remote::Flags {
            target: &inputs.opts.ssh,
            workspace: &inputs.opts.ssh_workspace,
            port: inputs.opts.ssh_port,
            identity: &inputs.opts.ssh_identity,
        },
        inputs.sandbox,
    ) {
        Ok(remote) => remote,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent chat: {err}");
            return Err(EXIT_USAGE);
        }
    };
    if let Some(remote) = &remote {
        let _ = writeln!(
            stderr,
            "h-agent chat: remote shell on {} at {}; {}",
            remote.target(),
            remote.workspace(),
            if inputs.opts.ssh_fs {
                "fs_* tools operate on that host"
            } else {
                "the fs.* tools still use the local workspace"
            }
        );
    }
    let remote_sandbox = if inputs.opts.ssh_sandbox {
        remote.as_ref().map(|remote| {
            let sandbox = remote.probe_sandbox();
            match &sandbox {
                h_agent_tool::RemoteSandbox::Bubblewrap { .. } => {
                    let _ = writeln!(
                        stderr,
                        "h-agent chat: remote sandbox on {}: bubblewrap, workspace-write",
                        remote.target()
                    );
                }
                h_agent_tool::RemoteSandbox::Unavailable { reason } => {
                    let _ = writeln!(
                        stderr,
                        "h-agent chat: remote sandbox unavailable on {}: {reason}; shell will refuse to run",
                        remote.target()
                    );
                }
            }
            sandbox
        })
    } else {
        None
    };
    Ok((remote, remote_sandbox))
}

fn prepare_sandbox(
    inputs: &TurnInputs<'_>,
    stderr: &mut dyn Write,
) -> std::result::Result<(SandboxSpec, Arc<dyn h_agent_sandbox::Enforcer>), i32> {
    let mut spec = SandboxSpec::new(inputs.sandbox);
    spec.workspace = inputs.workspace.to_string();
    // Tools need their own configuration (`~/.gitconfig`, `%APPDATA%`) and a scratch
    // directory, or a contained process is correct and useless. The list lives in
    // `grants.rs` where it can be read and replaced from `config.json`.
    let grants = crate::grants::effective(inputs.cfg);
    crate::grants::apply_to_spec(&mut spec, &grants);
    // Hold the enforcer for the turn: its Drop closes the sandbox hook. It is
    // handed to the tool set below as well, so every child process the `shell`
    // tool starts is submitted to it — without that, `--sandbox` only decided
    // which calls were asked about.
    let enforcer: Arc<dyn h_agent_sandbox::Enforcer> = Arc::from(
        h_agent_sandbox::new(spec.clone(), None)
            .map_err(|e| runtime_error_str(stderr, &format!("sandbox: {}", e.message())))?,
    );
    Ok((spec, enforcer))
}

fn open_turn_log(
    inputs: &TurnInputs<'_>,
    stderr: &mut dyn Write,
) -> std::result::Result<(PathBuf, PathBuf, Arc<Store>), i32> {
    // An empty `data_dir` means "here", and every consumer below wants an actual
    // path: the log lives in `<data_dir>/sessions`, and a subagent session has to
    // land in the same tree rather than in whatever the process cwd happens to be.
    let data_dir = crate::paths::configured_dir(&inputs.cfg.data_dir);
    let log_dir = data_dir.join("sessions");
    std::fs::create_dir_all(&log_dir)
        .map_err(|e| runtime_error_str(stderr, &format!("create sessions dir: {e}")))?;
    let log_path = log_dir.join(format!("{}.jsonl", inputs.session_id));

    if !inputs.opts.fork.is_empty() {
        let parent = log_dir.join(format!("{}.jsonl", inputs.opts.fork));
        if !parent.exists() {
            return Err(runtime_error_str(
                stderr,
                &format!(
                    "no such session {:?}: there is nothing to fork",
                    inputs.opts.fork
                ),
            ));
        }
        let fork_opts = h_agent_session::fork::ForkOptions {
            parent_path: parent,
            target_path: log_path.clone(),
            target_id: inputs.session_id.to_string(),
            at: 0,
        };
        match h_agent_session::fork::fork(fork_opts) {
            Ok(result) => {
                let _ = writeln!(
                    stderr,
                    "h-agent chat: forked {} at seq {} into session {} ({} events)",
                    inputs.opts.fork, result.forked_at_seq, inputs.session_id, result.events
                );
            }
            Err(e) => {
                return Err(runtime_error_str(stderr, e.message()));
            }
        }
    }

    if !inputs.opts.resume.is_empty() && !log_path.exists() {
        return Err(runtime_error_str(
            stderr,
            &format!(
                "no such session {:?}: {} does not exist",
                inputs.opts.resume,
                log_path.display()
            ),
        ));
    }

    let store = Arc::new(
        Store::open(&log_path, h_agent_session::store::configured())
            .map_err(|e| runtime_error_str(stderr, &format!("open session: {}", e.message())))?,
    );
    Ok((data_dir, log_path, store))
}

fn resume_before_turn(
    inputs: &TurnInputs<'_>,
    store: &Arc<Store>,
    provider: &Arc<dyn h_agent_llm::Provider>,
    stderr: &mut dyn Write,
) -> std::result::Result<u64, i32> {
    if !inputs.opts.resume.is_empty() {
        let snapshot = Projection::from_store(store.as_ref())
            .map_err(|e| runtime_error_str(stderr, &format!("read session: {}", e.message())))?;
        if let Some(pending) = snapshot.pending_approvals.first() {
            return Err(runtime_error_str(
                stderr,
                &format!(
                    "session {:?} is waiting for approval {:?}: answer it in `h-agent web`, or continue from a copy with `h-agent chat --fork {}`",
                    inputs.session_id, pending.id, inputs.session_id
                ),
            ));
        }
        if let Some(last) = snapshot.turns.last() {
            if last.end_seq == 0 {
                let tail =
                    h_agent_session::log::repair::read_open_tail(store.as_ref()).map_err(|e| {
                        runtime_error_str(stderr, &format!("read open turn: {}", e.message()))
                    })?;
                let repairs = h_agent_runtime::app::open_turn_recovery_events(
                    inputs.session_id,
                    last.number,
                    last.steps,
                    &tail,
                )
                .map_err(|e| {
                    runtime_error_str(stderr, &format!("close open turn: {}", e.message()))
                })?;
                for event in &repairs {
                    store.append(event).map_err(|e| {
                        runtime_error_str(stderr, &format!("close open turn: {}", e.message()))
                    })?;
                }
                let _ = writeln!(
                    stderr,
                    "h-agent chat: recovered session {}: closed turn {}, which a dead process left open",
                    inputs.session_id, last.number
                );
            }
        }
    }

    // Compaction runs before this turn opens, so the plan never treats the prompt
    // the user is waiting on as an open turn it could cut into. A failure here is
    // reported and the turn continues: the log is already correct either way.
    if !inputs.opts.no_compact && !inputs.opts.cache_friendly {
        let summarizer = ProviderSummarizer::new(Some(Arc::clone(provider)), inputs.model);
        match h_agent_session::compact_log(store, &summarizer, 0, COMPACT_MESSAGE_EVENTS) {
            Ok(true) => {
                if let Some((from, to)) = h_agent_session::last_compacted_span(store) {
                    let _ = writeln!(
                        stderr,
                        "h-agent chat: compacted seq {from}..{to} into a summary"
                    );
                }
            }
            Ok(false) => {}
            Err(e) => {
                let _ = writeln!(stderr, "h-agent chat: compaction skipped: {}", e.message());
            }
        }
    }

    Ok(store.last_seq())
}

fn prepare_approvers(inputs: &TurnInputs<'_>, store: &Arc<Store>) -> TurnApprovers {
    let store_log: Arc<dyn EventLog> = store.clone();
    let approver: Option<Arc<dyn Approver>> = match inputs.approve {
        ApproveMode::Never => None,
        ApproveMode::Always => Some(Arc::new(RecordingApprover::new(
            Arc::clone(&store_log),
            inputs.session_id.to_string(),
            Arc::new(AlwaysApprover),
            "flag:--approve=always",
            false,
        ))),
        ApproveMode::Prompt => Some(Arc::new(RecordingApprover::new(
            Arc::clone(&store_log),
            inputs.session_id.to_string(),
            Arc::new(PromptApprover::new()),
            "user",
            false,
        ))),
    };
    // A question needs a person on the other end of stdin. When stdin is a pipe,
    // the ask_user tool is not registered at all: a question nobody can answer
    // must be a missing tool, not a failing one.
    let asker: Option<Arc<dyn h_agent_tool::Asker>> = if std::io::stdin().is_terminal() {
        Some(Arc::new(StdinAsker::new(
            Arc::clone(&store_log),
            inputs.session_id.to_string(),
        )))
    } else {
        None
    };
    (approver, asker)
}

fn resolve_turn_system(
    inputs: &TurnInputs<'_>,
    packs: &crate::workbenches::Packs,
    fallback: &str,
    data_dir: &std::path::Path,
    log_path: &std::path::Path,
    stderr: &mut dyn Write,
) -> std::result::Result<(String, String), i32> {
    // The log decides; the flag only seeded a session that had recorded nothing
    // yet (events-v1 §4.0.14), so resuming a session that switched to `writing`
    // does not hand it back the shell because the operator forgot the flag.
    let slug = crate::workbenches::slug_in_force(log_path, fallback)
        .map_err(|e| runtime_error_str(stderr, &format!("workbench: {}", e.message())))?;
    let set = packs.set();
    let pack = set.get(&slug).ok_or_else(|| {
        runtime_error_str(
            stderr,
            &format!(
                "workbench: session {} runs {slug:?}, which this build does not offer",
                inputs.session_id
            ),
        )
    })?;
    let system = crate::memory_prompt::system_with_memory_query(
        Some(pack),
        &inputs.opts.system,
        data_dir,
        inputs.workspace,
        inputs.prompt,
    );
    Ok((slug, system))
}

fn build_provider(
    inputs: &TurnInputs<'_>,
    stderr: &mut dyn Write,
) -> std::result::Result<(Arc<dyn h_agent_llm::Provider>, String), i32> {
    crate::build_provider(inputs.cfg)
        .map_err(|e| runtime_error_str(stderr, &format!("no LLM provider: {}", e.message())))
}

struct PreparedTurn {
    host: h_agent_runtime::Host,
    tool_names: Vec<String>,
    delta: Arc<Mutex<DeltaState>>,
    watch: TurnWatch,
}

fn run_prepared_turn(
    inputs: &TurnInputs<'_>,
    setup: &TurnSetup,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> std::result::Result<i32, i32> {
    let prepared = build_agent(inputs, setup, stderr)?;
    let (result, run_err) = prepared.host.run(inputs.prompt);
    prepared.watch.finish();
    distill_turn(inputs, &prepared.host, &result, run_err.is_none(), stderr);
    let facts = h_agent_agent::turn_facts(
        setup.store.as_ref(),
        result.turn,
        h_agent_tool::executor::CODE_NO_APPROVER,
    );
    let approvals: Vec<ChatApproval> = facts.approvals.iter().cloned().map(Into::into).collect();
    let appended = setup.store.last_seq().saturating_sub(setup.before_seq);
    let report = TurnReport {
        json: inputs.opts.json,
        result: &result,
        facts: &facts,
        approvals: &approvals,
        appended,
        tool_names: &prepared.tool_names,
        delta: &prepared.delta,
    };
    report_turn(inputs, setup, report, run_err, stdout, stderr)
}

fn build_agent(
    inputs: &TurnInputs<'_>,
    setup: &TurnSetup,
    stderr: &mut dyn Write,
) -> std::result::Result<PreparedTurn, i32> {
    let set = setup.packs.set();
    let pack = set.get(&setup.slug).ok_or_else(|| {
        runtime_error_str(
            stderr,
            &format!(
                "workbench: session {} runs {:?}, which this build does not offer",
                inputs.session_id, setup.slug
            ),
        )
    })?;
    // Same external hook bridge as `h-agent web`: `.claude/hooks.json` and
    // friends run on the loop's seams; a broken config is a note, never a
    // failed turn. Loaded before wiring so delegated children inherit the same
    // lifecycle hooks, then appended to the parent after plugin hooks.
    let external_hooks =
        h_agent_runtime::wiring::external_hooks::load(std::path::Path::new(inputs.workspace));
    if !external_hooks.notes.is_empty() {
        let _ = writeln!(
            stderr,
            "h-agent chat: hooks: {}",
            external_hooks.notes.join("; ")
        );
    }
    let runtime = build_runtime(inputs, setup, pack, stderr, &external_hooks.hooks)?;
    for note in runtime.notes() {
        let _ = writeln!(stderr, "h-agent chat: {note}");
    }
    // A workbench that asks for no tools is a conversation pack. The executor
    // would still advertise its `batch` wrapper, so the adapter must not be
    // installed at all; otherwise a pure chat turn pays for a one-tool schema.
    let tool_less = inputs.opts.no_tools || pack.tools.is_empty();
    // The catalog is rendered from the registry this process just built, so
    // the prompt cannot list a tool that the platform dropped. The earlier
    // `system` is still what subagents inherit; the main turn gets the catalog.
    // A tool-less turn gets no catalog: listing names the model cannot load is
    // both a lie and the largest avoidable part of its prefix.
    let catalog = if tool_less {
        Vec::new()
    } else {
        runtime.catalog()
    };
    let mut system = crate::memory_prompt::system_with_memory_query_and_tools_with(
        Some(pack),
        &inputs.opts.system,
        &setup.data_dir,
        inputs.workspace,
        inputs.prompt,
        &catalog,
        crate::memory_prompt::PromptFlags {
            tooling: !tool_less,
            progress_updates: inputs.cfg.context.progress_updates,
            ptc_root: runtime.ptc_root(),
        },
    );
    if !runtime.plugin_prompt().trim().is_empty() {
        system.push_str("\n\n");
        system.push_str(runtime.plugin_prompt());
    }
    let tools: Option<Arc<dyn h_agent_agent::ToolRunner>> = if tool_less {
        None
    } else {
        // One runner, built by the layer that knows the pack and the config: it
        // already carries `verify.after_edit` and the `search: true` core set, so
        // this surface and any other host cannot drift apart again.
        Some(runtime.runner())
    };
    let tool_names: Vec<String> = tools
        .as_ref()
        .map(|runner| runner.specs().into_iter().map(|spec| spec.name).collect())
        .unwrap_or_default();
    if inputs.opts.cache_friendly {
        let specs = tools
            .as_ref()
            .map(|runner| runner.specs())
            .unwrap_or_default();
        report_cache_prefix(&setup.log_path, &system, &specs, stderr);
    }
    write_turn_header(inputs, setup, &tool_names, stderr);

    let watch = TurnWatch::start(!inputs.opts.json && std::io::stderr().is_terminal());
    if watch.enabled() {
        let _ = writeln!(
            stderr,
            "h-agent chat: budget: elapsed every {}s, checkpoint at {}s, landing at {}s (advisory; nothing is cancelled)",
            TURN_HEARTBEAT_MS / 1000,
            TURN_CHECKPOINT_MS / 1000,
            TURN_LANDING_MS / 1000
        );
    }
    let delta = Arc::new(Mutex::new(DeltaState {
        buffer: Vec::new(),
        wrote: false,
        last_step: 0,
    }));
    let mut options = build_agent_options(inputs, setup, tools, system, &delta, &watch);
    // Every production runtime is built through `Runtime::build`, which
    // captures `[context]`/`[cache]` defaults and the session reader seam.
    // A runtime without them is a host wiring bug, not a reason to silently
    // fall back to a second resolution path.
    if !runtime.apply_agent_defaults(&mut options) {
        return Err(runtime_error_str(
            stderr,
            "h-agent: runtime carries no captured defaults",
        ));
    }
    // External hooks were loaded before wiring so children inherited them;
    // Host::from_runtime appends this set after plugin hooks.
    options.hooks.extend(&external_hooks.hooks);
    // `Host::from_runtime` treats `None` as "install the runtime executor";
    // a tool-less turn means the opposite. Using the default here would put the
    // 31-tool schema back on the wire after the prompt had already stopped
    // advertising it.
    let host = if tool_less {
        h_agent_runtime::Host::from_runtime_without_default_runner(runtime, options)
    } else {
        h_agent_runtime::Host::from_runtime(runtime, options)
    }
    .map_err(|e| runtime_error_str(stderr, &format!("h-agent: {}", e.message())))?;
    Ok(PreparedTurn {
        host,
        tool_names,
        delta,
        watch,
    })
}

fn build_runtime(
    inputs: &TurnInputs<'_>,
    setup: &TurnSetup,
    pack: &h_agent_workbench::Workbench,
    stderr: &mut dyn Write,
    child_hooks: &h_agent_agent::Hooks,
) -> std::result::Result<h_agent_runtime::Runtime, i32> {
    // The registry, the policy and the external bridges (MCP servers, skills,
    // subagent) are assembled in one place so `h-agent chat` and `h-agent web` cannot
    // drift about which tools exist or which of them ask first.
    let child_approver = if inputs.approve == ApproveMode::Always {
        setup.approver.clone()
    } else {
        None
    };
    let runtime = h_agent_runtime::RuntimeOptions::builder(
        inputs.cfg,
        Arc::clone(&setup.provider),
        setup.model.clone(),
        setup.data_dir.clone(),
        inputs.workspace.to_string(),
        inputs.sandbox.as_str(),
    )
    .log(Some(setup.log_path.clone()))
    .provider_name(setup.provider_name.clone())
    .remote(setup.remote.clone())
    .remote_sandbox(setup.remote_sandbox.clone())
    .remote_fs(if inputs.opts.ssh_fs {
        setup.remote.clone()
    } else {
        None
    })
    .exec_sandbox(Some(crate::exec_sandbox::tool_sandbox_with_spec(
        Arc::clone(&setup.enforcer),
        setup.spec.clone(),
    )))
    .approver(setup.approver.clone())
    // Only a standing, non-interactive grant travels into children. A
    // prompt-mode child has no terminal, so it must keep failing closed.
    .child_approver(child_approver)
    .mcp_auth(Some(Arc::new(crate::runtime_host::HostMcpAuth)))
    .memory(Some(Arc::new(
        crate::memory_tool::MemoryTool::from_config(setup.data_dir.clone(), inputs.cfg)
            .with_source_session(inputs.session_id),
    )))
    .system(setup.system.clone())
    .parent_session(inputs.session_id.to_string())
    .goal(inputs.goal_open)
    .workbench(Some(pack))
    .tool(
        Arc::new(crate::officetools::OfficeReadTool),
        h_agent_tool::Class::Read,
    )
    .tool(
        Arc::new(crate::officetools::OfficeWriteTool),
        h_agent_tool::Class::Write,
    )
    .tool(
        Arc::new(crate::officetools::OfficeEditTool),
        h_agent_tool::Class::Write,
    )
    .tool(
        Arc::new(crate::officeexternal::OfficeRenderTool),
        h_agent_tool::Class::Write,
    )
    .tool(
        Arc::new(crate::officeexternal::OfficeRecalculateTool),
        h_agent_tool::Class::Write,
    )
    .asker(setup.asker.clone())
    .hooks(child_hooks.clone())
    .build();
    let runtime = h_agent_runtime::Runtime::build(runtime)
        .map_err(|e| runtime_error_str(stderr, &format!("wiring: {}", e.message())))?;
    Ok(runtime)
}

fn write_turn_header(
    inputs: &TurnInputs<'_>,
    setup: &TurnSetup,
    tool_names: &[String],
    stderr: &mut dyn Write,
) {
    let _ = writeln!(
        stderr,
        "h-agent chat: model={} sandbox={} tools={} approve={}",
        setup.model,
        inputs.sandbox.as_str(),
        tool_names.len(),
        match inputs.approve {
            ApproveMode::Never => "never",
            ApproveMode::Always => "always",
            ApproveMode::Prompt => "prompt",
        }
    );
    let _ = writeln!(stderr, "h-agent chat: session={}", inputs.session_id);
    let _ = writeln!(stderr, "h-agent chat: log={}", setup.log_path.display());
}

fn build_agent_options(
    inputs: &TurnInputs<'_>,
    setup: &TurnSetup,
    tools: Option<Arc<dyn h_agent_agent::ToolRunner>>,
    system: String,
    delta: &Arc<Mutex<DeltaState>>,
    watch: &TurnWatch,
) -> AgentOptions {
    let log: Arc<dyn EventLog> = setup.store.clone();
    let mut options = AgentOptions::new(
        Arc::clone(&setup.provider),
        log,
        setup.model.clone(),
        inputs.session_id.to_string(),
        inputs.workspace.to_string(),
    );
    options.system = system;
    options.workbench = setup.slug.clone();
    options.tools = tools;
    options.turn_attempt = inputs.turn_attempt;
    options.retry_of = inputs.retry_of;
    // The seq a `user/message` answers, so a reader can show the question this
    // one was written in reply to instead of a pasted copy of it.
    options.quote = inputs.opts.quote_seq;
    // Zero is the operator's explicit "no step cap" spelling. The loop still
    // needs a finite loop bound and a checkpoint offset, so widen it to the
    // largest representable count instead of introducing a second Option in
    // the agent's public options.
    if let Some(steps) = inputs.opts.max_steps_cap {
        options.max_steps = if steps == 0 { usize::MAX } else { steps };
    }
    // The loop checks this between steps; a pause set here stops the round at its
    // next boundary rather than at the next process boundary.
    options.cancel = inputs.cancel.clone();
    // An attachment is stored, not understood, until something reads the blob
    // back for the model. This is that something; without it the bytes are
    // recorded and never seen.
    options.attachments = Some(crate::attachments::parts_hook_with_remote(
        &setup.data_dir,
        Some(PathBuf::from(inputs.workspace)),
        if inputs.opts.ssh_fs {
            setup
                .remote
                .clone()
                .map(h_agent_tool::builtin::remote_fs::RemoteFs::new)
        } else {
            None
        },
    ));
    // Blocks written by an earlier turn are addresses into this log, so the
    // window shrinks here and nowhere else. Read once per turn, before the run:
    // what a turn sends is decided at that moment.
    options.hidden = Some(Arc::new(crate::context_tools::hidden_hook(&setup.log_path)));
    // A loaded plugin may have contributed a `before_turn` hook; `Host` installs
    // those before this function's own goal fence. Keeping the merge in one
    // place is what stops a caller from silently dropping plugin hooks.
    let mut dispatch =
        crate::telemetry::dispatch(inputs.session_id, inputs.model, &setup.provider_name);
    if let Some(listener) = watch.listener() {
        dispatch = dispatch.on_emit(listener);
    }
    options.dispatch = dispatch;
    // A goal round carries its reservation; the fence re-checks it at each step.
    if let Some(reservation) = inputs.fence.clone() {
        if inputs.goal_open {
            options
                .hooks
                .push(crate::goalfence::hook(&setup.log_path, reservation));
        }
    }
    if !inputs.opts.json {
        let delta = Arc::clone(delta);
        options.on_delta = Some(Arc::new(move |_turn, step, text| {
            let mut state = delta.lock().unwrap_or_else(|e| e.into_inner());
            if state.wrote && step != state.last_step {
                state.buffer.push(b'\n');
            }
            state.last_step = step;
            if !text.is_empty() {
                state.wrote = true;
            }
            state.buffer.extend_from_slice(text.as_bytes());
        }));
    }
    options
}

fn report_turn(
    inputs: &TurnInputs<'_>,
    setup: &TurnSetup,
    report: TurnReport<'_>,
    run_err: Option<h_agent_core::Error>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> std::result::Result<i32, i32> {
    let result = report.result;
    let facts = report.facts;
    let cancelled = run_err
        .as_ref()
        .map(h_agent_agent::is_cancelled)
        .unwrap_or(false)
        || result.reason == h_agent_agent::TURN_CANCELLED
        || result.reason == h_agent_agent::STOP_CANCELLED;
    emit_turn_output(&report, stdout);
    emit_turn_diagnostics(inputs, result, facts, stderr);
    extract_turn_memory(
        inputs,
        setup,
        result,
        run_err.is_none() && !cancelled,
        stderr,
    );
    if cancelled {
        let _ = stderr.write_all(b"\n");
        return Ok(EXIT_INTERRUPTED);
    }
    if let Some(err) = run_err {
        let _ = writeln!(stderr, "h-agent chat: {}", err.message());
        return Ok(EXIT_FAILURE);
    }
    Ok(EXIT_OK)
}

fn emit_turn_output(report: &TurnReport<'_>, stdout: &mut dyn Write) {
    let result = report.result;
    let facts = report.facts;
    if report.json {
        let mut usage_json = json!({
            "inputTokens": facts.usage.input_tokens,
            "outputTokens": facts.usage.output_tokens,
            "cacheReadTokens": facts.usage.cache_read_tokens,
            "cacheWriteTokens": facts.usage.cache_write_tokens,
        });
        // 未命中输入是 §4.0.15 才有的成员：没报就是没有，绝不补 0——0 的含义是
        // 「全部命中」，和「这个 provider 不报」是两件事。
        if let Some(uncached) = facts.usage.uncached_input_tokens {
            usage_json["uncachedInputTokens"] = json!(uncached);
        }
        let errors_json: Vec<Value> = facts
            .errors
            .iter()
            .map(|error| {
                json!({
                    "code": error.code,
                    "category": error.category,
                    "retryable": error.retryable,
                    "message": error.message,
                    "nextAction": error.next_action,
                })
            })
            .collect();
        let no_approver_json = facts.no_approver.as_ref().map(|denied| {
            json!({
                "callId": denied.call_id,
                "tool": denied.tool,
                "target": denied.target,
            })
        });
        let report_json = json!({
            "turn": result.turn,
            "reason": result.reason,
            "steps": result.steps,
            "text": result.text,
            "usage": usage_json,
            "events": report.appended,
            "tools": report.tool_names,
            "approvals": report.approvals,
            "noApprover": no_approver_json,
            "errors": errors_json,
        });
        let _ = writeln!(
            stdout,
            "{}",
            serde_json::to_string(&report_json).unwrap_or_default()
        );
    } else {
        let state = report.delta.lock().unwrap_or_else(|e| e.into_inner());
        let _ = stdout.write_all(&state.buffer);
        drop(state);
        if !result.text.is_empty() && !result.text.ends_with('\n') {
            let _ = stdout.write_all(b"\n");
        }
    }
}

fn emit_turn_diagnostics(
    inputs: &TurnInputs<'_>,
    result: &h_agent_agent::RunResult,
    facts: &h_agent_agent::TurnFacts,
    stderr: &mut dyn Write,
) {
    let _ = writeln!(
        stderr,
        "h-agent chat: turn={} steps={} reason={} usage in={} out={} total={}",
        result.turn,
        result.steps,
        result.reason,
        facts.usage.input_tokens,
        facts.usage.output_tokens,
        facts.usage.input_tokens + facts.usage.output_tokens
    );
    if inputs.approve == ApproveMode::Never && facts.ask_denied {
        match &facts.no_approver {
            Some(denied) => {
                let _ = writeln!(
                    stderr,
                    "h-agent chat: {} needed approval for {} but --approve=never refused it: rerun with --approve=prompt to answer it, or --approve=always to allow every call (the turn itself succeeded)",
                    denied.tool, denied.target
                );
            }
            None => {
                let _ = stderr.write_all(NO_APPROVER_HINT.as_bytes());
            }
        }
    }
    for error in &facts.errors {
        let _ = writeln!(
            stderr,
            "h-agent chat: error category={} code={} retryable={} next={}",
            error.category,
            if error.code.is_empty() {
                "-"
            } else {
                error.code.as_str()
            },
            error.retryable,
            error.next_action
        );
    }
}

/// Label the turn that just ended, when the operator asked for labels.
///
/// Two switches, both off by default (`config.json` → `session.titles`,
/// `session.outlines`): a title is asked for until one exists, an outline every
/// turn. Each is one tool-free model call; a refusal is a note on stderr, never
/// a failed turn, because the turn already succeeded and a label is not part of
/// its answer.
fn distill_turn(
    inputs: &TurnInputs<'_>,
    host: &h_agent_runtime::Host,
    result: &h_agent_agent::RunResult,
    ok: bool,
    stderr: &mut dyn Write,
) {
    let wanted = h_agent_agent::Wanted {
        title: inputs.cfg.session.titles,
        outline: inputs.cfg.session.outlines,
    };
    if !ok || !wanted.title && !wanted.outline {
        return;
    }
    if result.reason != h_agent_agent::TURN_COMPLETED {
        return;
    }
    let answer = result
        .final_answer
        .as_deref()
        .unwrap_or(result.last_text.as_str());
    let refresh = if inputs.cfg.session.title_refresh {
        h_agent_agent::TitleRefresh::EveryTurn
    } else {
        h_agent_agent::TitleRefresh::Once
    };
    match host.agent().distill_with_title_refresh(
        result.turn,
        inputs.prompt,
        answer,
        wanted,
        refresh,
    ) {
        Ok(report) => {
            if let Some(seq) = report.titled {
                let _ = writeln!(
                    stderr,
                    "h-agent chat: session title {:?} recorded at seq {seq}",
                    report.title.unwrap_or_default()
                );
            }
            if let Some(seq) = report.outlined {
                let _ = writeln!(
                    stderr,
                    "h-agent chat: turn outline ({} point(s)) recorded at seq {seq}",
                    report.points
                );
            }
        }
        Err(error) => {
            let _ = writeln!(
                stderr,
                "h-agent chat: title/outline skipped: {}",
                error.message()
            );
        }
    }
}

fn extract_turn_memory(
    inputs: &TurnInputs<'_>,
    setup: &TurnSetup,
    result: &h_agent_agent::RunResult,
    completed: bool,
    stderr: &mut dyn Write,
) {
    // The model may have called the `memory` tool during the turn; it often
    // does not. This second, tool-free call is the safety net that makes
    // memory independent of the model remembering to use memory. It runs only
    // after a completed turn, and a failure is a note, never a failed turn.
    if !completed || result.reason != h_agent_agent::TURN_COMPLETED {
        return;
    }
    if let Some(extractor) = crate::memory_extract::MemoryExtractor::from_config(
        Arc::clone(&setup.provider),
        inputs.model.to_string(),
        setup.data_dir.clone(),
        inputs.workspace.to_string(),
        inputs.cfg,
    )
    .map(|extractor| extractor.with_source_session(inputs.session_id))
    {
        let assistant = result
            .final_answer
            .as_deref()
            .unwrap_or(result.last_text.as_str());
        match extractor.extract_after_turn(inputs.prompt, assistant) {
            Ok(entries) if !entries.is_empty() => {
                let _ = writeln!(
                    stderr,
                    "h-agent chat: memory auto-extract stored {} entr{}",
                    entries.len(),
                    if entries.len() == 1 { "y" } else { "ies" }
                );
            }
            Ok(_) => {}
            Err(error) => {
                let _ = writeln!(
                    stderr,
                    "h-agent chat: memory auto-extract skipped: {}",
                    error.message()
                );
            }
        }
    }
}
