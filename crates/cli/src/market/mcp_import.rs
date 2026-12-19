//! Import MCP server entries from the user configuration of other coding
//! agents (Codex, Claude Code, Kimi Code, ZCode and Antigravity).
//!
//! Only the portable part of an entry is imported: the server name, transport,
//! command line or URL, and a disabled marker. Environment variables, headers,
//! tokens and OAuth settings stay in the source tool; credentials are never
//! copied into `config.json`. Entries that need fields H-Agent does not model
//! (a working directory, a non-local executor, a template expression) are
//! reported as blocked instead of being silently changed.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use h_agent_config::MCPServerConfig;
use serde_json::{json, Map, Value};

use h_agent_server::control_route::{
    McpImportCandidate, McpImportReply, McpImportRequest, McpImportScan, McpImportSkip,
    McpImportSource,
};

use crate::configio::patch_root;

type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Codex,
    ClaudeCode,
    KimiCode,
    Zcode,
    Antigravity,
}

impl Kind {
    const ALL: [Kind; 5] = [
        Kind::Codex,
        Kind::ClaudeCode,
        Kind::KimiCode,
        Kind::Zcode,
        Kind::Antigravity,
    ];

    fn id(self) -> &'static str {
        match self {
            Kind::Codex => "codex",
            Kind::ClaudeCode => "claude-code",
            Kind::KimiCode => "kimi-code",
            Kind::Zcode => "zcode",
            Kind::Antigravity => "antigravity",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Kind::Codex => "Codex",
            Kind::ClaudeCode => "Claude Code",
            Kind::KimiCode => "Kimi Code",
            Kind::Zcode => "ZCode",
            Kind::Antigravity => "Antigravity",
        }
    }

    fn locate(self, env: Env<'_>, home: &Path) -> PathBuf {
        match self {
            Kind::Codex => file_in(env("CODEX_HOME"), &home.join(".codex"), "config.toml"),
            Kind::ClaudeCode => file_in(env("CLAUDE_CONFIG_DIR"), home, ".claude.json"),
            Kind::KimiCode => file_in(env("KIMI_CODE_HOME"), &home.join(".kimi-code"), "mcp.json"),
            Kind::Zcode => user_home(env, home)
                .join(".zcode")
                .join("cli")
                .join("config.json"),
            Kind::Antigravity => user_home(env, home)
                .join(".gemini")
                .join("config")
                .join("mcp_config.json"),
        }
    }
}

fn file_in(named: Option<String>, fallback: &Path, file: &str) -> PathBuf {
    match named {
        Some(value) if !value.trim().is_empty() => PathBuf::from(value.trim()).join(file),
        _ => fallback.join(file),
    }
}

fn user_home(env: Env<'_>, fallback: &Path) -> PathBuf {
    env("HOME")
        .filter(|value| !value.trim().is_empty())
        .or_else(|| env("USERPROFILE").filter(|value| !value.trim().is_empty()))
        .map(PathBuf::from)
        .unwrap_or_else(|| fallback.to_path_buf())
}

/// One server as a source adapter read it, before H-Agent's own validation.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    name: String,
    project: String,
    disabled: bool,
    transport: String,
    command: Vec<String>,
    url: String,
    blocked: Option<String>,
}

impl Found {
    fn stdio(name: &str, command: String, args: Vec<String>) -> Self {
        let mut command_line = vec![command];
        command_line.extend(args);
        Found {
            name: name.to_string(),
            project: String::new(),
            disabled: false,
            transport: "stdio".to_string(),
            command: command_line,
            url: String::new(),
            blocked: None,
        }
    }

    fn http(name: &str, url: String) -> Self {
        Found {
            name: name.to_string(),
            project: String::new(),
            disabled: false,
            transport: "http".to_string(),
            command: Vec::new(),
            url,
            blocked: None,
        }
    }

    fn blocked(name: &str, reason: impl Into<String>) -> Self {
        Found {
            name: name.to_string(),
            project: String::new(),
            disabled: false,
            transport: String::new(),
            command: Vec::new(),
            url: String::new(),
            blocked: Some(reason.into()),
        }
    }

    fn with_project(mut self, project: &str) -> Self {
        self.project = project.to_string();
        self
    }

    fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

/// The sources a scan reads, each paired with what reading it produced.
pub fn scan_sources() -> McpImportScan {
    let inherited = |name: &str| std::env::var(name).ok();
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default();
    scan_sources_with(&inherited, &home)
}

/// The testable core of [`scan_sources`], with the environment and home
/// directory supplied by the caller.
pub fn scan_sources_with(env: Env<'_>, home: &Path) -> McpImportScan {
    let sources = Kind::ALL
        .into_iter()
        .map(|kind| read_source(kind, env, home))
        .collect();
    McpImportScan { sources }
}

fn read_source(kind: Kind, env: Env<'_>, home: &Path) -> McpImportSource {
    let path = kind.locate(env, home);
    let path_text = path.to_string_lossy().into_owned();
    let mut source = McpImportSource {
        kind: kind.id().to_string(),
        label: kind.label().to_string(),
        path: path_text,
        state: "missing".to_string(),
        error: String::new(),
        servers: Vec::new(),
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return source,
        Err(error) => {
            source.state = "unreadable".to_string();
            source.error = format!("access: {error}");
            return source;
        }
    };
    let found = match kind {
        Kind::Codex => read_codex(&text),
        Kind::ClaudeCode => read_claude_code(&text),
        Kind::KimiCode => read_kimi_code(&text),
        Kind::Zcode => read_zcode(&text),
        Kind::Antigravity => read_antigravity(&text),
    };
    match found {
        Ok(found) => {
            source.state = "read".to_string();
            source.servers = found
                .into_iter()
                .enumerate()
                .map(|(index, found)| candidate(kind, index, found))
                .collect();
        }
        Err(error) => {
            source.state = "unreadable".to_string();
            // Do not echo file contents: an MCP config often holds credentials.
            source.error = format!("syntax: {error}");
        }
    }
    source
}

fn block(candidate: &mut McpImportCandidate, reason: impl Into<String>) {
    if !candidate.blocked {
        candidate.blocked = true;
        candidate.reason = reason.into();
    }
}

fn candidate(kind: Kind, index: usize, found: Found) -> McpImportCandidate {
    let id = format!("{}:{index}:{}", kind.id(), found.name);
    let mut candidate = McpImportCandidate {
        id,
        name: found.name.trim().to_string(),
        project: found.project,
        transport: found.transport,
        command: found.command,
        url: found.url,
        disabled: found.disabled,
        blocked: found.blocked.is_some(),
        reason: found.blocked.unwrap_or_default(),
    };

    if candidate.name.is_empty() {
        block(&mut candidate, "server name is empty");
    } else if candidate.name.len() > 128 {
        block(&mut candidate, "server name is longer than 128 characters");
    } else if candidate
        .name
        .chars()
        .any(|ch| (ch as u32) < 0x20 || ch == '\u{7f}')
    {
        block(&mut candidate, "server name contains control characters");
    }
    if candidate.blocked {
        return candidate;
    }
    if !candidate.project.is_empty() {
        block(
            &mut candidate,
            "project-scoped server: H-Agent MCP entries do not store a working directory yet",
        );
        return candidate;
    }
    if candidate.transport == "stdio" {
        if candidate.command.is_empty() || candidate.command[0].trim().is_empty() {
            block(&mut candidate, "stdio server has no command");
        } else if candidate
            .command
            .iter()
            .any(|part| part.is_empty() || part != part.trim())
        {
            block(
                &mut candidate,
                "command or argument is empty or has surrounding whitespace",
            );
        } else if candidate.command.iter().any(|part| has_template(part)) {
            block(
                &mut candidate,
                "command contains a ${...} template expression",
            );
        }
    } else if candidate.transport == "http" {
        if candidate.url.trim().is_empty() {
            block(&mut candidate, "http server has no URL");
        } else if !(candidate.url.starts_with("http://") || candidate.url.starts_with("https://")) {
            block(&mut candidate, "URL must start with http:// or https://");
        } else if has_template(&candidate.url) {
            block(&mut candidate, "URL contains a ${...} template expression");
        }
    } else {
        block(&mut candidate, "unsupported transport");
    }
    candidate
}

fn has_template(text: &str) -> bool {
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        if rest[start + 2..].contains('}') {
            return true;
        }
        rest = &rest[start + 2..];
    }
    false
}

