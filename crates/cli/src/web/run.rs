//! `run`: bind loopback, start the server and keep it alive until interrupted.

use super::*;
use std::io::IsTerminal;

/// Everything the web process resolves before it can build a server.
struct WebRun {
    opts: WebOptions,
    cfg: Config,
    config_path: PathBuf,
    packs: Arc<crate::workbenches::Packs>,
    workbench: String,
    workspace_str: String,
    model: String,
    provider: Arc<dyn Provider>,
    provider_name: String,
    sandbox: SandboxMode,
    approve: WebApproveMode,
    remote: Option<h_agent_tool::RemoteShell>,
    remote_sandbox: Option<h_agent_tool::RemoteSandbox>,
    enforcer: Arc<dyn h_agent_sandbox::Enforcer>,
    enforcer_spec: SandboxSpec,
    data_dir: PathBuf,
    ssh_fs: bool,
    runtime_model: Arc<Mutex<String>>,
    model_epoch: Arc<AtomicU64>,
    runtime_effort: Arc<Mutex<String>>,
}

/// A bound server plus the channel its listener thread reports on.
type StartedServer = (
    Arc<h_agent_server::Server>,
    String,
    std::sync::mpsc::Receiver<Result<()>>,
);

/// The part resolved before the provider and the sandbox are known.
struct WebStart {
    opts: WebOptions,
    cfg: Config,
    config_path: PathBuf,
    packs: Arc<crate::workbenches::Packs>,
    workbench: String,
    workspace: PathBuf,
    workspace_str: String,
    model: String,
    approve: WebApproveMode,
    runtime_model: Arc<Mutex<String>>,
    model_epoch: Arc<AtomicU64>,
    runtime_effort: Arc<Mutex<String>>,
}

/// Run `h-agent web`.
pub fn run(args: &[String], _stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    run_inner(args, stderr)
}

pub(super) fn run_inner(args: &[String], stderr: &mut dyn Write) -> i32 {
    let web = match prepare_web(args, stderr) {
        Ok(web) => web,
        Err(code) => return code,
    };
    serve_web(web, stderr)
}

/// Resolve the process configuration, pack, workspace and model line.
fn prepare_web(args: &[String], stderr: &mut dyn Write) -> std::result::Result<WebRun, i32> {
    let start = prepare_web_start(args, stderr)?;
    prepare_web_runtime(start, stderr)
}

fn prepare_web_start(
    args: &[String],
    stderr: &mut dyn Write,
) -> std::result::Result<WebStart, i32> {
    let (opts, cfg, config_path, approve) = load_web_config(args, stderr)?;
    let packs = Arc::new(crate::workbenches::load(&cfg));
    for note in packs.notes() {
        let _ = writeln!(stderr, "h-agent web: {note}");
    }
    let workbench = resolve_workbench(&opts, &packs, stderr)?;
    let (workspace, workspace_str) = resolve_workspace(&opts, stderr)?;
    let model = resolve_model(&opts, &cfg, stderr)?;
    // The model line is process state. The provider admin writes this pair;
    // every WebRunner reads it before building or reusing a resident host.
    let runtime_model = Arc::new(Mutex::new(model.clone()));
    let model_epoch = Arc::new(AtomicU64::new(0));
    // Seeded from the saved row so a level chosen in settings under a previous
    // process is what the first turn after this start asks for.
    let runtime_effort = Arc::new(Mutex::new(
        cfg.model_defaults_for(&model)
            .map(|row| row.reasoning_effort.trim().to_string())
            .unwrap_or_default(),
    ));
    Ok(WebStart {
        opts,
        cfg,
        config_path,
        packs,
        workbench,
        workspace,
        workspace_str,
        model,
        approve,
        runtime_model,
        model_epoch,
        runtime_effort,
    })
}

/// Flags, approval mode and `config.json` are read before anything is built.
fn load_web_config(
    args: &[String],
    stderr: &mut dyn Write,
) -> std::result::Result<(WebOptions, Config, PathBuf, WebApproveMode), i32> {
    let opts = parse_web_flags(args, stderr)?;
    if !opts.positionals.is_empty() {
        return Err(usage_error(
            stderr,
            &format!(
                "unexpected argument {:?}: the command takes flags only",
                opts.positionals[0]
            ),
        ));
    }
    if opts.addr.trim().is_empty() {
        return Err(runtime_error(stderr, "--addr must not be empty"));
    }
    let approve = web_approve_mode(&opts.approve, stderr)?;
    let (cfg, config_path) = load_config(stderr)?;
    Ok((opts, cfg, config_path, approve))
}

