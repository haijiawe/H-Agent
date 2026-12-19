//! `h-agent mcp`: the MCP servers in `config.json`, and the off switch.
//!
//! The runtime reads `mcp.servers` and dials every usable entry. This command
//! exists because an entry an operator wants to keep but not run had only one
//! option: delete it and retype it later. `disabled: true` keeps the command
//! and the headers, and `Config::usable_mcp_servers` skips it.
//!
//! Writes take the same cross-process lock `provideradmin` uses and replace the
//! file atomically, validating it with the loader the next process will use.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use h_agent_config::MCPServerConfig;
use serde_json::{json, Value};

use crate::configio::{config_path, patch_root};

use h_agent_server::control_route::{
    McpEntry, McpOAuthStatus, McpProbeReply, McpReport, McpTool, McpUpdateRequest, MutationReply,
};

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

pub const USAGE: &str = "usage: h-agent mcp <command> [flags]

List, install, enable or disable the MCP servers in config.json. `disabled` keeps
an entry in the file without starting it.

commands:
  list                 every configured server and whether it is enabled
  enable <name>        set disabled=false
  disable <name>       set disabled=true
  install              add one server (fails on a duplicate name)
  import               import servers from another coding tool's user config
  update <name>        replace the editable fields of one server
  remove <name>        delete the entry

oauth:
  h-agent mcp login <server> [--no-browser|--manual]  authorize one HTTP server
  status <server>      whether a token is stored
  logout <server>      delete the stored token

flags:
  --json               machine-readable output
  --name <name>        server name (also a positional for enable/disable/update/remove)
  --new-name <name>    move an existing entry to a new key (update only)
  --command <program>  stdio program; may be repeated, first is argv[0]
  --arg <value>        one stdio argument; may be repeated
  --url <url>          http endpoint
  --transport <t>      stdio or http (inferred when omitted)
  --env <K=V>          one stdio environment pair; may be repeated
  --header <K=V>       one http header; may be repeated
  --timeout-ms <n>     one-call timeout; zero means the package default
  --from <tool>        import source: codex, claude-code, kimi-code, zcode,
                       antigravity; repeatable (default: all)
  --dry-run            list what import would add without writing
  -h, --help           this message

exit codes: 0 ok, 1 failure, 2 usage
";

const VALUE_FLAGS: &[&str] = &[
    "name",
    "new-name",
    "command",
    "arg",
    "url",
    "transport",
    "env",
    "header",
    "timeout-ms",
    "from",
];

#[derive(Debug, Default)]
struct Options {
    json: bool,
    name: String,
    new_name: String,
    commands: Vec<String>,
    args: Vec<String>,
    url: String,
    transport: String,
    env: Vec<String>,
    headers: Vec<String>,
    timeout_ms: i32,
    from: Vec<String>,
    dry_run: bool,
    positionals: Vec<String>,
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let reordered = crate::reorder_flags(args, VALUE_FLAGS);
    let Some(command) = crate::command_after_flags(&reordered, VALUE_FLAGS) else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    };
    let opt = match parse(&reordered, stderr) {
        Ok(opt) => opt,
        Err(code) => return code,
    };
    match command.as_str() {
        "list" => list(opt.json, stdout, stderr),
        "enable" => set_enabled(false, &opt, &reordered, stdout, stderr),
        "disable" => set_enabled(true, &opt, &reordered, stdout, stderr),
        "install" => install(&opt, stdout, stderr),
        "import" => import_command(&opt, stdout, stderr),
        "update" => update_command(&opt, &reordered, stdout, stderr),
        "remove" => remove(&opt, &reordered, stdout, stderr),
        other => {
            let _ = writeln!(stderr, "h-agent mcp: unknown command {other:?}\n\n{USAGE}");
            EXIT_USAGE
        }
    }
}