// ---------------------------------------------------------------------------
// JSON adapters
// ---------------------------------------------------------------------------

fn parse_object(text: &str) -> std::result::Result<Map<String, Value>, String> {
    let value: Value = serde_json::from_str(text).map_err(|_| "invalid JSON")?;
    value
        .as_object()
        .cloned()
        .ok_or_else(|| "the document is not an object".to_string())
}

fn table_at<'a>(
    owner: &'a Map<String, Value>,
    key: &str,
) -> std::result::Result<Option<&'a Map<String, Value>>, String> {
    match owner.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(table)) => Ok(Some(table)),
        Some(_) => Err(format!("{key} is not an object")),
    }
}

fn text_at(owner: &Map<String, Value>, key: &str) -> std::result::Result<Option<String>, String> {
    match owner.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("{key} is not text")),
    }
}

fn list_at(owner: &Map<String, Value>, key: &str) -> std::result::Result<Vec<String>, String> {
    match owner.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("{key} is not a list of text"))
            })
            .collect(),
        Some(_) => Err(format!("{key} is not a list")),
    }
}

fn flag_at(owner: &Map<String, Value>, key: &str) -> std::result::Result<Option<bool>, String> {
    match owner.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("{key} is not a boolean")),
    }
}

fn read_claude_code(text: &str) -> std::result::Result<Vec<Found>, String> {
    let document = parse_object(text)?;
    let mut found = Vec::new();
    if let Some(user) = table_at(&document, "mcpServers")? {
        for (name, entry) in user {
            let Some(entry) = entry.as_object() else {
                found.push(Found::blocked(name, "entry is not an object"));
                continue;
            };
            found.push(claude_server(name, entry, "", false)?);
        }
    }
    if let Some(projects) = table_at(&document, "projects")? {
        for (project, settings) in projects {
            let Some(settings) = settings.as_object() else {
                continue;
            };
            let off: Vec<String> = match settings.get("disabledMcpServers") {
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect(),
                _ => Vec::new(),
            };
            if let Some(local) = table_at(settings, "mcpServers")? {
                for (name, entry) in local {
                    let disabled = off.iter().any(|off_name| off_name == name);
                    let Some(entry) = entry.as_object() else {
                        found.push(
                            Found::blocked(name, "entry is not an object").with_project(project),
                        );
                        continue;
                    };
                    found.push(claude_server(name, entry, project, disabled)?);
                }
            }
        }
    }
    Ok(found)
}

fn claude_server(
    name: &str,
    entry: &Map<String, Value>,
    project: &str,
    disabled: bool,
) -> std::result::Result<Found, String> {
    let kind = text_at(entry, "type")?.unwrap_or_else(|| "stdio".to_string());
    let server = if kind == "stdio" {
        let Some(command) = text_at(entry, "command")? else {
            let reason = if text_at(entry, "url")?.is_some() {
                "entry has a URL but no type"
            } else {
                "entry has no command"
            };
            return Ok(Found::blocked(name, reason)
                .with_project(project)
                .with_disabled(disabled));
        };
        Found::stdio(name, command, list_at(entry, "args")?)
    } else if kind == "http" || kind == "streamable-http" {
        let Some(url) = text_at(entry, "url")? else {
            return Ok(Found::blocked(name, "entry has no URL")
                .with_project(project)
                .with_disabled(disabled));
        };
        Found::http(name, url)
    } else {
        Found::blocked(name, format!("unsupported transport {kind:?}"))
    };
    Ok(server.with_project(project).with_disabled(disabled))
}