/// Resolved once per process, and the same set the catalog route will report:
/// a panel that offered a pack the runner cannot build would be a lie the
/// operator only discovers after sending a message.
fn resolve_workbench(
    opts: &WebOptions,
    packs: &crate::workbenches::Packs,
    stderr: &mut dyn Write,
) -> std::result::Result<String, i32> {
    let workbench = if opts.workbench.trim().is_empty() {
        crate::workbenches::DEFAULT_SLUG.to_string()
    } else {
        opts.workbench.trim().to_string()
    };
    let set = packs.set();
    if set.get(&workbench).is_none() {
        let known: Vec<&str> = set
            .workbenches()
            .iter()
            .map(|pack| pack.slug.as_str())
            .collect();
        return Err(usage_error(
            stderr,
            &format!(
                "unknown --workbench {workbench:?}: this build offers {}",
                known.join(", ")
            ),
        ));
    }
    Ok(workbench)
}

fn resolve_workspace(
    opts: &WebOptions,
    stderr: &mut dyn Write,
) -> std::result::Result<(PathBuf, String), i32> {
    let workspace = if opts.workspace.trim().is_empty() {
        match std::env::current_dir() {
            Ok(dir) => dir,
            Err(e) => return Err(runtime_error(stderr, &format!("workspace: {e}"))),
        }
    } else {
        PathBuf::from(opts.workspace.trim())
    };
    let workspace = match workspace.canonicalize() {
        Ok(dir) if dir.is_dir() => dir,
        Ok(dir) => {
            return Err(runtime_error(
                stderr,
                &format!("workspace {} is not a directory", dir.display()),
            ))
        }
        Err(e) => return Err(runtime_error(stderr, &format!("workspace: {e}"))),
    };
    // `canonicalize` on Windows returns an extended-length path (`\\?\E:\...`).
    // `cmd.exe` does not accept that as a working directory: it prints the
    // "UNC paths are not supported" warning and falls back to the Windows
    // directory, so the shell tool would run in the wrong place even though the
    // workspace is correct. Keep the plain spelling in the value every child and
    // every session record receives; path resolution still works without it.
    let workspace = plain_workspace(workspace);
    let workspace_str = workspace.to_string_lossy().to_string();
    Ok((workspace, workspace_str))
}

fn resolve_model(
    opts: &WebOptions,
    cfg: &Config,
    stderr: &mut dyn Write,
) -> std::result::Result<String, i32> {
    let model = if opts.model.trim().is_empty() {
        cfg.model.trim().to_string()
    } else {
        opts.model.trim().to_string()
    };
    if model.is_empty() {
        return Err(runtime_error(
            stderr,
            "no model configured: pass --model <name> or set \"model\" in config.json",
        ));
    }
    Ok(model)
}

fn prepare_web_runtime(
    start: WebStart,
    stderr: &mut dyn Write,
) -> std::result::Result<WebRun, i32> {
    let (provider, provider_name) = resolve_provider(&start.cfg, stderr)?;
    let sandbox = resolve_sandbox(&start.opts, &start.cfg, stderr)?;
    let remote = resolve_remote(&start.opts, sandbox, &start.workspace, stderr)?;
    let enforcer_spec = build_enforcer_spec(sandbox, &start.workspace_str, &start.cfg);
    // Held, not dropped: the terminal installs it on every command it runs. It
    // used to be bound to `_enforcer` and never used, which meant `--sandbox`
    // constrained nothing about a child process — only which tools the policy
    // layer would offer. Keeping the value here is what makes the terminal
    // stricter than the `shell` tool rather than merely equivalent.
    let enforcer: Arc<dyn h_agent_sandbox::Enforcer> =
        match h_agent_sandbox::new(enforcer_spec.clone(), None) {
            Ok(enforcer) => Arc::from(enforcer),
            Err(e) => return Err(runtime_error(stderr, &format!("sandbox: {}", e.message()))),
        };
    let data_dir = resolve_data_dir(&start.cfg);
    let ssh_fs = start.opts.ssh_fs;
    let remote_sandbox = resolve_remote_sandbox(&start.opts, remote.as_ref(), stderr);
    Ok(WebRun {
        opts: start.opts,
        cfg: start.cfg,
        config_path: start.config_path,
        packs: start.packs,
        workbench: start.workbench,
        workspace_str: start.workspace_str,
        model: start.model,
        provider,
        provider_name,
        sandbox,
        approve: start.approve,
        remote,
        remote_sandbox,
        enforcer,
        enforcer_spec,
        data_dir,
        ssh_fs,
        runtime_model: start.runtime_model,
        model_epoch: start.model_epoch,
        runtime_effort: start.runtime_effort,
    })
}

/// The label names the primary endpoint; fallback routes are only visited when
/// it cannot open a stream, and that fact is in the error if they fail.
fn resolve_provider(
    cfg: &Config,
    stderr: &mut dyn Write,
) -> std::result::Result<(Arc<dyn Provider>, String), i32> {
    match crate::build_provider(cfg) {
        Ok(built) => Ok(built),
        Err(e) => Err(runtime_error(
            stderr,
            &format!("no LLM provider: {}", e.message()),
        )),
    }
}

