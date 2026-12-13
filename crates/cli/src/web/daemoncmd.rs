//! `agent-evolution daemon`: start, stop and inspect the resident web host.
//!
//! The host itself is `agent-evolution web`; this command owns only its
//! lifecycle. A pid file under the data directory is the single fact that lets
//! a later `stop`/`status` find the process that was started here. Health always
//! comes from the host's `/healthz`, so a state file left behind by a crash is
//! reported as stale instead of being trusted.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use agent_evolution_net::{Client, ClientOptions};
use serde::{Deserialize, Serialize};

use crate::{one_line, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

const DEFAULT_ADDR: &str = "127.0.0.1:8420";
const READY_TIMEOUT: Duration = Duration::from_secs(25);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
const STATE_FILE: &str = "daemon.json";
const LOG_FILE: &str = "daemon.log";
const TOKEN_FILE: &str = "token";

pub const USAGE: &str = "usage: agent-evolution daemon <command> [flags]
Try 'agent-evolution daemon <command> --help' for one command.

Commands:
  start [flags]    start `agent-evolution web` in the background
  stop             ask the managed host to shut down gracefully
  status           report whether the managed host is answering

Flags for start:
  --addr <host:port>       bind address (default: 127.0.0.1:8420)
  --workspace <dir>        workspace the host serves (default: the current directory)
  --model <name>           model line for new sessions
  --sandbox <mode>         sandbox mode for the host
  --approve <mode>         approval cap: never, web or always (default: web)
  --workbench <slug>       workbench capability pack
  --ssh <user@host>        run tools through SSH; needs --ssh-workspace
  --ssh-workspace <dir>    workspace on the SSH host
  --ssh-fs                 expose remote files through the workspace tools
  --ssh-sandbox            run the remote side inside its own sandbox
  --ssh-port <port>        SSH port
  --ssh-identity <path>    SSH identity file
  --json                   print one JSON object

Flags for stop:
  --json                   print one JSON object

Flags for status:
  --json                   print one JSON object
";

const VALUE_FLAGS: &[&str] = &[
    "addr",
    "model",
    "workspace",
    "sandbox",
    "ssh",
    "ssh-workspace",
    "ssh-port",
    "ssh-identity",
    "approve",
    "workbench",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DaemonState {
    v: u8,
    pid: u32,
    addr: String,
    workspace: String,
    started_at: u64,
    binary: String,
    log: String,
}

#[derive(Debug, Default)]
struct CommandOptions {
    json: bool,
    help: bool,
    rest: Vec<String>,
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(first) = args.first() else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    };
    match first.as_str() {
        "-h" | "--help" | "help" => {
            let _ = stdout.write_all(USAGE.as_bytes());
            EXIT_OK
        }
        "start" => run_start(&args[1..], stdout, stderr),
        "stop" => run_stop(&args[1..], stdout, stderr),
        "status" => run_status(&args[1..], stdout, stderr),
        other => {
            let _ = writeln!(
                stderr,
                "agent-evolution daemon: unknown command {other:?}\n\n{USAGE}"
            );
            EXIT_USAGE
        }
    }
}

fn run_start(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let opts = match parse_command_options(args, stderr) {
        Ok(opts) => opts,
        Err(code) => return code,
    };
    if opts.help {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let web = match crate::web::parse_web_flags(&opts.rest, stderr) {
        Ok(web) => web,
        Err(code) => return code,
    };
    if !web.positionals.is_empty() {
        let _ = writeln!(
            stderr,
            "agent-evolution daemon start: unexpected argument {:?}\n\n{USAGE}",
            web.positionals[0]
        );
        return EXIT_USAGE;
    }

    let data_dir = match crate::default_data_dir() {
        Ok(dir) => dir,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution daemon start: read config: {}",
                one_line(err.message())
            );
            return EXIT_FAILURE;
        }
    };
    let state_path = data_dir.join(STATE_FILE);
    if let Some(state) = match read_state(&state_path, stderr) {
        Ok(state) => state,
        Err(code) => return code,
    } {
        if health(&state.addr) {
            let _ = writeln!(
                stderr,
                "agent-evolution daemon start: already running (pid {}, {}); use `daemon status`",
                state.pid, state.addr
            );
        } else {
            let _ = writeln!(
                stderr,
                "agent-evolution daemon start: stale state for pid {}; run `daemon stop` to clear it",
                state.pid
            );
        }
        return EXIT_FAILURE;
    }
    if health(&web.addr) {
        let _ = writeln!(
            stderr,
            "agent-evolution daemon start: a host is already answering at {}; it was not started by `daemon start`, so it is not replaced",
            web.addr
        );
        return EXIT_FAILURE;
    }

    let workspace = if web.workspace.trim().is_empty() {
        match std::env::current_dir() {
            Ok(dir) => dir,
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution daemon start: current directory: {err}"
                );
                return EXIT_FAILURE;
            }
        }
    } else {
        PathBuf::from(web.workspace.trim())
    };
    let workspace = absolute(&workspace);
    let child_args = child_args(&web);
    let log_path = data_dir.join(LOG_FILE);
    if let Err(err) = fs::create_dir_all(&data_dir) {
        let _ = writeln!(
            stderr,
            "agent-evolution daemon start: create {}: {err}",
            data_dir.display()
        );
        return EXIT_FAILURE;
    }
    let log = match fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        Ok(file) => file,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution daemon start: open {}: {err}",
                log_path.display()
            );
            return EXIT_FAILURE;
        }
    };
    let current = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            let _ = writeln!(stderr, "agent-evolution daemon start: current exe: {err}");
            return EXIT_FAILURE;
        }
    };
    let mut command = Command::new(&current);
    command
        .args(&child_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log));
    detach(&mut command);
    let mut child = match spawn_detached(command) {
        Ok(child) => child,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution daemon start: spawn {}: {err}",
                current.display()
            );
            return EXIT_FAILURE;
        }
    };
    let pid = child.id();
    if !wait_ready(&web.addr, &mut child) {
        let _ = child.kill();
        let _ = child.wait();
        let _ = writeln!(
            stderr,
            "agent-evolution daemon start: host did not answer at {} within {}s; see {}",
            web.addr,
            READY_TIMEOUT.as_secs(),
            log_path.display()
        );
        return EXIT_FAILURE;
    }

    let state = DaemonState {
        v: 1,
        pid,
        addr: web.addr.clone(),
        workspace: workspace.display().to_string(),
        started_at: now(),
        binary: current.display().to_string(),
        log: log_path.display().to_string(),
    };
    if let Err(err) = write_state(&state_path, &state) {
        let _ = child.kill();
        let _ = child.wait();
        let _ = writeln!(
            stderr,
            "agent-evolution daemon start: write {}: {err}",
            state_path.display()
        );
        return EXIT_FAILURE;
    }

    if opts.json {
        let _ = writeln!(stdout, "{}", json_state(&state, &state_path, true, true));
    } else {
        let _ = writeln!(
            stdout,
            "daemon: running pid={} addr={} workspace={}",
            state.pid, state.addr, state.workspace
        );
        let _ = writeln!(
            stdout,
            "daemon: state={} log={}",
            state_path.display(),
            state.log
        );
    }
    EXIT_OK
}

