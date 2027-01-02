//! Standalone HTTP coordinator for `H_AGENT_SESSION_LEASE_MODE=rpc`.
//!
//! Usage: `h-agent-lease-coordinator [--bind <host:port>] [--state-file <path>] [--help]`
//! The bearer token is read from `H_AGENT_SESSION_LEASE_TOKEN` when set; bind
//! loopback by default and use TLS or an SSH tunnel on untrusted networks.
//! `--state-file` (or `H_AGENT_SESSION_LEASE_STATE_FILE`) persists leases and
//! epochs across coordinator restarts; without it state is in-memory only.

use std::io::Write;
use std::sync::Arc;

use h_agent_session::log::lease_rpc::{
    serve_lease_http, LeaseCoordinator, SESSION_LEASE_TOKEN_ENV,
};

const DEFAULT_BIND: &str = "127.0.0.1:8790";
const STATE_FILE_ENV: &str = "H_AGENT_SESSION_LEASE_STATE_FILE";
const USAGE: &str =
    "usage: h-agent-lease-coordinator [--bind <host:port>] [--state-file <path>] [--help]

Environment:
  H_AGENT_SESSION_LEASE_TOKEN       optional bearer token required from clients
  H_AGENT_SESSION_LEASE_STATE_FILE  optional state file when --state-file is omitted
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut bind = DEFAULT_BIND.to_string();
    let mut state_file = std::env::var(STATE_FILE_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-h" | "--help" => {
                let _ = std::io::stdout().write_all(USAGE.as_bytes());
                return;
            }
            "--bind" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("h-agent-lease-coordinator: --bind needs a value");
                    std::process::exit(2);
                };
                bind = value.clone();
            }
            "--state-file" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("h-agent-lease-coordinator: --state-file needs a path");
                    std::process::exit(2);
                };
                if value.trim().is_empty() {
                    eprintln!("h-agent-lease-coordinator: --state-file must not be empty");
                    std::process::exit(2);
                }
                state_file = Some(value.clone());
            }
            other => {
                eprintln!("h-agent-lease-coordinator: unknown argument {other:?}\n{USAGE}");
                std::process::exit(2);
            }
        }
        index += 1;
    }
    let token = std::env::var(SESSION_LEASE_TOKEN_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let listener = match std::net::TcpListener::bind(&bind) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("h-agent-lease-coordinator: could not bind {bind}: {error}");
            std::process::exit(1);
        }
    };
    let address = listener
        .local_addr()
        .map(|address| address.to_string())
        .unwrap_or(bind);
    let _ = writeln!(
        std::io::stderr(),
        "lease coordinator listening on http://{address}"
    );
    let coordinator = match state_file {
        Some(path) => match LeaseCoordinator::with_state_file(&path) {
            Ok(coordinator) => coordinator,
            Err(error) => {
                eprintln!("h-agent-lease-coordinator: {}", error.message());
                std::process::exit(1);
            }
        },
        None => LeaseCoordinator::new(),
    };
    if let Err(error) = serve_lease_http(listener, Arc::new(coordinator), token, None) {
        eprintln!("h-agent-lease-coordinator: server stopped: {error}");
        std::process::exit(1);
    }
}
