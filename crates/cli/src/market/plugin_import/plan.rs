//! Top-level import planning: detect the source layout and assemble a Plan.

use super::*;

pub(super) fn plan_import(source: &Path, options: &ImportOptions) -> Result<Plan, String> {
    let root_manifest = read_json_file(&source.join("plugin.json"))?;
    let root_plugin = root_manifest.as_ref().and_then(Value::as_object);
    let native = root_plugin.is_some_and(|manifest| {
        manifest
            .get("runtime")
            .and_then(Value::as_str)
            .is_some_and(|runtime| !runtime.trim().is_empty())
            && (manifest.get("entry").is_some() || manifest.get("command").is_some())
    });
    if native {
        let manifest = h_agent_plugin::manifest::read(source).map_err(|err| {
            format!(
                "cannot read native plugin {}: {}",
                source.display(),
                err.message()
            )
        })?;
        if !options.name_override.trim().is_empty() && options.name_override.trim() != manifest.name
        {
            return Err(format!(
                "`--as` cannot rename a native H-Agent plugin (manifest name is {:?}); \
                 edit plugin.json or copy it under another directory",
                manifest.name
            ));
        }
        // Native plugins bring their own runtime and need no adapter.
        let mut plan = Plan::empty(
            SourceKind::Native,
            manifest.name.clone(),
            manifest.version.clone(),
            manifest.description.clone(),
            manifest.homepage.clone(),
        );
        plan.version_source = "manifest:plugin.json".to_string();
        plan.push_detection("layout:h-agent");
        plan.push_detection("manifest:plugin.json");
        plan.push_detection("native:v1 runtime manifest");
        return Ok(plan);
    }

    let gemini = read_json_file(&source.join("gemini-extension.json"))?;
    let qwen_manifest = read_json_file(&source.join("qwen-extension.json"))?;
    let claude_manifest = read_json_file(&source.join(".claude-plugin").join("plugin.json"))?;
    let codex_manifest = read_json_file(&source.join(".codex-plugin").join("plugin.json"))?;
    let cursor_manifest = read_json_file(&source.join(".cursor-plugin").join("plugin.json"))?;
    let copilot_manifest =
        read_json_file(&source.join(".github").join("plugin").join("plugin.json"))?;
    let kimi_manifest = read_json_file(&source.join("kimi.plugin.json"))?.or(read_json_file(
        &source.join(".kimi-plugin").join("plugin.json"),
    )?);
    let goose_document = find_goose_document(source);
    let kiro_agent_document = find_kiro_agent_document(source);
    let kiro_owned = kiro_source_manifest(source);
    let goose_owned = goose_source_manifest(source, goose_document.as_ref());
    let openhands_owned = openhands_source_manifest(source);
    let generic_owned = generic_agent_source_manifest(source);
    let package_json = read_json_file(&source.join("package.json"))?;
    let opencode_config = read_jsonc_file(&source.join("opencode.json"))?
        .or(read_jsonc_file(&source.join("opencode.jsonc"))?)
        .or(read_json_file(
            &source.join(".opencode").join("opencode.json"),
        )?)
        .or(read_json_file(
            &source.join(".opencode").join("opencode.jsonc"),
        )?);
    let dsh_bundle = package_json
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|package| package.get("dsh"))
        .is_some_and(|dsh| {
            dsh.get("bundle").is_some()
                || dsh.get("client").is_some()
                || dsh.get("server").is_some()
        });
    let cline_package = package_json
        .as_ref()
        .and_then(Value::as_object)
        .is_some_and(|package| package.get("cline").is_some())
        || source.join(".cline").exists()
        || source.join(".clinerules").exists();
    let package_map = package_json.as_ref().and_then(Value::as_object);
    let opencode_manifest = opencode_config
        .as_ref()
        .and_then(Value::as_object)
        .map(|map| {
            let mut merged = package_map.cloned().unwrap_or_default();
            for (key, value) in map {
                merged.insert(key.clone(), value.clone());
            }
            merged
        });
    let auto_map: Option<Map<String, Value>> = package_map.cloned();
    let vscode_manifest = package_map.filter(|map| is_vscode_ai_extension(map));
    let jetbrains_xml = find_jetbrains_plugin_xml(source);
    let jetbrains_owned = jetbrains_xml
        .as_ref()
        .map(|(_, xml)| jetbrains_plugin_manifest(xml));
    let dify_document = find_dify_document(source);
    let dify_owned = dify_document
        .as_ref()
        .map(|(_, document)| dify_app_manifest(document));
    let coze_document = find_coze_document(source);
    let coze_owned = coze_document
        .as_ref()
        .map(|(_, document)| coze_app_manifest(document));
    let qwen_owned = qwen_manifest.as_ref().and_then(Value::as_object);
    let kimi_owned = kimi_manifest.as_ref().and_then(Value::as_object);
    let kiro_agent_owned = kiro_agent_document
        .as_ref()
        .map(|(_, document)| kiro_agent_manifest(document));

    let (kind, manifest): (SourceKind, Option<&Map<String, Value>>) = if let Some(map) = qwen_owned
    {
        (SourceKind::QwenCode, Some(map))
    } else if let Some(map) = gemini.as_ref().and_then(Value::as_object) {
        (SourceKind::GeminiCli, Some(map))
    } else if let Some(map) = kimi_owned {
        (SourceKind::KimiCode, Some(map))
    } else if let Some(map) = claude_manifest.as_ref().and_then(Value::as_object) {
        (SourceKind::ClaudeCode, Some(map))
    } else if let Some(map) = cursor_manifest.as_ref().and_then(Value::as_object) {
        (SourceKind::Cursor, Some(map))
    } else if dsh_bundle {
        (
            SourceKind::Dsh,
            package_json.as_ref().and_then(Value::as_object),
        )
    } else if let Some(map) = root_plugin {
        (SourceKind::AgentPlugins, Some(map))
    } else if let Some(map) = codex_manifest.as_ref().and_then(Value::as_object) {
        (SourceKind::Codex, Some(map))
    } else if let Some(map) = copilot_manifest.as_ref().and_then(Value::as_object) {
        (SourceKind::Copilot, Some(map))
    } else if let Some(map) = opencode_manifest.as_ref() {
        (SourceKind::OpenCode, Some(map))
    } else if cline_package {
        (SourceKind::Cline, package_map)
    } else if let Some(map) = kiro_owned.as_ref() {
        (SourceKind::Kiro, Some(map))
    } else if let Some(map) = goose_owned.as_ref() {
        (SourceKind::Goose, Some(map))
    } else if let Some(map) = openhands_owned.as_ref() {
        (SourceKind::OpenHands, Some(map))
    } else if let Some(map) = kiro_agent_owned.as_ref() {
        (SourceKind::Kiro, Some(map))
    } else if let Some(map) = vscode_manifest {
        (SourceKind::Vscode, Some(map))
    } else if looks_like_windsurf_autodiscovery(source) {
        (SourceKind::Windsurf, auto_map.as_ref())
    } else if looks_like_continue_autodiscovery(source) {
        (SourceKind::Continue, auto_map.as_ref())
    } else if looks_like_roo_autodiscovery(source) {
        (SourceKind::RooCode, auto_map.as_ref())
    } else if looks_like_copilot_autodiscovery(source) {
        (SourceKind::Copilot, auto_map.as_ref())
    } else if looks_like_opencode_autodiscovery(source) {
        (SourceKind::OpenCode, auto_map.as_ref())
    } else if looks_like_claude_autodiscovery(source) {
        (SourceKind::ClaudeCode, package_map)
    } else if let Some(map) = jetbrains_owned.as_ref() {
        (SourceKind::JetBrains, Some(map))
    } else if let Some(map) = dify_owned.as_ref() {
        (SourceKind::Dify, Some(map))
    } else if let Some(map) = coze_owned.as_ref() {
        (SourceKind::Coze, Some(map))
    } else if let Some(map) = generic_owned.as_ref() {
        (SourceKind::GenericAgent, Some(map))
    } else {
        return Err(format!(
            "{} is not a recognized plugin package (looked for native plugin.json, \
             qwen-extension.json, gemini-extension.json, kimi.plugin.json, \
             .claude-plugin/plugin.json, .codex-plugin/plugin.json, \
             .cursor-plugin/plugin.json, .github/plugin/plugin.json, root plugin.json, \
             opencode.json, .kiro agents/steering/skills, Goose recipes, OpenHands \
             microagents/skills, VS Code extension package.json, package.json with \
             dsh.bundle or cline.plugins, META-INF/plugin.xml, Dify app/workflow YAML, \
             Coze bot/workflow JSON, and Cursor, OpenCode, Windsurf, Continue, Roo Code, \
             Copilot, Qwen Code, Kimi Code, Kiro, Goose, OpenHands or Claude component folders)",
            source.display()
        ));
    };

    let dir_name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("plugin");
    let raw_name = manifest
        .and_then(|map| map.get("name"))
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(dir_name);
    let name = if options.name_override.trim().is_empty() {
        sanitize_plugin_name(raw_name)
    } else {
        let chosen = options.name_override.trim().to_string();
        if !h_agent_plugin::is_valid_name(&chosen) {
            return Err(format!(
                "{chosen:?} is not a legal plugin name; use ^[a-z0-9][a-z0-9._-]{{0,63}}$"
            ));
        }
        chosen
    };
    if !h_agent_plugin::is_valid_name(&name) {
        return Err(format!(
            "cannot derive a legal H-Agent plugin name from {raw_name:?}"
        ));
    }
    let version = manifest
        .and_then(|map| map.get("version"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("0.0.0")
        .to_string();
    let description = manifest
        .and_then(|map| map.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("Plugin imported from another coding agent")
        .to_string();
    let homepage = manifest
        .and_then(|map| map.get("homepage"))
        .and_then(Value::as_str)
        .filter(|value| value.starts_with("http://") || value.starts_with("https://"))
        .unwrap_or("")
        .to_string();

    let installed_root = options.plugin_root.join(&name);
    let version_source = manifest_version_source(kind, source, manifest);
    let mut plan = Plan::empty(kind, name.clone(), version, description, homepage);
    plan.version_source = version_source;
    record_layout_evidence(kind, source, package_json.as_ref(), manifest, &mut plan);

    collect_skills(source, kind, manifest, &name, &mut plan)?;
    collect_commands(source, kind, manifest, &name, &installed_root, &mut plan)?;
    collect_agents(source, kind, manifest, &name, &installed_root, &mut plan)?;
    collect_context(source, kind, manifest, &mut plan);
    collect_mcp(source, kind, manifest, &installed_root, &mut plan)?;
    collect_hooks(source, kind, manifest, &installed_root, &mut plan)?;
    if kind == SourceKind::GeminiCli || kind == SourceKind::QwenCode {
        collect_gemini_filters(manifest, &mut plan);
    }
    if kind == SourceKind::Dsh {
        collect_dsh_runtime(source, package_json.as_ref(), &mut plan)?;
    }
    if kind == SourceKind::OpenCode {
        collect_opencode_config(manifest, &installed_root, &mut plan)?;
        collect_opencode_runtime(source, manifest, &mut plan)?;
    }
    if kind == SourceKind::Cline {
        collect_cline_runtime(source, package_json.as_ref(), &mut plan)?;
    }
    if kind == SourceKind::RooCode {
        collect_roomodes(source, &mut plan)?;
    }
    if kind == SourceKind::Continue {
        collect_continue_config(source, &installed_root, &mut plan)?;
    }
    match kind {
        SourceKind::Kiro => {
            collect_kiro_source(source, kiro_agent_document.as_ref(), &mut plan)?;
        }
        SourceKind::Goose => {
            collect_goose_source(source, goose_document.as_ref(), &mut plan)?;
        }
        SourceKind::OpenHands => collect_openhands_source(source, &mut plan)?,
        SourceKind::Vscode => collect_vscode_extension(source, manifest, &mut plan)?,
        SourceKind::JetBrains => collect_jetbrains_plugin(&jetbrains_xml, &mut plan),
        SourceKind::Dify => {
            if let Some((_, document)) = dify_document.as_ref() {
                collect_dify_app(document, &mut plan);
            }
        }
        SourceKind::Coze => {
            if let Some((_, document)) = coze_document.as_ref() {
                collect_coze_app(document, &mut plan);
            }
        }
        _ => {}
    }
    if kind == SourceKind::KimiCode {
        plan.partial = true;
        plan.warnings.push(
            "Kimi Code Python tools and host APIs are not migrated; declarative skills, commands, agents, MCP and hooks were imported".to_string(),
        );
    }
    if kind == SourceKind::Kiro {
        plan.partial = true;
        plan.warnings.push(
            "Kiro host UI and permission semantics are not migrated; agents, steering, skills, hooks and MCP were imported".to_string(),
        );
    }
    if kind == SourceKind::QwenCode {
        if manifest
            .and_then(|map| map.get("channels"))
            .and_then(Value::as_array)
            .is_some_and(|items| !items.is_empty())
        {
            plan.partial = true;
            plan.warnings.push(
                "Qwen Code extension channels are not migrated; use H-Agent's own channels"
                    .to_string(),
            );
        }
        if manifest
            .and_then(|map| map.get("settings"))
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|item| {
                    item.get("envVar").is_some_and(|value| !value.is_null())
                        || item.get("settings").is_some()
                })
            })
        {
            plan.partial = true;
            plan.warnings.push(
                "Qwen Code extension settings/env vars must be configured in H-Agent manually"
                    .to_string(),
            );
        }
    }
    if manifest.and_then(|map| map.get("apps")).is_some() {
        plan.warnings
            .push("plugin `apps` references already-registered external MCP apps; those are not copied automatically".to_string());
    }

    if plan.skills.is_empty()
        && plan.experts.is_empty()
        && plan.mcp.is_empty()
        && plan.hooks.is_empty()
        && plan.context.is_none()
        && plan.commands.is_empty()
        && plan.dsh_runtime.is_empty()
        && plan.dsh_client.is_none()
        && plan.vendor_runtime.is_none()
        && plan.generated_context.is_none()
    {
        return Err(format!(
            "{} declares the {} layout but has no importable skills, commands, agents, context, hooks, MCP servers or runtime modules",
            source.display(),
            kind.id()
        ));
    }
    plan.record_surface_evidence();
    Ok(plan)
}

