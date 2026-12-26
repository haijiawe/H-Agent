//! Install staging, target checks, generated manifests and skill rewriting.

use super::*;

pub(super) fn import_plugin_from(
    options: &ImportOptions,
    source: &Path,
    recorded_source: &Path,
) -> Result<ImportReport, String> {
    let mut plan = plan_import(source, options)?;
    let target = options.plugin_root.join(&plan.name);
    let existing = read_record(&target);
    let old_mcp = existing
        .as_ref()
        .map(|record| record.mcp_servers.clone())
        .unwrap_or_default();
    check_target_replaceable(&target, existing.as_ref(), options.force)?;

    // Resolve MCP name collisions before anything touches disk. Imported names
    // are prefixed with the plugin name so two packages never silently take
    // over each other's servers.
    let existing_config = read_json_file(&options.config_path)?;
    let (kept_mcp, mcp_skips) =
        resolve_mcp_conflicts(&mut plan.mcp, &old_mcp, existing_config.as_ref());
    plan.skipped.extend(mcp_skips);

    // Skill directories are global under <dataDir>/skills. Replacing a skill is
    // only allowed when the previous import record owns it.
    let skill_root = options.data_dir.join("skills");
    check_skill_targets(&plan, existing.as_ref(), &skill_root)?;

    // Imported agent roles are installed as native experts under
    // <dataDir>/experts. Replacing one is only allowed when the earlier import
    // record owns it, the same ownership rule as skills above.
    let expert_root = options.data_dir.join("experts");
    let planned_experts = check_expert_targets(&plan, existing.as_ref(), &expert_root)?;
    let stale_experts: Vec<String> = existing
        .as_ref()
        .map(|record| stale_owned(&record.experts, &planned_experts))
        .unwrap_or_default();

    let report_mcp: Vec<String> = kept_mcp.iter().map(|server| server.name.clone()).collect();
    let report_hooks: Vec<String> = {
        let mut hooks = BTreeSet::new();
        for hook in &plan.hooks {
            hooks.insert(format!("{} -> {}", hook.event, hook.phase));
        }
        hooks.into_iter().collect()
    };
    let report_skills: Vec<String> = plan
        .skills
        .iter()
        .map(|skill| skill.install_name.clone())
        .collect();
    let report_experts: Vec<String> = plan
        .experts
        .iter()
        .map(|expert| expert.install_name.clone())
        .collect();
    let planned_skill_names: BTreeSet<String> = report_skills.iter().cloned().collect();
    // Owned skills that the new version no longer ships are moved aside with
    // the commit (and restored on rollback) instead of lingering forever as
    // orphan directories the next import no longer knows about.
    let stale_skills: Vec<String> = existing
        .as_ref()
        .map(|record| stale_owned(&record.skills, &planned_skill_names))
        .unwrap_or_default();

    let report = ImportReport {
        compatibility: plan.compatibility(),
        source: plan.kind.id().to_string(),
        name: plan.name.clone(),
        version: plan.version.clone(),
        description: plan.description.clone(),
        plugin_dir: target.to_string_lossy().into_owned(),
        dry_run: options.dry_run,
        partial: plan.partial,
        skills: report_skills.clone(),
        experts: report_experts.clone(),
        mcp_servers: report_mcp.clone(),
        hooks: report_hooks,
        context: plan.context.clone(),
        skipped: plan.skipped.clone(),
        warnings: plan.warnings.clone(),
    };

    if options.dry_run {
        return Ok(report);
    }

    // Stage every directory before moving anything, so a bad copy fails while
    // the existing installation is still intact.
    fs::create_dir_all(&options.plugin_root)
        .map_err(|err| format!("create {}: {err}", options.plugin_root.display()))?;
    fs::create_dir_all(&skill_root)
        .map_err(|err| format!("create {}: {err}", skill_root.display()))?;
    fs::create_dir_all(&expert_root)
        .map_err(|err| format!("create {}: {err}", expert_root.display()))?;

    let stamp = format!("{}-{}", std::process::id(), nanos());
    let plugin_staging = options
        .plugin_root
        .join(format!(".import-{}-{stamp}.tmp", plan.name));
    if plugin_staging.exists() {
        let _ = fs::remove_dir_all(&plugin_staging);
    }
    let stage_result = (|| -> Result<(), String> {
        stage_plugin(source, &plugin_staging, &plan)?;
        for skill in &plan.skills {
            let staged = skill_root.join(format!(".import-{}-{stamp}.tmp", skill.install_name));
            if staged.exists() {
                let _ = fs::remove_dir_all(&staged);
            }
            stage_skill(&staged, skill)?;
        }
        for expert in &plan.experts {
            let staged = expert_root.join(format!(".import-{}-{stamp}.tmp", expert.install_name));
            if staged.exists() {
                let _ = fs::remove_file(&staged);
            }
            fs::write(&staged, expert.markdown.as_bytes())
                .map_err(|err| format!("write {}: {err}", staged.display()))?;
        }
        Ok(())
    })();
    if let Err(err) = stage_result {
        cleanup_plugin_staging(&plugin_staging, &skill_root, &expert_root, &plan, &stamp);
        return Err(err);
    }

    // The marker must describe the final MCP names and installed skills, and it
    // is written into the staging directory before anything is moved, so a
    // failure to serialize or write it leaves the old installation untouched.
    let record = ImportRecord {
        source: plan.kind.id().to_string(),
        source_path: recorded_source.to_string_lossy().into_owned(),
        name: plan.name.clone(),
        version: plan.version.clone(),
        description: plan.description.clone(),
        imported_at_unix: unix_now(),
        skills: report_skills,
        experts: report_experts.clone(),
        mcp_servers: report_mcp.clone(),
        hooks: plan.hooks.clone(),
        context: plan.context.clone(),
        skipped: plan.skipped.clone(),
        exclude_tools: plan.excluded_tools.clone(),
        mcp_tool_filters: plan.mcp_tool_filters.clone(),
        commands: plan.commands.clone(),
        dsh_runtime: plan.dsh_runtime.clone(),
        vendor_runtime: plan.vendor_runtime.clone(),
    };
    let marker_path = plugin_staging.join(MARKER);
    let marker_bytes = serde_json::to_vec_pretty(&record)
        .map_err(|err| format!("serialize import marker: {err}"))?;
    if let Err(err) = fs::write(&marker_path, marker_bytes) {
        cleanup_plugin_staging(&plugin_staging, &skill_root, &expert_root, &plan, &stamp);
        return Err(format!("write {}: {err}", marker_path.display()));
    }

    // Commit: move old dirs aside, move staged dirs in, then patch config. Any
    // error restores what was moved.
    let plugin_backup = options
        .plugin_root
        .join(format!(".import-{}-previous-{stamp}.tmp", plan.name));
    let mut plugin_installed = false;
    let mut plugin_had_backup = false;
    let mut installed_skills: Vec<PathBuf> = Vec::new();
    let mut skill_backups: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut installed_experts: Vec<PathBuf> = Vec::new();
    let mut expert_backups: Vec<(PathBuf, PathBuf)> = Vec::new();

    let commit_result = (|| -> Result<(), String> {
        if target.exists() {
            move_path(&target, &plugin_backup)?;
            plugin_had_backup = true;
        }
        move_path(&plugin_staging, &target)?;
        plugin_installed = true;

        for skill in &plan.skills {
            let final_dir = skill_root.join(&skill.install_name);
            let staged = skill_root.join(format!(".import-{}-{stamp}.tmp", skill.install_name));
            if final_dir.exists() {
                let backup = skill_root.join(format!(
                    ".import-{}-previous-{stamp}.tmp",
                    skill.install_name
                ));
                move_path(&final_dir, &backup)?;
                skill_backups.push((final_dir.clone(), backup));
            }
            move_path(&staged, &final_dir)?;
            installed_skills.push(final_dir);
        }
        for name in &stale_skills {
            let final_dir = skill_root.join(name);
            if final_dir.exists() {
                let backup = skill_root.join(format!(".import-{}-previous-{stamp}.tmp", name));
                move_path(&final_dir, &backup)?;
                skill_backups.push((final_dir, backup));
            }
        }
        for expert in &plan.experts {
            let final_file = expert_root.join(format!("{}.md", expert.install_name));
            let staged = expert_root.join(format!(".import-{}-{stamp}.tmp", expert.install_name));
            if final_file.exists() {
                let backup = expert_root.join(format!(
                    ".import-{}-previous-{stamp}.tmp",
                    expert.install_name
                ));
                move_path(&final_file, &backup)?;
                expert_backups.push((final_file.clone(), backup));
            }
            move_path(&staged, &final_file)?;
            installed_experts.push(final_file);
        }
        for name in &stale_experts {
            let final_file = expert_root.join(format!("{name}.md"));
            if final_file.exists() {
                let backup = expert_root.join(format!(".import-{}-previous-{stamp}.tmp", name));
                move_path(&final_file, &backup)?;
                expert_backups.push((final_file, backup));
            }
        }

        let servers_to_add = kept_mcp.clone();
        let remove_names: BTreeSet<String> = old_mcp.into_iter().collect();
        let add_names: BTreeSet<String> = report_mcp.iter().cloned().collect();
        if !remove_names.is_empty() || !servers_to_add.is_empty() {
            let mut server_values = Vec::with_capacity(servers_to_add.len());
            for server in &servers_to_add {
                server_values.push(
                    serde_json::to_value(server)
                        .map_err(|err| format!("serialize MCP server: {err}"))?,
                );
            }
            configio::patch_root_at(&options.config_path, |root| {
                let servers = servers_array(root)?;
                servers.retain(|server| {
                    let name = server.get("name").and_then(Value::as_str).unwrap_or("");
                    !remove_names.contains(name) || add_names.contains(name)
                });
                servers.retain(|server| {
                    let name = server.get("name").and_then(Value::as_str).unwrap_or("");
                    !add_names.contains(name)
                });
                servers.extend(server_values.iter().cloned());
                Ok(())
            })
        } else {
            Ok(())
        }
    })();

    if let Err(err) = commit_result {
        let mut rollback_failures: Vec<String> = Vec::new();
        let mut note_failure = |action: &str, path: &Path, error: std::io::Error| {
            rollback_failures.push(format!("{action} {}: {error}", path.display()));
        };
        for dir in installed_skills.iter().rev() {
            if let Err(error) = fs::remove_dir_all(dir) {
                note_failure("remove installed skill", dir, error);
            }
        }
        for (final_dir, backup) in skill_backups.iter().rev() {
            if final_dir.exists() {
                if let Err(error) = fs::remove_dir_all(final_dir) {
                    note_failure("clear skill target", final_dir, error);
                    continue;
                }
            }
            if let Err(error) = fs::rename(backup, final_dir) {
                note_failure("restore skill backup", backup, error);
            }
        }
        for file in installed_experts.iter().rev() {
            if let Err(error) = fs::remove_file(file) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    note_failure("remove installed expert", file, error);
                }
            }
        }
        for (final_file, backup) in expert_backups.iter().rev() {
            if final_file.exists() {
                if let Err(error) = fs::remove_file(final_file) {
                    note_failure("clear expert target", final_file, error);
                    continue;
                }
            }
            if let Err(error) = fs::rename(backup, final_file) {
                note_failure("restore expert backup", backup, error);
            }
        }
        if plugin_installed {
            if let Err(error) = fs::remove_dir_all(&target) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    note_failure("remove new plugin directory", &target, error);
                }
            }
        }
        if plugin_had_backup {
            if target.exists() {
                rollback_failures.push(format!(
                    "plugin backup preserved at {} because {} still exists",
                    plugin_backup.display(),
                    target.display()
                ));
            } else if let Err(error) = fs::rename(&plugin_backup, &target) {
                note_failure("restore plugin backup", &plugin_backup, error);
            }
        }
        cleanup_plugin_staging(&plugin_staging, &skill_root, &expert_root, &plan, &stamp);
        if rollback_failures.is_empty() {
            return Err(err);
        }
        return Err(format!(
            "{err}; rollback was incomplete — backups and partial installs were left in place \
             for recovery: {}",
            rollback_failures.join("; ")
        ));
    }

    if plugin_had_backup {
        let _ = fs::remove_dir_all(&plugin_backup);
    }
    for (_, backup) in &skill_backups {
        let _ = fs::remove_dir_all(backup);
    }
    for (_, backup) in &expert_backups {
        let _ = fs::remove_file(backup);
    }
    for skill in &plan.skills {
        let staged = skill_root.join(format!(".import-{}-{stamp}.tmp", skill.install_name));
        if staged.exists() {
            let _ = fs::remove_dir_all(&staged);
        }
    }
    for expert in &plan.experts {
        let staged = expert_root.join(format!(".import-{}-{stamp}.tmp", expert.install_name));
        if staged.exists() {
            let _ = fs::remove_file(&staged);
        }
    }

    Ok(report)
}