fn resolve_sandbox(
    opts: &WebOptions,
    cfg: &Config,
    stderr: &mut dyn Write,
) -> std::result::Result<SandboxMode, i32> {
    let sandbox_raw = if opts.sandbox.trim().is_empty() {
        cfg.sandbox.as_str()
    } else {
        opts.sandbox.trim()
    };
    match mode_from_str(sandbox_raw) {
        Some(mode) => Ok(mode),
        None => Err(usage_error(
            stderr,
            &format!(
                "invalid --sandbox {sandbox_raw:?}: use read-only, workspace-write or full-access"
            ),
        )),
    }
}

fn resolve_remote(
    opts: &WebOptions,
    sandbox: SandboxMode,
    workspace: &std::path::Path,
    stderr: &mut dyn Write,
) -> std::result::Result<Option<h_agent_tool::RemoteShell>, i32> {
    let remote = crate::remote::resolve(
        crate::remote::Flags {
            target: &opts.ssh,
            workspace: &opts.ssh_workspace,
            port: opts.ssh_port,
            identity: &opts.ssh_identity,
        },
        sandbox,
    )
    .map_err(|err| usage_error(stderr, &err))?;
    if opts.ssh_fs && remote.is_none() {
        return Err(usage_error(
            stderr,
            "--ssh-fs requires --ssh <target> and --ssh-workspace <dir>",
        ));
    }
    if opts.ssh_sandbox && remote.is_none() {
        return Err(usage_error(
            stderr,
            "--ssh-sandbox requires --ssh <target> and --ssh-workspace <dir>",
        ));
    }
    if let Some(remote) = &remote {
        if opts.ssh_fs {
            let _ = writeln!(
                stderr,
                "h-agent web: remote workspace on {} at {}; the file panel, editor, diff, search, terminal and fs.* tools use it",
                remote.target(),
                remote.workspace()
            );
            if let Err(error) = crate::remote::check_remote_workspace(remote) {
                return Err(runtime_error(
                    stderr,
                    &format!("remote workspace check: {error}"),
                ));
            }
        } else {
            let _ = writeln!(
                stderr,
                "h-agent web: remote shell on {} at {}; the fs.* tools and the browser terminal still use the local workspace",
                remote.target(),
                remote.workspace()
            );
            if let Err(error) = crate::remote::check_shared_workspace(remote, workspace) {
                return Err(runtime_error(
                    stderr,
                    &format!("remote workspace check: {error}"),
                ));
            }
        }
    }
    Ok(remote)
}

fn build_enforcer_spec(sandbox: SandboxMode, workspace_str: &str, cfg: &Config) -> SandboxSpec {
    let mut spec = SandboxSpec::new(sandbox);
    spec.workspace = workspace_str.to_string();
    // Same grants as `chat`: a browser session's tools are the same tools.
    let grants = crate::grants::effective(cfg);
    crate::grants::apply_to_spec(&mut spec, &grants);
    spec
}

fn resolve_data_dir(cfg: &Config) -> PathBuf {
    crate::paths::configured_dir(&cfg.data_dir)
}

fn resolve_remote_sandbox(
    opts: &WebOptions,
    remote: Option<&h_agent_tool::RemoteShell>,
    stderr: &mut dyn Write,
) -> Option<h_agent_tool::RemoteSandbox> {
    if !opts.ssh_sandbox {
        return None;
    }
    remote.map(|remote| {
        let sandbox = remote.probe_sandbox();
        match &sandbox {
            h_agent_tool::RemoteSandbox::Bubblewrap { .. } => {
                let _ = writeln!(
                    stderr,
                    "h-agent web: remote sandbox on {}: bubblewrap, workspace-write",
                    remote.target()
                );
            }
            h_agent_tool::RemoteSandbox::Unavailable { reason } => {
                let _ = writeln!(
                    stderr,
                    "h-agent web: remote sandbox unavailable on {}: {reason}; shell will refuse to run",
                    remote.target()
                );
            }
        }
        sandbox
    })
}

