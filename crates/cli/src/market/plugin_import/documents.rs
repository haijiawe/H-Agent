//! Collectors for document-style vendor plugins (Kiro, Goose, OpenHands,
//! JetBrains, Dify, Coze).

use super::*;

pub(super) fn kiro_source_manifest(source: &Path) -> Option<Map<String, Value>> {
    let relevant = [
        ".kiro/agents",
        ".kiro/steering",
        ".kiro/skills",
        ".kiro/hooks",
        ".kiro/settings/mcp.json",
    ];
    if !any_exists(source, &relevant) {
        return None;
    }
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("kiro-agent");
    let mut manifest = Map::new();
    manifest.insert("name".into(), Value::String(name.to_string()));
    manifest.insert("version".into(), Value::String("0.0.0".into()));
    manifest.insert(
        "description".into(),
        Value::String("Kiro custom agents, steering, skills, hooks and MCP servers".into()),
    );
    if source.join("AGENTS.md").is_file() {
        manifest.insert("context".into(), Value::String("AGENTS.md".into()));
    }
    let mut servers = Map::new();
    let agents_dir = source.join(".kiro").join("agents");
    if let Ok(entries) = fs::read_dir(&agents_dir) {
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .collect();
        files.sort();
        for file in files {
            if let Some(document) = read_json_file(&file).ok().flatten() {
                if let Some(map) = document.as_object() {
                    if let Some(Value::Object(agent_servers)) = map.get("mcpServers") {
                        for (key, value) in agent_servers {
                            servers.entry(key.clone()).or_insert_with(|| value.clone());
                        }
                    }
                }
            }
        }
    }
    if !servers.is_empty() {
        manifest.insert("mcpServers".into(), Value::Object(servers));
    }
    Some(manifest)
}

pub(super) fn is_kiro_agent_document(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    if map.contains_key("bot_id") || map.contains_key("prompt_info") {
        return false;
    }
    let has_name = map
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(|name| !name.trim().is_empty());
    if !has_name {
        return false;
    }
    let has_description = map
        .get("description")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty());
    let kiro_signal = map.contains_key("mcpServers")
        || map.contains_key("resources")
        || map.contains_key("welcomeMessage")
        || map.contains_key("includeMcpJson")
        || map.contains_key("permissions")
        || map.get("hooks").is_some_and(|hooks| {
            hooks.as_array().is_some_and(|items| {
                items.iter().any(|item| {
                    item.as_object()
                        .is_some_and(|object| object.contains_key("trigger"))
                })
            })
        });
    has_description && kiro_signal
}

pub(super) fn find_kiro_agent_document(source: &Path) -> Option<(PathBuf, Value)> {
    for path in collect_document_candidates(source) {
        if path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            != Some("json".to_string())
        {
            continue;
        }
        let Some(text) = read_text_limited(&path, 8 * 1024 * 1024) else {
            continue;
        };
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            if is_kiro_agent_document(&value) {
                return Some((path, value));
            }
        }
    }
    None
}