pub(super) fn cleanup_plugin_staging(
    staging: &Path,
    skill_root: &Path,
    expert_root: &Path,
    plan: &Plan,
    stamp: &str,
) {
    let _ = fs::remove_dir_all(staging);
    for skill in &plan.skills {
        let _ = fs::remove_dir_all(
            skill_root.join(format!(".import-{}-{stamp}.tmp", skill.install_name)),
        );
    }
    for expert in &plan.experts {
        let _ = fs::remove_file(
            expert_root.join(format!(".import-{}-{stamp}.tmp", expert.install_name)),
        );
    }
}

pub(super) fn check_target_replaceable(
    target: &Path,
    existing: Option<&ImportRecord>,
    force: bool,
) -> Result<(), String> {
    if !target.exists() {
        return Ok(());
    }
    if !force {
        return Err(format!(
            "{} already exists; pass --force to replace it",
            target.display()
        ));
    }
    if existing.is_none() {
        return Err(format!(
            "{} exists and was not created by `h-agent plugin import`; pass --as <name> to install beside it",
            target.display()
        ));
    }
    Ok(())
}

pub(super) fn check_skill_targets(
    plan: &Plan,
    existing: Option<&ImportRecord>,
    skill_root: &Path,
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    if let Some(base) = existing {
        seen.extend(base.skills.iter().cloned());
    }
    for skill in &plan.skills {
        let skill_dir = skill_root.join(&skill.install_name);
        if skill_dir.exists() && !seen.contains(&skill.install_name) {
            return Err(format!(
                "{} already exists and was not installed by an earlier import of {}; \
                 choose a different --as name or move the skill directory away",
                skill_dir.display(),
                plan.name
            ));
        }
        if !seen.insert(skill.install_name.clone()) && existing.is_none() {
            return Err(format!(
                "planned skill name {} is duplicated",
                skill.install_name
            ));
        }
    }
    Ok(())
}