fn serve_web(run: WebRun, stderr: &mut dyn Write) -> i32 {
    // The panel, the editor and the model's `fs_*` tools must be the same tree.
    // Both are built from this one value; `None` keeps the ADR-0006 shared-tree
    // behaviour and therefore the local backend.
    let remote_fs = if run.ssh_fs { run.remote.clone() } else { None };
    let remote_terminal = remote_fs.clone();
    // The terminal and every session's tool set already share this enforcer.
    // The maintenance panel uses the same one for git, so a worktree action is
    // constrained exactly like the model's `worktree` call.
    let exec_sandbox: Option<Arc<dyn h_agent_exec::Sandbox>> =
        Some(crate::exec_sandbox::tool_sandbox_with_spec(
            Arc::clone(&run.enforcer),
            run.enforcer_spec.clone(),
        ));
    let mode_enforcers = build_mode_enforcers(&run);
    let exec_sandboxes = build_exec_sandboxes(&mode_enforcers);
    let mut server_options = build_server_options(
        &run,
        exec_sandbox.clone(),
        &mode_enforcers,
        remote_terminal,
        remote_fs.clone(),
        &run.data_dir,
    );
    let server_slot: Arc<Mutex<Option<Arc<h_agent_server::Server>>>> = Arc::new(Mutex::new(None));
    server_options.periphery_admin = Some(Arc::new(crate::periphery::AdminHandle::new(
        run.data_dir.clone(),
        run.workspace_str.clone(),
        Arc::clone(&server_slot),
    )));
    crate::periphery::spawn_background(run.data_dir.clone(), Arc::clone(&server_slot));
    install_runner_factory(
        &run,
        &mut server_options,
        Arc::clone(&server_slot),
        exec_sandbox,
        exec_sandboxes,
        remote_fs,
    );

    let (server, bound_addr, serve_rx) =
        match start_server(server_options, Arc::clone(&server_slot), stderr) {
            Ok(started) => started,
            Err(code) => return code,
        };
    let (session_id, recovered) = match create_startup_session(&run, &server, stderr) {
        Ok(started) => started,
        Err(code) => {
            let _ = server.shutdown();
            return code;
        }
    };
    let open_url = announce(&run, &server, &bound_addr, &session_id, stderr);
    if run.cfg.web.auto_resume {
        let (dispatched, failures) = resume::resume_interrupted(
            &server,
            &run.data_dir,
            Duration::from_secs(run.cfg.web.auto_resume_settle_secs),
            &recovered,
        );
        for id in &dispatched {
            let _ = writeln!(stderr, "h-agent web: auto-resumed interrupted session {id}");
        }
        for (id, error) in &failures {
            let _ = writeln!(
                stderr,
                "h-agent web: auto-resume of session {id} failed: {error}"
            );
        }
    }
    wait_for_shutdown(&server, serve_rx, run.opts.no_browser, open_url, stderr)
}

/// One enforcer per sandbox mode, built once and shared by the model's tools,
/// the command terminal, and the maintenance panel. A mode this host cannot
/// build is simply absent, so a session that names it is refused instead of
/// falling back to unrestricted commands.
type ModeEnforcers = HashMap<SandboxMode, (Arc<dyn h_agent_sandbox::Enforcer>, SandboxSpec)>;

fn build_mode_enforcers(run: &WebRun) -> ModeEnforcers {
    let mut enforcers: ModeEnforcers = HashMap::new();
    enforcers.insert(
        run.sandbox,
        (Arc::clone(&run.enforcer), run.enforcer_spec.clone()),
    );
    for mode in [
        SandboxMode::ReadOnly,
        SandboxMode::WorkspaceWrite,
        SandboxMode::FullAccess,
    ] {
        if enforcers.contains_key(&mode) {
            continue;
        }
        let spec = build_enforcer_spec(mode, &run.workspace_str, &run.cfg);
        if let Ok(enforcer) = h_agent_sandbox::new(spec.clone(), None) {
            enforcers.insert(mode, (Arc::from(enforcer), spec));
        }
    }
    enforcers
}

fn build_exec_sandboxes(
    enforcers: &ModeEnforcers,
) -> HashMap<SandboxMode, Arc<dyn h_agent_exec::Sandbox>> {
    enforcers
        .iter()
        .map(|(mode, (enforcer, spec))| {
            (
                *mode,
                crate::exec_sandbox::tool_sandbox_with_spec(Arc::clone(enforcer), spec.clone()),
            )
        })
        .collect()
}