fn run_stop(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let opts = match parse_command_options(args, stderr) {
        Ok(opts) => opts,
        Err(code) => return code,
    };
    if opts.help {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    if !opts.rest.is_empty() {
        let _ = writeln!(
            stderr,
            "agent-evolution daemon stop: unexpected argument {:?}\n\n{USAGE}",
            opts.rest[0]
        );
        return EXIT_USAGE;
    }
    let data_dir = match crate::default_data_dir() {
        Ok(dir) => dir,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution daemon stop: read config: {}",
                one_line(err.message())
            );
            return EXIT_FAILURE;
        }
    };
    let state_path = data_dir.join(STATE_FILE);
    let state = match read_state(&state_path, stderr) {
        Ok(Some(state)) => state,
        Ok(None) => {
            if health(DEFAULT_ADDR) {
                let _ = writeln!(
                    stderr,
                    "agent-evolution daemon stop: the host at {DEFAULT_ADDR} was not started by `daemon start`; stop it from its console"
                );
                return EXIT_FAILURE;
            }
            if opts.json {
                let _ = writeln!(
                    stdout,
                    "{}",
                    serde_json::json!({"running": false, "stopped": false, "state": state_path.display().to_string()})
                );
            } else {
                let _ = writeln!(stdout, "daemon: not running");
            }
            return EXIT_OK;
        }
        Err(code) => return code,
    };
    if !health(&state.addr) {
        if let Err(err) = fs::remove_file(&state_path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                let _ = writeln!(
                    stderr,
                    "agent-evolution daemon stop: remove stale {}: {err}",
                    state_path.display()
                );
                return EXIT_FAILURE;
            }
        }
        if opts.json {
            let _ = writeln!(
                stdout,
                "{}",
                serde_json::json!({"running": false, "stopped": false, "state": state_path.display().to_string()})
            );
        } else {
            let _ = writeln!(stdout, "daemon: not running (removed stale state)");
        }
        return EXIT_OK;
    }

    let token = match read_token(&data_dir) {
        Ok(token) => token,
        Err(err) => {
            let _ = writeln!(stderr, "agent-evolution daemon stop: {err}");
            return EXIT_FAILURE;
        }
    };
    match request_shutdown(&state.addr, &token) {
        Ok(202) => {}
        Ok(status) => {
            let _ = writeln!(
                stderr,
                "agent-evolution daemon stop: host answered {status}, expected 202"
            );
            return EXIT_FAILURE;
        }
        Err(err) => {
            let _ = writeln!(stderr, "agent-evolution daemon stop: request: {err}");
            return EXIT_FAILURE;
        }
    }
    let deadline = Instant::now() + STOP_TIMEOUT;
    while Instant::now() < deadline {
        if !health(&state.addr) {
            let _ = fs::remove_file(&state_path);
            if opts.json {
                let _ = writeln!(
                    stdout,
                    "{}",
                    serde_json::json!({"running": false, "stopped": true, "state": state_path.display().to_string()})
                );
            } else {
                let _ = writeln!(stdout, "daemon: stopped pid={}", state.pid);
            }
            return EXIT_OK;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = writeln!(
        stderr,
        "agent-evolution daemon stop: host still answers at {} after {}s; the state file was kept",
        state.addr,
        STOP_TIMEOUT.as_secs()
    );
    EXIT_FAILURE
}

fn run_status(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let opts = match parse_command_options(args, stderr) {
        Ok(opts) => opts,
        Err(code) => return code,
    };
    if opts.help {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    if !opts.rest.is_empty() {
        let _ = writeln!(
            stderr,
            "agent-evolution daemon status: unexpected argument {:?}\n\n{USAGE}",
            opts.rest[0]
        );
        return EXIT_USAGE;
    }
    let data_dir = match crate::default_data_dir() {
        Ok(dir) => dir,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution daemon status: read config: {}",
                one_line(err.message())
            );
            return EXIT_FAILURE;
        }
    };
    let state_path = data_dir.join(STATE_FILE);
    let state = match read_state(&state_path, stderr) {
        Ok(state) => state,
        Err(code) => return code,
    };
    let managed = state.is_some();
    let addr = state
        .as_ref()
        .map(|state| state.addr.clone())
        .unwrap_or_else(|| DEFAULT_ADDR.to_string());
    let running = health(&addr);
    if opts.json {
        let _ = writeln!(
            stdout,
            "{}",
            serde_json::json!({
                "running": running,
                "managed": managed,
                "pid": state.as_ref().map(|state| state.pid),
                "addr": addr,
                "workspace": state.as_ref().map(|state| state.workspace.clone()),
                "startedAt": state.as_ref().map(|state| state.started_at),
                "state": state_path.display().to_string(),
            })
        );
    } else if running {
        match &state {
            Some(state) => {
                let _ = writeln!(
                    stdout,
                    "daemon: running pid={} addr={} workspace={}",
                    state.pid, state.addr, state.workspace
                );
                let _ = writeln!(stdout, "daemon: state={}", state_path.display());
            }
            None => {
                let _ = writeln!(
                    stdout,
                    "daemon: running (unmanaged) addr={addr}; no daemon state at {}",
                    state_path.display()
                );
            }
        }
    } else {
        let _ = writeln!(
            stdout,
            "daemon: not running (state={})",
            state_path.display()
        );
    }
    if running {
        EXIT_OK
    } else {
        EXIT_FAILURE
    }
}