pub(super) fn kiro_agent_manifest(document: &Value) -> Map<String, Value> {
    let map = document.as_object();
    let name = map
        .and_then(|object| object.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("kiro-agent");
    let description = map
        .and_then(|object| object.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("Kiro custom agent");
    let version = map
        .and_then(|object| object.get("version"))
        .map(value_scalar_text)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "0.0.0".to_string());
    let mut manifest = Map::new();
    manifest.insert("name".into(), Value::String(name.to_string()));
    manifest.insert("version".into(), Value::String(version));
    manifest.insert("description".into(), Value::String(description.to_string()));
    if let Some(servers) = map.and_then(|object| object.get("mcpServers")) {
        manifest.insert("mcpServers".into(), servers.clone());
    }
    let hooks = convert_kiro_hooks(document);
    if hooks.as_object().is_some_and(|object| !object.is_empty()) {
        manifest.insert("hooks".into(), hooks);
    }
    manifest
}

pub(super) fn convert_kiro_hooks(document: &Value) -> Value {
    let entries = document
        .get("hooks")
        .and_then(Value::as_array)
        .map(|items| items.as_slice())
        .or_else(|| document.as_array().map(|items| items.as_slice()))
        .unwrap_or(&[]);
    let mut events: Map<String, Value> = Map::new();
    for entry in entries {
        let Some(object) = entry.as_object() else {
            continue;
        };
        let Some(trigger) = object.get("trigger").and_then(Value::as_str) else {
            continue;
        };
        let event = match trigger
            .to_ascii_lowercase()
            .replace(['_', '-'], "")
            .as_str()
        {
            "pretooluse" => "PreToolUse",
            "posttooluse" => "PostToolUse",
            "promptsubmit" | "userpromptsubmit" => "UserPromptSubmit",
            _ => continue,
        };
        let Some(action) = object.get("action").and_then(Value::as_object) else {
            continue;
        };
        let action_type = action
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("command");
        if action_type != "command" {
            continue;
        }
        let Some(command) = action.get("command").and_then(Value::as_str) else {
            continue;
        };
        let mut hook = Map::new();
        hook.insert("type".into(), Value::String("command".into()));
        hook.insert("command".into(), Value::String(command.to_string()));
        let mut group = Map::new();
        if let Some(matcher) = object.get("matcher").and_then(Value::as_str) {
            group.insert("matcher".into(), Value::String(matcher.to_string()));
        }
        group.insert("hooks".into(), Value::Array(vec![Value::Object(hook)]));
        if let Some(items) = events
            .entry(event.to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
        {
            items.push(Value::Object(group));
        }
    }
    Value::Object(events)
}

pub(super) fn collect_kiro_source(
    source: &Path,
    agent_document: Option<&(PathBuf, Value)>,
    plan: &mut Plan,
) -> Result<(), String> {
    if let Some((path, document)) = agent_document {
        let fallback = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("agent");
        push_kiro_agent(plan, document, fallback);
    }
    let agents_dir = source.join(".kiro").join("agents");
    if agents_dir.is_dir() {
        let mut files: Vec<PathBuf> = fs::read_dir(&agents_dir)
            .map_err(|err| format!("read {}: {err}", agents_dir.display()))?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .collect();
        files.sort();
        for file in files {
            let Some(document) = read_json_file(&file)? else {
                continue;
            };
            let fallback = file
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("agent");
            push_kiro_agent(plan, &document, fallback);
        }
    }
    Ok(())
}

pub(super) fn push_kiro_agent(plan: &mut Plan, document: &Value, fallback_name: &str) {
    let Some(map) = document.as_object() else {
        return;
    };
    let raw_name = map
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(fallback_name)
        .to_string();
    let description = map
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Kiro custom agent {raw_name}"));
    let mut body = String::new();
    body.push_str(&format!("# Kiro agent: {raw_name}\n\n{description}\n"));
    if let Some(welcome) = map
        .get("welcomeMessage")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
    {
        body.push_str(&format!("\n## Welcome message\n\n{}\n", welcome.trim()));
    }
    if let Some(Value::Array(resources)) = map.get("resources") {
        let items: Vec<String> = resources
            .iter()
            .filter_map(|item| {
                item.as_str().map(str::to_string).or_else(|| {
                    item.get("source")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
            })
            .collect();
        if !items.is_empty() {
            body.push_str("\n## Resources\n");
            for item in items {
                body.push_str(&format!("\n- `{item}`"));
            }
            body.push('\n');
        }
    }
    if let Some(Value::Array(tools)) = map.get("tools") {
        let names: Vec<String> = tools
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect();
        if !names.is_empty() {
            body.push_str(&format!("\n## Declared tools\n\n{}\n", names.join(", ")));
        }
    }
    if let Some(servers) = map.get("mcpServers").and_then(Value::as_object) {
        if !servers.is_empty() {
            let names: Vec<&str> = servers.keys().map(String::as_str).collect();
            body.push_str(&format!("\n## MCP servers\n\n{}\n", names.join(", ")));
        }
    }
    let mut expert_names: BTreeSet<String> = plan
        .experts
        .iter()
        .map(|expert| expert.install_name.clone())
        .collect();
    let expert_slug = unique_skill_name(
        &sanitize_expert_slug(&plan.name),
        &format!("agent-{}", sanitize_expert_slug(&raw_name)),
        &mut expert_names,
    );
    let mut front = String::new();
    front.push_str("---\n");
    front.push_str(&format!("name: {}\n", yaml_scalar(&raw_name)));
    front.push_str(&format!("slug: {expert_slug}\n"));
    front.push_str(&format!("description: {}\n", yaml_scalar(&description)));
    front.push_str("enabled: true\n");
    if let Some(model) = map
        .get("model")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
    {
        front.push_str(&format!("model: {}\n", yaml_scalar(model)));
    }
    front.push_str("---\n\n");
    front.push_str(&body);
    plan.experts.push(ExpertPlan {
        install_name: expert_slug.clone(),
        markdown: front,
    });
    let mut skill_names: BTreeSet<String> = plan
        .skills
        .iter()
        .map(|skill| skill.install_name.clone())
        .collect();
    let install_name = unique_skill_name(
        &plan.name.clone(),
        &format!("agent-{}", sanitize_slug(&raw_name)),
        &mut skill_names,
    );
    let skill_body = format!(
        "Imported Kiro agent role `{raw_name}` is installed as a native H-Agent expert `{expert_slug}`.\n\n\
         Call the `subagent` tool with `persona: \"{expert_slug}\"` to delegate to this role.\n\n---\n\n{body}"
    );
    plan.skills.push(SkillPlan {
        install_name,
        payload: SkillPayload::Generated {
            description,
            body: skill_body,
        },
    });
}

pub(super) fn is_goose_recipe(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    let recipe = map.get("recipe").and_then(Value::as_object).unwrap_or(map);
    let has_title = recipe
        .get("title")
        .and_then(Value::as_str)
        .is_some_and(|title| !title.trim().is_empty());
    let has_body = ["instructions", "prompt"].iter().any(|key| {
        recipe
            .get(*key)
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    });
    has_title && has_body
}

pub(super) fn parse_goose_document(path: &Path) -> Option<Value> {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default();
    let value = if ext == "json" {
        read_json_file(path).ok().flatten()?
    } else if ext == "yaml" || ext == "yml" {
        let text = read_text_limited(path, 8 * 1024 * 1024)?;
        parse_yaml_subset(&text).ok()?
    } else {
        return None;
    };
    is_goose_recipe(&value).then_some(value)
}

pub(super) fn find_goose_document(source: &Path) -> Option<(PathBuf, Value)> {
    for path in collect_document_candidates(source) {
        if let Some(value) = parse_goose_document(&path) {
            return Some((path, value));
        }
    }
    None
}

pub(super) fn goose_recipe_map(value: &Value) -> Option<&Map<String, Value>> {
    let map = value.as_object()?;
    Some(map.get("recipe").and_then(Value::as_object).unwrap_or(map))
}

pub(super) fn goose_extensions_to_servers(recipe: &Map<String, Value>) -> Map<String, Value> {
    let mut servers = Map::new();
    let Some(Value::Array(extensions)) = recipe.get("extensions") else {
        return servers;
    };
    for (index, item) in extensions.iter().enumerate() {
        let Some(extension) = item.as_object() else {
            continue;
        };
        let name = extension
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("extension-{}", index + 1));
        let kind = extension
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("stdio")
            .to_ascii_lowercase();
        if kind == "builtin" {
            continue;
        }
        let mut spec = Map::new();
        if matches!(kind.as_str(), "stdio" | "command" | "local") {
            let command = extension
                .get("cmd")
                .or_else(|| extension.get("command"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if command.trim().is_empty() {
                continue;
            }
            spec.insert("type".into(), Value::String("stdio".into()));
            spec.insert("command".into(), Value::String(command.to_string()));
            if let Some(args) = extension.get("args").and_then(Value::as_array) {
                spec.insert("args".into(), Value::Array(args.clone()));
            }
            if let Some(env) = extension.get("env") {
                spec.insert("env".into(), env.clone());
            }
            if let Some(seconds) = extension.get("timeout").and_then(Value::as_u64) {
                spec.insert("timeoutMs".into(), Value::Number((seconds * 1000).into()));
            }
        } else if matches!(
            kind.as_str(),
            "sse" | "http" | "remote" | "streamable_http" | "streamable-http"
        ) {
            let url = extension
                .get("uri")
                .or_else(|| extension.get("url"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if url.trim().is_empty() {
                continue;
            }
            let transport = if kind == "sse" { "sse" } else { "http" };
            spec.insert("type".into(), Value::String(transport.into()));
            spec.insert("url".into(), Value::String(url.to_string()));
            if let Some(headers) = extension.get("headers") {
                spec.insert("headers".into(), headers.clone());
            }
        } else {
            continue;
        }
        servers.insert(name, Value::Object(spec));
    }
    servers
}

pub(super) fn goose_source_manifest(
    source: &Path,
    document: Option<&(PathBuf, Value)>,
) -> Option<Map<String, Value>> {
    if let Some((_, value)) = document {
        let recipe = goose_recipe_map(value)?;
        let title = recipe
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("goose-recipe");
        let description = recipe
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("Goose recipe");
        let version = recipe
            .get("version")
            .map(value_scalar_text)
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "0.0.0".to_string());
        let mut manifest = Map::new();
        manifest.insert("name".into(), Value::String(title.to_string()));
        manifest.insert("version".into(), Value::String(version));
        manifest.insert("description".into(), Value::String(description.to_string()));
        let servers = goose_extensions_to_servers(recipe);
        if !servers.is_empty() {
            manifest.insert("mcpServers".into(), Value::Object(servers));
        }
        return Some(manifest);
    }
    let recipes_dir = source.join(".goose").join("recipes");
    if !(recipes_dir.is_dir() || source.join(".goosehints").is_file()) {
        return None;
    }
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("goose-recipes");
    let mut manifest = Map::new();
    manifest.insert("name".into(), Value::String(name.to_string()));
    manifest.insert("version".into(), Value::String("0.0.0".into()));
    manifest.insert(
        "description".into(),
        Value::String("Goose recipes and project hints".into()),
    );
    Some(manifest)
}

pub(super) fn collect_goose_source(
    source: &Path,
    document: Option<&(PathBuf, Value)>,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut recipes: Vec<(String, Value)> = Vec::new();
    if let Some((path, value)) = document {
        let label = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("recipe")
            .to_string();
        recipes.push((label, value.clone()));
    }
    let recipes_dir = source.join(".goose").join("recipes");
    if recipes_dir.is_dir() {
        let mut files: Vec<PathBuf> = fs::read_dir(&recipes_dir)
            .map_err(|err| format!("read {}: {err}", recipes_dir.display()))?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        matches!(ext.to_ascii_lowercase().as_str(), "yaml" | "yml" | "json")
                    })
            })
            .collect();
        files.sort();
        for file in files {
            if let Some(value) = parse_goose_document(&file) {
                let label = file
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("recipe")
                    .to_string();
                recipes.push((label, value));
            }
        }
    }
    let mut names: BTreeSet<String> = plan
        .skills
        .iter()
        .map(|skill| skill.install_name.clone())
        .collect();
    let mut builtin_count = 0usize;
    for (fallback, value) in recipes {
        let Some(recipe) = goose_recipe_map(&value) else {
            continue;
        };
        let title = recipe
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(&fallback)
            .to_string();
        let description = recipe
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("Goose recipe")
            .to_string();
        if let Some(Value::Array(extensions)) = recipe.get("extensions") {
            builtin_count += extensions
                .iter()
                .filter(|item| {
                    item.get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("builtin"))
                })
                .count();
        }
        let mut body = format!("# {title}\n\n{description}\n");
        if let Some(instructions) = recipe.get("instructions").and_then(Value::as_str) {
            if !instructions.trim().is_empty() {
                body.push_str(&format!("\n## Instructions\n\n{}\n", instructions.trim()));
            }
        }
        if let Some(prompt) = recipe.get("prompt").and_then(Value::as_str) {
            if !prompt.trim().is_empty() {
                body.push_str(&format!("\n## Initial prompt\n\n{}\n", prompt.trim()));
            }
        }
        if let Some(Value::Array(activities)) = recipe.get("activities") {
            let items: Vec<String> = activities
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect();
            if !items.is_empty() {
                body.push_str("\n## Activities\n");
                for item in items {
                    body.push_str(&format!("\n- {item}"));
                }
                body.push('\n');
            }
        }
        if let Some(Value::Array(parameters)) = recipe.get("parameters") {
            let mut lines = Vec::new();
            for parameter in parameters {
                let Some(object) = parameter.as_object() else {
                    continue;
                };
                let key = object
                    .get("key")
                    .and_then(Value::as_str)
                    .unwrap_or("parameter");
                let requirement = object
                    .get("requirement")
                    .and_then(Value::as_str)
                    .unwrap_or("optional");
                let input_type = object
                    .get("input_type")
                    .and_then(Value::as_str)
                    .unwrap_or("string");
                let note = object
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                lines.push(format!("- `{key}` ({input_type}, {requirement}): {note}"));
            }
            if !lines.is_empty() {
                body.push_str("\n## Parameters\n\n");
                body.push_str(&lines.join("\n"));
                body.push('\n');
            }
        }
        if let Some(Value::Array(sub_recipes)) = recipe.get("sub_recipes") {
            let items: Vec<String> = sub_recipes
                .iter()
                .filter_map(|item| {
                    let object = item.as_object()?;
                    let name = object.get("name").and_then(Value::as_str)?;
                    let path = object.get("path").and_then(Value::as_str)?;
                    Some(format!("- `{name}` -> `{path}`"))
                })
                .collect();
            if !items.is_empty() {
                body.push_str("\n## Sub-recipes\n\n");
                body.push_str(&items.join("\n"));
                body.push('\n');
            }
        }
        let install_name = unique_skill_name(
            &plan.name.clone(),
            &format!("recipe-{}", sanitize_slug(&title)),
            &mut names,
        );
        plan.skills.push(SkillPlan {
            install_name,
            payload: SkillPayload::Generated { description, body },
        });
    }
    if builtin_count > 0 {
        plan.partial = true;
        plan.warnings.push(format!(
            "{builtin_count} Goose built-in extension(s) were not migrated; H-Agent uses its own built-in tools"
        ));
    }
    Ok(())
}

pub(super) fn openhands_source_manifest(source: &Path) -> Option<Map<String, Value>> {
    let relevant = [
        ".openhands",
        ".microagents",
        ".openhands/mcp.json",
        ".openhands/hooks.json",
    ];
    if !any_exists(source, &relevant) {
        return None;
    }
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("openhands-plugin");
    let mut manifest = Map::new();
    manifest.insert("name".into(), Value::String(name.to_string()));
    manifest.insert("version".into(), Value::String("0.0.0".into()));
    manifest.insert(
        "description".into(),
        Value::String("OpenHands microagents, skills, agents and hooks".into()),
    );
    for context in ["AGENTS.md", "CLAUDE.md", "GEMINI.md"] {
        if source.join(context).is_file() {
            manifest.insert("context".into(), Value::String(context.into()));
            break;
        }
    }
    Some(manifest)
}

pub(super) fn generic_agent_source_manifest(source: &Path) -> Option<Map<String, Value>> {
    let context_files = ["AGENTS.md", "CLAUDE.md", "GEMINI.md", "QWEN.md"];
    let has_context = any_exists(source, &context_files);
    let has_skill = source.join("SKILL.md").is_file()
        || [
            "skills",
            ".agents/skills",
            ".agent/skills",
            ".claude/skills",
            ".cursor/skills",
            ".github/skills",
            ".qwen/skills",
            ".kimi/skills",
            ".kiro/skills",
            ".openhands/skills",
            ".trae/skills",
            ".qoder/skills",
            ".codebuddy/skills",
        ]
        .iter()
        .any(|path| source.join(path).is_dir());
    let has_components = any_exists(
        source,
        &[
            "commands",
            "prompts",
            "agents",
            "subagents",
            ".agents/commands",
            ".agents/agents",
            ".agents/mcp.json",
            ".claude/commands",
            ".claude/agents",
            ".agent/commands",
            ".agent/agents",
            ".agent/rules",
            ".agent/workflows",
            ".trae/rules",
            ".qoder/rules",
            ".codebuddy/rules",
            ".cursor/commands",
            ".qwen/commands",
            ".kimi/commands",
            ".openhands/agents",
            ".windsurf/workflows",
            ".continue/prompts",
            "mcp.json",
            ".mcp.json",
            "mcp_servers.json",
            "hooks.json",
            "hooks/hooks.json",
        ],
    );
    if !(has_context || has_skill || has_components) {
        return None;
    }
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("agent-package");
    let mut manifest = Map::new();
    manifest.insert("name".into(), Value::String(name.to_string()));
    manifest.insert("version".into(), Value::String("0.0.0".into()));
    manifest.insert(
        "description".into(),
        Value::String("Agent package imported from generic agent conventions".into()),
    );
    Some(manifest)
}

pub(super) fn collect_openhands_source(source: &Path, plan: &mut Plan) -> Result<(), String> {
    let mut names: BTreeSet<String> = plan
        .skills
        .iter()
        .map(|skill| skill.install_name.clone())
        .collect();
    let mut converted = 0usize;
    for relative in [".openhands/microagents", ".microagents"] {
        let dir = source.join(relative);
        if !dir.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        walk_files(&dir, 0, &mut files)?;
        files.sort();
        for file in files {
            if file
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown"))
                != Some(true)
            {
                continue;
            }
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            let (fields, body) = split_frontmatter(&text);
            let body = body.trim();
            if body.is_empty() {
                continue;
            }
            let raw_name = fields
                .get("name")
                .cloned()
                .or_else(|| {
                    file.file_stem()
                        .and_then(|stem| stem.to_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "microagent".to_string());
            let description = fields
                .get("description")
                .cloned()
                .unwrap_or_else(|| first_line_summary(body, "OpenHands microagent"));
            let mut skill_body = String::new();
            if let Some(triggers) = fields.get("triggers") {
                if !triggers.trim().is_empty() {
                    skill_body.push_str(&format!(
                        "OpenHands activates this microagent on triggers: {triggers}.\n\n"
                    ));
                }
            }
            skill_body.push_str(body);
            let install_name = unique_skill_name(
                &plan.name.clone(),
                &format!("microagent-{}", sanitize_slug(&raw_name)),
                &mut names,
            );
            plan.skills.push(SkillPlan {
                install_name,
                payload: SkillPayload::Generated {
                    description,
                    body: skill_body,
                },
            });
            converted += 1;
        }
    }
    if converted > 0 {
        plan.warnings.push(format!(
            "{converted} OpenHands microagent(s) were converted to H-Agent skills"
        ));
    }
    if source.join(".openhands").join("setup.sh").is_file() {
        plan.warnings.push(
            "OpenHands .openhands/setup.sh is not executed automatically; review it before use"
                .to_string(),
        );
        plan.partial = true;
    }
    Ok(())
}

pub(super) fn find_jetbrains_plugin_xml(source: &Path) -> Option<(PathBuf, String)> {
    for relative in [
        "META-INF/plugin.xml",
        "plugin.xml",
        "src/main/resources/META-INF/plugin.xml",
        "resources/META-INF/plugin.xml",
    ] {
        let path = source.join(relative);
        if !path.is_file() {
            continue;
        }
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        if metadata.len() > 4 * 1024 * 1024 {
            continue;
        }
        if let Ok(text) = fs::read_to_string(&path) {
            if text.contains("<idea-plugin")
                || text.contains("<idea-version")
                || text.contains("<id>")
            {
                return Some((path, text));
            }
        }
    }
    None
}

pub(super) fn xml_tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let start = xml.find(&open)?;
    let after = &xml[start + open.len()..];
    let tag_end = after.find('>')?;
    let body_start = start + open.len() + tag_end + 1;
    let close = format!("</{tag}>");
    let body_end = xml[body_start..].find(&close)? + body_start;
    let raw = xml[body_start..body_end].trim();
    let raw = raw
        .strip_prefix("<![CDATA[")
        .and_then(|value| value.strip_suffix("]]>"))
        .unwrap_or(raw);
    Some(raw.trim().to_string())
}

pub(super) fn xml_attr(tag_markup: &str, attr: &str) -> Option<String> {
    let double = format!("{attr}=\"");
    let single = format!("{attr}='");
    if let Some(start) = tag_markup.find(&double) {
        let rest = &tag_markup[start + double.len()..];
        let end = rest.find('"')?;
        return Some(rest[..end].to_string());
    }
    if let Some(start) = tag_markup.find(&single) {
        let rest = &tag_markup[start + single.len()..];
        let end = rest.find('\'')?;
        return Some(rest[..end].to_string());
    }
    None
}

pub(super) fn jetbrains_plugin_manifest(xml: &str) -> Map<String, Value> {
    let mut map = Map::new();
    let id = xml_tag_text(xml, "id").unwrap_or_default();
    let name = xml_tag_text(xml, "name")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| id.clone());
    let version = xml_tag_text(xml, "version").unwrap_or_default();
    let description = xml_tag_text(xml, "description")
        .map(|value| strip_xml_tags(&value))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "JetBrains plugin".to_string());
    let homepage = xml
        .find("<vendor")
        .map(|start| {
            let tail = &xml[start..];
            let end = tail.find('>').unwrap_or(tail.len());
            xml_attr(&tail[..end], "url").unwrap_or_default()
        })
        .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
        .unwrap_or_default();
    map.insert(
        "name".to_string(),
        Value::String(if name.trim().is_empty() {
            "jetbrains-plugin".to_string()
        } else {
            name
        }),
    );
    map.insert("version".to_string(), Value::String(version));
    map.insert("description".to_string(), Value::String(description));
    map.insert("homepage".to_string(), Value::String(homepage));
    map
}

