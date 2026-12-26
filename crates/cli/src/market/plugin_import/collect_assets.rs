//! Collectors for skills, commands, agents, rules/context and vendor configs.

use super::*;

pub(super) fn safe_relative_entry(root: &Path, raw: &str) -> Option<String> {
    let path = Path::new(raw.trim());
    if path.as_os_str().is_empty() || path.is_absolute() {
        return None;
    }
    if path.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return None;
    }
    if !root.join(path).is_file() {
        return None;
    }
    Some(path.to_string_lossy().replace('\\', "/"))
}

pub(super) fn first_nonempty<'a>(values: impl IntoIterator<Item = &'a str>) -> &'a str {
    for value in values {
        if !value.trim().is_empty() {
            return value.trim();
        }
    }
    ""
}

pub(super) fn is_vscode_ai_extension(map: &Map<String, Value>) -> bool {
    let Some(contributes) = map.get("contributes").and_then(Value::as_object) else {
        return false;
    };
    let has_tools = contributes
        .get("languageModelTools")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty());
    let has_participants = contributes
        .get("chatParticipants")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty());
    let has_skills = contributes.get("chatSkills").is_some();
    has_tools || has_participants || has_skills
}

pub(super) fn collect_vscode_extension(
    source: &Path,
    manifest: Option<&Map<String, Value>>,
    plan: &mut Plan,
) -> Result<(), String> {
    let Some(map) = manifest else {
        return Ok(());
    };
    let contributes = map.get("contributes").and_then(Value::as_object);
    let mut declared_tools: Vec<Value> = Vec::new();
    let mut context = String::from("# Imported VS Code extension\n\n");
    let display = map
        .get("displayName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&plan.name);
    context.push_str(&format!(
        "- Extension: {display} (`{}` {})\n",
        plan.name, plan.version
    ));
    if !plan.description.trim().is_empty() {
        context.push_str(&format!("- Description: {}\n", plan.description.trim()));
    }

    if let Some(Value::Array(tools)) = contributes.and_then(|c| c.get("languageModelTools")) {
        let mut lines = Vec::new();
        for item in tools {
            let Some(object) = item.as_object() else {
                continue;
            };
            let name = first_nonempty([
                object.get("name").and_then(Value::as_str).unwrap_or(""),
                object
                    .get("toolReferenceName")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            ]);
            if name.is_empty() {
                continue;
            }
            let description = first_nonempty([
                object
                    .get("modelDescription")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                object
                    .get("userDescription")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                object
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                object
                    .get("displayName")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            ]);
            let description = if description.is_empty() {
                format!("VS Code language model tool {name}")
            } else {
                description.to_string()
            };
            let input_schema = object
                .get("inputSchema")
                .filter(|schema| schema.is_object())
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            declared_tools.push(json!({
                "name": name,
                "description": description,
                "inputSchema": input_schema,
            }));
            lines.push(format!("- `{name}`: {description}"));
        }
        if !lines.is_empty() {
            context.push_str("\n## Language model tools\n\n");
            context.push_str(&lines.join("\n"));
            context.push('\n');
        }
    }

    if let Some(Value::Array(participants)) = contributes.and_then(|c| c.get("chatParticipants")) {
        let mut lines = Vec::new();
        for item in participants {
            let Some(object) = item.as_object() else {
                continue;
            };
            let id = object.get("id").and_then(Value::as_str).unwrap_or("");
            let name = object
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| object.get("fullName").and_then(Value::as_str))
                .unwrap_or(id);
            let description = object
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !name.trim().is_empty() {
                lines.push(format!("- `{name}` ({id}): {description}"));
            }
        }
        if !lines.is_empty() {
            context.push_str("\n## Chat participants\n\n");
            context.push_str(&lines.join("\n"));
            context.push('\n');
        }
    }

    if let Some(Value::Array(commands)) = contributes.and_then(|c| c.get("commands")) {
        let mut lines = Vec::new();
        for item in commands {
            let Some(object) = item.as_object() else {
                continue;
            };
            let command = object.get("command").and_then(Value::as_str).unwrap_or("");
            if command.is_empty() {
                continue;
            }
            let title = object.get("title").and_then(Value::as_str).unwrap_or("");
            let category = object.get("category").and_then(Value::as_str).unwrap_or("");
            let description = object
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let title = if category.is_empty() {
                title.to_string()
            } else {
                format!("{category}: {title}")
            };
            lines.push(format!("- `{command}` — {title}; {description}"));
        }
        if !lines.is_empty() {
            context.push_str("\n## Contributed commands\n\n");
            context.push_str(&lines.join("\n"));
            context.push('\n');
        }
    }
    if let Some(Value::Array(skills)) = contributes.and_then(|c| c.get("chatSkills")) {
        let mut lines = Vec::new();
        for item in skills {
            match item {
                Value::String(path) => lines.push(format!("- `{path}`")),
                Value::Object(object) => {
                    let path = object
                        .get("path")
                        .or_else(|| object.get("root"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let name = object.get("name").and_then(Value::as_str).unwrap_or("");
                    if !path.is_empty() || !name.is_empty() {
                        lines.push(format!("- {name} `{path}`"));
                    }
                }
                _ => {}
            }
        }
        if !lines.is_empty() {
            context.push_str("\n## Declared chat skills\n\n");
            context.push_str(&lines.join("\n"));
            context.push('\n');
        }
    }
    append_generated_context(plan, &context);

    let raw_entry = map
        .get("main")
        .and_then(Value::as_str)
        .or_else(|| map.get("browser").and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let entry = raw_entry.and_then(|raw| safe_relative_entry(source, raw));
    if let Some(entry) = entry {
        let mut options = BTreeMap::new();
        if !declared_tools.is_empty() {
            options.insert("declaredTools".to_string(), Value::Array(declared_tools));
        }
        plan.vendor_runtime = Some(VendorRuntimePlan {
            kind: "vscode".to_string(),
            entries: vec![entry],
            options,
        });
        plan.warnings.push(
            "VS Code extension runs in the Node host compatibility shim: `vscode.lm` tools, \
             commands and basic workspace/chat stubs are available, while the VS Code UI, \
             editors, webviews and other host APIs are not emulated"
                .to_string(),
        );
    } else if raw_entry.is_some() {
        plan.warnings.push(format!(
            "VS Code extension entry {:?} was not found inside the package; only declarative metadata was imported",
            raw_entry.unwrap_or_default()
        ));
    } else if !declared_tools.is_empty() {
        plan.warnings.push(
            "VS Code extension declares language model tools but has no `main`/`browser` entry; \
             the tool list is reference-only and cannot be invoked"
                .to_string(),
        );
    }
    plan.partial = true;
    Ok(())
}

pub(super) fn any_exists(source: &Path, relatives: &[&str]) -> bool {
    relatives
        .iter()
        .any(|relative| source.join(relative).exists())
}

pub(super) fn looks_like_claude_autodiscovery(source: &Path) -> bool {
    any_exists(
        source,
        &[
            "commands",
            "agents",
            "skills",
            "hooks/hooks.json",
            ".mcp.json",
            "mcp.json",
        ],
    )
}

pub(super) fn looks_like_windsurf_autodiscovery(source: &Path) -> bool {
    any_exists(
        source,
        &[
            ".windsurf",
            ".devin",
            ".windsurfrules",
            ".devin/workflows",
            ".devin/skills",
        ],
    )
}

pub(super) fn looks_like_continue_autodiscovery(source: &Path) -> bool {
    let root = source.join(".continue");
    root.is_dir()
        && any_exists(
            &root,
            &[
                "config.yaml",
                "config.yml",
                "config.json",
                "rules",
                "prompts",
                "skills",
                "mcpServers",
            ],
        )
}

pub(super) fn looks_like_roo_autodiscovery(source: &Path) -> bool {
    any_exists(source, &[".roo", ".roomodes", ".roorules", ".roo/rules"])
}

pub(super) fn looks_like_copilot_autodiscovery(source: &Path) -> bool {
    any_exists(
        source,
        &[
            ".github/prompts",
            ".github/agents",
            ".github/instructions",
            ".github/skills",
            ".github/copilot-instructions.md",
            "com.github.copilot",
            "copilot-instructions.md",
        ],
    )
}

pub(super) fn looks_like_opencode_autodiscovery(source: &Path) -> bool {
    any_exists(
        source,
        &[
            ".opencode/commands",
            ".opencode/command",
            ".opencode/agents",
            ".opencode/agent",
            ".opencode/skills",
            ".opencode/plugins",
            ".opencode/plugin",
        ],
    )
}

pub(super) fn collect_skills(
    source: &Path,
    kind: SourceKind,
    manifest: Option<&Map<String, Value>>,
    plugin: &str,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(field) = manifest.and_then(|map| map.get("skills")) {
        match field {
            Value::String(text) => roots.push(source.join(text)),
            Value::Array(items) => {
                for item in items {
                    if let Some(text) = item.as_str() {
                        roots.push(source.join(text));
                    }
                }
            }
            _ => plan.warnings.push(
                "manifest `skills` must be a path string or list of path strings; ignored"
                    .to_string(),
            ),
        }
    } else {
        let default = source.join("skills");
        if default.exists() {
            roots.push(default);
        }
        if matches!(kind, SourceKind::KimiCode | SourceKind::GenericAgent)
            && source.join("SKILL.md").is_file()
        {
            roots.push(source.to_path_buf());
        }
        let extra: &[&str] = match kind {
            SourceKind::OpenCode => &[".opencode/skills"],
            SourceKind::Windsurf => &[".windsurf/skills", ".devin/skills"],
            SourceKind::Continue => &[".continue/skills"],
            SourceKind::RooCode => &[".roo/skills"],
            SourceKind::Cline => &[".cline/skills", ".claude/skills"],
            SourceKind::Copilot => &[".github/skills", "com.github.copilot/skills"],
            SourceKind::Kiro => &[".kiro/skills"],
            SourceKind::OpenHands => &[".openhands/skills", ".agents/skills"],
            SourceKind::Goose => &[".goose/skills"],
            SourceKind::QwenCode => &[".qwen/skills"],
            SourceKind::KimiCode => &[".kimi/skills"],
            SourceKind::GenericAgent => &[
                ".agents/skills",
                ".agent/skills",
                ".claude/skills",
                ".cursor/skills",
                ".github/skills",
                ".qwen/skills",
                ".kimi/skills",
                ".kiro/skills",
                ".openhands/skills",
                ".goose/skills",
                ".trae/skills",
                ".qoder/skills",
                ".codebuddy/skills",
            ],
            _ => &[],
        };
        for relative in extra {
            let path = source.join(relative);
            if path.exists() {
                roots.push(path);
            }
        }
    }

    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    for root in roots {
        let Ok(relative) = confined_relative(source, &root) else {
            plan.skipped.push(format!(
                "skills path {} escapes the plugin directory; skipped",
                root.display()
            ));
            continue;
        };
        let root = source.join(relative);
        if !root.exists() {
            plan.skipped.push(format!(
                "skills path {} does not exist; skipped",
                root.display()
            ));
            continue;
        }
        let mut candidates: Vec<PathBuf> = Vec::new();
        if root.join("SKILL.md").is_file() {
            candidates.push(root.clone());
        } else if root.is_dir() {
            let entries =
                fs::read_dir(&root).map_err(|err| format!("read {}: {err}", root.display()))?;
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && path.join("SKILL.md").is_file() {
                    candidates.push(path);
                }
            }
        }
        for dir in candidates {
            let Ok(canonical) = dir.canonicalize() else {
                continue;
            };
            if !canonical.starts_with(source) {
                plan.skipped.push(format!(
                    "skill {} resolves outside the plugin directory; skipped",
                    dir.display()
                ));
                continue;
            }
            if !seen.insert(canonical) {
                continue;
            }
            let base = dir
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("skill");
            let install_name = unique_skill_name(plugin, &sanitize_slug(base), &mut names);
            plan.skills.push(SkillPlan {
                install_name,
                payload: SkillPayload::CopyDir(dir),
            });
        }
    }
    Ok(())
}

pub(super) fn collect_manifest_paths(
    source: &Path,
    manifest: Option<&Map<String, Value>>,
    field: &str,
    default: &[&str],
    plan: &mut Plan,
) -> Vec<PathBuf> {
    let mut raw: Vec<String> = Vec::new();
    if let Some(value) = manifest.and_then(|map| map.get(field)) {
        match value {
            Value::String(text) => raw.push(text.clone()),
            Value::Array(items) => {
                for item in items {
                    if let Some(text) = item.as_str() {
                        raw.push(text.to_string());
                    }
                }
            }
            _ => plan.warnings.push(format!(
                "manifest `{field}` must be a path string or list of path strings; ignored"
            )),
        }
    } else {
        raw.extend(default.iter().map(|value| (*value).to_string()));
    }
    let mut roots = Vec::new();
    for item in raw {
        let candidate = source.join(&item);
        match confined_relative(source, &candidate) {
            Ok(relative) => {
                let full = source.join(relative);
                if full.exists() {
                    roots.push(full);
                } else if manifest.and_then(|map| map.get(field)).is_some() {
                    plan.skipped.push(format!(
                        "manifest {field} path {item} does not exist; skipped"
                    ));
                }
            }
            Err(_) => plan.skipped.push(format!(
                "manifest {field} path {item} escapes the plugin directory; skipped"
            )),
        }
    }
    roots
}

pub(super) fn collect_commands(
    source: &Path,
    kind: SourceKind,
    manifest: Option<&Map<String, Value>>,
    plugin: &str,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let extra_defaults: &[&str] = match kind {
        SourceKind::OpenCode => &[".opencode/commands", ".opencode/command"],
        SourceKind::Windsurf => &[".windsurf/workflows", ".devin/workflows"],
        SourceKind::Continue => &[".continue/prompts"],
        SourceKind::RooCode => &[".roo/commands"],
        SourceKind::Cline => &[".cline/workflows", ".claude/commands"],
        SourceKind::Copilot => &[".github/prompts", "com.github.copilot/commands"],
        SourceKind::QwenCode => &[".qwen/commands"],
        SourceKind::KimiCode => &[".kimi/commands"],
        SourceKind::GenericAgent => &[
            "prompts",
            ".agents/commands",
            ".agent/commands",
            ".claude/commands",
            ".cursor/commands",
            ".qwen/commands",
            ".kimi/commands",
            ".windsurf/workflows",
            ".continue/prompts",
        ],
        _ => &[],
    };
    let defaults: Vec<&str> = std::iter::once("commands")
        .chain(extra_defaults.iter().copied())
        .collect();
    let roots = collect_manifest_paths(source, manifest, "commands", &defaults, plan);
    let mut names: BTreeSet<String> = plan.skills.iter().map(|s| s.install_name.clone()).collect();
    let mut seen_files: BTreeSet<PathBuf> = BTreeSet::new();
    for root in roots {
        let mut files = Vec::new();
        if root.is_file() {
            files.push(root.clone());
        } else if root.is_dir() {
            walk_files(&root, 0, &mut files)?;
        }
        files.sort();
        for file in files {
            let canonical = file.canonicalize().unwrap_or_else(|_| file.clone());
            if !seen_files.insert(canonical) {
                continue;
            }
            let ext = file
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let relative = if root.is_file() {
                PathBuf::from(file.file_name().unwrap_or_default())
            } else {
                file.strip_prefix(&root).unwrap_or(&file).to_path_buf()
            };
            let stem = relative.with_extension("");
            let command_name: Vec<&str> = stem
                .components()
                .filter_map(|component| match component {
                    Component::Normal(part) => part.to_str(),
                    _ => None,
                })
                .collect();
            if command_name.is_empty() {
                continue;
            }
            let slug = sanitize_slug(&command_name.join("-"));
            let (description, raw_body, extra) =
                if matches!(ext.as_str(), "md" | "mdc" | "markdown" | "txt") {
                    let text = fs::read_to_string(&file)
                        .map_err(|err| format!("read {}: {err}", file.display()))?;
                    let (fields, body) = split_frontmatter(&text);
                    let description = fields.get("description").cloned().unwrap_or_else(|| {
                        first_line_summary(&body, "Command imported from another agent")
                    });
                    let extra = CommandMeta {
                        argument_hint: fields
                            .get("argument-hint")
                            .or_else(|| fields.get("argumentHint"))
                            .cloned()
                            .filter(|value| !value.trim().is_empty()),
                        allowed_tools: frontmatter_tool_list(
                            &text,
                            fields.get("allowed-tools").map(String::as_str),
                            fields.get("allowedTools").map(String::as_str),
                        ),
                        model: fields
                            .get("model")
                            .cloned()
                            .filter(|value| !value.trim().is_empty()),
                    };
                    (description, body, extra)
                } else if ext == "toml" {
                    let text = fs::read_to_string(&file)
                        .map_err(|err| format!("read {}: {err}", file.display()))?;
                    let fields = parse_simple_toml(&text);
                    let Some(prompt) = fields.get("prompt").cloned() else {
                        plan.skipped.push(format!(
                            "command {} has no `prompt` field; skipped",
                            relative.display()
                        ));
                        continue;
                    };
                    let description = fields.get("description").cloned().unwrap_or_else(|| {
                        first_line_summary(&prompt, "Command imported from another agent")
                    });
                    (description, prompt, CommandMeta::default())
                } else {
                    continue;
                };
            let body = resolve_value(&raw_body, installed_root).value;
            if body.trim().is_empty() {
                plan.skipped.push(format!(
                    "command {} has an empty body; skipped",
                    relative.display()
                ));
                continue;
            }
            let install_name = unique_skill_name(plugin, &format!("cmd-{slug}"), &mut names);
            let tool_name = command_tool_name(&slug);
            let hint = extra
                .argument_hint
                .as_deref()
                .map(|hint| format!("Argument hint: `{hint}`.\n\n"))
                .unwrap_or_default();
            let model_note = extra
                .model
                .as_deref()
                .map(|model| {
                    format!("Requested model: `{model}` (the active session model is kept).\n\n")
                })
                .unwrap_or_default();
            let skill_body = format!(
                "Imported command `/{slug}` from another agent.\n\n{hint}{model_note}To run it, call the plugin tool \
                 `{plugin}.{tool_name}` and pass the user's raw arguments in its `arguments` field \
                 (use an empty string when the command takes no arguments). Follow the prompt returned \
                 by that tool as the command instructions; argument placeholders and inline shell \
                 pre-expansions are evaluated there."
            );
            plan.commands.push(ImportedCommand {
                name: slug.clone(),
                description: description.clone(),
                body,
                argument_hint: extra.argument_hint,
                allowed_tools: extra.allowed_tools,
                model: extra.model,
            });
            plan.skills.push(SkillPlan {
                install_name,
                payload: SkillPayload::Generated {
                    description,
                    body: skill_body,
                },
            });
        }
    }
    Ok(())
}

pub(super) fn collect_agents(
    source: &Path,
    kind: SourceKind,
    manifest: Option<&Map<String, Value>>,
    plugin: &str,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let extra_defaults: &[&str] = match kind {
        SourceKind::OpenCode => &[".opencode/agents", ".opencode/agent"],
        SourceKind::Continue => &[".continue/agents"],
        SourceKind::RooCode => &[".roo/agents"],
        SourceKind::Cline => &[".cline/agents", ".claude/agents"],
        SourceKind::Copilot => &[".github/agents", "com.github.copilot/agents"],
        SourceKind::OpenHands => &[".openhands/agents", ".agents/agents"],
        SourceKind::QwenCode => &[".qwen/agents"],
        SourceKind::KimiCode => &[".kimi/agents"],
        SourceKind::GenericAgent => &[
            ".agents/agents",
            ".agent/agents",
            ".claude/agents",
            ".cursor/agents",
            ".continue/agents",
            ".qwen/agents",
            ".kimi/agents",
            ".openhands/agents",
        ],
        _ => &[],
    };
    let defaults: Vec<&str> = ["agents", "subagents"]
        .into_iter()
        .chain(extra_defaults.iter().copied())
        .collect();
    let roots = collect_manifest_paths(source, manifest, "agents", &defaults, plan);
    let mut names: BTreeSet<String> = plan.skills.iter().map(|s| s.install_name.clone()).collect();
    let mut expert_names: BTreeSet<String> = plan
        .experts
        .iter()
        .map(|e| e.install_name.clone())
        .collect();
    let mut seen_files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut converted = 0usize;
    for root in roots {
        let mut files = Vec::new();
        if root.is_file() {
            files.push(root.clone());
        } else if root.is_dir() {
            walk_files(&root, 0, &mut files)?;
        }
        files.sort();
        for file in files {
            if file
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "mdc" | "markdown"))
                != Some(true)
            {
                continue;
            }
            let canonical = file.canonicalize().unwrap_or_else(|_| file.clone());
            if !seen_files.insert(canonical) {
                continue;
            }
            let text = fs::read_to_string(&file)
                .map_err(|err| format!("read {}: {err}", file.display()))?;
            let (fields, body) = split_frontmatter(&text);
            let body = resolve_value(&body, installed_root).value;
            if body.trim().is_empty() {
                plan.skipped.push(format!(
                    "agent {} has an empty body; skipped",
                    file.display()
                ));
                continue;
            }
            let raw = fields
                .get("name")
                .cloned()
                .or_else(|| {
                    file.file_stem()
                        .and_then(|s| s.to_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "agent".to_string());
            let description = fields.get("description").cloned().unwrap_or_else(|| {
                first_line_summary(&body, "Subagent role imported from another agent")
            });
            let allowed_tools = frontmatter_tool_list(
                &text,
                fields.get("tools").map(String::as_str),
                fields
                    .get("allowed-tools")
                    .or_else(|| fields.get("allowedTools"))
                    .map(String::as_str),
            );
            let model = fields
                .get("model")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("inherit"));
            let (mapped_tools, mapping_notes) = map_imported_agent_tools(&allowed_tools, &raw);
            for note in &mapping_notes {
                plan.warnings.push(format!("agent {raw:?}: {note}"));
            }

            // Install the role as a native expert under <dataDir>/experts. The
            // runtime's ExpertAwareSubagent/Team apply the tool allow-list and
            // model automatically when `persona` names this slug.
            let expert_suffix = sanitize_expert_slug(&raw);
            let expert_slug = unique_skill_name(
                &sanitize_expert_slug(plugin),
                &format!("agent-{expert_suffix}"),
                &mut expert_names,
            );
            let mut front = String::new();
            front.push_str("---\n");
            front.push_str(&format!("name: {}\n", yaml_scalar(&raw)));
            front.push_str(&format!("slug: {expert_slug}\n"));
            front.push_str(&format!("description: {}\n", yaml_scalar(&description)));
            front.push_str("enabled: true\n");
            if let Some(tools) = &mapped_tools {
                front.push_str(&format!("tools: {}\n", json_inline_list(tools)));
            }
            if let Some(model) = model.as_deref() {
                front.push_str(&format!("model: {}\n", yaml_scalar(model)));
            }
            front.push_str("---\n\n");
            front.push_str(&body);
            if !body.ends_with('\n') {
                front.push('\n');
            }
            plan.experts.push(ExpertPlan {
                install_name: expert_slug.clone(),
                markdown: front,
            });

            let mut constraint_notes = String::new();
            if let Some(tools) = &mapped_tools {
                constraint_notes.push_str(&format!(
                    "Runtime-enforced tool allow-list: {}.\n",
                    if tools.is_empty() {
                        "(none)".to_string()
                    } else {
                        tools.join(", ")
                    }
                ));
            }
            if let Some(model) = model.as_deref() {
                constraint_notes.push_str(&format!("Runtime-enforced model: {model}.\n"));
            }
            if !constraint_notes.is_empty() {
                constraint_notes.push('\n');
            }
            let skill_body = format!(
                "Imported agent role `{raw}` is installed as a native H-Agent expert `{expert_slug}`.\n\n\
                 {constraint_notes}To delegate work to this role, call the `subagent` tool with \
                 `persona: \"{expert_slug}\"`; the runtime applies the role brief, tool allow-list and \
                 model automatically (an explicit `tools` list can only narrow the role's list). \
                 Do not copy the role constraints into prose only.\n\n\
                 ---\n\n{body}"
            );
            let install_name = unique_skill_name(
                plugin,
                &format!("agent-{}", sanitize_slug(&raw)),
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
            "{converted} agent definition(s) were installed as native experts under \
             <dataDir>/experts with runtime-enforced tool allow-lists and model overrides; \
             they are invoked through `subagent(persona=\"<expert-slug>\")`"
        ));
    }
    Ok(())
}

/// Map external agent tool names to H-Agent's advertised tool names.
///
/// `None` means the source declared no restriction (or `*`), so the expert
/// inherits the caller's tool surface. `Some(vec![])` means the source listed
/// tools but none were recognised: fail closed rather than silently widening.
pub(super) fn map_imported_agent_tools(
    raw: &[String],
    agent: &str,
) -> (Option<Vec<String>>, Vec<String>) {
    if raw.is_empty() {
        return (None, Vec::new());
    }
    let mut mapped: Vec<String> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut wildcard = false;
    for item in raw {
        let cleaned = item.trim().split('(').next().unwrap_or(item).trim();
        if cleaned.is_empty() {
            continue;
        }
        if cleaned == "*" {
            wildcard = true;
            continue;
        }
        let lower = cleaned.to_ascii_lowercase();
        let target = if lower.starts_with("mcp__") {
            Some(cleaned.to_string())
        } else {
            imported_tool_alias(&lower).map(str::to_string)
        };
        match target {
            Some(name) => {
                if !mapped.iter().any(|existing| existing == &name) {
                    mapped.push(name);
                }
            }
            None => unknown.push(cleaned.to_string()),
        }
    }
    let mut notes = Vec::new();
    if !unknown.is_empty() {
        notes.push(format!(
            "tool name(s) {} have no H-Agent equivalent and were omitted from the enforced allow-list",
            unknown.join(", ")
        ));
    }
    if wildcard {
        notes.push(
            "tools includes `*`; the role inherits the caller's full tool surface".to_string(),
        );
        return (None, notes);
    }
    if mapped.is_empty() {
        notes.push(
            "no listed tools map to H-Agent tools; the role is installed with an empty allow-list (no tools)"
                .to_string(),
        );
        return (Some(Vec::new()), notes);
    }
    if mapped.len() != raw.len() {
        notes.push(format!(
            "role {agent:?} tool allow-list mapped to: {}",
            mapped.join(", ")
        ));
    }
    (Some(mapped), notes)
}

pub(super) fn imported_tool_alias(lower: &str) -> Option<&'static str> {
    Some(match lower {
        "read" | "read_file" | "readfile" | "view" | "view_file" | "fs_read" => "fs_read",
        "write" | "write_file" | "writefile" | "create_file" | "fs_write" => "fs_write",
        "edit" | "multiedit" | "multi_edit" | "str_replace" | "str_replace_editor" | "replace"
        | "replace_in_file" | "fs_edit" | "notebookedit" | "notebook_edit" => "fs_edit",
        "apply_patch" | "fs_apply_patch" => "fs_apply_patch",
        "glob" | "list_dir" | "list_files" | "find_files" | "fs_glob" => "fs_glob",
        "grep" | "search" | "search_file_content" | "ripgrep" | "fs_grep" => "fs_grep",
        "bash" | "shell" | "run_shell_command" | "terminal" | "exec" => "shell",
        "webfetch" | "web_fetch" | "fetch" | "read_webpage" => "web_fetch",
        "websearch" | "web_search" | "google_web_search" => "web_search",
        "task" | "agent" | "subagent" => "subagent",
        "skill" => "skill",
        "askuserquestion" | "ask_user" | "ask_user_question" => "ask_user_question",
        "todowrite" | "todo_write" | "todo" => "todo_write",
        "exitplanmode" | "exit_plan_mode" => "exit_plan_mode",
        "present" | "present_files" => "present",
        "computer" | "computer_use" => "computer",
        "repo_map" | "repomap" => "repo_map",
        "read_pdf" | "readpdf" => "read_pdf",
        "read_image" | "readimage" => "read_image",
        "office_read" | "officeread" => "office_read",
        "chart" => "chart",
        "data_query" | "dataquery" => "data_query",
        "data_inspect" | "datainspect" => "data_inspect",
        _ => return None,
    })
}