fn parse_command_options(
    args: &[String],
    stderr: &mut dyn Write,
) -> std::result::Result<CommandOptions, i32> {
    let mut opts = CommandOptions::default();
    let reordered = crate::reorder_flags(args, VALUE_FLAGS);
    let mut i = 0;
    while i < reordered.len() {
        let arg = &reordered[i];
        if arg == "--" {
            opts.rest.extend(reordered[i + 1..].iter().cloned());
            break;
        }
        if arg == "-h" || arg == "--help" {
            opts.help = true;
            i += 1;
            continue;
        }
        if arg == "--json" {
            opts.json = true;
            i += 1;
            continue;
        }
        if arg.starts_with('-') && arg != "-" {
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) => (name.trim_start_matches('-'), Some(value)),
                None => (arg.trim_start_matches('-'), None),
            };
            if !VALUE_FLAGS.contains(&name) {
                let _ = writeln!(
                    stderr,
                    "agent-evolution daemon: unknown flag -{name}\n\n{USAGE}"
                );
                return Err(EXIT_USAGE);
            }
            if inline.is_none() && i + 1 >= reordered.len() {
                let _ = writeln!(
                    stderr,
                    "agent-evolution daemon: flag needs an argument: -{name}\n\n{USAGE}"
                );
                return Err(EXIT_USAGE);
            }
            let end = if inline.is_some() { i + 1 } else { i + 2 };
            opts.rest.extend(reordered[i..end].iter().cloned());
            i = end;
            continue;
        }
        opts.rest.push(arg.clone());
        i += 1;
    }
    Ok(opts)
}