pub(super) fn strip_xml_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn collect_jetbrains_plugin(jetbrains_xml: &Option<(PathBuf, String)>, plan: &mut Plan) {
    let Some((_, xml)) = jetbrains_xml else {
        return;
    };
    let id = xml_tag_text(xml, "id").unwrap_or_default();
    let version = xml_tag_text(xml, "version").unwrap_or_default();
    let description = xml_tag_text(xml, "description")
        .map(|value| strip_xml_tags(&value))
        .unwrap_or_default();
    let vendor = {
        let text = xml_tag_text(xml, "vendor").unwrap_or_default();
        let url = xml
            .find("<vendor")
            .map(|start| {
                let tail = &xml[start..];
                let end = tail.find('>').unwrap_or(tail.len());
                xml_attr(&tail[..end], "url").unwrap_or_default()
            })
            .unwrap_or_default();
        if url.is_empty() {
            text
        } else {
            format!("{} ({url})", text.trim())
        }
    };
    let mut actions: Vec<(String, String, String)> = Vec::new();
    let mut search = xml.as_str();
    while let Some(pos) = search.find("<action") {
        let tail = &search[pos..];
        let after_name = &tail["<action".len()..];
        let first = after_name.chars().next();
        if first.is_some_and(|ch| !ch.is_whitespace() && ch != '>' && ch != '/') {
            search = after_name;
            continue;
        }
        let end = tail.find('>').unwrap_or(tail.len());
        let markup = &tail[..end];
        let action_id = xml_attr(markup, "id").unwrap_or_default();
        let text = xml_attr(markup, "text").unwrap_or_default();
        let desc = xml_attr(markup, "description").unwrap_or_default();
        if !action_id.is_empty() || !text.is_empty() {
            actions.push((action_id, text, desc));
        }
        search = &tail[end.min(tail.len())..];
        if end >= tail.len() {
            break;
        }
    }
    let mut context = format!("# Imported JetBrains plugin: {}\n\n", plan.name);
    if !id.is_empty() {
        context.push_str(&format!("- Plugin ID: `{id}`\n"));
    }
    if !version.is_empty() {
        context.push_str(&format!("- Version: `{version}`\n"));
    }
    if !vendor.trim().is_empty() {
        context.push_str(&format!("- Vendor: {}\n", vendor.trim()));
    }
    if !description.is_empty() {
        context.push_str(&format!("\n{description}\n"));
    }
    if !actions.is_empty() {
        context.push_str("\n## Actions (reference only)\n\n");
        for (action_id, text, desc) in actions.iter().take(200) {
            let label = if text.is_empty() { action_id } else { text };
            context.push_str(&format!("- **{label}**"));
            if !action_id.is_empty() {
                context.push_str(&format!(" (`{action_id}`)"));
            }
            if !desc.is_empty() {
                context.push_str(&format!(": {desc}"));
            }
            context.push('\n');
        }
    }
    context.push_str(
        "\n> JetBrains plugins are JVM bytecode inside the IntelliJ platform. H-Agent imports \
         this plugin's metadata and action index as reference context; its actions are not \
         executable outside the IDE.\n",
    );
    append_generated_context(plan, &context);
    plan.partial = true;
    plan.warnings.push(
        "JetBrains JVM bytecode and IDE actions cannot run in the Node adapter; imported plugin \
         metadata and action index as reference context"
            .to_string(),
    );
}

