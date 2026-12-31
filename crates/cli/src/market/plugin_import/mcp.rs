//! MCP server document collection, normalization and conflict resolution.

use super::*;

pub(super) fn collect_mcp(
    source: &Path,
    kind: SourceKind,
    manifest: Option<&Map<String, Value>>,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut documents: Vec<(String, Value)> = Vec::new();
    if let Some(field) = manifest.and_then(|map| map.get("mcpServers")) {
        let mut specs: Vec<Value> = Vec::new();
        match field {
            Value::Array(items) => specs.extend(items.iter().cloned()),
            other => specs.push(other.clone()),
        }
        for spec in specs {
            match spec {
                Value::String(path) => {
                    let resolved = source.join(&path);
                    if let Ok(relative) = confined_relative(source, &resolved) {
                        let full = source.join(relative);
                        match read_json_file(&full)? {
                            Some(value) => documents.push((path.clone(), value)),
                            None => plan.skipped.push(format!(
                                "manifest mcpServers path {path} does not exist; skipped"
                            )),
                        }
                    } else {
                        plan.skipped.push(format!(
                            "manifest mcpServers path {path} escapes the plugin directory; skipped"
                        ));
                    }
                }
                Value::Object(_) => documents.push(("plugin.json mcpServers".to_string(), spec)),
                _ => plan.warnings.push(
                    "manifest `mcpServers` entry is neither a path nor an object; ignored"
                        .to_string(),
                ),
            }
        }
    }
    let mut filenames: Vec<&str> = vec!["mcp.json", ".mcp.json", "mcp_servers.json"];
    match kind {
        SourceKind::Windsurf | SourceKind::Cursor => {
            filenames.push("mcp_config.json");
            filenames.push(".cursor/mcp.json");
        }
        SourceKind::Copilot => {
            filenames.push(".github/mcp.json");
            filenames.push("com.github.copilot/mcp.json");
        }
        SourceKind::Cline => {
            filenames.push(".cline/mcp.json");
        }
        SourceKind::Kiro => {
            filenames.push(".kiro/settings/mcp.json");
        }
        SourceKind::OpenHands => {
            filenames.push(".openhands/mcp.json");
        }
        SourceKind::QwenCode => {
            filenames.push(".qwen/settings.json");
        }
        SourceKind::KimiCode => {
            filenames.push(".kimi/mcp.json");
        }
        SourceKind::GenericAgent => {
            filenames.push(".agents/mcp.json");
            filenames.push(".agent/mcp.json");
            filenames.push(".cursor/mcp.json");
        }
        _ => {}
    }
    for filename in filenames {
        let path = source.join(filename);
        if path.is_file() {
            if let Some(value) = read_json_file(&path)? {
                documents.push((filename.to_string(), value));
            }
        }
    }
    if kind == SourceKind::Continue {
        for (label, document) in continue_config_documents(source) {
            let Some(map) = document.as_object() else {
                continue;
            };
            if let Some(Value::Array(servers)) = map.get("mcpServers") {
                let mut converted = Map::new();
                for (index, server) in servers.iter().enumerate() {
                    let Some(object) = server.as_object() else {
                        continue;
                    };
                    let name = object
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("server-{}", index + 1));
                    converted.insert(name, server.clone());
                }
                if !converted.is_empty() {
                    let mut wrapper = Map::new();
                    wrapper.insert("mcpServers".to_string(), Value::Object(converted));
                    documents.push((label, Value::Object(wrapper)));
                }
            }
        }
        let dir = source.join(".continue").join("mcpServers");
        if dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&dir) {
                let mut files: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
                files.sort();
                for file in files {
                    let extension = file
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if !matches!(extension.as_str(), "yaml" | "yml" | "json") {
                        continue;
                    }
                    let label = file
                        .strip_prefix(source)
                        .unwrap_or(&file)
                        .to_string_lossy()
                        .replace('\\', "/");
                    let value = if extension == "json" {
                        read_json_file(&file)?
                    } else {
                        fs::read_to_string(&file).ok().and_then(|text| {
                            parse_yaml_subset(&text).ok().map(|parsed| {
                                let direct = parsed.as_object().is_some_and(|map| {
                                    map.contains_key("command")
                                        || map.contains_key("url")
                                        || map.contains_key("type")
                                });
                                if direct {
                                    let name = file
                                        .file_stem()
                                        .and_then(|stem| stem.to_str())
                                        .unwrap_or("server")
                                        .to_string();
                                    let mut servers = Map::new();
                                    servers.insert(name, parsed);
                                    let mut wrapper = Map::new();
                                    wrapper
                                        .insert("mcpServers".to_string(), Value::Object(servers));
                                    Value::Object(wrapper)
                                } else {
                                    parsed
                                }
                            })
                        })
                    };
                    if let Some(value) = value {
                        documents.push((label, value));
                    }
                }
            }
        }
    }

    let mut seen_docs: BTreeSet<String> = BTreeSet::new();
    let mut names: BTreeSet<String> = plan.mcp.iter().map(|server| server.name.clone()).collect();
    for (label, document) in documents {
        let servers = extract_mcp_servers(&document);
        if servers.is_empty() {
            continue;
        }
        let key = serde_json::to_string(&document).unwrap_or_default();
        if !seen_docs.insert(key) {
            continue;
        }
        for (raw_name, spec) in servers {
            let Some(object) = spec.as_object() else {
                plan.skipped.push(format!(
                    "MCP server {raw_name:?} in {label} is not an object; skipped"
                ));
                continue;
            };
            match normalize_mcp_server(&raw_name, object, source, installed_root) {
                Ok(mut server) => {
                    let base = format!("{}-{}", plan.name, sanitize_slug(&raw_name));
                    let mut final_name = truncate_name(&base, 64);
                    let mut suffix = 2;
                    while names.contains(&final_name) {
                        final_name = truncate_name(&format!("{base}-{suffix}"), 64);
                        suffix += 1;
                    }
                    names.insert(final_name.clone());
                    let include = string_list(
                        object
                            .get("includeTools")
                            .or_else(|| object.get("include_tools")),
                    );
                    let exclude = string_list(
                        object
                            .get("excludeTools")
                            .or_else(|| object.get("exclude_tools")),
                    );
                    if !include.is_empty() || !exclude.is_empty() {
                        plan.mcp_tool_filters.push(McpToolFilter {
                            server: final_name.clone(),
                            include,
                            exclude,
                        });
                    }
                    server.name = final_name;
                    plan.mcp.push(server);
                }
                Err(reason) => plan
                    .skipped
                    .push(format!("MCP server {raw_name:?} from {label}: {reason}")),
            }
        }
    }
    Ok(())
}