fn read_kimi_code(text: &str) -> std::result::Result<Vec<Found>, String> {
    let document = parse_object(text)?;
    let mut found = Vec::new();
    let Some(servers) = table_at(&document, "mcpServers")? else {
        return Ok(found);
    };
    for (name, entry) in servers {
        let Some(entry) = entry.as_object() else {
            found.push(Found::blocked(name, "entry is not an object"));
            continue;
        };
        let transport = if entry.contains_key("transport") {
            text_at(entry, "transport")?
        } else if text_at(entry, "command")?.is_some() {
            Some("stdio".to_string())
        } else if text_at(entry, "url")?.is_some() {
            Some("http".to_string())
        } else {
            None
        };
        let disabled = flag_at(entry, "enabled")?.is_some_and(|enabled| !enabled);
        let server = match transport.as_deref() {
            Some("stdio") => {
                let executor = text_at(entry, "executor")?.unwrap_or_else(|| "local".into());
                let environment =
                    text_at(entry, "environment_id")?.unwrap_or_else(|| "local".into());
                if executor != "local" {
                    Found::blocked(name, "command runs with a non-local executor")
                } else if environment != "local" {
                    Found::blocked(name, "entry targets another execution environment")
                } else if text_at(entry, "cwd")?.is_some_and(|cwd| !cwd.trim().is_empty()) {
                    Found::blocked(
                        name,
                        "entry has a cwd: H-Agent MCP entries do not store a working directory yet",
                    )
                } else if let Some(command) = text_at(entry, "command")? {
                    Found::stdio(name, command, list_at(entry, "args")?)
                } else {
                    Found::blocked(name, "entry has no command")
                }
            }
            Some("http") => match text_at(entry, "url")? {
                Some(url) => Found::http(name, url),
                None => Found::blocked(name, "entry has no URL"),
            },
            Some(other) => Found::blocked(name, format!("unsupported transport {other:?}")),
            None => Found::blocked(name, "entry has no transport, command or URL"),
        };
        found.push(server.with_disabled(disabled));
    }
    Ok(found)
}

fn read_zcode(text: &str) -> std::result::Result<Vec<Found>, String> {
    let document = parse_object(text)?;
    let mut found = Vec::new();
    let Some(mcp) = table_at(&document, "mcp")? else {
        return Ok(found);
    };
    let Some(servers) = table_at(mcp, "servers")? else {
        return Ok(found);
    };
    for (name, entry) in servers {
        let Some(entry) = entry.as_object() else {
            found.push(Found::blocked(name, "entry is not an object"));
            continue;
        };
        let kind = if entry.contains_key("type") {
            text_at(entry, "type")?
        } else if text_at(entry, "command")?.is_some() {
            Some("stdio".to_string())
        } else if text_at(entry, "url")?.is_some() {
            Some("http".to_string())
        } else {
            None
        };
        let disabled = flag_at(entry, "enabled")?.is_some_and(|enabled| !enabled)
            || flag_at(entry, "enable")?.is_some_and(|enabled| !enabled);
        let server = match kind.as_deref() {
            Some("stdio") => {
                if text_at(entry, "cwd")?.is_some_and(|cwd| !cwd.trim().is_empty()) {
                    Found::blocked(
                        name,
                        "entry has a cwd: H-Agent MCP entries do not store a working directory yet",
                    )
                } else if let Some(command) = text_at(entry, "command")? {
                    Found::stdio(name, command, list_at(entry, "args")?)
                } else {
                    Found::blocked(name, "entry has no command")
                }
            }
            Some("http") | Some("remote") | Some("streamableHttp") => {
                match text_at(entry, "url")? {
                    Some(url) => Found::http(name, url),
                    None => Found::blocked(name, "entry has no URL"),
                }
            }
            Some(other) => Found::blocked(name, format!("unsupported transport {other:?}")),
            None => Found::blocked(name, "entry has no type, command or URL"),
        };
        found.push(server.with_disabled(disabled));
    }
    Ok(found)
}

fn read_antigravity(text: &str) -> std::result::Result<Vec<Found>, String> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let document = parse_object(text)?;
    let mut found = Vec::new();
    let Some(servers) = table_at(&document, "mcpServers")? else {
        return Ok(found);
    };
    for (name, entry) in servers {
        let Some(entry) = entry.as_object() else {
            found.push(Found::blocked(name, "entry is not an object"));
            continue;
        };
        let disabled = flag_at(entry, "disabled")? == Some(true);
        let server = if let Some(command) = text_at(entry, "command")? {
            if text_at(entry, "cwd")?.is_some_and(|cwd| !cwd.trim().is_empty()) {
                Found::blocked(
                    name,
                    "entry has a cwd: H-Agent MCP entries do not store a working directory yet",
                )
            } else {
                Found::stdio(name, command, list_at(entry, "args")?)
            }
        } else if let Some(url) = text_at(entry, "url")?.or(text_at(entry, "serverUrl")?) {
            Found::http(name, url)
        } else {
            Found::blocked(name, "entry has no command or URL")
        };
        found.push(server.with_disabled(disabled));
    }
    Ok(found)
}