const EVIDENCE_FILES: &[&str] = &[
    "plugin.json",
    ".claude-plugin/plugin.json",
    ".codex-plugin/plugin.json",
    ".cursor-plugin/plugin.json",
    ".github/plugin/plugin.json",
    "gemini-extension.json",
    "qwen-extension.json",
    "kimi.plugin.json",
    ".kimi-plugin/plugin.json",
    "package.json",
    "opencode.json",
    "opencode.jsonc",
    "META-INF/plugin.xml",
];

fn manifest_version_source(
    kind: SourceKind,
    source: &Path,
    manifest: Option<&Map<String, Value>>,
) -> String {
    let declared = manifest
        .and_then(|map| map.get("version"))
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|value| !value.is_empty());
    if !declared {
        return "default:0.0.0 (no version declared in source manifest)".to_string();
    }
    let candidates: &[&str] = match kind {
        SourceKind::Native | SourceKind::AgentPlugins => &["plugin.json"],
        SourceKind::QwenCode => &["qwen-extension.json", "package.json"],
        SourceKind::GeminiCli => &["gemini-extension.json", "package.json"],
        SourceKind::KimiCode => &[
            "kimi.plugin.json",
            ".kimi-plugin/plugin.json",
            "package.json",
        ],
        SourceKind::ClaudeCode => &[".claude-plugin/plugin.json", "package.json"],
        SourceKind::Cursor => &[".cursor-plugin/plugin.json", "package.json"],
        SourceKind::Dsh | SourceKind::Cline => &["package.json"],
        SourceKind::Codex => &[".codex-plugin/plugin.json", "package.json"],
        SourceKind::Copilot => &[".github/plugin/plugin.json", "package.json"],
        SourceKind::OpenCode => &["package.json", "opencode.json", "opencode.jsonc"],
        SourceKind::Vscode => &["package.json"],
        _ => &["package.json", "plugin.json"],
    };
    candidates
        .iter()
        .find(|relative| source.join(relative).is_file())
        .map(|relative| format!("manifest:{relative}"))
        .unwrap_or_else(|| "manifest:inferred".to_string())
}