fn parse(args: &[String], stderr: &mut dyn Write) -> std::result::Result<Options, i32> {
    let mut opt = Options::default();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !arg.starts_with('-') {
            opt.positionals.push(arg.clone());
            i += 1;
            continue;
        }
        let name = arg.trim_start_matches('-');
        let (name, inline) = match name.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (name.to_string(), None),
        };
        let mut take = |index: &mut usize| -> std::result::Result<String, i32> {
            match inline.clone() {
                Some(value) => Ok(value),
                None => {
                    *index += 1;
                    match args.get(*index) {
                        Some(value) => Ok(value.clone()),
                        None => {
                            let _ = writeln!(stderr, "h-agent mcp: --{name} needs a value");
                            Err(EXIT_USAGE)
                        }
                    }
                }
            }
        };
        match name.as_str() {
            "json" if inline.is_none() => opt.json = true,
            "name" => opt.name = take(&mut i)?,
            "new-name" => opt.new_name = take(&mut i)?,
            "command" => opt.commands.push(take(&mut i)?),
            "arg" => opt.args.push(take(&mut i)?),
            "url" => opt.url = take(&mut i)?,
            "transport" => opt.transport = take(&mut i)?,
            "env" => opt.env.push(take(&mut i)?),
            "header" => opt.headers.push(take(&mut i)?),
            "from" => opt.from.push(take(&mut i)?),
            "dry-run" if inline.is_none() => opt.dry_run = true,
            "timeout-ms" => {
                let value = take(&mut i)?;
                opt.timeout_ms = value.parse().map_err(|_| {
                    let _ = writeln!(stderr, "h-agent mcp: --timeout-ms needs a number");
                    EXIT_USAGE
                })?;
            }
            other => {
                let _ = writeln!(stderr, "h-agent mcp: unknown flag --{other}");
                return Err(EXIT_USAGE);
            }
        }
        i += 1;
    }
    Ok(opt)
}

fn server_name<'a>(opt: &'a Options, args: &'a [String]) -> Option<&'a str> {
    if !opt.name.trim().is_empty() {
        return Some(opt.name.trim());
    }
    let command = args
        .iter()
        .find(|arg| matches!(arg.as_str(), "enable" | "disable" | "update" | "remove"))?;
    let mut saw = false;
    for arg in args {
        if arg == command {
            saw = true;
            continue;
        }
        if saw && !arg.starts_with('-') {
            return Some(arg.as_str());
        }
    }
    None
}

fn list(json: bool, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    match catalog() {
        Ok(report) => {
            if json {
                crate::write_json(stdout, stderr, "mcp list", &report)
            } else if report.servers.is_empty() {
                let _ = writeln!(stdout, "no MCP servers configured");
                EXIT_OK
            } else {
                let _ = writeln!(stdout, "name\tenabled\ttransport\ttarget");
                for server in report.servers {
                    let target = if server.url.is_empty() {
                        server.command.join(" ")
                    } else {
                        server.url
                    };
                    let _ = writeln!(
                        stdout,
                        "{}\t{}\t{}\t{}",
                        server.name,
                        if server.enabled { "yes" } else { "no" },
                        server.transport,
                        target
                    );
                }
                EXIT_OK
            }
        }
        Err(message) => {
            let _ = writeln!(stderr, "h-agent mcp: {message}");
            EXIT_FAILURE
        }
    }
}

/// The list the settings page renders. An entry that is structurally broken is
/// still listed with `complete:false`: it is in the file, and hiding it would
/// make the file and the panel disagree.
pub fn catalog() -> std::result::Result<McpReport, String> {
    let path = config_path()?;
    let cfg = h_agent_config::Config::load(&path).map_err(|error| error.message().to_string())?;
    let problems = cfg.mcp_warnings();
    let servers = cfg
        .mcp
        .servers
        .iter()
        .map(|server| McpEntry {
            name: server.name.clone(),
            transport: server.effective_transport().to_string(),
            command: server.command.clone(),
            url: server.url.clone(),
            env: server.env.clone(),
            headers: server.headers.clone(),
            timeout_ms: server.timeout_ms,
            oauth: server.oauth.is_some(),
            enabled: !server.disabled,
            complete: !server.command.is_empty() || !server.url.trim().is_empty(),
            problem: problems
                .iter()
                .find(|line| line.contains(&format!("({:?})", server.name)))
                .cloned()
                .unwrap_or_default(),
        })
        .collect();
    Ok(McpReport { servers })
}