pub(super) fn extract_mcp_servers(document: &Value) -> Vec<(String, Value)> {
    let Some(map) = document.as_object() else {
        return Vec::new();
    };
    for key in ["mcpServers", "servers"] {
        if let Some(Value::Object(servers)) = map.get(key) {
            return servers
                .iter()
                .map(|(name, spec)| (name.clone(), spec.clone()))
                .collect();
        }
    }
    // Direct map form (for example the inline `mcpServers` object in a
    // manifest): every object value is a candidate server definition, so one
    // with only `httpUrl` is not silently dropped.
    map.iter()
        .filter(|(_, value)| value.is_object())
        .map(|(name, spec)| (name.clone(), spec.clone()))
        .collect()
}

pub(super) fn normalize_mcp_server(
    raw_name: &str,
    spec: &Map<String, Value>,
    source: &Path,
    installed_root: &Path,
) -> Result<MCPServerConfig, String> {
    if raw_name.trim().is_empty() {
        return Err("server name is empty".to_string());
    }
    let kind = spec
        .get("type")
        .or_else(|| spec.get("transport"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if kind.contains("sse") {
        return Err(
            "SSE transport is not supported by H-Agent MCP; use a stdio or streamable HTTP server"
                .to_string(),
        );
    }
    if spec.get("cwd").is_some() {
        let cwd = spec.get("cwd").and_then(Value::as_str).unwrap_or("");
        let resolved = resolve_value(cwd, installed_root);
        let relative_to_plugin = matches!(cwd.trim(), "" | "." | "./" | ".\\");
        let points_at_root =
            Path::new(&resolved.value) == installed_root || Path::new(&resolved.value) == source;
        if !relative_to_plugin && !(resolved.cwd_ok && points_at_root) {
            return Err("`cwd` is not supported by H-Agent MCP server entries; rerun the command from the plugin root".to_string());
        }
    }
    let disabled = spec
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut timeout_ms = 0i32;
    for key in ["timeoutMs", "timeout_ms", "timeout"] {
        if let Some(number) = spec.get(key).and_then(Value::as_u64) {
            if number > 0 && number <= i32::MAX as u64 {
                timeout_ms = number as i32;
                break;
            }
        }
    }
    let url = spec
        .get("url")
        .or_else(|| spec.get("httpUrl"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let command_text = spec
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if url.is_empty() && command_text.is_empty() {
        return Err("needs `command` (stdio) or `url` (HTTP)".to_string());
    }
    let transport = if kind == "http" || kind == "streamable-http" || kind == "streamable_http" {
        "http".to_string()
    } else if kind == "stdio" {
        "stdio".to_string()
    } else if !url.is_empty() {
        "http".to_string()
    } else {
        "stdio".to_string()
    };
    if transport == "http" && url.is_empty() {
        return Err("HTTP transport needs `url`".to_string());
    }
    if transport == "stdio" && command_text.is_empty() {
        return Err("stdio transport needs `command`".to_string());
    }

    let resolved_url = resolve_value(&url, installed_root);
    if !resolved_url.cwd_ok {
        return Err(format!(
            "unresolved placeholder in url: {}",
            resolved_url.leftover
        ));
    }

    let mut command: Vec<String> = Vec::new();
    if transport == "stdio" {
        let resolved_command = resolve_value(&command_text, installed_root);
        if !resolved_command.cwd_ok {
            return Err(format!(
                "unresolved placeholder in command: {}",
                resolved_command.leftover
            ));
        }
        let mut parts = shell_split(&resolved_command.value);
        if parts.is_empty() {
            return Err("command is empty after splitting".to_string());
        }
        if let Some(args) = spec.get("args") {
            let Some(args) = args.as_array() else {
                return Err("`args` must be an array of strings".to_string());
            };
            for arg in args {
                let Some(text) = arg.as_str() else {
                    return Err("`args` must contain only strings".to_string());
                };
                let resolved = resolve_value(text, installed_root);
                if !resolved.cwd_ok {
                    return Err(format!(
                        "unresolved placeholder in args: {}",
                        resolved.leftover
                    ));
                }
                let mut value = resolved.value;
                if !value.starts_with('-') {
                    let candidate = Path::new(&value);
                    if candidate.is_relative() {
                        let joined = installed_root.join(candidate);
                        if joined.exists() {
                            value = joined.to_string_lossy().into_owned();
                        }
                    }
                }
                parts.push(value);
            }
        }
        if parts[0].starts_with('.') || parts[0].contains('/') || parts[0].contains('\\') {
            let candidate = Path::new(&parts[0]);
            if candidate.is_relative() {
                let joined = installed_root.join(candidate);
                if joined.exists() {
                    parts[0] = joined.to_string_lossy().into_owned();
                }
            }
        }
        command = parts;
    }

    let mut env: Vec<String> = Vec::new();
    if let Some(value) = spec.get("env") {
        let Some(env_map) = value.as_object() else {
            return Err("`env` must be an object of string values".to_string());
        };
        for (key, value) in env_map {
            if key.trim().is_empty() {
                return Err("`env` has an empty key".to_string());
            }
            let Some(raw) = value.as_str() else {
                return Err(format!("`env.{key}` must be a string"));
            };
            let resolved = resolve_value(raw, installed_root);
            if !resolved.cwd_ok {
                return Err(format!(
                    "unresolved placeholder in env.{key}: {}",
                    resolved.leftover
                ));
            }
            env.push(format!("{}={}", key.trim(), resolved.value));
        }
    }
    let mut headers = BTreeMap::new();
    if let Some(value) = spec.get("headers") {
        let Some(header_map) = value.as_object() else {
            return Err("`headers` must be an object of string values".to_string());
        };
        for (key, value) in header_map {
            let Some(raw) = value.as_str() else {
                return Err(format!("`headers.{key}` must be a string"));
            };
            let resolved = resolve_value(raw, installed_root);
            if !resolved.cwd_ok {
                return Err(format!(
                    "unresolved placeholder in headers.{key}: {}",
                    resolved.leftover
                ));
            }
            headers.insert(key.clone(), resolved.value);
        }
    }
    Ok(MCPServerConfig {
        name: String::new(),
        transport,
        command,
        env,
        url: resolved_url.value,
        headers,
        timeout_ms,
        allowed_tools: Vec::new(),
        denied_tools: Vec::new(),
        read_tools: Vec::new(),
        oauth: None,
        disabled,
    })
}

pub(super) fn resolve_mcp_conflicts(
    planned: &mut Vec<MCPServerConfig>,
    old_names: &[String],
    config: Option<&Value>,
) -> (Vec<MCPServerConfig>, Vec<String>) {
    let existing: BTreeSet<String> = config
        .and_then(|root| root.get("mcp"))
        .and_then(|mcp| mcp.get("servers"))
        .and_then(Value::as_array)
        .map(|servers| {
            servers
                .iter()
                .filter_map(|server| server.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let owned: BTreeSet<&str> = old_names.iter().map(String::as_str).collect();
    let mut kept = Vec::new();
    let mut skipped = Vec::new();
    for server in planned.drain(..) {
        if existing.contains(&server.name) && !owned.contains(server.name.as_str()) {
            skipped.push(format!(
                "MCP server {:?} already exists in config.json and was not installed by an earlier import; skipped (rename it manually if both are needed)",
                server.name
            ));
        } else {
            kept.push(server);
        }
    }
    (kept, skipped)
}

pub(super) fn collect_gemini_filters(manifest: Option<&Map<String, Value>>, plan: &mut Plan) {
    let Some(value) = manifest.and_then(|map| map.get("excludeTools")) else {
        return;
    };
    let tools = string_list(Some(value));
    if tools.is_empty() {
        plan.warnings.push(
            "Gemini `excludeTools` must be an array of tool names or patterns; ignored".to_string(),
        );
        return;
    }
    for tool in tools {
        if !plan.excluded_tools.contains(&tool) {
            plan.excluded_tools.push(tool);
        }
    }
}

pub(super) fn string_list(value: Option<&Value>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    match value {
        Value::String(text) => text
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect(),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}