pub(super) fn value_scalar_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_string(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        _ => String::new(),
    }
}

pub(super) fn collect_document_candidates(source: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut push_dir = |dir: &Path| {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                files.push(path);
            }
        }
    };
    push_dir(source);
    for sub in ["dsl", "workflows", "workflow", "export"] {
        let dir = source.join(sub);
        if dir.is_dir() {
            push_dir(&dir);
        }
    }
    files.sort();
    files
}

pub(super) fn read_text_limited(path: &Path, limit: u64) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    if metadata.len() > limit {
        return None;
    }
    fs::read_to_string(path).ok()
}

pub(super) fn is_dify_document(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    if map.get("kind").and_then(Value::as_str) == Some("app") {
        return true;
    }
    map.get("app").and_then(Value::as_object).is_some()
        && map.get("workflow").and_then(Value::as_object).is_some()
}

pub(super) fn find_dify_document(source: &Path) -> Option<(PathBuf, Value)> {
    for path in collect_document_candidates(source) {
        let ext = path
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase())
            .unwrap_or_default();
        if ext != "yml" && ext != "yaml" {
            continue;
        }
        let Some(text) = read_text_limited(&path, 8 * 1024 * 1024) else {
            continue;
        };
        if let Ok(value) = parse_yaml_subset(&text) {
            if is_dify_document(&value) {
                return Some((path, value));
            }
        }
    }
    None
}