fn build_server_options(
    run: &WebRun,
    exec_sandbox: Option<Arc<dyn h_agent_exec::Sandbox>>,
    mode_enforcers: &ModeEnforcers,
    remote_terminal: Option<h_agent_tool::RemoteShell>,
    remote_fs: Option<h_agent_tool::RemoteShell>,
    data_dir: &std::path::Path,
) -> ServerOptions {
    // The preview mirrors the same desktop the computer tool can reach: only
    // a local Windows full-access session has that tool, so a read-only or
    // remote session must not expose a capture route the model itself lacks.
    let desktop_preview =
        cfg!(windows) && run.sandbox == SandboxMode::FullAccess && remote_fs.is_none();
    // A persistent PTY bypasses the workspace enforcer, so it is offered only
    // when the host is already full-access and local. Evaluated before
    // `remote_terminal` is moved into `new_terminal` below.
    let pty_available = run.sandbox == SandboxMode::FullAccess && remote_terminal.is_none();
    let mut options = ServerOptions {
        addr: run.opts.addr.trim().to_string(),
        data_dir: PathBuf::from(run.cfg.data_dir.trim()),
        version: VERSION.to_string(),
        // Saving a buffer is allowed exactly when the session's own sandbox is
        // allowed to write. A read-only session whose tools cannot change a file
        // must not offer an editor that can: the two surfaces would then disagree
        // about what the session is, and the quieter one would win.
        workspace_write: run.sandbox != SandboxMode::ReadOnly,
        workspace_backend: remote_fs
            .as_ref()
            .map(|remote| crate::remote_workspace::remote_backend(remote.clone())),
        // The terminal is offered on the same judgement as saving a file, and
        // for the same reason: a read-only session that cannot write through its
        // tools must not offer a shell that can, or the quieter surface wins.
        new_terminal: if run.sandbox == SandboxMode::ReadOnly {
            None
        } else if let Some(remote) = remote_terminal {
            Some(Arc::new(move |_session: &str, _mode: &str| {
                Some(
                    Arc::new(crate::terminal::RemoteTerminal::new(remote.clone()))
                        as Arc<dyn h_agent_server::api::TerminalRunner>,
                )
            }))
        } else {
            // Select the enforcer for the session's own recorded sandbox, not
            // the process-level one. A session that switches from full-access
            // to workspace-write must not keep a terminal whose runner was
            // captured under full-access; a mode this host cannot build is
            // absent from the map and the server refuses the socket.
            let runners: HashMap<&'static str, Arc<dyn h_agent_server::api::TerminalRunner>> =
                mode_enforcers
                    .iter()
                    .map(|(mode, (enforcer, _spec))| {
                        (
                            mode.as_str(),
                            Arc::new(crate::terminal::Terminal::new(Arc::clone(enforcer)))
                                as Arc<dyn h_agent_server::api::TerminalRunner>,
                        )
                    })
                    .collect();
            Some(Arc::new(move |_session: &str, mode: &str| {
                runners.get(mode).cloned()
            }))
        },
        // A persistent PTY bypasses the workspace enforcer, so it is offered
        // only when the host is already full-access and local. Sandboxed and
        // remote sessions keep the command terminal above.
        new_pty: if pty_available {
            Some(Arc::new(|_session: &str, request| {
                crate::terminal::InteractiveTerminal::spawn(request)
            }))
        } else {
            None
        },
        // A snapshot, not a query: plugins are loaded once, so what the model
        // can reach does not change while this process runs. Discovering it here
        // keeps `h-agent-server` free of the four crates that would be needed.
        capabilities: crate::capabilities::report(
            &run.cfg,
            &crate::capabilities::Facts {
                mode: run.sandbox.as_str(),
                workspace: &run.workspace_str,
                model: &run.model,
                data_dir,
            },
        ),
        // The model line is process state, not session state. The snapshot is
        // taken here because this is the layer allowed to read `config.json`
        // and the token file; the server only serialises it.
        providers: crate::providers::report(&run.cfg, &run.model),
        ..Default::default()
    };
    fill_server_admins(&mut options, run, exec_sandbox, data_dir);
    if desktop_preview {
        options.desktop_admin = Some(super::desktop::admin());
    }
    options
}

/// Admin handles share one boundary rule: the CLI owns the paths and the
/// process runner, the server only sees the trait object.
fn fill_server_admins(
    options: &mut ServerOptions,
    run: &WebRun,
    exec_sandbox: Option<Arc<dyn h_agent_exec::Sandbox>>,
    data_dir: &std::path::Path,
) {
    // The read-only environment report. It runs the same checks as the CLI,
    // including the configured base URL, and never mutates anything; the
    // server only owns the HTTP response.
    options.doctor_admin = Some(std::sync::Arc::new(crate::doctoradmin::DoctorAdmin)
        as h_agent_server::doctor_route::AdminHandle);
    // The derived index. The CLI resolves the data directory and runs the
    // same commands as `h-agent index`; the server never opens SQLite.
    options.index_admin = Some(
        std::sync::Arc::new(crate::indexadmin::IndexAdmin::default())
            as h_agent_server::index_route::AdminHandle,
    );
    // The write half of the same panel. It owns `config.json` and the token
    // file; the server only sees the trait and never learns either path.
    options.provider_admin = Some(std::sync::Arc::new(
        crate::provideradmin::ProviderAdmin::with_runtime_state(
            run.config_path.clone(),
            run.cfg.clone(),
            Arc::clone(&run.runtime_model),
            Arc::clone(&run.model_epoch),
            Arc::clone(&run.runtime_effort),
        ),
    ) as h_agent_server::providers_route::AdminHandle);
    // The same boundary for worktrees and checkpoints: the CLI owns the
    // process runner and snapshot bodies; the server only sees the trait.
    options.maintenance_admin = Some(std::sync::Arc::new(crate::maintenance::Maintenance::new(
        data_dir.to_path_buf(),
        exec_sandbox,
    )) as h_agent_server::maintenance_route::AdminHandle);
    // The native folder chooser. This process draws on the same desktop the
    // browser is on, so it is the only side that can hand back an absolute
    // path; the server just starts a job and polls it.
    options.folder_admin = Some(
        std::sync::Arc::new(crate::folderdialog::FolderDialog::default())
            as h_agent_server::folder_route::AdminHandle,
    );
    // Prompting a child and dispatching a team re-enter this same binary.
    // A process that cannot find itself still serves every read route; the
    // two writes answer 501 rather than guessing another executable.
    options.control_admin = crate::control::Control::new(
        data_dir.to_path_buf(),
        Arc::clone(&run.packs),
        run.model.clone(),
        PathBuf::from(&run.workspace_str),
    )
    .map(|control| {
        control
            .with_plugin_root(PathBuf::from(run.cfg.plugin_root()))
            .with_config_path(run.config_path.clone())
    })
    .ok()
    .map(|control| std::sync::Arc::new(control) as h_agent_server::control_route::AdminHandle);
    // The packs this process can run, handed over for the same reason as
    // `capabilities`. The catalog carries no prompt body: the prompt belongs
    // to the model, not to a browser that only picks.
    options.workbenches = crate::workbenches::infos(&run.packs.set());
    options.default_workbench = run.workbench.clone();
    options.approvals = run.approve.allowed();
    options.default_approve = run.approve.as_str().to_string();
}