pub(super) fn check_expert_targets(
    plan: &Plan,
    existing: Option<&ImportRecord>,
    expert_root: &Path,
) -> Result<BTreeSet<String>, String> {
    let mut seen = BTreeSet::new();
    if let Some(base) = existing {
        seen.extend(base.experts.iter().cloned());
    }
    let mut planned = BTreeSet::new();
    for expert in &plan.experts {
        let final_file = expert_root.join(format!("{}.md", expert.install_name));
        if final_file.exists() && !seen.contains(&expert.install_name) {
            return Err(format!(
                "{} already exists and was not installed by an earlier import of {}; \
                 choose a different --as name or move the expert file away",
                final_file.display(),
                plan.name
            ));
        }
        if !planned.insert(expert.install_name.clone()) {
            return Err(format!(
                "planned expert name {} is duplicated",
                expert.install_name
            ));
        }
    }
    Ok(planned)
}

pub(super) fn stale_owned(owned: &[String], planned: &BTreeSet<String>) -> Vec<String> {
    owned
        .iter()
        .filter(|name| !planned.contains(*name) && is_simple_component(name))
        .cloned()
        .collect()
}

pub(super) fn stage_plugin(source: &Path, staging: &Path, plan: &Plan) -> Result<(), String> {
    fs::create_dir_all(staging).map_err(|err| format!("create {}: {err}", staging.display()))?;
    let mut stats = CopyStats::default();
    copy_tree(source, staging, &mut stats, true)?;

    match plan.kind {
        SourceKind::Native => {
            // Drop a stale marker shipped inside the source so validation reads
            // the upstream manifest, not a copied record from another machine.
            let stale = staging.join(MARKER);
            if stale.is_file() {
                let _ = fs::remove_file(stale);
            }
            h_agent_plugin::manifest::read(staging).map_err(|err| {
                format!(
                    "source plugin.json is not valid for H-Agent: {}",
                    err.message()
                )
            })?;
        }
        _ => {
            let current = staging.join("plugin.json");
            if current.is_file() {
                let preserved = staging.join(".h-agent-upstream-plugin.json");
                fs::copy(&current, &preserved)
                    .map_err(|err| format!("preserve {}: {err}", current.display()))?;
            }
            let version = if plan.version.is_empty() {
                "0.0.0"
            } else {
                plan.version.as_str()
            };
            let commands: Vec<Value> = plan
                .commands
                .iter()
                .map(|command| {
                    let mut item = serde_json::Map::new();
                    item.insert("name".into(), json!(command.name));
                    item.insert("description".into(), json!(command.description));
                    item.insert("tool".into(), json!(command_tool_name(&command.name)));
                    if let Some(hint) = command
                        .argument_hint
                        .as_deref()
                        .filter(|hint| !hint.trim().is_empty())
                    {
                        item.insert("argumentHint".into(), json!(hint));
                    }
                    Value::Object(item)
                })
                .collect();
            let mut manifest = json!({
                "name": plan.name,
                "version": version,
                "description": plan.description,
                "homepage": plan.homepage,
                "runtime": "node",
                "entry": "adapter.mjs",
                "permissions": generated_permissions(plan),
                "commands": commands,
            });
            if plan.dsh_client.is_some() {
                if let Some(object) = manifest.as_object_mut() {
                    object.insert(
                        "contributes".into(),
                        json!({ "client": { "entry": "h-agent-dsh-client.js" } }),
                    );
                }
            }
            let manifest_path = staging.join("plugin.json");
            fs::write(
                &manifest_path,
                serde_json::to_vec_pretty(&manifest)
                    .map_err(|err| format!("serialize {}: {err}", manifest_path.display()))?,
            )
            .map_err(|err| format!("write {}: {err}", manifest_path.display()))?;
            let adapter = staging.join("adapter.mjs");
            fs::write(&adapter, ADAPTER_TEMPLATE)
                .map_err(|err| format!("write {}: {err}", adapter.display()))?;
            if !plan.dsh_runtime.is_empty() {
                for (name, body) in [
                    ("cordis_runtime.mjs", DSH_RUNTIME_TEMPLATE),
                    ("cordis_tsx.mjs", DSH_TSX_TEMPLATE),
                    ("cordis_ts_loader.mjs", DSH_TS_LOADER_TEMPLATE),
                    ("sucrase.bundle.cjs", DSH_SUCRASE_TEMPLATE),
                ] {
                    let path = staging.join(name);
                    fs::write(&path, body)
                        .map_err(|err| format!("write {}: {err}", path.display()))?;
                }
                write_dsh_shims(staging)?;
            }
            if let Some(client) = &plan.dsh_client {
                write_dsh_client(staging, client)?;
            }
            if let Some(context) = &plan.generated_context {
                fs::write(staging.join("h-agent-context.md"), context)
                    .map_err(|err| format!("write generated context: {err}"))?;
            }
            if let Some(runtime) = &plan.vendor_runtime {
                fs::write(staging.join("vendor_runtime.mjs"), VENDOR_RUNTIME_TEMPLATE)
                    .map_err(|err| format!("write vendor runtime: {err}"))?;
                fs::write(staging.join("sucrase.bundle.cjs"), DSH_SUCRASE_TEMPLATE)
                    .map_err(|err| format!("write sucrase bundle: {err}"))?;
                write_vendor_shims(staging, runtime)?;
            }
        }
    }
    Ok(())
}

