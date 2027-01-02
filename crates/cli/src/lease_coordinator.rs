//! Standalone HTTP coordinator for `H_AGENT_SESSION_LEASE_MODE=rpc`.
//!
//! Usage: `h-agent-lease-coordinator [--bind <host:port>] [--advertise <url>]
//!   [--peers <url,url,...>] [--state-file <path>] [--join] [--help]`
//! The bearer token is read from `H_AGENT_SESSION_LEASE_TOKEN` when set; bind
//! loopback by default and use TLS or an SSH tunnel on untrusted networks.
//! `--state-file` (or `H_AGENT_SESSION_LEASE_STATE_FILE`) persists leases and
//! epochs across coordinator restarts; without it state is in-memory only.
//! `--peers` enables the replicated multi-coordinator mode: every node gets
//! its own advertised base URL, lease writes commit on a majority, and a
//! follower forwards client requests to the elected leader.

use std::io::Write;
use std::sync::Arc;

use h_agent_session::log::lease_rpc::{
    serve_lease_http, LeaseCoordinator, SESSION_LEASE_TOKEN_ENV,
};

const DEFAULT_BIND: &str = "127.0.0.1:8790";
const STATE_FILE_ENV: &str = "H_AGENT_SESSION_LEASE_STATE_FILE";
const USAGE: &str = "usage: h-agent-lease-coordinator [--bind <host:port>] [--advertise <url>]
  [--peers <url,url,...>] [--state-file <path>] [--join] [--help]

Environment:
  H_AGENT_SESSION_LEASE_TOKEN       optional bearer token required from clients
  H_AGENT_SESSION_LEASE_STATE_FILE  optional state file when --state-file is omitted

Peers:
  --peers turns on replicated mode; each peer is another coordinator's base URL
  (for example http://10.0.0.11:8790). Use --advertise when --bind is wildcard.
  --join starts a new node as a non-voting joiner until a leader adds it with
  POST /raft/membership and replicates committed state to it.

";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut bind = DEFAULT_BIND.to_string();
    let mut advertise: Option<String> = None;
    let mut peers: Option<Vec<String>> = None;
    let mut join = false;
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
            "--advertise" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("h-agent-lease-coordinator: --advertise needs a URL");
                    std::process::exit(2);
                };
                if value.trim().is_empty() {
                    eprintln!("h-agent-lease-coordinator: --advertise must not be empty");
                    std::process::exit(2);
                }
                advertise = Some(value.trim().trim_end_matches('/').to_string());
            }
            "--peers" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!(
                        "h-agent-lease-coordinator: --peers needs a comma-separated URL list"
                    );
                    std::process::exit(2);
                };
                let list: Vec<String> = value
                    .split(',')
                    .map(|item| item.trim().trim_end_matches('/').to_string())
                    .filter(|item| !item.is_empty())
                    .collect();
                if list.is_empty() {
                    eprintln!("h-agent-lease-coordinator: --peers must list at least one peer URL");
                    std::process::exit(2);
                }
                peers = Some(list);
            }
            "--join" => {
                join = true;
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
    if advertise.is_some() && peers.is_none() {
        eprintln!("h-agent-lease-coordinator: --advertise requires --peers");
        std::process::exit(2);
    }
    if join && peers.is_none() {
        eprintln!("h-agent-lease-coordinator: --join requires --peers");
        std::process::exit(2);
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
        .unwrap_or_else(|_| bind.clone());
    let _ = writeln!(
        std::io::stderr(),
        "lease coordinator listening on http://{address}"
    );
    let coordinator = match peers {
        Some(peers) => {
            let id = match advertise {
                Some(advertise) => advertise,
                None if bind.starts_with("0.0.0.0") || bind.starts_with("[::]") => {
                    eprintln!(
                        "h-agent-lease-coordinator: --advertise is required with --peers when --bind is wildcard"
                    );
                    std::process::exit(2);
                }
                None => format!("http://{address}"),
            };
            let coordinator = if join {
                LeaseCoordinator::with_cluster_joining(
                    state_file.map(std::path::PathBuf::from),
                    id,
                    peers,
                    token.clone(),
                )
            } else {
                LeaseCoordinator::with_cluster(
                    state_file.map(std::path::PathBuf::from),
                    id,
                    peers,
                    token.clone(),
                )
            };
            match coordinator {
                Ok(coordinator) => coordinator,
                Err(error) => {
                    eprintln!("h-agent-lease-coordinator: {}", error.message());
                    std::process::exit(1);
                }
            }
        }
        None => match state_file {
            Some(path) => match LeaseCoordinator::with_state_file(&path) {
                Ok(coordinator) => coordinator,
                Err(error) => {
                    eprintln!("h-agent-lease-coordinator: {}", error.message());
                    std::process::exit(1);
                }
            },
            None => LeaseCoordinator::new(),
        },
    };
    if let Err(error) = serve_lease_http(listener, Arc::new(coordinator), token, None) {
        eprintln!("h-agent-lease-coordinator: server stopped: {error}");
        std::process::exit(1);
    }
}