fn record_layout_evidence(
    kind: SourceKind,
    source: &Path,
    package_json: Option<&Value>,
    manifest: Option<&Map<String, Value>>,
    plan: &mut Plan,
) {
    plan.push_detection(format!("layout:{}", kind.id()));
    for relative in EVIDENCE_FILES {
        if source.join(relative).is_file() {
            plan.push_detection(format!("file:{relative}"));
        }
    }
    if kind == SourceKind::Dsh {
        if let Some(dsh) = package_json
            .and_then(Value::as_object)
            .and_then(|package| package.get("dsh"))
            .and_then(Value::as_object)
        {
            for key in ["bundle", "server", "client"] {
                if dsh.get(key).is_some() {
                    plan.push_detection(format!("dsh:{key}"));
                }
            }
        }
    }
    if manifest.and_then(|map| map.get("apps")).is_some() {
        plan.push_detection("manifest:apps references");
    }
}

pub(super) fn append_generated_context(plan: &mut Plan, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    match &mut plan.generated_context {
        Some(existing) => {
            if !existing.ends_with('\n') {
                existing.push('\n');
            }
            existing.push('\n');
            existing.push_str(text.trim());
            existing.push('\n');
        }
        None => plan.generated_context = Some(format!("{}\n", text.trim())),
    }
    plan.context = Some("h-agent-context.md".to_string());
}

pub(super) fn push_generated_skill(plan: &mut Plan, slug: &str, description: String, body: String) {
    let raw_slug = sanitize_slug(slug);
    if raw_slug.is_empty() || body.trim().is_empty() {
        return;
    }
    let mut names: BTreeSet<String> = plan.skills.iter().map(|s| s.install_name.clone()).collect();
    let install_name = unique_skill_name(&plan.name, &format!("skill-{raw_slug}"), &mut names);
    plan.skills.push(SkillPlan {
        install_name,
        payload: SkillPayload::Generated {
            description,
            body: body.trim().to_string(),
        },
    });
}