// ---------------------------------------------------------------------------
// Codex TOML adapter
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct CodexEntry {
    command: Option<String>,
    args: Vec<String>,
    url: Option<String>,
    enabled: Option<bool>,
    cwd: Option<String>,
    environment_id: Option<String>,
}

/// A small TOML reader for the shape Codex writes: `[mcp_servers.<name>]`
/// tables with string, boolean and string-array fields. It deliberately rejects
/// syntax it cannot read instead of guessing at a server definition.
fn read_codex(text: &str) -> std::result::Result<Vec<Found>, String> {
    let mut entries: Vec<(String, CodexEntry)> = Vec::new();
    let mut current: Option<CodexEntry> = None;
    let mut current_name = String::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let line = strip_toml_comment(line);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') {
            if let Some(entry) = current.take() {
                entries.push((current_name.clone(), entry));
            }
            let header = trimmed
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
                .ok_or_else(|| "unclosed table header".to_string())?;
            let parts = split_toml_key(header)?;
            if parts.first().map(String::as_str) == Some("mcp_servers") && parts.len() == 2 {
                current_name = parts[1].clone();
                current = Some(CodexEntry::default());
            }
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        let Some((key, value)) = split_assignment(trimmed) else {
            return Err("expected key = value".to_string());
        };
        let mut value = value.to_string();
        // Arrays may span several lines; join until their brackets close.
        while value.starts_with('[') && bracket_balance(&value)? > 0 {
            let Some(next) = lines.next() else {
                return Err("unclosed array".to_string());
            };
            value.push(' ');
            value.push_str(strip_toml_comment(next).trim());
        }
        match key.as_str() {
            "command" => entry.command = Some(parse_toml_string(&value)?),
            "args" => entry.args = parse_toml_array(&value)?,
            "url" => entry.url = Some(parse_toml_string(&value)?),
            "enabled" => entry.enabled = Some(parse_toml_bool(&value)?),
            "cwd" => entry.cwd = Some(parse_toml_string(&value)?),
            "environment_id" => entry.environment_id = Some(parse_toml_string(&value)?),
            _ => {}
        }
    }
    if let Some(entry) = current.take() {
        entries.push((current_name, entry));
    }

    let mut found = Vec::new();
    for (name, entry) in entries {
        let disabled = entry.enabled == Some(false);
        let elsewhere = entry
            .environment_id
            .as_deref()
            .is_some_and(|value| value != "local");
        let server = if elsewhere {
            Found::blocked(&name, "entry targets another execution environment")
        } else if entry.cwd.as_deref().is_some_and(|cwd| !cwd.is_empty()) {
            Found::blocked(
                &name,
                "entry has a cwd: H-Agent MCP entries do not store a working directory yet",
            )
        } else if let Some(command) = entry.command {
            if (name == "node_repl" || name == "computer-use")
                && (command.contains("/ChatGPT.app/")
                    || (!command.starts_with('/') && command.contains(".app/")))
            {
                Found::blocked(&name, "entry runs a tool bundled with an application")
            } else {
                Found::stdio(&name, command, entry.args)
            }
        } else if let Some(url) = entry.url {
            Found::http(&name, url)
        } else {
            Found::blocked(&name, "entry has no command or URL")
        };
        found.push(server.with_disabled(disabled));
    }
    Ok(found)
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_basic = false;
    let mut in_literal = false;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if in_basic {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_basic = false;
            }
        } else if in_literal {
            if ch == '\'' {
                in_literal = false;
            }
        } else if ch == '"' {
            in_basic = true;
        } else if ch == '\'' {
            in_literal = true;
        } else if ch == '#' {
            return &line[..index];
        }
    }
    line
}

