//! The `lsp` tool: one read-only request against an operator-registered
//! language server. The tool never writes the workspace, never sends
//! `didChange`, and closes every document it opens.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use crate::contract::{
    Call, Result, Tool, CODE_IO_ERROR, CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE, ERR_BAD_ARGS,
};
use crate::lsp::{file_uri, LspManager, LspServer};
use crate::truncate::{truncate, Limits};

pub const LSP_CODE_FAILED: &str = "lsp_failed";
pub const LSP_CODE_NO_SERVER: &str = "lsp_no_server";
pub const LSP_CODE_BAD_POSITION: &str = "lsp_bad_position";
pub const LSP_CODE_UNSUPPORTED: &str = "lsp_unsupported";
const MAX_FILE_BYTES: u64 = 8 << 20;

pub struct LspTool {
    limits: Limits,
    manager: Arc<Mutex<LspManager>>,
}

impl LspTool {
    pub fn new(limits: Limits, servers: Vec<LspServer>) -> Self {
        Self {
            limits,
            manager: Arc::new(Mutex::new(LspManager::new(servers))),
        }
    }
}

impl Tool for LspTool {
    fn spec(&self) -> agent_evolution_llm::ToolSpec {
        agent_evolution_llm::ToolSpec {
            name: "lsp".into(),
            description: "Ask an operator-configured language server for read-only code intelligence: document symbols, definition, references, hover, or diagnostics. The server is never discovered from PATH by this tool; an empty lsp.servers config means the tool is absent. Positions are 1-based line and UTF-16 column. The tool opens the document, asks one question, and closes it; it never writes files.".into(),
            schema: json!({
                "type": "object",
                "required": ["action", "path"],
                "properties": {
                    "action": {"type": "string", "enum": ["symbols", "definition", "references", "hover", "diagnostics"]},
                    "path": {"type": "string", "description": "File path relative to the workspace."},
                    "line": {"type": "integer", "description": "1-based line for definition, references, or hover."},
                    "column": {"type": "integer", "description": "1-based UTF-16 column for definition, references, or hover."},
                    "server": {"type": "string", "description": "Optional configured server name. Without it the first server whose extensions match the file is used; an ambiguous match is refused."}
                }
            }),
        }
    }

    fn parallel_safe(&self) -> bool {
        false
    }

    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_secs(60))
    }

    fn call(&self, call: Call) -> Result {
        let action = call
            .args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(
            action.as_str(),
            "symbols" | "definition" | "references" | "hover" | "diagnostics"
        ) {
            return Result::error(
                ERR_BAD_ARGS,
                format!("lsp: unknown action {action:?}; want symbols, definition, references, hover, or diagnostics"),
            );
        }
        let raw_path = match call.args.get("path").and_then(Value::as_str) {
            Some(path) if !path.trim().is_empty() => path,
            _ => return Result::error(ERR_BAD_ARGS, "lsp: path is required"),
        };
        let path = match crate::path::resolve(&call.workspace, raw_path) {
            Ok(path) => path,
            Err(error) => return path_error(raw_path, error),
        };
        if !path.is_file() {
            return Result::error(ERR_BAD_ARGS, format!("lsp: {raw_path:?} is not a file"));
        }
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(err) => return Result::error(CODE_IO_ERROR, format!("lsp: {raw_path:?}: {err}")),
        };
        if metadata.len() > MAX_FILE_BYTES {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "lsp: {raw_path:?} is {} bytes, above the {MAX_FILE_BYTES} byte limit",
                    metadata.len()
                ),
            );
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) => return Result::error(CODE_IO_ERROR, format!("lsp: {raw_path:?}: {err}")),
        };
        let workspace_root = match crate::path::resolve(&call.workspace, ".") {
            Ok(path) => path,
            Err(err) => {
                return Result::error(CODE_IO_ERROR, format!("lsp: workspace: {err}"));
            }
        };
        let server = {
            let manager = match self.manager.lock() {
                Ok(manager) => manager,
                Err(poisoned) => poisoned.into_inner(),
            };
            match choose_server(
                manager.servers(),
                &path,
                call.args.get("server").and_then(Value::as_str),
            ) {
                Ok(server) => server,
                Err(message) => {
                    return Result::error(LSP_CODE_NO_SERVER, message);
                }
            }
        };
        let position = if matches!(action.as_str(), "definition" | "references" | "hover") {
            match position_from_args(&call, &text) {
                Ok(position) => Some(position),
                Err(message) => return Result::error(LSP_CODE_BAD_POSITION, message),
            }
        } else {
            None
        };
        let uri = file_uri(&path);
        let language_id = server.language_id().to_string();
        let method = match action.as_str() {
            "symbols" => "textDocument/documentSymbol",
            "definition" => "textDocument/definition",
            "references" => "textDocument/references",
            "hover" => "textDocument/hover",
            "diagnostics" => "textDocument/diagnostic",
            _ => unreachable!(),
        };
        let params = match action.as_str() {
            "symbols" => json!({"textDocument": {"uri": uri}}),
            "definition" | "hover" => {
                json!({"textDocument": {"uri": uri}, "position": position})
            }
            "references" => json!({
                "textDocument": {"uri": uri},
                "position": position,
                "context": {"includeDeclaration": true}
            }),
            "diagnostics" => json!({"textDocument": {"uri": uri}}),
            _ => unreachable!(),
        };

        let mut manager = match self.manager.lock() {
            Ok(manager) => manager,
            Err(poisoned) => poisoned.into_inner(),
        };
        let client = match manager.client_for(&server.name, &workspace_root) {
            Ok(client) => client,
            Err(err) => return Result::error(LSP_CODE_FAILED, err),
        };
        let response = match client.with_open_document(&uri, &language_id, &text, |client| {
            client.request(method, params)
        }) {
            Ok(response) => response,
            Err(err) => {
                return Result::error(
                    if err.contains("server error -32601") {
                        LSP_CODE_UNSUPPORTED
                    } else {
                        LSP_CODE_FAILED
                    },
                    err,
                )
            }
        };

        let (body, count) = format_response(&action, &response, &workspace_root);
        let (output, truncated) = truncate(&body, self.limits);
        let mut result = Result::ok(output)
            .with_meta("server", json!(server.name))
            .with_meta("action", json!(action))
            .with_meta("path", json!(raw_path))
            .with_meta("count", json!(count));
        if truncated {
            result.truncated = true;
            result = result.with_meta("truncated", json!(true));
        }
        result
    }
}