fn install_runner_factory(
    run: &WebRun,
    server_options: &mut ServerOptions,
    server_slot: Arc<Mutex<Option<Arc<h_agent_server::Server>>>>,
    exec_sandbox: Option<Arc<dyn h_agent_exec::Sandbox>>,
    exec_sandboxes: HashMap<SandboxMode, Arc<dyn h_agent_exec::Sandbox>>,
    remote_fs: Option<h_agent_tool::RemoteShell>,
) {
    // The runner factory needs the server, which does not exist until after
    // Server::new; share a slot and fill it immediately after construction.
    // The runner factory cannot see `cfg` closures cheaply, and every turn
    // rebuilds the tool set (the approver is bound to one session log), so hand
    // the shared pieces over as owned values.
    let provider = Arc::clone(&run.provider);
    let cfg = Arc::new(run.cfg.clone());
    let model = run.model.clone();
    let workspace_str = run.workspace_str.clone();
    let data_dir = run.data_dir.clone();
    let remote = run.remote.clone();
    let workbenches = Arc::clone(&run.packs);
    let selected = run.workbench.clone();
    let runtime_model = Arc::clone(&run.runtime_model);
    let model_epoch = Arc::clone(&run.model_epoch);
    let runtime_effort = Arc::clone(&run.runtime_effort);
    let provider_name = run.provider_name.clone();
    let sandbox = run.sandbox;
    let approve = run.approve;
    let remote_sandbox = run.remote_sandbox.clone();
    // The server asks for a runner on every message. A fresh WebRunner would
    // also mean a fresh HostCache, so the resident agent (and its frozen
    // system prompt) would die at every turn boundary. Keep one runner per
    // session, bounded by the same capacity policy as the hosts; a runner
    // that falls out here drops its hosts and MCP children with it.
    let runners: Arc<SessionRunnerCache> = Arc::new(Mutex::new(Vec::new()));
    let max_runners = run.cfg.web.max_resident_sessions as usize;
    server_options.new_runner = Some(Arc::new(move |session_id: &str| {
        let mut cache = lock_recover(&runners);
        if let Some(index) = cache.iter().position(|(id, _)| id == session_id) {
            let entry = cache.remove(index);
            let runner = Arc::clone(&entry.1);
            cache.push(entry);
            return runner;
        }
        drop(cache);

        let server = lock_recover(&server_slot).as_ref().cloned();
        let Some(server) = server else {
            return Arc::new(ServerNotReadyRunner);
        };
        let runner: Arc<dyn TurnRunner> = Arc::new(
            WebRunner::new(
                server,
                Arc::clone(&provider),
                provider_name.clone(),
                model.clone(),
                workspace_str.clone(),
                sandbox,
                approve,
                TurnEnv {
                    cfg: Arc::clone(&cfg),
                    data_dir: data_dir.clone(),
                    system: String::new(),
                    workbenches: Arc::clone(&workbenches),
                    selected: selected.clone(),
                },
            )
            .with_model_state(Arc::clone(&runtime_model), Arc::clone(&model_epoch))
            .with_effort_state(Arc::clone(&runtime_effort))
            .with_exec_sandbox(exec_sandbox.clone())
            .with_exec_sandboxes(exec_sandboxes.clone())
            .with_remote(remote.clone())
            .with_remote_sandbox(remote_sandbox.clone())
            .with_remote_fs(remote_fs.clone()),
        );

        let mut cache = lock_recover(&runners);
        // Another request may have won the race while this runner was built;
        // the server serialises one session, but the cache must not keep two.
        if let Some((_, existing)) = cache.iter().find(|(id, _)| id == session_id) {
            return Arc::clone(existing);
        }
        if max_runners > 0 && cache.len() >= max_runners {
            cache.remove(0);
        }
        cache.push((session_id.to_string(), Arc::clone(&runner)));
        runner
    }));
}