/// Probe one server for real: dial, initialize, tools/list, close. A malformed
/// command or a refused handshake must be visible as `ok: false`, never as the
/// static "configuration complete" bit the list uses.
pub fn probe(name: &str) -> std::result::Result<McpProbeReply, String> {
    let path = config_path()?;
    let cfg = h_agent_config::Config::load(&path).map_err(|error| error.message().to_string())?;
    let server = cfg
        .mcp
        .servers
        .iter()
        .find(|server| server.name == name)
        .ok_or_else(|| format!("no MCP server named {name:?}"))?;
    let started = Instant::now();
    if server.disabled {
        return Ok(McpProbeReply {
            name: name.to_string(),
            ok: false,
            status: "disabled".to_string(),
            error: "server is disabled; enable it before probing".to_string(),
            elapsed_ms: started.elapsed().as_millis() as u64,
            ..McpProbeReply::default()
        });
    }
    let transport = match server.effective_transport() {
        "stdio" => h_agent_mcp::Transport::Stdio,
        "http" => h_agent_mcp::Transport::Http,
        _ => {
            return Ok(McpProbeReply {
                name: name.to_string(),
                ok: false,
                status: "unconfigured".to_string(),
                error: "set either a command or a URL".to_string(),
                elapsed_ms: started.elapsed().as_millis() as u64,
                ..McpProbeReply::default()
            })
        }
    };
    let mut headers: Vec<String> = server
        .headers
        .iter()
        .map(|(key, value)| format!("{key}: {value}"))
        .collect();
    if let Some(oauth) = server.oauth.as_ref() {
        match super::mcp_oauth::access_token(
            oauth,
            &server.name,
            &cfg.data_dir,
            cfg.ca_file.as_deref(),
        ) {
            Ok(token) => {
                headers.retain(|header| !header.to_ascii_lowercase().starts_with("authorization:"));
                headers.push(format!("Authorization: Bearer {token}"));
            }
            Err(error) => {
                return Ok(McpProbeReply {
                    name: name.to_string(),
                    ok: false,
                    status: "unauthorized".to_string(),
                    error,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    ..McpProbeReply::default()
                })
            }
        }
    }
    let spec = h_agent_mcp::Server {
        name: server.name.clone(),
        transport,
        command: server.command.clone(),
        env: server.env.clone(),
        url: server.url.clone(),
        headers,
        timeout_ms: if server.timeout_ms > 0 {
            server.timeout_ms as u64
        } else {
            0
        },
        reconnect: Default::default(),
    };
    let mut client = match h_agent_mcp::dial(&spec, Arc::new(h_agent_mcp::NoopLogger)) {
        Ok(client) => client,
        Err(error) => {
            return Ok(McpProbeReply {
                name: name.to_string(),
                ok: false,
                status: "error".to_string(),
                error: error.to_string(),
                elapsed_ms: started.elapsed().as_millis() as u64,
                ..McpProbeReply::default()
            })
        }
    };
    let info = match client.initialize() {
        Ok(info) => info,
        Err(error) => {
            let _ = client.close();
            return Ok(McpProbeReply {
                name: name.to_string(),
                ok: false,
                status: "error".to_string(),
                error: format!("initialize: {error}"),
                elapsed_ms: started.elapsed().as_millis() as u64,
                ..McpProbeReply::default()
            });
        }
    };
    let tools = match client.tools() {
        Ok(tools) => tools,
        Err(error) => {
            let _ = client.close();
            return Ok(McpProbeReply {
                name: name.to_string(),
                ok: false,
                status: "error".to_string(),
                server_name: info.name,
                server_version: info.version,
                error: format!("tools/list: {error}"),
                elapsed_ms: started.elapsed().as_millis() as u64,
                ..McpProbeReply::default()
            });
        }
    };
    let _ = client.close();
    Ok(McpProbeReply {
        name: name.to_string(),
        ok: true,
        status: "connected".to_string(),
        server_name: info.name,
        server_version: info.version,
        error: String::new(),
        tools: tools
            .into_iter()
            .map(|tool| McpTool {
                name: tool.name,
                description: tool.description,
            })
            .collect(),
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

fn server_with_oauth(
    name: &str,
) -> std::result::Result<(h_agent_config::Config, MCPServerConfig), String> {
    let path = config_path()?;
    let cfg = h_agent_config::Config::load(&path).map_err(|error| error.message().to_string())?;
    let server = cfg
        .mcp
        .servers
        .iter()
        .find(|server| server.name == name)
        .cloned()
        .ok_or_else(|| format!("no MCP server named {name:?}"))?;
    Ok((cfg, server))
}

/// Whether the optional OAuth section has a stored token and when it expires.
/// This reads the token file, not `config.json`, so it works after a CLI login
/// and after a browser login started from the settings page.
pub fn oauth_status(name: &str) -> std::result::Result<McpOAuthStatus, String> {
    let (cfg, server) = server_with_oauth(name)?;
    let Some(oauth) = server.oauth.as_ref() else {
        return Ok(McpOAuthStatus {
            name: name.to_string(),
            configured: false,
            ..McpOAuthStatus::default()
        });
    };
    let token_path = super::mcp_oauth::token_path(oauth, name, &cfg.data_dir);
    let status = match super::mcp_oauth::read_token(oauth, name, &cfg.data_dir) {
        Ok(Some(token)) => McpOAuthStatus {
            name: name.to_string(),
            configured: true,
            authorized: !token.access_token.trim().is_empty(),
            expires_at: token.expires_at,
            token_path: token_path.to_string_lossy().into_owned(),
            error: String::new(),
        },
        Ok(None) => McpOAuthStatus {
            name: name.to_string(),
            configured: true,
            token_path: token_path.to_string_lossy().into_owned(),
            ..McpOAuthStatus::default()
        },
        Err(error) => McpOAuthStatus {
            name: name.to_string(),
            configured: true,
            token_path: token_path.to_string_lossy().into_owned(),
            error,
            ..McpOAuthStatus::default()
        },
    };
    Ok(status)
}

/// Start `mcp login` without blocking the HTTP request. The browser opens from
/// the worker thread and the settings page polls `oauth_status` afterwards.
///
/// Two logins for one server would race for the same loopback callback port and
/// write the same token file. The second click is refused while the first
/// thread is alive; the set is process-local, which is the same lifetime as
/// the browser flow it guards.
pub fn start_oauth(name: &str) -> std::result::Result<MutationReply, String> {
    let (_, server) = server_with_oauth(name)?;
    if server.oauth.is_none() {
        return Err("this server has no oauth section; add one in config.json first".to_string());
    }
    let logins = OAUTH_LOGINS.get_or_init(|| Mutex::new(BTreeSet::new()));
    {
        let mut set = logins
            .lock()
            .map_err(|_| "OAuth login registry is poisoned")?;
        if !set.insert(name.to_string()) {
            return Err(format!(
                "an OAuth login is already running for {name}; finish it or wait for it to expire"
            ));
        }
    }
    let thread_name = name.to_string();
    let spawned = std::thread::Builder::new()
        .name("agent-mcp-oauth".to_string())
        .spawn(move || {
            let _ = super::mcp_oauth::login_server(&thread_name);
            if let Some(logins) = OAUTH_LOGINS.get() {
                if let Ok(mut set) = logins.lock() {
                    set.remove(&thread_name);
                }
            }
        });
    if let Err(error) = spawned {
        if let Some(logins) = OAUTH_LOGINS.get() {
            if let Ok(mut set) = logins.lock() {
                set.remove(name);
            }
        }
        return Err(format!("could not start the OAuth worker: {error}"));
    }
    Ok(MutationReply {
        name: name.to_string(),
        enabled: true,
        message: "browser login started; finish authorization, then refresh the status".to_string(),
    })
}

static OAUTH_LOGINS: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();

pub fn logout_oauth(name: &str) -> std::result::Result<McpOAuthStatus, String> {
    let (cfg, server) = server_with_oauth(name)?;
    let Some(oauth) = server.oauth.as_ref() else {
        return Err("this server has no oauth section".to_string());
    };
    let token_path = super::mcp_oauth::token_path(oauth, name, &cfg.data_dir);
    super::mcp_oauth::remove_token(&token_path)?;
    oauth_status(name)
}

fn set_enabled(
    disabled: bool,
    opt: &Options,
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(name) = server_name(opt, args).map(str::to_string) else {
        let _ = writeln!(stderr, "h-agent mcp: enable/disable needs a server name");
        return EXIT_USAGE;
    };
    match patch_server(&name, |entry| {
        entry.insert("disabled".to_string(), Value::Bool(disabled));
        Ok(true)
    }) {
        Ok(()) => {
            let _ = writeln!(
                stdout,
                "{} {name}",
                if disabled { "disabled" } else { "enabled" }
            );
            EXIT_OK
        }
        Err(message) => {
            let _ = writeln!(stderr, "h-agent mcp: {message}");
            EXIT_FAILURE
        }
    }
}

fn install(opt: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let name = opt.name.trim();
    if name.is_empty() {
        let _ = writeln!(stderr, "h-agent mcp: install needs --name");
        return EXIT_USAGE;
    }
    let mut command: Vec<String> = opt.commands.clone();
    command.extend(opt.args.iter().cloned());
    if command.is_empty() && opt.url.trim().is_empty() {
        let _ = writeln!(stderr, "h-agent mcp: install needs --command or --url");
        return EXIT_USAGE;
    }
    let mut env = Vec::new();
    for pair in &opt.env {
        if !pair.contains('=') {
            let _ = writeln!(stderr, "h-agent mcp: --env needs K=V, got {pair:?}");
            return EXIT_USAGE;
        }
        env.push(pair.clone());
    }
    let mut headers = BTreeMap::new();
    for pair in &opt.headers {
        let Some((key, value)) = pair.split_once('=') else {
            let _ = writeln!(stderr, "h-agent mcp: --header needs K=V, got {pair:?}");
            return EXIT_USAGE;
        };
        headers.insert(key.trim().to_string(), value.trim().to_string());
    }
    let entry = MCPServerConfig {
        name: name.to_string(),
        transport: opt.transport.trim().to_string(),
        command,
        env,
        url: opt.url.trim().to_string(),
        headers,
        timeout_ms: opt.timeout_ms,
        oauth: None,
        disabled: false,
    };
    match patch_root(|root| {
        let servers = servers_array(root)?;
        if servers
            .iter()
            .any(|server| server.get("name").and_then(Value::as_str) == Some(name))
        {
            return Err(format!("an MCP server named {name:?} already exists"));
        }
        servers.push(serde_json::to_value(&entry).map_err(|error| error.to_string())?);
        Ok(())
    }) {
        Ok(()) => {
            let _ = writeln!(stdout, "installed {name}");
            EXIT_OK
        }
        Err(message) => {
            let _ = writeln!(stderr, "h-agent mcp: {message}");
            EXIT_FAILURE
        }
    }
}

fn import_command(opt: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    use h_agent_server::control_route::McpImportScan;

    let scan = crate::mcp_import::scan_sources();
    let known: Vec<&str> = scan
        .sources
        .iter()
        .map(|source| source.kind.as_str())
        .collect();
    let requested: Vec<String> = if opt.from.is_empty() {
        known.iter().map(|kind| (*kind).to_string()).collect()
    } else {
        opt.from
            .iter()
            .map(|kind| kind.trim().to_ascii_lowercase())
            .collect()
    };
    let explicit = !opt.from.is_empty();
    let mut selected_sources = Vec::new();
    let mut usage_error = false;
    for kind in &requested {
        match scan.sources.iter().find(|source| &source.kind == kind) {
            Some(source) => selected_sources.push(source.clone()),
            None => {
                let _ = writeln!(
                    stderr,
                    "h-agent mcp: unknown import source {kind:?}; expected one of {}",
                    known.join(", ")
                );
                usage_error = true;
            }
        }
    }
    if usage_error {
        return EXIT_USAGE;
    }
    if opt.dry_run {
        let filtered = McpImportScan {
            sources: selected_sources,
        };
        if opt.json {
            let code = crate::write_json(stdout, stderr, "mcp import", &filtered);
            if code != EXIT_OK {
                return code;
            }
        } else {
            for source in &filtered.sources {
                let _ = writeln!(stdout, "{} ({})", source.label, source.path);
                if source.state == "missing" {
                    let _ = writeln!(stdout, "  config not found");
                    continue;
                }
                if source.state != "read" {
                    let _ = writeln!(stdout, "  unreadable: {}", source.error);
                    continue;
                }
                if source.servers.is_empty() {
                    let _ = writeln!(stdout, "  no MCP servers");
                }
                for server in &source.servers {
                    let target = if server.url.is_empty() {
                        server.command.join(" ")
                    } else {
                        server.url.clone()
                    };
                    let state = if server.blocked {
                        format!("blocked: {}", server.reason)
                    } else if server.disabled {
                        "disabled in source".to_string()
                    } else {
                        "ready".to_string()
                    };
                    let _ = writeln!(
                        stdout,
                        "  {} [{}] {}",
                        server.name, server.transport, target
                    );
                    let _ = writeln!(stdout, "    {state}");
                }
            }
        }
        return EXIT_OK;
    }

    let mut replies: Vec<serde_json::Value> = Vec::new();
    let mut had_error = false;
    let mut total_imported = 0usize;
    let mut total_skipped = 0usize;
    for source in &selected_sources {
        if source.state == "missing" {
            if explicit {
                let _ = writeln!(
                    stderr,
                    "h-agent mcp: {} config not found at {}",
                    source.label, source.path
                );
                had_error = true;
            } else {
                let _ = writeln!(stdout, "{}: config not found, skipped", source.label);
            }
            continue;
        }
        if source.state != "read" {
            let _ = writeln!(
                stderr,
                "h-agent mcp: {} config at {} could not be read ({})",
                source.label, source.path, source.error
            );
            had_error = true;
            continue;
        }
        let ids: Vec<String> = source
            .servers
            .iter()
            .filter(|server| !server.blocked && !server.disabled)
            .map(|server| server.id.clone())
            .collect();
        if ids.is_empty() {
            let _ = writeln!(stdout, "{}: nothing to import", source.label);
            continue;
        }
        match crate::mcp_import::import_selected(&h_agent_server::control_route::McpImportRequest {
            from: source.kind.clone(),
            ids,
        }) {
            Ok(reply) => {
                total_imported += reply.imported.len();
                total_skipped += reply.skipped.len();
                if opt.json {
                    replies.push(serde_json::json!({
                        "kind": source.kind,
                        "label": source.label,
                        "message": reply.message,
                        "imported": reply.imported,
                        "skipped": reply.skipped,
                    }));
                } else {
                    let _ = writeln!(stdout, "{}: {}", source.label, reply.message);
                    for name in &reply.imported {
                        let _ = writeln!(stdout, "  imported {name}");
                    }
                    for skipped in &reply.skipped {
                        let _ = writeln!(stdout, "  skipped {}: {}", skipped.name, skipped.reason);
                    }
                }
            }
            Err(message) => {
                let _ = writeln!(stderr, "h-agent mcp: {}: {message}", source.label);
                had_error = true;
            }
        }
    }
    if opt.json {
        let summary = serde_json::json!({
            "sources": replies,
            "imported": total_imported,
            "skipped": total_skipped,
        });
        let code = crate::write_json(stdout, stderr, "mcp import", &summary);
        if code != EXIT_OK {
            return code;
        }
    } else {
        let _ = writeln!(
            stdout,
            "imported {total_imported} server(s), skipped {total_skipped}"
        );
    }
    if had_error {
        EXIT_FAILURE
    } else {
        EXIT_OK
    }
}

fn remove(opt: &Options, args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(name) = server_name(opt, args).map(str::to_string) else {
        let _ = writeln!(stderr, "h-agent mcp: remove needs a server name");
        return EXIT_USAGE;
    };
    match patch_root(|root| {
        let servers = servers_array(root)?;
        let before = servers.len();
        servers.retain(|server| server.get("name").and_then(Value::as_str) != Some(name.as_str()));
        if servers.len() == before {
            return Err(format!("no MCP server named {name:?}"));
        }
        Ok(())
    }) {
        Ok(()) => {
            let _ = writeln!(stdout, "removed {name}");
            EXIT_OK
        }
        Err(message) => {
            let _ = writeln!(stderr, "h-agent mcp: {message}");
            EXIT_FAILURE
        }
    }
}

/// Replace the editable fields of one server, optionally moving its key.
/// `disabled` and `oauth` are deliberately untouched: the settings panel can
/// turn a server off, but it cannot silently drop a credential or a disabled
/// state while saving a form.
pub fn update(request: &McpUpdateRequest) -> std::result::Result<MutationReply, String> {
    let name = request.name.trim();
    if name.is_empty() {
        return Err("an MCP server needs a name".to_string());
    }
    let new_name = request.new_name.trim();
    if !new_name.is_empty() && new_name != name {
        validate_mcp_name(new_name)?;
    }
    let transport = request.transport.trim();
    if !matches!(transport, "" | "stdio" | "http") {
        return Err(format!(
            "transport must be stdio or http, got {transport:?}"
        ));
    }
    let mut command: Vec<String> = request.command.clone();
    command.retain(|part| !part.trim().is_empty());
    if command.is_empty() && request.url.trim().is_empty() {
        return Err("a server needs a command or a url".to_string());
    }
    if request.timeout_ms < 0 {
        return Err("timeout must not be negative".to_string());
    }
    for pair in &request.env {
        let Some((key, _)) = pair.split_once('=') else {
            return Err(format!("environment entries need K=V, got {pair:?}"));
        };
        if key.trim().is_empty() {
            return Err("environment entries need a key".to_string());
        }
    }
    if request.headers.iter().any(|(key, _)| key.trim().is_empty()) {
        return Err("header names must not be empty".to_string());
    }

    let mut enabled = true;
    let final_name = if new_name.is_empty() || new_name == name {
        name.to_string()
    } else {
        new_name.to_string()
    };
    patch_root(|root| {
        let servers = servers_array(root)?;
        let Some(index) = servers
            .iter()
            .position(|server| server.get("name").and_then(Value::as_str) == Some(name))
        else {
            return Err(format!("no MCP server named {name:?}"));
        };
        if final_name != name
            && servers.iter().any(|server| {
                server.get("name").and_then(Value::as_str) == Some(final_name.as_str())
            })
        {
            return Err(format!("an MCP server named {final_name:?} already exists"));
        }
        let Some(entry) = servers[index].as_object_mut() else {
            return Err(format!("mcp server {name:?} is not an object"));
        };
        enabled = !entry
            .get("disabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if final_name != name {
            entry.insert("name".to_string(), Value::String(final_name.clone()));
        }
        apply_editable_fields(entry, request, transport, &command)
    })?;
    let action = if final_name == name {
        format!("updated {name}")
    } else {
        format!("renamed {name} to {final_name}")
    };
    Ok(mutation(&final_name, enabled, &action))
}

fn validate_mcp_name(name: &str) -> std::result::Result<(), String> {
    if name.len() > 128 {
        return Err("an MCP server name is limited to 128 characters".to_string());
    }
    if name.chars().any(|ch| (ch as u32) < 0x20 || ch == '\u{7f}') {
        return Err("an MCP server name cannot contain control characters".to_string());
    }
    Ok(())
}

fn apply_editable_fields(
    entry: &mut serde_json::Map<String, Value>,
    request: &McpUpdateRequest,
    transport: &str,
    command: &[String],
) -> std::result::Result<(), String> {
    set_or_remove(entry, "transport", Value::String(transport.to_string()));
    set_or_remove(
        entry,
        "command",
        Value::Array(command.iter().cloned().map(Value::String).collect()),
    );
    set_or_remove(entry, "url", Value::String(request.url.trim().to_string()));
    set_or_remove(
        entry,
        "env",
        Value::Array(request.env.iter().cloned().map(Value::String).collect()),
    );
    set_or_remove(
        entry,
        "headers",
        serde_json::to_value(&request.headers).map_err(|error| error.to_string())?,
    );
    set_or_remove(entry, "timeoutMs", Value::Number(request.timeout_ms.into()));
    Ok(())
}

/// Write one field, or remove it when it carries the config's default. The
/// config loader treats an absent field and an empty value the same way; not
/// writing empty keys keeps the file readable after a form round trip.
fn set_or_remove(entry: &mut serde_json::Map<String, Value>, key: &str, value: Value) {
    let empty = match &value {
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(items) => items.is_empty(),
        Value::Number(number) => number.as_i64() == Some(0),
        _ => false,
    };
    if empty {
        entry.remove(key);
    } else {
        entry.insert(key.to_string(), value);
    }
}

fn update_command(
    opt: &Options,
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(name) = server_name(opt, args).map(str::to_string) else {
        let _ = writeln!(stderr, "h-agent mcp: update needs a server name");
        return EXIT_USAGE;
    };
    let mut command = opt.commands.clone();
    command.extend(opt.args.iter().cloned());
    let Some(env) = parse_env(&opt.env, stderr) else {
        return EXIT_USAGE;
    };
    let Some(headers) = parse_headers(&opt.headers, stderr) else {
        return EXIT_USAGE;
    };
    let request = McpUpdateRequest {
        name,
        new_name: opt.new_name.trim().to_string(),
        transport: opt.transport.clone(),
        command,
        url: opt.url.clone(),
        env,
        headers,
        timeout_ms: opt.timeout_ms,
    };
    match update(&request) {
        Ok(reply) => {
            let _ = writeln!(stdout, "{}", reply.message);
            EXIT_OK
        }
        Err(message) => {
            let _ = writeln!(stderr, "h-agent mcp: {message}");
            EXIT_FAILURE
        }
    }
}

fn parse_env(pairs: &[String], stderr: &mut dyn Write) -> Option<Vec<String>> {
    for pair in pairs {
        if !pair.contains('=') {
            let _ = writeln!(stderr, "h-agent mcp: --env needs K=V, got {pair:?}");
            return None;
        }
    }
    Some(pairs.to_vec())
}

fn parse_headers(
    pairs: &[String],
    stderr: &mut dyn Write,
) -> Option<std::collections::BTreeMap<String, String>> {
    let mut headers = std::collections::BTreeMap::new();
    for pair in pairs {
        let Some((key, value)) = pair.split_once('=') else {
            let _ = writeln!(stderr, "h-agent mcp: --header needs K=V, got {pair:?}");
            return None;
        };
        headers.insert(key.trim().to_string(), value.trim().to_string());
    }
    Some(headers)
}

fn servers_array(root: &mut Value) -> std::result::Result<&mut Vec<Value>, String> {
    let object = root
        .as_object_mut()
        .ok_or_else(|| "config.json is not an object".to_string())?;
    let mcp = object.entry("mcp".to_string()).or_insert_with(|| json!({}));
    if !mcp.is_object() {
        return Err("config.json: mcp is not an object".to_string());
    }
    let servers = mcp
        .as_object_mut()
        .expect("checked object")
        .entry("servers".to_string())
        .or_insert_with(|| json!([]));
    servers
        .as_array_mut()
        .ok_or_else(|| "config.json: mcp.servers is not an array".to_string())
}

fn patch_server(
    name: &str,
    edit: impl FnOnce(&mut serde_json::Map<String, Value>) -> std::result::Result<bool, String>,
) -> std::result::Result<(), String> {
    patch_root(|root| {
        let servers = servers_array(root)?;
        let Some(entry) = servers
            .iter_mut()
            .find(|server| server.get("name").and_then(Value::as_str) == Some(name))
        else {
            return Err(format!("no MCP server named {name:?}"));
        };
        let object = entry
            .as_object_mut()
            .ok_or_else(|| format!("mcp server {name:?} is not an object"))?;
        if !edit(object)? {
            return Err(format!("no change for {name:?}"));
        }
        Ok(())
    })
}

/// Kept so `MutationReply` is constructed in one place if a caller needs it.
pub fn mutation(name: &str, enabled: bool, message: &str) -> MutationReply {
    MutationReply {
        name: name.to_string(),
        enabled,
        message: message.to_string(),
    }
}