pub(super) fn generated_permissions(plan: &Plan) -> Vec<&'static str> {
    let mut permissions = Vec::new();
    let dsh_runtime = !plan.dsh_runtime.is_empty();
    let command_hooks = plan
        .commands
        .iter()
        .any(|command| !command.allowed_tools.is_empty());
    let excluded_tools = !plan.excluded_tools.is_empty() || !plan.mcp_tool_filters.is_empty();
    if dsh_runtime
        || plan.context.is_some()
        || plan.hooks.iter().any(|hook| hook.phase == "before_turn")
    {
        permissions.push("read_prompt");
    }
    if dsh_runtime
        || excluded_tools
        || command_hooks
        || plan.hooks.iter().any(|hook| hook.phase != "before_turn")
    {
        permissions.push("read_tool");
    }
    if !plan.hooks.is_empty() || dsh_runtime || command_hooks || !plan.commands.is_empty() {
        permissions.extend(["filesystem", "spawn", "network"]);
    }
    permissions
}

pub(super) fn stage_skill(staging: &Path, skill: &SkillPlan) -> Result<(), String> {
    match &skill.payload {
        SkillPayload::CopyDir(source) => {
            fs::create_dir_all(staging)
                .map_err(|err| format!("create {}: {err}", staging.display()))?;
            let mut stats = CopyStats::default();
            copy_tree(source, staging, &mut stats, false)?;
            // The skill scanner identifies a skill by the `name:` in SKILL.md,
            // not by its directory name. Rewrite it to the collision-free
            // install name so two imported packages cannot shadow each other.
            let skill_md = staging.join("SKILL.md");
            let original = fs::read_to_string(&skill_md)
                .map_err(|err| format!("read {}: {err}", skill_md.display()))?;
            let rewritten = rewrite_skill_frontmatter_name(&original, &skill.install_name);
            fs::write(&skill_md, rewritten)
                .map_err(|err| format!("write {}: {err}", skill_md.display()))
        }
        SkillPayload::Generated { description, body } => {
            fs::create_dir_all(staging)
                .map_err(|err| format!("create {}: {err}", staging.display()))?;
            let content = format!(
                "---\nname: {}\ndescription: {}\n---\n\n{}\n",
                skill.install_name,
                yaml_scalar(description),
                body.trim()
            );
            let path = staging.join("SKILL.md");
            fs::write(&path, content).map_err(|err| format!("write {}: {err}", path.display()))
        }
    }
}