fn child_args(web: &crate::web::WebOptions) -> Vec<String> {
    let mut args = vec![
        "web".to_string(),
        "--no-browser".to_string(),
        "--addr".to_string(),
        web.addr.clone(),
    ];
    push_value(&mut args, "--workspace", &web.workspace);
    push_value(&mut args, "--model", &web.model);
    push_value(&mut args, "--sandbox", &web.sandbox);
    push_value(&mut args, "--ssh", &web.ssh);
    push_value(&mut args, "--ssh-workspace", &web.ssh_workspace);
    if let Some(port) = web.ssh_port {
        args.push("--ssh-port".to_string());
        args.push(port.to_string());
    }
    push_value(&mut args, "--ssh-identity", &web.ssh_identity);
    push_value(&mut args, "--workbench", &web.workbench);
    push_value(
        &mut args,
        "--approve",
        if web.approve.trim().is_empty() {
            "web"
        } else {
            web.approve.trim()
        },
    );
    if web.ssh_fs {
        args.push("--ssh-fs".to_string());
    }
    if web.ssh_sandbox {
        args.push("--ssh-sandbox".to_string());
    }
    args
}

fn push_value(args: &mut Vec<String>, flag: &str, value: &str) {
    if !value.trim().is_empty() {
        args.push(flag.to_string());
        args.push(value.trim().to_string());
    }
}

fn read_state(
    path: &Path,
    stderr: &mut dyn Write,
) -> std::result::Result<Option<DaemonState>, i32> {
    match fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<DaemonState>(&text) {
            Ok(state) if state.v == 1 => Ok(Some(state)),
            Ok(state) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution daemon: {} has unsupported version {}",
                    path.display(),
                    state.v
                );
                Err(EXIT_FAILURE)
            }
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution daemon: parse {}: {}",
                    path.display(),
                    one_line(&err.to_string())
                );
                Err(EXIT_FAILURE)
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => {
            let _ = writeln!(
                stderr,
                "agent-evolution daemon: read {}: {err}",
                path.display()
            );
            Err(EXIT_FAILURE)
        }
    }
}

fn write_state(path: &Path, state: &DaemonState) -> std::io::Result<()> {
    let text = serde_json::to_string(state)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_string()))?;
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    fs::write(&temp, text.as_bytes())?;
    fs::rename(&temp, path)
}

fn read_token(data_dir: &Path) -> std::io::Result<String> {
    let path = data_dir.join(TOKEN_FILE);
    let token = fs::read_to_string(&path)?;
    let token = token.trim().to_string();
    if token.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{} is empty", path.display()),
        ));
    }
    Ok(token)
}

fn health(addr: &str) -> bool {
    let Ok(client) = Client::new(ClientOptions {
        timeout: Duration::from_secs(2),
        ..ClientOptions::default()
    }) else {
        return false;
    };
    client
        .get(&format!("http://{addr}/healthz"))
        .map(|response| response.status == 200)
        .unwrap_or(false)
}