/// Slugs accept lowercase ASCII letters, digits and dashes only.
pub(super) fn sanitize_expert_slug(raw: &str) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        "agent".to_string()
    } else {
        slug
    }
}

pub(super) fn json_inline_list(items: &[String]) -> String {
    let values: Vec<String> = items.iter().map(|item| yaml_scalar(item)).collect();
    format!("[{}]", values.join(", "))
}

pub(super) fn push_generated_expert(
    plan: &mut Plan,
    raw: &str,
    description: &str,
    body: &str,
    allowed_tools: &[String],
    model: Option<&str>,
) {
    let mut expert_names: BTreeSet<String> = plan
        .experts
        .iter()
        .map(|e| e.install_name.clone())
        .collect();
    let expert_suffix = sanitize_expert_slug(raw);
    let expert_slug = unique_skill_name(
        &sanitize_expert_slug(&plan.name),
        &format!("agent-{expert_suffix}"),
        &mut expert_names,
    );
    let (mapped_tools, mapping_notes) = map_imported_agent_tools(allowed_tools, raw);
    for note in mapping_notes {
        plan.warnings.push(format!("agent {raw:?}: {note}"));
    }
    let mut front = String::new();
    front.push_str("---\n");
    front.push_str(&format!("name: {}\n", yaml_scalar(raw)));
    front.push_str(&format!("slug: {expert_slug}\n"));
    front.push_str(&format!("description: {}\n", yaml_scalar(description)));
    front.push_str("enabled: true\n");
    if let Some(tools) = &mapped_tools {
        front.push_str(&format!("tools: {}\n", json_inline_list(tools)));
    }
    if let Some(model) = model.filter(|value| !value.trim().is_empty()) {
        front.push_str(&format!("model: {}\n", yaml_scalar(model.trim())));
    }
    front.push_str("---\n\n");
    front.push_str(body.trim());
    front.push('\n');
    plan.experts.push(ExpertPlan {
        install_name: expert_slug,
        markdown: front,
    });
}