pub(super) fn rewrite_skill_frontmatter_name(text: &str, install_name: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    // Frontmatter and body can use different line endings; normalize before
    // parsing so a trailing CRLF later in the file cannot hide the header.
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let close = lines
        .first()
        .filter(|line| line.trim() == "---")
        .and_then(|_| {
            lines
                .iter()
                .enumerate()
                .skip(1)
                .find(|(_, line)| line.trim() == "---")
                .map(|(index, _)| index)
        });
    let Some(close) = close else {
        return format!(
            "---{newline}name: {install_name}{newline}---{newline}{newline}{normalized}"
        );
    };
    let mut header: Vec<String> = lines[1..close]
        .iter()
        .map(|line| line.to_string())
        .collect();
    let mut replaced = false;
    for line in &mut header {
        if !line.starts_with(' ')
            && !line.starts_with('\t')
            && line.trim_start().starts_with("name:")
        {
            *line = format!("name: {install_name}");
            replaced = true;
            break;
        }
    }
    if !replaced {
        header.insert(0, format!("name: {install_name}"));
    }
    let mut out = String::from("---");
    out.push_str(newline);
    for line in header {
        out.push_str(&line);
        out.push_str(newline);
    }
    out.push_str(&lines[close..].join(newline));
    out
}

pub(super) fn yaml_scalar(value: &str) -> String {
    let clean: String = value
        .chars()
        .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
        .collect();
    let clean = clean.trim();
    if clean.contains(':') || clean.contains('#') || clean.starts_with('-') {
        format!("\"{}\"", clean.replace('"', "'"))
    } else {
        clean.to_string()
    }
}
