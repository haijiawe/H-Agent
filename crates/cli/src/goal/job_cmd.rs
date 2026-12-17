//! `h-agent job daemon` — run the workspace-scoped background-job host.
//!
//! A job tool call is otherwise owned by the harness process that made it. This
//! daemon is the one long-lived owner that lets a later harness process read the
//! same manifest and ask for a kill. It is deliberately explicit: it is never
//! started by a tool call, runs in the foreground unless `--detach` is given, and
//! carries the same sandbox mode the tool set was built with.

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use h_agent_sandbox::{mode_from_str, Mode as SandboxMode, Spec as SandboxSpec};

use crate::{one_line, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

pub const USAGE: &str = "usage: h-agent job daemon [flags]
       h-agent job ensure [--workspace <dir>] [--sandbox <mode>] [--json]
       h-agent job rerun <id> [--workspace <dir>] [--sandbox <mode>] [--json]
       h-agent job kill <id> [--workspace <dir>] [--sandbox <mode>] [--json]
       h-agent job stop [--workspace <dir>] [--json]
       h-agent job prune [--workspace <dir>] [--json]

Run or stop the background-job host for one workspace. While it is alive, the
`job` tool submits starts and kills to it instead of owning the child in the
harness process, so a later harness can still read the log and stop the child.

`ensure` starts a detached daemon when none is live, reuses an active daemon
with the same sandbox, and refuses a stale live pid, an unreadable manifest or
a sandbox mismatch.

`rerun <id>` starts a new job with the same command as a terminal or orphaned
job, ensuring a matching daemon first. It never resumes the old process and
keeps the old manifest and log untouched.

`kill <id>` asks the live owner or daemon to cancel one job; an orphaned job has
no handle, so it is reported as orphaned instead of claiming it was killed.

`stop` writes one request, waits up to 5 seconds for the daemon pid to exit, and
reports a timeout instead of claiming the daemon stopped.

`prune` removes terminal and orphaned job manifests, logs and run records after
checking that no live owner or daemon still needs them; it never kills a process
and refuses while a job daemon pid is alive.

Flags:
  --workspace <dir>   workspace whose .h-agent/jobs this command owns (default: .)
  --sandbox <mode>    read-only | workspace-write | full-access (default: config)
  --detach            start a detached copy and return (daemon only; ensure implies it)
  --json              print one JSON object after a detached start, ensure, rerun, kill, stop or prune

exit: 0 daemon started, ensured, rerun, killed, stopped or pruned cleanly, 1 runtime error, 2 usage error
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Daemon,
    Ensure,
    Rerun,
    Kill,
    Stop,
    Prune,
}

#[derive(Debug)]
struct Options {
    command: Command,
    id: Option<String>,
    workspace: PathBuf,
    sandbox: Option<String>,
    detach: bool,
    json: bool,
}