pub(super) fn push_generated_command(
    plan: &mut Plan,
    raw_name: &str,
    description: String,
    body: String,
    argument_hint: Option<String>,
    allowed_tools: Vec<String>,
    model: Option<String>,
) {
    let slug = sanitize_slug(raw_name);
    if slug.is_empty() || body.trim().is_empty() {
        return;
    }
    let mut names: BTreeSet<String> = plan.skills.iter().map(|s| s.install_name.clone()).collect();
    let install_name = unique_skill_name(&plan.name, &format!("cmd-{slug}"), &mut names);
    let tool_name = command_tool_name(&slug);
    let hint = argument_hint
        .as_deref()
        .map(|hint| format!("Argument hint: `{hint}`.\n\n"))
        .unwrap_or_default();
    let model_note = model
        .as_deref()
        .map(|model| format!("Requested model: `{model}` (the active session model is kept).\n\n"))
        .unwrap_or_default();
    let skill_body = format!(
        "Imported command `/{slug}` from another agent.\n\n{hint}{model_note}To run it, call the plugin tool \
         `{}.{tool_name}` and pass the user's raw arguments in its `arguments` field \
         (use an empty string when the command takes no arguments). Follow the prompt returned \
         by that tool as the command instructions; argument placeholders and inline shell \
         pre-expansions are evaluated there.",
        plan.name
    );
    plan.commands.push(ImportedCommand {
        name: slug,
        description: description.clone(),
        body,
        argument_hint,
        allowed_tools,
        model,
    });
    plan.skills.push(SkillPlan {
        install_name,
        payload: SkillPayload::Generated {
            description,
            body: skill_body,
        },
    });
}