fn path_error(raw: &str, error: crate::path::PathError) -> Result {
    if crate::path::is_outside(&error) {
        Result::error(
            CODE_OUTSIDE_WORKSPACE,
            format!("lsp: path {raw:?} is outside the workspace"),
        )
    } else if matches!(&error, crate::path::PathError::Io(err) if err.kind() == io::ErrorKind::NotFound)
    {
        Result::error(CODE_NOT_FOUND, format!("lsp: path {raw:?} not found"))
    } else {
        Result::error(CODE_IO_ERROR, format!("lsp: path {raw:?}: {error}"))
    }
}

fn choose_server(
    servers: &[LspServer],
    path: &Path,
    requested: Option<&str>,
) -> std::result::Result<LspServer, String> {
    if let Some(name) = requested {
        return servers
            .iter()
            .find(|server| server.name == name)
            .cloned()
            .ok_or_else(|| format!("lsp: no configured server named {name:?}"));
    }
    let matches: Vec<LspServer> = servers
        .iter()
        .filter(|server| server.matches(path))
        .cloned()
        .collect();
    match matches.len() {
        0 => Err(format!(
            "lsp: no configured server matches {}; configured: {}",
            path.display(),
            server_list(servers)
        )),
        1 => Ok(matches.into_iter().next().expect("one match")),
        _ => Err(format!(
            "lsp: several servers match {} ({}); pass \"server\" to choose one",
            path.display(),
            matches
                .iter()
                .map(|server| server.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn server_list(servers: &[LspServer]) -> String {
    if servers.is_empty() {
        "none".to_string()
    } else {
        servers
            .iter()
            .map(|server| format!("{} ({})", server.name, server.command))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn position_from_args(call: &Call, text: &str) -> std::result::Result<Value, String> {
    let line = call.args.get("line").and_then(Value::as_u64).unwrap_or(0);
    let column = call.args.get("column").and_then(Value::as_u64).unwrap_or(0);
    if line == 0 || column == 0 {
        return Err("lsp: line and column are required and 1-based".into());
    }
    let line = (line - 1) as usize;
    let column = (column - 1) as usize;
    let line_text = text.lines().nth(line).ok_or_else(|| {
        format!(
            "lsp: line {} is past the end of the file ({} lines)",
            line + 1,
            text.lines().count()
        )
    })?;
    let chars = line_text.chars().count();
    if column > chars {
        return Err(format!(
            "lsp: column {} is past the end of line {} ({chars} characters)",
            column + 1,
            line + 1
        ));
    }
    let utf16: usize = line_text
        .chars()
        .take(column)
        .map(|character| character.len_utf16())
        .sum();
    Ok(json!({"line": line, "character": utf16}))
}

fn format_response(action: &str, response: &Value, workspace: &Path) -> (String, usize) {
    match action {
        "symbols" => format_symbols(response, 0),
        "definition" | "references" => format_locations(response, workspace),
        "hover" => format_hover(response),
        "diagnostics" => format_diagnostics(response, workspace),
        _ => (String::new(), 0),
    }
}

fn format_symbols(response: &Value, depth: usize) -> (String, usize) {
    let Some(items) = response.as_array() else {
        return ("lsp: no symbols returned\n".to_string(), 0);
    };
    let mut out = String::new();
    let mut count = 0usize;
    for item in items {
        let name = item.get("name").and_then(Value::as_str).unwrap_or("?");
        let kind = symbol_kind(item.get("kind").and_then(Value::as_u64).unwrap_or(0));
        let line = item
            .get("range")
            .or_else(|| item.get("location").and_then(|value| value.get("range")))
            .and_then(|value| value.get("start"))
            .and_then(|value| value.get("line"))
            .and_then(Value::as_u64)
            .map(|line| line + 1)
            .unwrap_or(0);
        let detail = item
            .get("detail")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(|value| format!(" — {value}"))
            .unwrap_or_default();
        let container = item
            .get("containerName")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(|value| format!(" in {value}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "{indent}L{line} {kind} {name}{detail}{container}\n",
            indent = "  ".repeat(depth)
        ));
        count += 1;
        if let Some(children) = item.get("children").and_then(Value::as_array) {
            let (child_text, child_count) =
                format_symbols(&Value::Array(children.clone()), depth + 1);
            out.push_str(&child_text);
            count += child_count;
        }
    }
    (out, count)
}

fn symbol_kind(kind: u64) -> &'static str {
    match kind {
        1 => "file",
        2 => "module",
        3 => "namespace",
        4 => "package",
        5 => "class",
        6 => "method",
        7 => "property",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "function",
        13 => "variable",
        14 => "constant",
        15 => "string",
        16 => "number",
        17 => "boolean",
        18 => "array",
        19 => "object",
        20 => "key",
        21 => "null",
        22 => "enum-member",
        23 => "struct",
        24 => "event",
        25 => "operator",
        26 => "type-parameter",
        _ => "symbol",
    }
}

fn format_locations(response: &Value, workspace: &Path) -> (String, usize) {
    let Some(items) = response.as_array() else {
        return ("lsp: no locations returned\n".to_string(), 0);
    };
    let mut out = String::new();
    let mut count = 0usize;
    for item in items {
        let uri = item
            .get("uri")
            .or_else(|| item.get("targetUri"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let range = item
            .get("range")
            .or_else(|| item.get("targetSelectionRange"))
            .or_else(|| item.get("targetRange"));
        let Some(start) = range.and_then(|value| value.get("start")) else {
            continue;
        };
        let line = start.get("line").and_then(Value::as_u64).unwrap_or(0) + 1;
        let character = start.get("character").and_then(Value::as_u64).unwrap_or(0) + 1;
        out.push_str(&format!(
            "{} L{line}:{character}\n",
            display_uri(uri, workspace)
        ));
        count += 1;
    }
    if out.is_empty() {
        out.push_str("lsp: no locations returned\n");
    }
    (out, count)
}

fn format_hover(response: &Value) -> (String, usize) {
    let Some(contents) = response.get("contents") else {
        return ("lsp: no hover returned\n".to_string(), 0);
    };
    let text = hover_text(contents);
    if text.trim().is_empty() {
        ("lsp: no hover returned\n".to_string(), 0)
    } else {
        (format!("{text}\n"), 1)
    }
}

fn hover_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(hover_text)
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(map) => map.get("value").map(hover_text).unwrap_or_default(),
        _ => String::new(),
    }
}

fn format_diagnostics(response: &Value, workspace: &Path) -> (String, usize) {
    let items = response
        .get("items")
        .or_else(|| response.get("diagnostics"))
        .and_then(Value::as_array);
    let Some(items) = items else {
        return (
            "lsp: diagnostics response has no items (the server may not support pull diagnostics)\n"
                .to_string(),
            0,
        );
    };
    let mut out = String::new();
    for item in items {
        let severity = match item.get("severity").and_then(Value::as_u64).unwrap_or(1) {
            1 => "error",
            2 => "warning",
            3 => "information",
            4 => "hint",
            _ => "diagnostic",
        };
        let start = item.get("range").and_then(|value| value.get("start"));
        let line = start
            .and_then(|value| value.get("line"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
            + 1;
        let character = start
            .and_then(|value| value.get("character"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
            + 1;
        let message = item.get("message").and_then(Value::as_str).unwrap_or("");
        let source = item
            .get("source")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(|value| format!(" [{value}]"))
            .unwrap_or_default();
        let uri = item.get("uri").and_then(Value::as_str).unwrap_or("");
        let prefix = if uri.is_empty() {
            String::new()
        } else {
            format!("{} ", display_uri(uri, workspace))
        };
        out.push_str(&format!(
            "{prefix}L{line}:{character} {severity}: {message}{source}\n"
        ));
    }
    let count = items.len();
    if out.is_empty() {
        out.push_str("lsp: no diagnostics\n");
    }
    (out, count)
}

fn display_uri(uri: &str, workspace: &Path) -> String {
    let Some(rest) = uri.strip_prefix("file://") else {
        return uri.to_string();
    };
    let decoded = percent_decode(rest);
    let path = if decoded.starts_with('/')
        && decoded
            .get(1..3)
            .is_some_and(|prefix| prefix.as_bytes().get(1) == Some(&b':'))
    {
        PathBuf::from(&decoded[1..])
    } else if decoded.starts_with('/') {
        PathBuf::from(&decoded)
    } else {
        PathBuf::from(format!("/{decoded}"))
    };
    crate::path::rel(workspace, &path).unwrap_or(decoded)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
