//! A minimal headless client built on the public `Host` façade.
//!
//! This example is deliberately small: it opens one session log, builds one
//! provider and one sandboxed runtime, then runs one prompt. It is the
//! counterexample to "you must read `crates/cli` to embed the agent".
//!
//! Environment:
//! - `AGENT_EVOLUTION_MODEL` (required unless the prompt is only `--check`)
//! - `AGENT_EVOLUTION_BASE_URL` (optional; the llm client's default is used)
//! - `AGENT_EVOLUTION_API_KEY` (optional when the llm client can read it)
//! - `AGENT_EVOLUTION_DATA_DIR` (optional; defaults to the config home)
//! - `AGENT_EVOLUTION_SESSION` (optional; defaults to `headless`)
//! - `AGENT_EVOLUTION_WORKSPACE` (optional; defaults to the current directory)
//!
//! Run it with `cargo run -p agent-evolution-runtime --example headless_host -- --check`
//! to build the host without spending a model request, then pass a prompt to run
//! one turn.

use std::path::PathBuf;
use std::sync::Arc;

use agent_evolution_agent::{EventLog, Options as AgentOptions};
use agent_evolution_config::Config;
use agent_evolution_llm::{Client, Options as LlmOptions, Provider};
use agent_evolution_runtime::{
    exec_sandbox::tool_sandbox_with_spec, wiring::system_for_with_tools, Host, Runtime,
    RuntimeOptions,
};
use agent_evolution_sandbox::{Mode, Spec};
use agent_evolution_session::{Options as StoreOptions, Store};

fn main() {
    // The sandbox re-exec wrapper points back at this executable. It must be
    // the first statement so a wrapped child exits before any client work.
    agent_evolution_sandbox::maybe_exec_helper();

    if let Err(message) = run() {
        eprintln!("headless_host: {message}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_usage();
        return Ok(());
    }
    let check = args.iter().any(|arg| arg == "--check");
    let prompt = args
        .iter()
        .filter(|arg| *arg != "--check")
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    if prompt.trim().is_empty() && !check {
        print_usage();
        return Ok(());
    }

    let mut cfg = Config::defaults();
    // Keep the example reproducible: do not pick up the operator's installed
    // skills or workbench packs. MCP and plugins are empty by default.
    cfg.skills.roots.clear();
    cfg.workbench.roots.clear();

    let data_dir = std::env::var("AGENT_EVOLUTION_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(&cfg.data_dir));
    let workspace = match std::env::var("AGENT_EVOLUTION_WORKSPACE") {
        Ok(path) => PathBuf::from(path),
        Err(_) => std::env::current_dir().map_err(|e| format!("cwd: {e}"))?,
    };
    let workspace = std::fs::canonicalize(&workspace)
        .map_err(|e| format!("workspace {}: {e}", workspace.display()))?;
    let session = std::env::var("AGENT_EVOLUTION_SESSION").unwrap_or_else(|_| "headless".into());
    let model = std::env::var("AGENT_EVOLUTION_MODEL").unwrap_or_default();
    // `--check` only proves the host can be assembled; it must not require a
    // real model just to construct the loop.
    let model = if check && model.trim().is_empty() {
        "check-model".to_string()
    } else {
        model
    };

    let sessions = data_dir.join("sessions");
    std::fs::create_dir_all(&sessions)
        .map_err(|e| format!("create {}: {e}", sessions.display()))?;
    let log_path = sessions.join(format!("{session}.jsonl"));

    let provider: Arc<dyn Provider> = Arc::new(
        Client::new(LlmOptions {
            base_url: std::env::var("AGENT_EVOLUTION_BASE_URL").unwrap_or_default(),
            ..LlmOptions::default()
        })
        .map_err(|e| format!("provider: {}", e.message()))?,
    );

    // A real host must install an enforcer before giving the model a shell.
    // Read-only is the smallest honest guarantee for this demo; a client that
    // wants writes can switch to `WorkspaceWrite` and widen the spec.
    let mut spec = Spec::new(Mode::ReadOnly);
    spec.workspace = workspace.to_string_lossy().into_owned();
    spec.wrapper = std::env::current_exe()
        .ok()
        .map(|path| path.to_string_lossy().into_owned());
    let enforcer = agent_evolution_sandbox::new(spec.clone(), None)
        .map_err(|e| format!("sandbox: {}", e.message()))?;
    let enforcer: Arc<dyn agent_evolution_sandbox::Enforcer> = Arc::from(enforcer);
    let exec_sandbox = tool_sandbox_with_spec(enforcer, spec);

    let store = Arc::new(
        Store::open(
            &log_path,
            StoreOptions {
                no_fsync: false,
                ..StoreOptions::default()
            },
        )
        .map_err(|e| format!("open {}: {}", log_path.display(), e.message()))?,
    );
    let log: Arc<dyn EventLog> = store;

    let runtime = Runtime::build(RuntimeOptions {
        cfg: &cfg,
        log: Some(log_path.clone()),
        provider: Arc::clone(&provider),
        model: model.clone(),
        data_dir: data_dir.clone(),
        workspace: workspace.to_string_lossy().into_owned(),
        sandbox: Mode::ReadOnly.as_str().to_string(),
        remote: None,
        remote_sandbox: None,
        remote_fs: None,
        exec_sandbox: Some(exec_sandbox),
        approver: None,
        child_approver: None,
        mcp_auth: None,
        memory: None,
        limits: agent_evolution_tool::truncate::DefaultLimits,
        system: String::new(),
        parent_session: session.clone(),
        goal: false,
        workbench: None,
        asker: None,
    })
    .map_err(|e| format!("runtime: {}", e.message()))?;

    let system = system_for_with_tools(
        None,
        "You are a headless Agent Evolution client. Answer the user directly.",
        &runtime.catalog(),
    );
    let mut agent_options = AgentOptions::new(
        Arc::clone(&provider),
        log,
        model.clone(),
        session.clone(),
        workspace.to_string_lossy().into_owned(),
    );
    agent_options.system = system;
    agent_options.provider_name = "headless".into();
    agent_options.workbench = "general".into();

    let host =
        Host::from_runtime(runtime, agent_options).map_err(|e| format!("host: {}", e.message()))?;

    if check {
        println!(
            "headless_host: ready session={} tools={} log={}",
            session,
            host.runtime().names().len(),
            log_path.display()
        );
        return Ok(());
    }

    let (result, error) = host.run(&prompt);
    if let Some(text) = result
        .final_answer
        .as_deref()
        .or(Some(result.last_text.as_str()))
    {
        if !text.is_empty() {
            println!("{text}");
        }
    }
    if let Some(error) = error {
        return Err(error.message().to_string());
    }
    Ok(())
}

fn print_usage() {
    eprintln!(
        "usage: headless_host [--check] <prompt>\n\
         \n\
         Builds one sandboxed runtime and one Agent host, then runs one turn.\n\
         --check builds the host without sending a model request.\n\
         Set AGENT_EVOLUTION_MODEL before running a prompt."
    );
}