pub(super) fn collect_opencode_config(
    manifest: Option<&Map<String, Value>>,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let Some(map) = manifest else {
        return Ok(());
    };
    if let Some(Value::Object(commands)) = map.get("command") {
        for (name, value) in commands {
            let Some(object) = value.as_object() else {
                plan.warnings.push(format!(
                    "OpenCode command {name:?} is not an object; ignored"
                ));
                continue;
            };
            let Some(body) = object.get("template").and_then(Value::as_str) else {
                plan.skipped.push(format!(
                    "OpenCode command {name:?} has no `template`; skipped"
                ));
                continue;
            };
            if body.trim().is_empty() {
                continue;
            }
            let description = object
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| first_line_summary(body, "Command imported from OpenCode"));
            let model = object
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string);
            push_generated_command(
                plan,
                name,
                description,
                resolve_value(body, installed_root).value,
                None,
                Vec::new(),
                model,
            );
        }
    }
    if let Some(Value::Object(agents)) = map.get("agent") {
        for (name, value) in agents {
            let Some(object) = value.as_object() else {
                plan.warnings
                    .push(format!("OpenCode agent {name:?} is not an object; ignored"));
                continue;
            };
            let description = object
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("OpenCode agent {name}"));
            let body = object
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    object
                        .get("instructions")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_else(|| description.clone());
            let model = object
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string);
            let tools: Vec<String> = match object.get("tools") {
                Some(Value::Object(tools)) => tools
                    .iter()
                    .filter(|(_, enabled)| enabled.as_bool().unwrap_or(true))
                    .map(|(tool, _)| tool.clone())
                    .collect(),
                Some(Value::Array(tools)) => tools
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect(),
                _ => Vec::new(),
            };
            push_generated_expert(plan, name, &description, &body, &tools, model.as_deref());
        }
    }
    if let Some(Value::Object(servers)) = map.get("mcp") {
        let mut normalized = Map::new();
        for (name, spec) in servers {
            let Some(object) = spec.as_object() else {
                plan.skipped.push(format!(
                    "OpenCode MCP server {name:?} is not an object; skipped"
                ));
                continue;
            };
            if object.get("enabled").and_then(Value::as_bool) == Some(false) {
                plan.skipped
                    .push(format!("OpenCode MCP server {name:?} is disabled; skipped"));
                continue;
            }
            let kind = object
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let mut entry = Map::new();
            if kind == "remote" || object.get("url").is_some() {
                if let Some(url) = object.get("url").and_then(Value::as_str) {
                    entry.insert("url".to_string(), Value::String(url.to_string()));
                }
                if let Some(headers) = object.get("headers") {
                    entry.insert("headers".to_string(), headers.clone());
                }
            } else {
                match object.get("command") {
                    Some(Value::Array(parts)) => {
                        if let Some(command) = parts.first().and_then(Value::as_str) {
                            entry.insert("command".to_string(), Value::String(command.to_string()));
                            let args: Vec<Value> = parts.iter().skip(1).cloned().collect();
                            if !args.is_empty() {
                                entry.insert("args".to_string(), Value::Array(args));
                            }
                        }
                    }
                    Some(Value::String(command)) => {
                        entry.insert("command".to_string(), Value::String(command.clone()));
                        if let Some(args) = object.get("args") {
                            entry.insert("args".to_string(), args.clone());
                        }
                    }
                    _ => {}
                }
                if let Some(env) = object.get("environment").or_else(|| object.get("env")) {
                    entry.insert("env".to_string(), env.clone());
                }
            }
            if let Some(timeout) = object.get("timeout") {
                entry.insert("timeout".to_string(), timeout.clone());
            }
            normalized.insert(name.clone(), Value::Object(entry));
        }
        if !normalized.is_empty() {
            let mut document = Map::new();
            document.insert("mcpServers".to_string(), Value::Object(normalized));
            // Reuse the MCP collector by invoking it through a temporary
            // wrapper run: normalize each server directly instead.
            for (raw_name, spec) in extract_mcp_servers(&Value::Object(document)) {
                let Some(object) = spec.as_object() else {
                    continue;
                };
                match normalize_mcp_server(&raw_name, object, installed_root, installed_root) {
                    Ok(mut server) => {
                        let base = format!("{}-{}", plan.name, sanitize_slug(&raw_name));
                        let mut final_name = truncate_name(&base, 64);
                        let mut suffix = 2;
                        while plan.mcp.iter().any(|existing| existing.name == final_name) {
                            final_name = truncate_name(&format!("{base}-{suffix}"), 64);
                            suffix += 1;
                        }
                        server.name = final_name;
                        plan.mcp.push(server);
                    }
                    Err(reason) => plan
                        .skipped
                        .push(format!("OpenCode MCP server {raw_name:?}: {reason}")),
                }
            }
        }
    }
    Ok(())
}