fn parse(args: &[String], stderr: &mut dyn Write) -> Result<Options, i32> {
    let mut command: Option<Command> = None;
    let mut id: Option<String> = None;
    let mut workspace: Option<PathBuf> = None;
    let mut sandbox: Option<String> = None;
    let mut detach = false;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        match arg.as_str() {
            "daemon" | "stop" | "ensure" | "prune" | "rerun" | "kill" => {
                let parsed = match arg.as_str() {
                    "daemon" => Command::Daemon,
                    "stop" => Command::Stop,
                    "ensure" => Command::Ensure,
                    "prune" => Command::Prune,
                    "rerun" => Command::Rerun,
                    _ => Command::Kill,
                };
                if command.replace(parsed).is_some() {
                    let _ = writeln!(
                        stderr,
                        "h-agent job: only one subcommand is allowed\n\n{USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
            }
            "--workspace" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(stderr, "h-agent job: --workspace needs a value\n\n{USAGE}");
                    return Err(EXIT_USAGE);
                };
                workspace = Some(PathBuf::from(value));
                index += 1;
            }
            "--sandbox" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(stderr, "h-agent job: --sandbox needs a value\n\n{USAGE}");
                    return Err(EXIT_USAGE);
                };
                sandbox = Some(value.clone());
                index += 1;
            }
            "--detach" => detach = true,
            "--json" => json = true,
            "-h" | "-help" | "--help" => {
                let _ = writeln!(stderr, "{USAGE}");
                return Err(EXIT_USAGE);
            }
            other
                if matches!(command, Some(Command::Rerun | Command::Kill))
                    && id.is_none()
                    && !other.starts_with('-') =>
            {
                id = Some(other.to_string());
            }
            other => {
                let _ = writeln!(
                    stderr,
                    "h-agent job: unexpected argument {other:?}\n\n{USAGE}"
                );
                return Err(EXIT_USAGE);
            }
        }
    }
    let Some(command) = command else {
        let _ = writeln!(
            stderr,
            "h-agent job: expected `daemon`, `ensure`, `rerun`, `kill`, `stop` or `prune`\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    };
    if matches!(command, Command::Rerun | Command::Kill)
        && id.as_deref().map(str::trim).unwrap_or("").is_empty()
    {
        let name = if command == Command::Rerun {
            "rerun"
        } else {
            "kill"
        };
        let _ = writeln!(stderr, "h-agent job: `{name}` requires a job id\n\n{USAGE}");
        return Err(EXIT_USAGE);
    }
    if command == Command::Ensure && detach {
        let _ = writeln!(
            stderr,
            "h-agent job: `ensure` already starts a detached daemon; omit --detach\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    }
    if matches!(command, Command::Rerun | Command::Kill) && detach {
        let _ = writeln!(
            stderr,
            "h-agent job: `rerun` and `kill` do not take --detach\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    }
    if command == Command::Stop && (sandbox.is_some() || detach) {
        let _ = writeln!(
            stderr,
            "h-agent job: `stop` takes only --workspace and --json; the daemon's sandbox was fixed when it started\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    }
    if command == Command::Prune && (sandbox.is_some() || detach) {
        let _ = writeln!(
            stderr,
            "h-agent job: `prune` takes only --workspace and --json; it never starts or signals a process\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    }
    Ok(Options {
        command,
        id,
        workspace: workspace.unwrap_or_else(|| PathBuf::from(".")),
        sandbox,
        detach,
        json,
    })
}

/// The mode the daemon will enforce. It is the same resolution `chat` and `web`
/// use: an explicit flag wins, then `config.json`, and an unknown value is a
/// usage error rather than a silent fallback.
fn resolve_mode(flag: Option<&str>, cfg: &h_agent_config::Config) -> Result<SandboxMode, i32> {
    let raw = flag.unwrap_or(cfg.sandbox.as_str());
    mode_from_str(raw).ok_or(EXIT_USAGE)
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let options = match parse(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };
    if options.command == Command::Stop {
        return stop(options.workspace.as_path(), options.json, stdout, stderr);
    }
    if options.command == Command::Prune {
        return prune(options.workspace.as_path(), options.json, stdout, stderr);
    }
    let path = match h_agent_config::default_path() {
        Ok(path) => path,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "h-agent job: config path: {}",
                one_line(&err.to_string())
            );
            return EXIT_FAILURE;
        }
    };
    let cfg = match h_agent_config::Config::load(&path) {
        Ok(cfg) => cfg,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "h-agent job: config: {}",
                one_line(&err.to_string())
            );
            return EXIT_FAILURE;
        }
    };
    let mode = match resolve_mode(options.sandbox.as_deref(), &cfg) {
        Ok(mode) => mode,
        Err(code) => {
            let _ = writeln!(
                stderr,
                "h-agent job: unknown sandbox {:?}; use read-only, workspace-write or full-access\n\n{USAGE}",
                options.sandbox.as_deref().unwrap_or(cfg.sandbox.as_str())
            );
            return code;
        }
    };

    let mut spec = SandboxSpec::new(mode);
    spec.workspace = options.workspace.to_string_lossy().into_owned();
    let grants = crate::grants::effective(&cfg);
    crate::grants::apply_to_spec(&mut spec, &grants);
    let expected_policy = h_agent_tool::JobDaemonPolicy {
        mode: spec.mode.as_str().to_string(),
        extra_write: spec.extra_write.clone(),
        allow_net: spec.allow_net,
    };

    if options.command == Command::Ensure {
        return ensure(
            options.workspace.as_path(),
            mode,
            &expected_policy,
            options.json,
            stdout,
            stderr,
        );
    }
    if matches!(options.command, Command::Rerun | Command::Kill) {
        return control_job(
            options.command,
            options.id.as_deref().unwrap_or(""),
            options.workspace.as_path(),
            mode,
            &expected_policy,
            spec,
            options.json,
            stdout,
            stderr,
        );
    }
    if options.detach {
        return detach(
            options.workspace.as_path(),
            mode,
            &expected_policy,
            options.json,
            stdout,
            stderr,
        );
    }

    let sandbox = match build_sandbox(spec) {
        Ok(sandbox) => sandbox,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent job: sandbox: {}", one_line(&err));
            return EXIT_FAILURE;
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    match h_agent_tool::serve_job_daemon(options.workspace.as_path(), Some(sandbox), stop, stderr) {
        Ok(()) => EXIT_OK,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent job: {}", one_line(&err));
            EXIT_FAILURE
        }
    }
}

fn build_sandbox(spec: SandboxSpec) -> Result<Arc<dyn h_agent_exec::Sandbox>, String> {
    let enforcer: Arc<dyn h_agent_sandbox::Enforcer> = h_agent_sandbox::new(spec.clone(), None)
        .map(|enforcer| Arc::from(enforcer) as Arc<dyn h_agent_sandbox::Enforcer>)
        .map_err(|err| err.message().to_string())?;
    Ok(crate::exec_sandbox::tool_sandbox_with_spec(enforcer, spec))
}

/// `rerun` and `kill` act on one job through the same `JobTool` actions the
/// model uses. A rerun ensures a matching daemon first because a CLI process
/// exits immediately and cannot keep a process-local job alive; `kill` never
/// starts a daemon or invents an owner.
#[allow(clippy::too_many_arguments)]
fn control_job(
    command: Command,
    id: &str,
    workspace: &std::path::Path,
    mode: SandboxMode,
    expected: &h_agent_tool::JobDaemonPolicy,
    spec: SandboxSpec,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let workspace = std::path::absolute(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    if command == Command::Rerun {
        let mut discarded = Vec::new();
        let code = start_or_reuse(&workspace, mode, expected, false, &mut discarded, stderr);
        if code != EXIT_OK {
            return code;
        }
    }
    let sandbox = match build_sandbox(spec) {
        Ok(sandbox) => sandbox,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent job: sandbox: {}", one_line(&err));
            return EXIT_FAILURE;
        }
    };
    let tool = h_agent_tool::JobTool::new(h_agent_tool::Limits::default(), Some(sandbox));
    let action = if command == Command::Rerun {
        "rerun"
    } else {
        "kill"
    };
    let call = h_agent_tool::Call::new(
        "job-cli",
        "job",
        serde_json::json!({ "action": action, "id": id }),
        workspace.to_string_lossy().into_owned(),
    );
    let result = h_agent_tool::Tool::call(&tool, call);
    if result.is_error {
        let _ = writeln!(stderr, "h-agent job: {}", one_line(&result.output));
        return EXIT_FAILURE;
    }
    if json {
        let mut body = serde_json::json!({
            "id": result.meta.get("id").and_then(serde_json::Value::as_str).unwrap_or(id),
            "status": result.meta.get("status").and_then(serde_json::Value::as_str).unwrap_or("unknown"),
            "daemon": result.meta.get("daemon").and_then(serde_json::Value::as_bool).unwrap_or(false),
        });
        if let Some(source) = result
            .meta
            .get("rerunOf")
            .and_then(serde_json::Value::as_str)
        {
            body["rerunOf"] = serde_json::json!(source);
        }
        let _ = writeln!(
            stdout,
            "{}",
            serde_json::to_string_pretty(&body).unwrap_or_default()
        );
    } else {
        let _ = writeln!(stdout, "{}", result.output.trim_end());
    }
    EXIT_OK
}

/// Ask the daemon for `workspace` to stop and wait for its pid to disappear.
fn stop(
    workspace: &std::path::Path,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    match h_agent_tool::stop_job_daemon(workspace, Duration::from_secs(5)) {
        Ok(()) => {
            if json {
                let body = serde_json::json!({
                    "stopped": true,
                    "workspace": workspace.to_string_lossy(),
                });
                let _ = writeln!(
                    stdout,
                    "{}",
                    serde_json::to_string_pretty(&body).unwrap_or_default()
                );
            } else {
                let _ = writeln!(
                    stdout,
                    "h-agent job daemon: stopped for {}",
                    workspace.display()
                );
            }
            EXIT_OK
        }
        Err(err) => {
            let _ = writeln!(stderr, "h-agent job: {}", one_line(&err));
            EXIT_FAILURE
        }
    }
}

/// Remove terminal and orphaned job records after verifying no live daemon or
/// owner still depends on them. Never signals or kills a process.
fn prune(
    workspace: &std::path::Path,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    match h_agent_tool::prune_jobs(workspace) {
        Ok(report) => {
            if json {
                let body = serde_json::json!({
                    "workspace": workspace.to_string_lossy(),
                    "pruned": &report.pruned,
                    "count": report.pruned.len(),
                    "requestsRemoved": report.requests_removed,
                    "runRecordsRemoved": report.run_records_removed,
                    "skippedLive": &report.skipped_live,
                    "skippedUnreadable": &report.skipped_unreadable,
                });
                let _ = writeln!(
                    stdout,
                    "{}",
                    serde_json::to_string_pretty(&body).unwrap_or_default()
                );
            } else {
                if report.pruned.is_empty() {
                    let _ = writeln!(
                        stdout,
                        "h-agent job: nothing to prune for {}",
                        workspace.display()
                    );
                } else {
                    let _ = writeln!(
                        stdout,
                        "h-agent job: pruned {} job(s) for {}: {}",
                        report.pruned.len(),
                        workspace.display(),
                        report.pruned.join(", ")
                    );
                }
                if report.requests_removed > 0 {
                    let _ = writeln!(
                        stdout,
                        "h-agent job: removed {} stale request(s)",
                        report.requests_removed
                    );
                }
                if !report.skipped_live.is_empty() {
                    let _ = writeln!(
                        stdout,
                        "h-agent job: kept {} live job(s): {}",
                        report.skipped_live.len(),
                        report.skipped_live.join(", ")
                    );
                }
                if !report.skipped_unreadable.is_empty() {
                    let _ = writeln!(
                        stdout,
                        "h-agent job: kept {} unreadable manifest(s): {}",
                        report.skipped_unreadable.len(),
                        report.skipped_unreadable.join(", ")
                    );
                }
            }
            EXIT_OK
        }
        Err(err) => {
            let _ = writeln!(stderr, "h-agent job: {}", one_line(&err));
            EXIT_FAILURE
        }
    }
}

/// Build the daemon invocation used by `--detach`/`ensure`: the same binary, no
/// recursive `--detach`, null standard streams, and a platform-detached
/// process group so closing the parent terminal/shell does not take it down.
fn detached_command(
    exe: &std::path::Path,
    workspace: &std::path::Path,
    sandbox: &str,
) -> std::process::Command {
    use std::process::{Command, Stdio};

    let mut command = Command::new(exe);
    command
        .arg("job")
        .arg("daemon")
        .arg("--workspace")
        .arg(workspace)
        .arg("--sandbox")
        .arg(sandbox)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::daemoncmd::detach(&mut command);
    command
}

fn sandbox_name(mode: SandboxMode) -> &'static str {
    match mode {
        SandboxMode::ReadOnly => "read-only",
        SandboxMode::WorkspaceWrite => "workspace-write",
        SandboxMode::FullAccess => "full-access",
    }
}

fn report_daemon(
    pid: u32,
    workspace: &std::path::Path,
    sandbox: &str,
    reused: bool,
    json: bool,
    stdout: &mut dyn Write,
) {
    if json {
        let body = serde_json::json!({
            "pid": pid,
            "workspace": workspace.to_string_lossy(),
            "sandbox": sandbox,
            "reused": reused,
        });
        let _ = writeln!(
            stdout,
            "{}",
            serde_json::to_string_pretty(&body).unwrap_or_default()
        );
    } else if reused {
        let _ = writeln!(
            stdout,
            "h-agent job daemon: already running, pid {pid}, workspace {}, sandbox {sandbox}",
            workspace.display()
        );
    } else {
        let _ = writeln!(
            stdout,
            "h-agent job daemon: pid {pid}, workspace {}, sandbox {sandbox}",
            workspace.display()
        );
    }
}

/// `ensure` and `daemon --detach` share one idempotent path: reuse an active
/// daemon with the same sandbox, refuse a live-but-stale pid or sandbox
/// mismatch, and only spawn when no healthy daemon owns the workspace.
fn ensure(
    workspace: &std::path::Path,
    mode: SandboxMode,
    expected: &h_agent_tool::JobDaemonPolicy,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    start_or_reuse(workspace, mode, expected, json, stdout, stderr)
}

fn detach(
    workspace: &std::path::Path,
    mode: SandboxMode,
    expected: &h_agent_tool::JobDaemonPolicy,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    start_or_reuse(workspace, mode, expected, json, stdout, stderr)
}

fn start_or_reuse(
    workspace: &std::path::Path,
    mode: SandboxMode,
    expected: &h_agent_tool::JobDaemonPolicy,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let workspace = std::path::absolute(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let sandbox = sandbox_name(mode);
    let policy_matches =
        |status: &h_agent_tool::JobDaemonStatus| status.policy.as_ref() == Some(expected);
    let status = h_agent_tool::job_daemon_status(&workspace);
    match status.state {
        "active" => {
            let pid = status.pid.unwrap_or(0);
            if policy_matches(&status) {
                report_daemon(pid, &workspace, sandbox, true, json, stdout);
                return EXIT_OK;
            }
            let running = status
                .policy
                .as_ref()
                .map(|policy| policy.mode.as_str())
                .unwrap_or("unknown");
            if running == sandbox {
                let _ = writeln!(
                    stderr,
                    "h-agent job: a daemon (pid {pid}) is already running for {} with sandbox {sandbox}, but its sandbox grants differ from the current configuration. Run `h-agent job stop` first.",
                    workspace.display()
                );
            } else {
                let _ = writeln!(
                    stderr,
                    "h-agent job: a daemon (pid {pid}) is already running for {} with sandbox {running}; requested {sandbox}. Run `h-agent job stop` first.",
                    workspace.display()
                );
            }
            return EXIT_FAILURE;
        }
        "stale" => {
            let pid = status.pid.unwrap_or(0);
            let age = status.heartbeat_age_ms.unwrap_or(0);
            let _ = writeln!(
                stderr,
                "h-agent job: daemon pid {pid} for {} is still alive but its heartbeat is stale ({age} ms); refusing to start a second daemon. Run `h-agent job stop` first, or wait for it to recover.",
                workspace.display()
            );
            return EXIT_FAILURE;
        }
        "unreadable" => {
            let _ = writeln!(
                stderr,
                "h-agent job: {}; refusing to start a second daemon. Move the unreadable manifest aside only after confirming no daemon is running.",
                status.detail.as_deref().unwrap_or("unreadable daemon manifest")
            );
            return EXIT_FAILURE;
        }
        _ => {}
    }
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent job: current exe: {err}");
            return EXIT_FAILURE;
        }
    };
    let command = detached_command(&exe, &workspace, sandbox);
    let mut child = match crate::daemoncmd::spawn_detached(command) {
        Ok(child) => child,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent job: could not start the daemon: {err}");
            return EXIT_FAILURE;
        }
    };
    let child_pid = child.id();
    let manifest = workspace.join(".h-agent").join("jobs").join("daemon.json");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let status = h_agent_tool::job_daemon_status(&workspace);
        match status.state {
            "active" => {
                let pid = status.pid.unwrap_or(0);
                if policy_matches(&status) {
                    if pid == child_pid {
                        report_daemon(pid, &workspace, sandbox, false, json, stdout);
                    } else {
                        // Another ensure/daemon won the race. Reuse its live
                        // host instead of reporting a failed duplicate spawn.
                        report_daemon(pid, &workspace, sandbox, true, json, stdout);
                    }
                    return EXIT_OK;
                }
                let running = status
                    .policy
                    .as_ref()
                    .map(|policy| policy.mode.as_str())
                    .unwrap_or("unknown");
                let _ = writeln!(
                    stderr,
                    "h-agent job: another daemon (pid {pid}) owns {} with sandbox {running}; requested {sandbox}",
                    workspace.display()
                );
                return EXIT_FAILURE;
            }
            "stale" => {
                let _ = writeln!(
                    stderr,
                    "h-agent job: daemon pid {} is alive but its heartbeat is stale; refusing to report a healthy start",
                    status.pid.unwrap_or(0)
                );
                return EXIT_FAILURE;
            }
            "unreadable" => {
                let _ = writeln!(
                    stderr,
                    "h-agent job: {}",
                    status
                        .detail
                        .as_deref()
                        .unwrap_or("unreadable daemon manifest")
                );
                return EXIT_FAILURE;
            }
            _ => {}
        }
        if let Ok(Some(exit)) = child.try_wait() {
            let status = h_agent_tool::job_daemon_status(&workspace);
            if status.state == "active" && policy_matches(&status) {
                report_daemon(
                    status.pid.unwrap_or(0),
                    &workspace,
                    sandbox,
                    true,
                    json,
                    stdout,
                );
                return EXIT_OK;
            }
            let _ = writeln!(
                stderr,
                "h-agent job: started pid {child_pid} but it exited before publishing a live daemon manifest at {} (exit: {:?}); check whether another daemon owns this workspace",
                manifest.display(),
                exit.code()
            );
            return EXIT_FAILURE;
        }
        if std::time::Instant::now() >= deadline {
            let _ = writeln!(
                stderr,
                "h-agent job: started pid {child_pid} but no live daemon manifest appeared at {}; check whether another daemon owns this workspace",
                manifest.display()
            );
            return EXIT_FAILURE;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn the_daemon_subcommand_accepts_its_flags() {
        let mut err = Vec::new();
        let parsed = parse(
            &args(&[
                "daemon",
                "--workspace",
                "repo",
                "--sandbox",
                "workspace-write",
                "--detach",
            ]),
            &mut err,
        )
        .expect("flags parse");
        assert_eq!(parsed.command, Command::Daemon);
        assert_eq!(parsed.workspace, PathBuf::from("repo"));
        assert_eq!(parsed.sandbox.as_deref(), Some("workspace-write"));
        assert!(parsed.detach);
    }

    #[test]
    fn stop_takes_a_workspace_but_not_a_sandbox() {
        let mut err = Vec::new();
        let parsed = parse(&args(&["stop", "--workspace", "repo"]), &mut err).expect("stop parses");
        assert_eq!(parsed.command, Command::Stop);
        assert_eq!(parsed.workspace, PathBuf::from("repo"));

        let code = parse(&args(&["stop", "--sandbox", "read-only"]), &mut err).unwrap_err();
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("takes only --workspace"));
    }

    #[test]
    fn a_missing_subcommand_is_a_usage_error() {
        let mut err = Vec::new();
        assert_eq!(parse(&args(&["--json"]), &mut err).unwrap_err(), EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err)
            .contains("expected `daemon`, `ensure`, `rerun`, `kill`, `stop` or `prune`"));
    }

    #[test]
    fn rerun_and_kill_require_an_id_and_accept_workspace_sandbox_json() {
        let mut err = Vec::new();
        let parsed = parse(
            &args(&[
                "rerun",
                "old-job",
                "--workspace",
                "repo",
                "--sandbox",
                "workspace-write",
                "--json",
            ]),
            &mut err,
        )
        .expect("rerun parses");
        assert_eq!(parsed.command, Command::Rerun);
        assert_eq!(parsed.id.as_deref(), Some("old-job"));
        assert_eq!(parsed.workspace, PathBuf::from("repo"));
        assert_eq!(parsed.sandbox.as_deref(), Some("workspace-write"));
        assert!(parsed.json);

        let parsed = parse(&args(&["kill", "j1", "--json"]), &mut err).expect("kill parses");
        assert_eq!(parsed.command, Command::Kill);
        assert_eq!(parsed.id.as_deref(), Some("j1"));

        for command in ["rerun", "kill"] {
            let code = parse(&args(&[command]), &mut err).unwrap_err();
            assert_eq!(code, EXIT_USAGE);
            assert!(String::from_utf8_lossy(&err).contains("requires a job id"));
            let code = parse(&args(&[command, "j1", "--detach"]), &mut err).unwrap_err();
            assert_eq!(code, EXIT_USAGE);
            assert!(String::from_utf8_lossy(&err).contains("do not take --detach"));
            let code = parse(&args(&[command, "j1", "extra"]), &mut err).unwrap_err();
            assert_eq!(code, EXIT_USAGE);
        }
    }

    #[test]
    fn ensure_takes_sandbox_and_json_but_not_detach() {
        let mut err = Vec::new();
        let parsed = parse(
            &args(&[
                "ensure",
                "--workspace",
                "repo",
                "--sandbox",
                "read-only",
                "--json",
            ]),
            &mut err,
        )
        .expect("ensure parses");
        assert_eq!(parsed.command, Command::Ensure);
        assert_eq!(parsed.workspace, PathBuf::from("repo"));
        assert_eq!(parsed.sandbox.as_deref(), Some("read-only"));
        assert!(parsed.json);
        assert!(!parsed.detach);

        let code = parse(&args(&["ensure", "--detach"]), &mut err).unwrap_err();
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("omit --detach"));
    }

    #[test]
    fn prune_takes_a_workspace_but_not_detach_or_sandbox() {
        let mut err = Vec::new();
        let parsed =
            parse(&args(&["prune", "--workspace", "repo"]), &mut err).expect("prune parses");
        assert_eq!(parsed.command, Command::Prune);
        assert_eq!(parsed.workspace, PathBuf::from("repo"));
        let code = parse(&args(&["prune", "--detach"]), &mut err).unwrap_err();
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("`prune` takes only --workspace"));
    }

    #[test]
    fn an_unknown_flag_is_a_usage_error() {
        let mut err = Vec::new();
        let code = parse(&args(&["daemon", "--nope"]), &mut err).unwrap_err();
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("unexpected argument"));
    }

    #[test]
    fn detach_invokes_the_daemon_without_recursing_into_detach() {
        let command = detached_command(
            std::path::Path::new("h-agent"),
            std::path::Path::new("repo"),
            "workspace-write",
        );
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "job",
                "daemon",
                "--workspace",
                "repo",
                "--sandbox",
                "workspace-write"
            ]
        );
    }

    #[test]
    fn an_unknown_sandbox_mode_is_refused() {
        let mut err = Vec::new();
        let parsed = parse(&args(&["daemon", "--sandbox", "wide-open"]), &mut err)
            .expect("parse accepts any value");
        let cfg = h_agent_config::Config::default();
        assert_eq!(
            resolve_mode(parsed.sandbox.as_deref(), &cfg),
            Err(EXIT_USAGE)
        );
    }
}