fn split_assignment(line: &str) -> Option<(String, &str)> {
    let mut in_basic = false;
    let mut in_literal = false;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if in_basic {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_basic = false;
            }
        } else if in_literal {
            if ch == '\'' {
                in_literal = false;
            }
        } else if ch == '"' {
            in_basic = true;
        } else if ch == '\'' {
            in_literal = true;
        } else if ch == '=' {
            let key = line[..index]
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_string();
            if key.is_empty() {
                return None;
            }
            return Some((key, line[index + 1..].trim()));
        }
    }
    None
}

fn split_toml_key(header: &str) -> std::result::Result<Vec<String>, String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in header.chars() {
        match quote {
            Some('"') => {
                if escaped {
                    current.push(ch);
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            _ if ch == '"' || ch == '\'' => quote = Some(ch),
            _ if ch == '.' => {
                let part = current.trim().to_string();
                if part.is_empty() {
                    return Err("empty key segment".to_string());
                }
                parts.push(part);
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if quote.is_some() {
        return Err("unclosed quoted key".to_string());
    }
    let part = current.trim().to_string();
    if part.is_empty() {
        return Err("empty key segment".to_string());
    }
    parts.push(part);
    Ok(parts)
}

fn bracket_balance(value: &str) -> std::result::Result<i32, String> {
    let mut depth = 0i32;
    let mut in_basic = false;
    let mut in_literal = false;
    let mut escaped = false;
    for ch in value.chars() {
        if in_basic {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_basic = false;
            }
        } else if in_literal {
            if ch == '\'' {
                in_literal = false;
            }
        } else if ch == '"' {
            in_basic = true;
        } else if ch == '\'' {
            in_literal = true;
        } else if ch == '[' {
            depth += 1;
        } else if ch == ']' {
            depth -= 1;
        }
    }
    if in_basic || in_literal {
        return Err("unclosed string in array".to_string());
    }
    Ok(depth)
}

fn parse_toml_bool(value: &str) -> std::result::Result<bool, String> {
    match value.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err("expected a boolean".to_string()),
    }
}

fn parse_toml_string(value: &str) -> std::result::Result<String, String> {
    let value = value.trim();
    let (quote, body) =
        if let Some(body) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
            ('"', body)
        } else if let Some(body) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
            ('\'', body)
        } else {
            return Err("expected a string".to_string());
        };
    if quote == '\'' {
        return Ok(body.to_string());
    }
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            _ => return Err("unsupported escape in string".to_string()),
        }
    }
    Ok(out)
}