pub(super) fn collect_opencode_runtime(
    source: &Path,
    manifest: Option<&Map<String, Value>>,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut entries: Vec<String> = Vec::new();
    let mut options: BTreeMap<String, Value> = BTreeMap::new();
    let mut push_entry = |candidate: &Path, option: Option<Value>, plan: &mut Plan| {
        let Ok(relative) = confined_relative(source, candidate) else {
            plan.skipped.push(format!(
                "OpenCode plugin path {} escapes the plugin directory; skipped",
                candidate.display()
            ));
            return;
        };
        let full = source.join(&relative);
        if !full.exists() {
            plan.skipped.push(format!(
                "OpenCode plugin path {} does not exist; skipped",
                candidate.display()
            ));
            return;
        }
        let rel = relative.to_string_lossy().replace('\\', "/");
        if !entries.contains(&rel) {
            entries.push(rel.clone());
        }
        if let Some(option) = option {
            options.insert(rel, option);
        }
    };
    if let Some(map) = manifest {
        if let Some(Value::Array(items)) = map.get("plugin").or_else(|| map.get("plugins")) {
            for item in items {
                match item {
                    Value::String(spec) => {
                        let trimmed = spec.trim();
                        if trimmed.starts_with('.')
                            || trimmed.starts_with('/')
                            || trimmed.starts_with("file:")
                        {
                            let path = trimmed.strip_prefix("file://").unwrap_or(trimmed);
                            push_entry(&source.join(path), None, plan);
                        } else {
                            plan.warnings.push(format!(
                                "OpenCode external plugin {trimmed:?} is installed by OpenCode's npm resolution; import that package separately"
                            ));
                        }
                    }
                    Value::Array(pair) => {
                        if let Some(spec) = pair.first().and_then(Value::as_str) {
                            let trimmed = spec.trim();
                            if trimmed.starts_with('.')
                                || trimmed.starts_with('/')
                                || trimmed.starts_with("file:")
                            {
                                let path = trimmed.strip_prefix("file://").unwrap_or(trimmed);
                                push_entry(&source.join(path), pair.get(1).cloned(), plan);
                            } else {
                                plan.warnings.push(format!(
                                    "OpenCode external plugin {trimmed:?} is installed by OpenCode's npm resolution; import that package separately"
                                ));
                            }
                        }
                    }
                    Value::Object(object) => {
                        if let Some(spec) = object.get("package").and_then(Value::as_str) {
                            plan.warnings.push(format!(
                                "OpenCode external plugin {spec:?} is installed by OpenCode's npm resolution; import that package separately"
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        if map.get("plugin").is_none() && map.get("plugins").is_some() {
            plan.warnings
                .push("OpenCode config uses `plugins`; OpenCode 1.x expects `plugin`, treated as a compatibility alias".to_string());
        }
    }
    for dir in [".opencode/plugin", ".opencode/plugins"] {
        let root = source.join(dir);
        if !root.is_dir() {
            continue;
        }
        let mut candidates = Vec::new();
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let ext = path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if matches!(ext.as_str(), "ts" | "js" | "mjs" | "tsx") {
                        candidates.push(path);
                    }
                } else if path.is_dir() {
                    for index in ["index.ts", "index.js", "index.mjs", "index.tsx"] {
                        let candidate = path.join(index);
                        if candidate.is_file() {
                            candidates.push(candidate);
                            break;
                        }
                    }
                }
            }
        }
        candidates.sort();
        for candidate in candidates {
            push_entry(&candidate, None, plan);
        }
    }
    if !entries.is_empty() {
        let existing = plan
            .vendor_runtime
            .take()
            .filter(|runtime| runtime.kind == "opencode");
        let mut merged_entries = existing.map(|runtime| runtime.entries).unwrap_or_default();
        for entry in entries {
            if !merged_entries.contains(&entry) {
                merged_entries.push(entry);
            }
        }
        plan.vendor_runtime = Some(VendorRuntimePlan {
            kind: "opencode".to_string(),
            entries: merged_entries,
            options,
        });
    }
    Ok(())
}

pub(super) fn collect_cline_runtime(
    source: &Path,
    package_json: Option<&Value>,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut entries: Vec<String> = Vec::new();
    let mut push_entry = |candidate: &Path, plan: &mut Plan| {
        let Ok(relative) = confined_relative(source, candidate) else {
            plan.skipped.push(format!(
                "Cline plugin path {} escapes the plugin directory; skipped",
                candidate.display()
            ));
            return;
        };
        let full = source.join(&relative);
        let resolved = if full.is_dir() {
            [
                "index.ts",
                "index.mts",
                "index.js",
                "index.mjs",
                "server.ts",
                "plugin.ts",
            ]
            .iter()
            .map(|name| full.join(name))
            .find(|path| path.is_file())
        } else if full.is_file() {
            Some(full)
        } else {
            None
        };
        let Some(resolved) = resolved else {
            plan.skipped.push(format!(
                "Cline plugin entry {} does not exist; skipped",
                candidate.display()
            ));
            return;
        };
        let rel = resolved
            .strip_prefix(source)
            .unwrap_or(&resolved)
            .to_string_lossy()
            .replace('\\', "/");
        if !entries.contains(&rel) {
            entries.push(rel);
        }
    };
    if let Some(package) = package_json.and_then(Value::as_object) {
        if let Some(cline) = package.get("cline") {
            let plugins = cline
                .as_object()
                .and_then(|object| object.get("plugins").or_else(|| object.get("plugin")))
                .or(Some(cline));
            match plugins {
                Some(Value::Array(items)) => {
                    for item in items {
                        if let Some(path) = item.as_str() {
                            push_entry(&source.join(path), plan);
                        } else if let Some(path) = item
                            .as_object()
                            .and_then(|object| object.get("path"))
                            .and_then(Value::as_str)
                        {
                            push_entry(&source.join(path), plan);
                        }
                    }
                }
                Some(Value::String(path)) => push_entry(&source.join(path), plan),
                Some(Value::Object(object)) => {
                    if let Some(path) = object.get("path").and_then(Value::as_str) {
                        push_entry(&source.join(path), plan);
                    }
                }
                _ => {}
            }
        }
    }
    let cline_dir = source.join(".cline").join("plugins");
    if cline_dir.is_dir() {
        if let Ok(read) = fs::read_dir(&cline_dir) {
            let mut paths: Vec<PathBuf> = read.flatten().map(|entry| entry.path()).collect();
            paths.sort();
            for path in paths {
                let extension = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if path.is_dir()
                    || (path.is_file() && matches!(extension.as_str(), "ts" | "mts" | "js" | "mjs"))
                {
                    push_entry(&path, plan);
                }
            }
        }
    }
    if entries.is_empty() {
        if package_json
            .and_then(|package| package.get("cline"))
            .is_some()
        {
            plan.warnings.push(
                "Cline package declares no loadable plugin entry (expected cline.plugins paths or .cline/plugins); only declarative assets were imported"
                    .to_string(),
            );
        }
        return Ok(());
    }
    let existing = plan
        .vendor_runtime
        .take()
        .filter(|runtime| runtime.kind == "cline");
    let mut merged_entries = existing.map(|runtime| runtime.entries).unwrap_or_default();
    for entry in entries {
        if !merged_entries.contains(&entry) {
            merged_entries.push(entry);
        }
    }
    plan.vendor_runtime = Some(VendorRuntimePlan {
        kind: "cline".to_string(),
        entries: merged_entries,
        options: BTreeMap::new(),
    });
    Ok(())
}

pub(super) fn collect_roomodes(source: &Path, plan: &mut Plan) -> Result<(), String> {
    let path = source.join(".roomodes");
    let Some(document) = read_jsonc_file(&path)? else {
        return Ok(());
    };
    let Some(modes) = document
        .as_object()
        .and_then(|object| object.get("customModes"))
        .and_then(Value::as_array)
    else {
        return Ok(());
    };
    for mode in modes {
        let Some(object) = mode.as_object() else {
            continue;
        };
        let raw = object
            .get("slug")
            .or_else(|| object.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("mode");
        let name = object.get("name").and_then(Value::as_str).unwrap_or(raw);
        let description = object
            .get("whenToUse")
            .or_else(|| object.get("description"))
            .and_then(Value::as_str)
            .unwrap_or("Roo Code custom mode");
        let mut body = object
            .get("roleDefinition")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if let Some(when) = object.get("whenToUse").and_then(Value::as_str) {
            if !when.trim().is_empty() {
                body.push_str(&format!("\n\nWhen to use: {}", when.trim()));
            }
        }
        if body.trim().is_empty() {
            body = description.to_string();
        }
        let tools: Vec<String> = match object.get("groups") {
            Some(Value::Array(groups)) => groups
                .iter()
                .filter_map(|group| match group {
                    Value::String(text) => Some(text.clone()),
                    Value::Array(parts) => {
                        parts.first().and_then(Value::as_str).map(str::to_string)
                    }
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let model = object
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_string);
        push_generated_expert(plan, name, description, &body, &tools, model.as_deref());
    }
    Ok(())
}

pub(super) fn continue_config_documents(source: &Path) -> Vec<(String, Value)> {
    let root = source.join(".continue");
    let mut documents = Vec::new();
    let name = "config.json";
    let path = root.join(name);
    if path.is_file() {
        if let Ok(Some(value)) = read_json_file(&path) {
            documents.push((format!(".continue/{name}"), value));
        }
    }
    for name in ["config.yaml", "config.yml"] {
        let path = root.join(name);
        if path.is_file() {
            if let Ok(text) = fs::read_to_string(&path) {
                match parse_yaml_subset(&text) {
                    Ok(value) => documents.push((format!(".continue/{name}"), value)),
                    Err(reason) => documents.push((
                        format!(".continue/{name}"),
                        Value::Object({
                            let mut map = Map::new();
                            map.insert("_parse_error".to_string(), Value::String(reason));
                            map
                        }),
                    )),
                }
            }
        }
    }
    documents
}

pub(super) fn collect_continue_config(
    source: &Path,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    for (label, document) in continue_config_documents(source) {
        let Some(map) = document.as_object() else {
            continue;
        };
        if let Some(error) = map.get("_parse_error").and_then(Value::as_str) {
            plan.warnings.push(format!(
                "Continue config {label} could not be parsed ({error}); only component directories were imported"
            ));
            continue;
        }
        if let Some(Value::Array(prompts)) = map.get("prompts") {
            for prompt in prompts {
                let Some(object) = prompt.as_object() else {
                    continue;
                };
                let name = object.get("name").and_then(Value::as_str).unwrap_or("");
                let body = object.get("prompt").and_then(Value::as_str).unwrap_or("");
                if name.trim().is_empty() || body.trim().is_empty() {
                    continue;
                }
                let description = object
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| first_line_summary(body, "Command imported from Continue"));
                let model = object
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let allowed = string_list(object.get("allowedTools"));
                push_generated_command(
                    plan,
                    name,
                    description,
                    resolve_value(body, installed_root).value,
                    object
                        .get("argumentHint")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    allowed,
                    model,
                );
            }
        }
        if let Some(Value::Array(rules)) = map.get("rules") {
            let mut extra = Vec::new();
            for rule in rules {
                if let Some(text) = rule.as_str() {
                    if !text.trim().is_empty() {
                        extra.push(format!("## Inline rule\n\n{}\n", text.trim()));
                    }
                }
            }
            if !extra.is_empty() {
                let joined = format!("# Imported rules\n\n{}", extra.join("\n"));
                match &mut plan.generated_context {
                    Some(existing) => {
                        existing.push_str(&joined);
                    }
                    None => plan.generated_context = Some(joined),
                }
                plan.context = Some("h-agent-context.md".to_string());
            }
        }
        if let Some(Value::Array(agents)) = map.get("agents") {
            for agent in agents {
                let Some(object) = agent.as_object() else {
                    continue;
                };
                let name = object
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("agent");
                let description = object
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("Continue agent");
                let body = object
                    .get("prompt")
                    .or_else(|| object.get("systemPrompt"))
                    .and_then(Value::as_str)
                    .unwrap_or(description);
                let allowed =
                    string_list(object.get("tools").or_else(|| object.get("allowedTools")));
                let model = object.get("model").and_then(Value::as_str);
                push_generated_expert(plan, name, description, body, &allowed, model);
            }
        }
    }
    Ok(())
}

pub(super) fn collect_context(
    source: &Path,
    kind: SourceKind,
    manifest: Option<&Map<String, Value>>,
    plan: &mut Plan,
) {
    let mut explicit: Option<String> = None;
    let mut inline_context = String::new();
    let candidates: Vec<String> = if matches!(kind, SourceKind::GeminiCli | SourceKind::QwenCode) {
        let mut names = Vec::new();
        if let Some(field) = manifest.and_then(|map| map.get("contextFileName")) {
            match field {
                Value::String(name) if !name.trim().is_empty() => names.push(name.clone()),
                Value::Array(items) => {
                    for item in items {
                        if let Some(name) = item.as_str().filter(|name| !name.trim().is_empty()) {
                            names.push(name.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        if names.is_empty() {
            let default = if kind == SourceKind::QwenCode {
                "QWEN.md"
            } else {
                "GEMINI.md"
            };
            if source.join(default).is_file() {
                names.push(default.to_string());
            }
            if source.join("AGENTS.md").is_file() {
                names.push("AGENTS.md".to_string());
            }
        }
        names
    } else if kind == SourceKind::GenericAgent {
        let mut names = Vec::new();
        for candidate in ["AGENTS.md", "CLAUDE.md", "GEMINI.md", "QWEN.md"] {
            if source.join(candidate).is_file() {
                names.push(candidate.to_string());
            }
        }
        names
    } else if kind == SourceKind::KimiCode {
        let mut names = Vec::new();
        if let Some(path) = manifest
            .and_then(|map| map.get("systemPromptPath"))
            .and_then(Value::as_str)
        {
            names.push(path.to_string());
        }
        names
    } else if let Some(name) = manifest
        .and_then(|map| map.get("context"))
        .and_then(Value::as_str)
    {
        vec![name.to_string()]
    } else {
        Vec::new()
    };
    for candidate in candidates {
        let path = source.join(&candidate);
        match confined_relative(source, &path) {
            Ok(relative) => {
                if path.is_file() && fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false) {
                    explicit = Some(relative.to_string_lossy().replace('\\', "/"));
                    break;
                }
                plan.warnings.push(format!(
                    "declared context file {} is missing or empty; not imported",
                    candidate
                ));
            }
            Err(_) => plan.warnings.push(format!(
                "declared context file {} escapes the plugin directory; ignored",
                candidate
            )),
        }
    }

    let mut rule_roots: Vec<PathBuf> = Vec::new();
    if let Some(field) = manifest.and_then(|map| map.get("rules")) {
        match field {
            Value::String(text) => rule_roots.push(source.join(text)),
            Value::Array(items) => {
                for item in items {
                    if let Some(text) = item.as_str() {
                        rule_roots.push(source.join(text));
                    }
                }
            }
            _ => {}
        }
    }
    if rule_roots.is_empty() {
        let defaults: &[&str] = match kind {
            SourceKind::Cursor => &["rules"],
            SourceKind::Windsurf => &[".windsurf/rules", ".devin/rules"],
            SourceKind::Continue => &[".continue/rules"],
            SourceKind::RooCode => &[".roo/rules"],
            SourceKind::Cline => &[".clinerules", ".cline/rules"],
            SourceKind::Copilot => &[".github/instructions", "com.github.copilot/instructions"],
            SourceKind::Kiro => &[".kiro/steering"],
            SourceKind::Goose => &[".goosehints"],
            SourceKind::GenericAgent => &[
                "rules",
                "AGENTS.md",
                "CLAUDE.md",
                "GEMINI.md",
                "QWEN.md",
                ".agent/rules",
                ".agent/workflows",
                ".agents/rules",
                ".claude/rules",
                ".trae/rules",
                ".qoder/rules",
                ".codebuddy/rules",
            ],
            _ => &[],
        };
        for relative in defaults {
            let path = source.join(relative);
            if path.exists() {
                rule_roots.push(path);
            }
        }
    }
    if matches!(
        kind,
        SourceKind::Cursor
            | SourceKind::Windsurf
            | SourceKind::Continue
            | SourceKind::RooCode
            | SourceKind::Cline
            | SourceKind::Copilot
    ) {
        let extra_files: &[&str] = match kind {
            SourceKind::Windsurf => &[".windsurfrules"],
            SourceKind::RooCode => &[".roorules"],
            SourceKind::Copilot => &[".github/copilot-instructions.md", "copilot-instructions.md"],
            _ => &[],
        };
        for relative in extra_files {
            let path = source.join(relative);
            if path.is_file() {
                rule_roots.push(path);
            }
        }
        let dirs = source.join(".roo");
        if kind == SourceKind::RooCode && dirs.is_dir() {
            if let Ok(entries) = fs::read_dir(&dirs) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir()
                        && path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.starts_with("rules-"))
                    {
                        rule_roots.push(path);
                    }
                }
            }
        }
    }

    let mut rules: Vec<(String, String)> = Vec::new();
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    for root in rule_roots {
        let Ok(relative_root) = confined_relative(source, &root) else {
            plan.skipped.push(format!(
                "rules path {} escapes the plugin directory; skipped",
                root.display()
            ));
            continue;
        };
        let root = source.join(relative_root);
        let mut files = Vec::new();
        if root.is_file() {
            files.push(root.clone());
        } else if root.is_dir() && walk_files(&root, 0, &mut files).is_err() {
            continue;
        }
        files.sort();
        for file in files {
            let extension = file
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let file_name = file
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            let is_named_rule = matches!(file_name, ".clinerules" | ".goosehints" | "AGENTS.md");
            if !is_named_rule && !matches!(extension.as_str(), "md" | "mdc" | "markdown") {
                continue;
            }
            let canonical = file.canonicalize().unwrap_or_else(|_| file.clone());
            if !seen.insert(canonical) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            let (_, body) = split_frontmatter(&text);
            let body = body.trim();
            if body.is_empty() {
                continue;
            }
            let label = file
                .strip_prefix(source)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            if explicit.as_deref() == Some(label.as_str()) {
                continue;
            }
            rules.push((label, body.to_string()));
        }
    }

    if kind == SourceKind::KimiCode {
        let mut parts = Vec::new();
        if let Some(relative) = &explicit {
            if let Ok(text) = fs::read_to_string(source.join(relative)) {
                if !text.trim().is_empty() {
                    parts.push(text.trim().to_string());
                }
            }
        }
        if let Some(text) = manifest
            .and_then(|map| map.get("systemPrompt"))
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
        {
            parts.push(text.trim().to_string());
        }
        if !parts.is_empty() {
            inline_context = parts.join("\n\n");
            explicit = None;
        }
    }

    if rules.is_empty() {
        if inline_context.trim().is_empty() {
            plan.context = explicit;
        } else {
            plan.generated_context = Some(inline_context);
            plan.context = Some("h-agent-context.md".to_string());
        }
        return;
    }
    let mut combined = String::new();
    if !inline_context.trim().is_empty() {
        combined.push_str(inline_context.trim_end());
        combined.push_str("\n\n");
    }
    if let Some(relative) = &explicit {
        if let Ok(text) = fs::read_to_string(source.join(relative)) {
            combined.push_str(text.trim_end());
            combined.push_str("\n\n");
        }
    }
    combined.push_str("# Imported rules\n");
    for (label, body) in rules {
        combined.push_str(&format!("\n## {label}\n\n{body}\n"));
    }
    plan.generated_context = Some(combined);
    plan.context = Some("h-agent-context.md".to_string());
}