/// Runner handed out if the server asks for a turn before `start_server` has
/// published its handle into the shared slot. Every turn fails with a normal
/// error response instead of aborting the whole web host.
struct ServerNotReadyRunner;

impl TurnRunner for ServerNotReadyRunner {
    fn run_turn(&self, _ctx: &TurnContext, _session_id: &str, _text: &str) -> Result<()> {
        Err(h_agent_core::Error::new(
            h_agent_core::ErrorKind::Invalid,
            "web: server is not ready for turns yet",
        ))
    }

    fn cancel(&self) -> Result<()> {
        Ok(())
    }
}

fn start_server(
    options: ServerOptions,
    server_slot: Arc<Mutex<Option<Arc<h_agent_server::Server>>>>,
    stderr: &mut dyn Write,
) -> std::result::Result<StartedServer, i32> {
    let server = match h_agent_server::Server::new(options) {
        Ok(server) => Arc::new(server),
        Err(e) => return Err(runtime_error(stderr, &format!("server: {}", e.message()))),
    };
    *lock_recover(&server_slot) = Some(Arc::clone(&server));

    let (serve_tx, serve_rx) = std::sync::mpsc::channel::<Result<()>>();
    {
        let server = Arc::clone(&server);
        thread::spawn(move || {
            let result = server.listen_and_serve();
            let _ = serve_tx.send(result);
        });
    }

    // Wait for the listener to bind. A non-loopback address fails fast with the
    // server's exact refusal message; that must reach stderr as a runtime error.
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if let Ok(result) = serve_rx.try_recv() {
            match result {
                Ok(()) => return Err(runtime_error(stderr, "server stopped before it was ready")),
                Err(e) => return Err(runtime_error(stderr, e.message())),
            }
        }
        if let Some(addr) = server.addr() {
            return Ok((server, addr, serve_rx));
        }
        if Instant::now() >= deadline {
            let _ = server.shutdown();
            return Err(runtime_error(stderr, "server did not start within 5s"));
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn create_session_with_retry(
    run: &WebRun,
    server: &h_agent_server::Server,
    request: &CreateSessionRequest,
    stderr: &mut dyn Write,
) -> std::result::Result<CreateSessionResponse, i32> {
    let mut retried = false;
    loop {
        match server.create_session(request) {
            Ok(response) => return Ok(response),
            Err(e) if e.kind() == h_agent_core::ErrorKind::Conflict && !retried => {
                retried = true;
                match recover_conflicting_session(server, &run.data_dir, &run.workspace_str) {
                    Ok(Some((old_id, turn, steps))) => {
                        let _ = writeln!(
                            stderr,
                            "h-agent web: recovered session {old_id}: closed turn {turn} ({steps} step(s)) a dead process left open"
                        );
                    }
                    Ok(None) => {
                        return Err(runtime_error(
                            stderr,
                            "a session for this workspace is already active but has no open turn to recover",
                        ));
                    }
                    Err(recover) => {
                        return Err(runtime_error(
                            stderr,
                            &format!("recover session: {}", recover.message()),
                        ));
                    }
                }
            }
            Err(e) => return Err(runtime_error(stderr, e.message())),
        }
    }
}

fn create_startup_session(
    run: &WebRun,
    server: &h_agent_server::Server,
    stderr: &mut dyn Write,
) -> std::result::Result<(String, Vec<h_agent_server::OpenTurn>), i32> {
    let request = CreateSessionRequest {
        workspace: run.workspace_str.clone(),
        model: Some(run.model.clone()),
        profile: None,
        // Written into `session/start` by the server, so the log — not this
        // process — is what says which pack the session began in.
        workbench: Some(run.workbench.clone()),
        // The startup session begins under the process default; the browser
        // may narrow it when it creates later sessions.
        approve: None,
    };

    // Sweep before creating: a crashed session for this workspace would answer
    // `409`, and every other crashed session would read `running` forever in
    // the sidebar. The lease still decides; a live host is skipped.
    let recovered = match recover_dead_turns(server, &run.data_dir) {
        Ok(recovered) => {
            for open in &recovered {
                let _ = writeln!(
                    stderr,
                    "h-agent web: recovered session {}: closed turn {} ({} step(s)) a dead process left open (workspace {})",
                    open.session_id, open.turn, open.steps, open.workspace
                );
            }
            if !recovered.is_empty() {
                let _ = writeln!(
                    stderr,
                    "h-agent web: recovered {} unfinished turn(s); each session can retry it from the browser",
                    recovered.len()
                );
            }
            recovered
        }
        Err(e) => {
            return Err(runtime_error(
                stderr,
                &format!("recover unfinished turns: {}", e.message()),
            ))
        }
    };

    let session = create_session_with_retry(run, server, &request, stderr)?;
    let session_id = session.session.id;
    match recover_open_turn(server, &run.data_dir, &session_id) {
        Ok(Some((turn, steps))) => {
            let _ = writeln!(
                stderr,
                "h-agent web: recovered session {session_id}: closed turn {turn} ({steps} step(s)) a dead process left open"
            );
        }
        Ok(None) => {
            if let Err(e) = ensure_session_available(&run.data_dir, &session_id) {
                return Err(runtime_error(
                    stderr,
                    &format!("session unavailable: {}", e.message()),
                ));
            }
        }
        Err(e) => {
            return Err(runtime_error(
                stderr,
                &format!("recover session: {}", e.message()),
            ))
        }
    }
    Ok((session_id, recovered))
}

fn announce(
    run: &WebRun,
    server: &h_agent_server::Server,
    bound_addr: &str,
    session_id: &str,
    stderr: &mut dyn Write,
) -> String {
    let base_url = format!("http://{bound_addr}");
    let open_url = format!("{base_url}/?token={}#/s/{session_id}", server.token());
    let redacted_url = format!("{base_url}/?token=<redacted>#/s/{session_id}");

    let _ = writeln!(stderr, "h-agent web: serving {base_url}");
    let _ = writeln!(
        stderr,
        "h-agent web: session={session_id} model={} workspace={} sandbox={} approve={} workbench={}",
        run.model,
        run.workspace_str,
        run.sandbox.as_str(),
        run.approve.as_str(),
        run.workbench
    );
    // A redirected stderr becomes a log that people paste into issues. Never
    // put the live bearer token in it: write the working URL to a 0600 file
    // beside the session data and print only the file path. An interactive
    // terminal still gets the clickable URL, which is not captured by a pipe.
    if std::io::stderr().is_terminal() {
        let _ = writeln!(stderr, "h-agent web: open {open_url}");
    } else {
        let open_path = run.data_dir.join(format!("web-open-{session_id}.url"));
        match write_open_url_file(&open_path, &open_url) {
            Ok(()) => {
                let _ = writeln!(stderr, "h-agent web: open-url-file {}", open_path.display());
            }
            Err(error) => {
                let _ = writeln!(
                    stderr,
                    "h-agent web: open {redacted_url} (could not write the URL file: {error})"
                );
            }
        }
    }
    open_url
}

fn wait_for_shutdown(
    server: &h_agent_server::Server,
    serve_rx: std::sync::mpsc::Receiver<Result<()>>,
    no_browser: bool,
    open_url: String,
    _stderr: &mut dyn Write,
) -> i32 {
    let (shutdown_tx, shutdown_rx) = std::sync::mpsc::channel::<()>();
    let signals = Arc::new(AtomicUsize::new(0));
    {
        let signals = Arc::clone(&signals);
        let shutdown_tx = shutdown_tx.clone();
        // A second install (e.g. in tests) is harmless; keep the first handler.
        let _ = ctrlc::set_handler(move || {
            let count = signals.fetch_add(1, Ordering::SeqCst) + 1;
            if count >= 2 {
                std::process::exit(130);
            }
            let _ = shutdown_tx.send(());
        });
    }

    if !no_browser {
        let url = open_url.clone();
        thread::spawn(move || open_browser(&url));
    }

    // Serve until Ctrl+C or the server thread ends. A second Ctrl+C exits 130.
    let code = loop {
        match shutdown_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(()) => {
                let _ = server.shutdown();
                break EXIT_OK;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if serve_rx.try_recv().is_ok() {
                    break EXIT_OK;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break EXIT_OK,
        }
    };
    // Drain the server thread so the listener is fully closed before return.
    let _ = serve_rx.recv_timeout(READY_TIMEOUT);
    code
}

/// Strip the Windows extended-length prefix that child processes cannot use as
/// a current directory. UNC paths keep their `\\server\share` spelling.
pub(super) fn plain_workspace(path: std::path::PathBuf) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let value = path.to_string_lossy();
        if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
            return std::path::PathBuf::from(format!(r"\\{}", rest));
        }
        if let Some(rest) = value.strip_prefix(r"\\?\") {
            return std::path::PathBuf::from(rest);
        }
    }
    path
}

/// Write the one-time browser URL to a file only the owner can read.
fn write_open_url_file(path: &std::path::Path, url: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    writeln!(file, "{url}")
}