fn parse_toml_array(value: &str) -> std::result::Result<Vec<String>, String> {
    let value = value.trim();
    let body = value
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .ok_or_else(|| "expected an array".to_string())?;
    let mut items = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in body.chars() {
        match quote {
            Some('"') => {
                current.push(ch);
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    quote = None;
                }
            }
            Some('\'') => {
                current.push(ch);
                if ch == '\'' {
                    quote = None;
                }
            }
            _ if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                current.push(ch);
            }
            _ if ch == ',' => {
                let item = current.trim();
                if !item.is_empty() {
                    items.push(parse_toml_string(item)?);
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if quote.is_some() {
        return Err("unclosed string in array".to_string());
    }
    let item = current.trim();
    if !item.is_empty() {
        items.push(parse_toml_string(item)?);
    }
    Ok(items)
}

// ---------------------------------------------------------------------------
// Import into H-Agent's config.json
// ---------------------------------------------------------------------------

/// Import the selected servers of one source into `config.json`. A server that
/// conflicts with an existing entry or an earlier selected one is skipped and
/// reported; the remaining servers are written together under the config lock.
pub fn import_selected(request: &McpImportRequest) -> std::result::Result<McpImportReply, String> {
    let source_kind = request.from.trim();
    let source = scan_sources()
        .sources
        .into_iter()
        .find(|source| source.kind == source_kind)
        .ok_or_else(|| format!("unknown MCP import source {source_kind:?}"))?;
    if source.state == "missing" {
        return Err(format!(
            "{} config not found at {}",
            source.label, source.path
        ));
    }
    if source.state != "read" {
        return Err(format!(
            "{} config at {} could not be read ({})",
            source.label, source.path, source.error
        ));
    }

    let mut selected: Vec<McpImportCandidate> = Vec::new();
    let mut skipped: Vec<McpImportSkip> = Vec::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    for id in &request.ids {
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        let Some(candidate) = source
            .servers
            .iter()
            .find(|server| &server.id == id)
            .cloned()
        else {
            skipped.push(McpImportSkip {
                name: id.clone(),
                reason: "server is no longer present in the source config".to_string(),
            });
            continue;
        };
        if candidate.blocked {
            skipped.push(McpImportSkip {
                name: candidate.name.clone(),
                reason: candidate.reason.clone(),
            });
            continue;
        }
        if candidate.disabled {
            skipped.push(McpImportSkip {
                name: candidate.name.clone(),
                reason: "disabled in the source config".to_string(),
            });
            continue;
        }
        selected.push(candidate);
    }
    if selected.is_empty() && skipped.is_empty() {
        return Err("select at least one MCP server to import".to_string());
    }

    let mut imported: Vec<String> = Vec::new();
    let mut written_names: BTreeSet<String> = BTreeSet::new();
    if !selected.is_empty() {
        patch_root(|root| {
            let servers = servers_array(root)?;
            for candidate in &selected {
                if servers.iter().any(|server| {
                    server.get("name").and_then(Value::as_str) == Some(&candidate.name)
                }) || !written_names.insert(candidate.name.clone())
                {
                    skipped.push(McpImportSkip {
                        name: candidate.name.clone(),
                        reason: "an MCP server with this name already exists".to_string(),
                    });
                    continue;
                }
                let entry = MCPServerConfig {
                    name: candidate.name.clone(),
                    transport: candidate.transport.clone(),
                    command: candidate.command.clone(),
                    env: Vec::new(),
                    url: candidate.url.clone(),
                    headers: Default::default(),
                    timeout_ms: 0,
                    oauth: None,
                    disabled: false,
                };
                servers.push(serde_json::to_value(&entry).map_err(|error| error.to_string())?);
                imported.push(candidate.name.clone());
            }
            Ok(())
        })?;
    }
    let message = if imported.is_empty() {
        format!("imported no servers from {}", source.label)
    } else {
        format!(
            "imported {} server(s) from {}",
            imported.len(),
            source.label
        )
    };
    Ok(McpImportReply {
        imported,
        skipped,
        message,
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("h-agent-mcp-import-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    fn empty_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn claude_code_reads_user_and_project_scopes_and_flags_project_scope() {
        let home = scratch("claude");
        fs::write(
            home.join(".claude.json"),
            r#"{
              "mcpServers": {
                "docs": {"type": "http", "url": "https://docs.example/mcp"},
                "shell": {"command": "npx", "args": ["-y", "srv"], "env": {"SECRET": "x"}},
                "bad": {"url": "https://missing-type.example/mcp"}
              },
              "projects": {
                "/work/app": {
                  "disabledMcpServers": ["local-off"],
                  "mcpServers": {
                    "local": {"command": "node", "args": ["server.js"]},
                    "local-off": {"command": "node", "args": ["off.js"]}
                  }
                }
              }
            }"#,
        )
        .expect("write");
        let scan = scan_sources_with(&empty_env, &home);
        let claude = scan
            .sources
            .iter()
            .find(|source| source.kind == "claude-code")
            .expect("claude source");
        assert_eq!(claude.state, "read");
        assert_eq!(claude.servers.len(), 5);
        let docs = claude.servers.iter().find(|s| s.name == "docs").unwrap();
        assert_eq!(docs.transport, "http");
        assert_eq!(docs.url, "https://docs.example/mcp");
        assert!(!docs.blocked);
        let shell = claude.servers.iter().find(|s| s.name == "shell").unwrap();
        assert_eq!(shell.command, vec!["npx", "-y", "srv"]);
        assert!(!shell.blocked);
        let bad = claude.servers.iter().find(|s| s.name == "bad").unwrap();
        assert!(bad.blocked, "missing type must not be guessed");
        let local = claude.servers.iter().find(|s| s.name == "local").unwrap();
        assert!(local.blocked, "project scope needs cwd");
        let local_off = claude
            .servers
            .iter()
            .find(|s| s.name == "local-off")
            .unwrap();
        assert!(local_off.disabled);
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn codex_reads_a_standard_mcp_servers_table() {
        let home = scratch("codex");
        let dir = home.join(".codex");
        fs::create_dir_all(&dir).expect("dir");
        fs::write(
            dir.join("config.toml"),
            r#"
# comment
[mcp_servers.docs]
url = "https://docs.example/mcp"

[mcp_servers.local]
command = "npx"
args = [
  "-y",
  "@example/server",
]
enabled = false
"#,
        )
        .expect("write");
        let scan = scan_sources_with(&empty_env, &home);
        let codex = scan
            .sources
            .iter()
            .find(|source| source.kind == "codex")
            .unwrap();
        assert_eq!(codex.state, "read", "{}", codex.error);
        assert_eq!(codex.servers.len(), 2);
        let docs = codex.servers.iter().find(|s| s.name == "docs").unwrap();
        assert_eq!(docs.url, "https://docs.example/mcp");
        assert!(!docs.blocked);
        let local = codex.servers.iter().find(|s| s.name == "local").unwrap();
        assert_eq!(local.command, vec!["npx", "-y", "@example/server"]);
        assert!(local.disabled);
    }

    #[test]
    fn codex_rejects_unreadable_toml_without_echoing_values() {
        let home = scratch("codex-bad");
        let dir = home.join(".codex");
        fs::create_dir_all(&dir).expect("dir");
        fs::write(
            dir.join("config.toml"),
            "[mcp_servers.x]\ncommand = SECRET_TOKEN\n",
        )
        .expect("write");
        let scan = scan_sources_with(&empty_env, &home);
        let codex = scan
            .sources
            .iter()
            .find(|source| source.kind == "codex")
            .unwrap();
        assert_eq!(codex.state, "unreadable");
        assert!(!codex.error.contains("SECRET_TOKEN"), "{}", codex.error);
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn kimi_zcode_and_antigravity_follow_their_own_shapes() {
        let home = scratch("other-tools");
        fs::create_dir_all(home.join(".kimi-code")).unwrap();
        fs::write(
            home.join(".kimi-code").join("mcp.json"),
            r#"{"mcpServers":{"k":{"command":"node","args":["k.js"]},"t":{"transport":"stdio","command":"x","executor":"remote"}}}"#,
        )
        .unwrap();
        fs::create_dir_all(home.join(".zcode").join("cli")).unwrap();
        fs::write(
            home.join(".zcode").join("cli").join("config.json"),
            r#"{"mcp":{"servers":{"z":{"type":"remote","url":"https://z.example/mcp","enable":false}}}}"#,
        )
        .unwrap();
        fs::create_dir_all(home.join(".gemini").join("config")).unwrap();
        fs::write(
            home.join(".gemini").join("config").join("mcp_config.json"),
            r#"{"mcpServers":{"a":{"serverUrl":"https://a.example/mcp"}}}"#,
        )
        .unwrap();
        let scan = scan_sources_with(&empty_env, &home);
        let kimi = scan.sources.iter().find(|s| s.kind == "kimi-code").unwrap();
        assert_eq!(kimi.servers.len(), 2);
        assert!(kimi.servers.iter().any(|s| s.name == "k" && !s.blocked));
        assert!(kimi.servers.iter().any(|s| s.name == "t" && s.blocked));
        let zcode = scan.sources.iter().find(|s| s.kind == "zcode").unwrap();
        let z = &zcode.servers[0];
        assert_eq!(z.url, "https://z.example/mcp");
        assert!(z.disabled);
        let antigravity = scan
            .sources
            .iter()
            .find(|s| s.kind == "antigravity")
            .unwrap();
        assert_eq!(antigravity.servers[0].url, "https://a.example/mcp");
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn templates_and_missing_targets_are_blocked() {
        let home = scratch("blocked");
        fs::write(
            home.join(".claude.json"),
            r#"{
              "mcpServers": {
                "templated": {"command": "node", "args": ["${CLAUDE_PLUGIN_ROOT}/s.js"]},
                "empty": {"command": "   "},
                "remote": {"type": "http", "url": "https://user:${TOKEN}@example/mcp"}
              }
            }"#,
        )
        .unwrap();
        let scan = scan_sources_with(&empty_env, &home);
        let claude = scan
            .sources
            .iter()
            .find(|s| s.kind == "claude-code")
            .unwrap();
        assert!(claude.servers.iter().all(|server| server.blocked));
        let _ = fs::remove_dir_all(home);
    }
}