fn request_shutdown(addr: &str, token: &str) -> std::io::Result<u16> {
    let client = Client::new(ClientOptions {
        timeout: Duration::from_secs(5),
        ..ClientOptions::default()
    })
    .map_err(|err| std::io::Error::other(one_line(err.message())))?;
    let headers = vec![
        ("Authorization".to_string(), format!("Bearer {token}")),
        ("X-Agent-Evolution-Protocol".to_string(), "1".to_string()),
        ("Origin".to_string(), format!("http://{addr}")),
    ];
    let response = client
        .post_json_with_headers(&format!("http://{addr}/api/shutdown"), &headers, b"{}")
        .map_err(|err| std::io::Error::other(one_line(err.message())))?;
    Ok(response.status)
}

fn wait_ready(addr: &str, child: &mut Child) -> bool {
    let deadline = Instant::now() + READY_TIMEOUT;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return false;
        }
        if health(addr) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    std::env::current_dir()
        .map(|dir| dir.join(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

fn json_state(
    state: &DaemonState,
    state_path: &Path,
    running: bool,
    managed: bool,
) -> serde_json::Value {
    serde_json::json!({
        "running": running,
        "managed": managed,
        "pid": state.pid,
        "addr": state.addr,
        "workspace": state.workspace,
        "startedAt": state.started_at,
        "state": state_path.display().to_string(),
        "log": state.log,
    })
}

#[cfg(windows)]
fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(unix)]
fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(unix)]
fn spawn_detached(mut command: Command) -> std::io::Result<Child> {
    command.spawn()
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn spawn_detached(mut command: Command) -> std::io::Result<Child> {
    use windows_sys::Win32::Foundation::{
        GetHandleInformation, SetHandleInformation, HANDLE_FLAG_INHERIT,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    // Rust's `Command` turns inheritance on so the child can receive the
    // stdout/stderr handles it was given. On Windows that also leaks the
    // parent's own pipe handles: `daemon start --json | jq` would leave the
    // pipe open in the long-lived web process and the pipeline would never
    // finish. The child has explicit handles for all three streams, so the
    // parent's are hidden for the duration of one spawn and restored after.
    let mut saved = Vec::new();
    unsafe {
        let handles = [
            GetStdHandle(STD_INPUT_HANDLE),
            GetStdHandle(STD_OUTPUT_HANDLE),
            GetStdHandle(STD_ERROR_HANDLE),
        ];
        for handle in handles {
            if handle == 0 || handle == -1 {
                continue;
            }
            let mut flags = 0u32;
            if GetHandleInformation(handle, &mut flags) != 0
                && flags & HANDLE_FLAG_INHERIT != 0
                && SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) != 0
            {
                saved.push((handle, flags));
            }
        }
        let result = command.spawn();
        for (handle, flags) in saved {
            SetHandleInformation(handle, HANDLE_FLAG_INHERIT, flags & HANDLE_FLAG_INHERIT);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn json_is_removed_before_web_flags_are_parsed() {
        let mut stderr = Vec::new();
        let opts = parse_command_options(
            &strings(&[
                "--json",
                "--addr",
                "127.0.0.1:9000",
                "--workspace",
                ".",
                "--approve",
                "always",
            ]),
            &mut stderr,
        )
        .expect("parse");
        assert!(opts.json);
        assert!(!opts.help);
        assert_eq!(
            opts.rest,
            strings(&[
                "--addr",
                "127.0.0.1:9000",
                "--workspace",
                ".",
                "--approve",
                "always"
            ])
        );
        assert!(stderr.is_empty());
    }

    #[test]
    fn a_value_that_starts_with_a_dash_is_kept_with_its_flag() {
        let mut stderr = Vec::new();
        let opts =
            parse_command_options(&strings(&["--model", "-odd"]), &mut stderr).expect("parse");
        assert_eq!(opts.rest, strings(&["--model", "-odd"]));
        assert!(stderr.is_empty());
    }

    #[test]
    fn help_is_not_forwarded_to_web() {
        let mut stderr = Vec::new();
        let opts = parse_command_options(&strings(&["--help"]), &mut stderr).expect("parse");
        assert!(opts.help);
        assert!(opts.rest.is_empty());
    }

    #[test]
    fn child_args_force_no_browser_and_a_web_approval_cap() {
        let web = crate::web::WebOptions {
            addr: "127.0.0.1:9000".to_string(),
            workspace: ".".to_string(),
            ..Default::default()
        };
        let args = child_args(&web);
        assert_eq!(args[0], "web");
        assert!(args.iter().any(|arg| arg == "--no-browser"));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--addr" && pair[1] == "127.0.0.1:9000"));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--workspace" && pair[1] == "."));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--approve" && pair[1] == "web"));
    }
}