pub(super) fn dify_app_manifest(document: &Value) -> Map<String, Value> {
    let app = document.get("app").and_then(Value::as_object);
    let name = app
        .and_then(|map| map.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("dify-app");
    let mode = app
        .and_then(|map| map.get("mode"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("app");
    let description = app
        .and_then(|map| map.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Dify {mode} app"));
    let version = document
        .get("version")
        .map(value_scalar_text)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "0.0.0".to_string());
    let mut map = Map::new();
    map.insert("name".to_string(), Value::String(name.to_string()));
    map.insert("version".to_string(), Value::String(version));
    map.insert("description".to_string(), Value::String(description));
    map.insert("homepage".to_string(), Value::String(String::new()));
    map
}

pub(super) fn is_coze_document(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    if map.contains_key("bot_id") || map.contains_key("prompt_info") {
        return true;
    }
    if let Some(nodes) = map.get("nodes").and_then(Value::as_array) {
        if nodes.iter().any(|node| {
            node.as_object().is_some_and(|object| {
                object.contains_key("nodeType")
                    || object.contains_key("type")
                    || object.contains_key("data")
            })
        }) {
            return true;
        }
    }
    false
}

pub(super) fn find_coze_document(source: &Path) -> Option<(PathBuf, Value)> {
    for path in collect_document_candidates(source) {
        let ext = path
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase())
            .unwrap_or_default();
        if ext != "json" {
            continue;
        }
        let Some(text) = read_text_limited(&path, 8 * 1024 * 1024) else {
            continue;
        };
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            if is_coze_document(&value) {
                return Some((path, value));
            }
        }
    }
    None
}

pub(super) fn coze_app_manifest(document: &Value) -> Map<String, Value> {
    let root = document
        .get("bot")
        .and_then(Value::as_object)
        .or_else(|| document.as_object());
    let name = root
        .and_then(|map| map.get("name").or_else(|| map.get("bot_name")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("coze-app");
    let description = root
        .and_then(|map| map.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "Coze bot or workflow export".to_string());
    let version = root
        .and_then(|map| map.get("version"))
        .map(value_scalar_text)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "0.0.0".to_string());
    let mut map = Map::new();
    map.insert("name".to_string(), Value::String(name.to_string()));
    map.insert("version".to_string(), Value::String(version));
    map.insert("description".to_string(), Value::String(description));
    map.insert("homepage".to_string(), Value::String(String::new()));
    map
}

pub(super) fn prompt_key_matches(key: &str) -> bool {
    let normalized: String = key
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    matches!(
        normalized.as_str(),
        "prompt"
            | "prompttemplate"
            | "systemprompt"
            | "preprompt"
            | "instruction"
            | "instructions"
            | "openingstatement"
            | "persona"
            | "roleprompt"
    )
}

pub(super) fn prompt_value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(prompt_value_text)
            .filter(|part| !part.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(map) => {
            if let Some(text) = map.get("text").and_then(Value::as_str) {
                if let Some(role) = map.get("role").and_then(Value::as_str) {
                    if !role.trim().is_empty() {
                        return format!("[{}]\n{}", role.trim(), text.trim());
                    }
                }
                return text.trim().to_string();
            }
            for key in ["prompt", "value", "content", "instruction"] {
                if let Some(text) = map.get(key).and_then(Value::as_str) {
                    if !text.trim().is_empty() {
                        return text.trim().to_string();
                    }
                }
            }
            map.values()
                .filter_map(|value| match value {
                    Value::String(text) => Some(text.trim().to_string()),
                    _ => None,
                })
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ => String::new(),
    }
}

pub(super) fn truncate_at_char_boundary(text: &str, limit: usize) -> (&str, bool) {
    if text.len() <= limit {
        return (text, false);
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

pub(super) fn collect_declarative_prompts(
    value: &Value,
    prompts: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
    budget: &mut usize,
    truncated: &mut bool,
) {
    match value {
        Value::Object(map) => {
            if let Some(key) = map.get("key").and_then(Value::as_str) {
                if prompt_key_matches(key) {
                    if let Some(prompt_value) = map.get("value") {
                        let text = prompt_value_text(prompt_value);
                        push_collected_prompt(&text, prompts, seen, budget, truncated);
                        return;
                    }
                }
            }
            for (key, child) in map {
                if prompt_key_matches(key) {
                    let text = prompt_value_text(child);
                    push_collected_prompt(&text, prompts, seen, budget, truncated);
                } else {
                    collect_declarative_prompts(child, prompts, seen, budget, truncated);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_declarative_prompts(item, prompts, seen, budget, truncated);
            }
        }
        _ => {}
    }
}

pub(super) fn push_collected_prompt(
    raw: &str,
    prompts: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
    budget: &mut usize,
    truncated: &mut bool,
) {
    let clean = raw.trim();
    if clean.is_empty() || !seen.insert(clean.to_string()) {
        return;
    }
    if *budget == 0 {
        *truncated = true;
        return;
    }
    let (piece, cut) = truncate_at_char_boundary(clean, *budget);
    if cut {
        *truncated = true;
    }
    let piece = piece.trim();
    if !piece.is_empty() {
        *budget -= piece.len();
        prompts.push(piece.to_string());
    }
}

pub(super) fn document_node_outline(document: &Value) -> Vec<String> {
    let nodes = document
        .pointer("/workflow/graph/nodes")
        .and_then(Value::as_array)
        .or_else(|| {
            document
                .get("graph")
                .and_then(|graph| graph.get("nodes"))
                .and_then(Value::as_array)
        })
        .or_else(|| {
            document
                .get("workflow")
                .and_then(|workflow| workflow.get("nodes"))
                .and_then(Value::as_array)
        })
        .or_else(|| document.get("nodes").and_then(Value::as_array));
    let Some(nodes) = nodes else {
        return Vec::new();
    };
    let mut outline = Vec::new();
    for node in nodes {
        let Some(object) = node.as_object() else {
            continue;
        };
        let data = object
            .get("data")
            .and_then(Value::as_object)
            .unwrap_or(object);
        let node_type = first_nonempty([
            data.get("nodeType").and_then(Value::as_str).unwrap_or(""),
            data.get("type").and_then(Value::as_str).unwrap_or(""),
            object.get("type").and_then(Value::as_str).unwrap_or(""),
            object.get("nodeType").and_then(Value::as_str).unwrap_or(""),
        ]);
        let title = first_nonempty([
            data.get("title").and_then(Value::as_str).unwrap_or(""),
            data.get("name").and_then(Value::as_str).unwrap_or(""),
            data.get("desc").and_then(Value::as_str).unwrap_or(""),
            object.get("title").and_then(Value::as_str).unwrap_or(""),
            object.get("name").and_then(Value::as_str).unwrap_or(""),
        ]);
        if node_type.is_empty() && title.is_empty() {
            continue;
        }
        let label = if node_type.is_empty() {
            title.to_string()
        } else if title.is_empty() {
            node_type.to_string()
        } else {
            format!("{node_type} — {title}")
        };
        if !outline.contains(&label) {
            outline.push(label);
        }
    }
    outline
}

pub(super) fn app_skill_body(
    vendor: &str,
    name: &str,
    description: &str,
    mode: Option<&str>,
    outline: &[String],
    prompts: &[String],
    truncated: bool,
) -> String {
    let mut body = format!("# Imported {vendor} app: {name}\n\n");
    if let Some(mode) = mode.filter(|value| !value.trim().is_empty()) {
        body.push_str(&format!("- Mode: `{}`\n", mode.trim()));
    }
    body.push_str(&format!("\n{description}\n\n"));
    body.push_str(&format!(
        "> Declarative import from {vendor}: the app's prompts and workflow outline are \
         preserved, but its hosted runtime, tools/plugins, knowledge bases, model references \
         and API credentials are not migrated. Follow the prompts below as the app's \
         instructions.\n"
    ));
    if !outline.is_empty() {
        body.push_str("\n## Workflow outline\n\n");
        for item in outline {
            body.push_str(&format!("- {item}\n"));
        }
    }
    if !prompts.is_empty() {
        body.push_str("\n## Prompts\n\n");
        for (index, prompt) in prompts.iter().enumerate() {
            body.push_str(&format!("### Prompt {}\n\n{prompt}\n\n", index + 1));
        }
    }
    if truncated {
        body.push_str(
            "\n_Some workflow prompts were truncated to keep the imported skill bounded._\n",
        );
    }
    body
}

pub(super) fn collect_dify_app(document: &Value, plan: &mut Plan) {
    let app = document.get("app").and_then(Value::as_object);
    let name = app
        .and_then(|map| map.get("name"))
        .and_then(Value::as_str)
        .unwrap_or(&plan.name);
    let description = app
        .and_then(|map| map.get("description"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("Dify app");
    let mode = app.and_then(|map| map.get("mode")).and_then(Value::as_str);
    let outline = document_node_outline(document);
    let mut prompts = Vec::new();
    let mut seen = BTreeSet::new();
    let mut budget = 80_000usize;
    let mut truncated = false;
    collect_declarative_prompts(
        document,
        &mut prompts,
        &mut seen,
        &mut budget,
        &mut truncated,
    );
    let body = app_skill_body(
        "Dify",
        name,
        description,
        mode,
        &outline,
        &prompts,
        truncated,
    );
    let skill_description = format!("Dify app {name}: {}", description.trim());
    push_generated_skill(plan, "app", skill_description, body);
    plan.partial = true;
    plan.warnings.push(
        "Dify runtime, knowledge bases, tools and API credentials are not migrated; imported \
         app prompts and workflow outline as a generated skill"
            .to_string(),
    );
    if truncated {
        plan.warnings
            .push("Dify workflow prompts were truncated at the import size bound".to_string());
    }
}

pub(super) fn collect_coze_app(document: &Value, plan: &mut Plan) {
    let root = document
        .get("bot")
        .and_then(Value::as_object)
        .or_else(|| document.as_object());
    let name = root
        .and_then(|map| map.get("name").or_else(|| map.get("bot_name")))
        .and_then(Value::as_str)
        .unwrap_or(&plan.name);
    let description = root
        .and_then(|map| map.get("description"))
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("Coze bot or workflow export");
    let root_type = root.and_then(|map| map.get("nodeType").and_then(Value::as_str));
    let outline = document_node_outline(document);
    let mut prompts = Vec::new();
    let mut seen = BTreeSet::new();
    let mut budget = 80_000usize;
    let mut truncated = false;
    collect_declarative_prompts(
        document,
        &mut prompts,
        &mut seen,
        &mut budget,
        &mut truncated,
    );
    let body = app_skill_body(
        "Coze",
        name,
        description,
        root_type,
        &outline,
        &prompts,
        truncated,
    );
    let skill_description = format!("Coze app {name}: {}", description.trim());
    push_generated_skill(plan, "app", skill_description, body);
    plan.partial = true;
    plan.warnings.push(
        "Coze runtime, plugins, workflows-as-services and API credentials are not migrated; \
         imported bot/workflow prompts and node outline as a generated skill"
            .to_string(),
    );
    if truncated {
        plan.warnings
            .push("Coze workflow prompts were truncated at the import size bound".to_string());
    }
}
