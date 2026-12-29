//! Install staging, target checks, generated manifests and skill rewriting.

use super::*;

pub(super) fn import_plugin_from(
    options: &ImportOptions,
    source: &Path,
    recorded_source: &Path,
) -> Result<ImportReport, String> {
    let mut plan = plan_import(source, options)?;
    if plan.native_ui && !options.dry_run && !options.trust_native_ui {
        return Err(native_ui_trust_error(&plan.name));
    }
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

    let (files, files_truncated) = preview_files(source);
    let (prompts, prompts_truncated) = preview_prompts(&plan, source);
    let mut report = ImportReport {
        compatibility: plan.compatibility(),
        source: plan.kind.id().to_string(),
        name: plan.name.clone(),
        version: plan.version.clone(),
        description: plan.description.clone(),
        plugin_dir: target.to_string_lossy().into_owned(),
        dry_run: options.dry_run,
        partial: plan.partial,
        native_ui: plan.native_ui,
        permissions: generated_permissions(&plan)
            .into_iter()
            .map(str::to_string)
            .collect(),
        files,
        files_truncated,
        prompts,
        prompts_truncated,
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

    // Snapshot the targets that a `--force` replacement may move. The commit
    // revalidates every fingerprint under the import/config locks before the
    // first rename, so an edit made while staging is never silently replaced.
    let plugin_old_fp = fingerprint_path(&target)?;
    let mut skill_old_fps: BTreeMap<String, Option<String>> = BTreeMap::new();
    for skill in &plan.skills {
        let name = &skill.install_name;
        if !skill_old_fps.contains_key(name) {
            skill_old_fps.insert(name.clone(), fingerprint_path(&skill_root.join(name))?);
        }
    }
    for name in &stale_skills {
        if !skill_old_fps.contains_key(name) {
            skill_old_fps.insert(name.clone(), fingerprint_path(&skill_root.join(name))?);
        }
    }
    let mut expert_old_fps: BTreeMap<String, Option<String>> = BTreeMap::new();
    for expert in &plan.experts {
        let name = &expert.install_name;
        if !expert_old_fps.contains_key(name) {
            expert_old_fps.insert(
                name.clone(),
                fingerprint_path(&expert_root.join(format!("{name}.md")))?,
            );
        }
    }
    for name in &stale_experts {
        if !expert_old_fps.contains_key(name) {
            expert_old_fps.insert(
                name.clone(),
                fingerprint_path(&expert_root.join(format!("{name}.md")))?,
            );
        }
    }

    let remove_names: BTreeSet<String> = old_mcp.iter().cloned().collect();
    let add_names: BTreeSet<String> = report_mcp.iter().cloned().collect();
    let touched_mcp_names: BTreeSet<String> = remove_names.union(&add_names).cloned().collect();
    let needs_config_patch = !old_mcp.is_empty() || !kept_mcp.is_empty();
    let planned_mcp_values: BTreeMap<String, Vec<Value>> = touched_mcp_names
        .iter()
        .map(|name| {
            (
                name.clone(),
                mcp_name_values(existing_config.as_ref(), name),
            )
        })
        .collect();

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

    let ready = (|| -> Result<(Vec<TransactionEntry>, Vec<Value>), String> {
        let mut server_values = Vec::with_capacity(kept_mcp.len());
        for server in &kept_mcp {
            server_values.push(
                serde_json::to_value(server)
                    .map_err(|err| format!("serialize MCP server: {err}"))?,
            );
        }
        let mut entries = Vec::new();
        entries.push(TransactionEntry::new(
            AssetKind::Dir,
            target.clone(),
            Some(plugin_staging.clone()),
            tmp_asset_path(&options.plugin_root, &plan.name, &stamp, true),
            plugin_old_fp,
            Some(require_fingerprint(&plugin_staging)?),
        ));
        for skill in &plan.skills {
            let final_path = skill_root.join(&skill.install_name);
            let staged = skill_root.join(format!(".import-{}-{stamp}.tmp", skill.install_name));
            entries.push(TransactionEntry::new(
                AssetKind::Dir,
                final_path,
                Some(staged.clone()),
                tmp_asset_path(&skill_root, &skill.install_name, &stamp, true),
                skill_old_fps.get(&skill.install_name).cloned().flatten(),
                Some(require_fingerprint(&staged)?),
            ));
        }
        for name in &stale_skills {
            let final_path = skill_root.join(name);
            entries.push(TransactionEntry::new(
                AssetKind::Dir,
                final_path,
                None,
                tmp_asset_path(&skill_root, name, &stamp, true),
                skill_old_fps.get(name).cloned().flatten(),
                None,
            ));
        }
        for expert in &plan.experts {
            let final_path = expert_root.join(format!("{}.md", expert.install_name));
            let staged = expert_root.join(format!(".import-{}-{stamp}.tmp", expert.install_name));
            entries.push(TransactionEntry::new(
                AssetKind::File,
                final_path,
                Some(staged.clone()),
                tmp_asset_path(&expert_root, &expert.install_name, &stamp, true),
                expert_old_fps.get(&expert.install_name).cloned().flatten(),
                Some(require_fingerprint(&staged)?),
            ));
        }
        for name in &stale_experts {
            let final_path = expert_root.join(format!("{name}.md"));
            entries.push(TransactionEntry::new(
                AssetKind::File,
                final_path,
                None,
                tmp_asset_path(&expert_root, name, &stamp, true),
                expert_old_fps.get(name).cloned().flatten(),
                None,
            ));
        }
        Ok((entries, server_values))
    })();
    let (entries, server_values) = match ready {
        Ok(ready) => ready,
        Err(err) => {
            cleanup_plugin_staging(&plugin_staging, &skill_root, &expert_root, &plan, &stamp);
            return Err(err);
        }
    };

    // Lock-in revalidation before any rename: every target must still match
    // the snapshot captured before staging.
    if let Err(err) = revalidate_targets(&entries) {
        cleanup_plugin_staging(&plugin_staging, &skill_root, &expert_root, &plan, &stamp);
        return Err(err);
    }

    let mut locked_config = if needs_config_patch {
        match configio::lock_root_at(&options.config_path) {
            Ok(locked) => Some(locked),
            Err(err) => {
                cleanup_plugin_staging(&plugin_staging, &skill_root, &expert_root, &plan, &stamp);
                return Err(err);
            }
        }
    } else {
        None
    };

    let prepared_config = (|| -> Result<Option<TransactionConfig>, String> {
        let Some(locked) = locked_config.as_mut() else {
            return Ok(None);
        };
        revalidate_mcp_servers(
            locked.root(),
            &touched_mcp_names,
            &planned_mcp_values,
            &options.config_path,
        )?;
        // Validate the shape before journaling/moving, and materialize the
        // same `mcp.servers` defaults the commit will write.
        let _ = servers_array(locked.root_mut())?;
        let changes = prepare_mcp_changes(locked.root(), &touched_mcp_names, &server_values);
        Ok(Some(TransactionConfig {
            path: absolute_path(&options.config_path),
            servers: changes,
        }))
    })();
    let transaction_config = match prepared_config {
        Ok(config) => config,
        Err(err) => {
            drop(locked_config);
            cleanup_plugin_staging(&plugin_staging, &skill_root, &expert_root, &plan, &stamp);
            return Err(err);
        }
    };

    let mut transaction = ImportTransaction::prepared(
        stamp.clone(),
        plan.name.clone(),
        entries,
        transaction_config,
    );
    if let Err(err) = write_transaction(&options.data_dir, &transaction) {
        drop(locked_config);
        cleanup_plugin_staging(&plugin_staging, &skill_root, &expert_root, &plan, &stamp);
        return Err(err);
    }

    let commit_result = (|| -> Result<(), String> {
        commit_entries(&transaction.entries)?;
        if let Some(locked) = locked_config.as_mut() {
            let servers = servers_array(locked.root_mut())?;
            servers.retain(|server| {
                let name = server.get("name").and_then(Value::as_str).unwrap_or("");
                !remove_names.contains(name) || add_names.contains(name)
            });
            servers.retain(|server| {
                let name = server.get("name").and_then(Value::as_str).unwrap_or("");
                !add_names.contains(name)
            });
            servers.extend(server_values.iter().cloned());
        }
        if let Some(locked) = locked_config.take() {
            locked.commit()?;
        }
        mark_transaction_committed(&options.data_dir, &mut transaction)?;
        Ok(())
    })();
    if let Err(err) = commit_result {
        drop(locked_config);
        return match recover_pending_import(&options.data_dir) {
            Ok(()) => Err(err),
            Err(recovery) => Err(format!(
                "{err}; rollback of the import also failed: {recovery}"
            )),
        };
    }
    drop(locked_config);
    if let Err(problem) = recover_pending_import(&options.data_dir) {
        report.warnings.push(format!(
            "plugin import committed, but cleaning its transaction leftovers failed: {problem}"
        ));
    }

    Ok(report)
}

pub(super) fn tmp_asset_path(root: &Path, name: &str, stamp: &str, previous: bool) -> PathBuf {
    if previous {
        root.join(format!(".import-{name}-previous-{stamp}.tmp"))
    } else {
        root.join(format!(".import-{name}-{stamp}.tmp"))
    }
}

fn require_fingerprint(path: &Path) -> Result<String, String> {
    fingerprint_path(path)?
        .ok_or_else(|| format!("staged asset {} is missing after staging", path.display()))
}

/// Every path the transaction will replace or remove must still have the
/// fingerprint captured before staging. A mismatch means a user or another
/// process changed it while staging; abort before touching the disk so the
/// concurrent update wins and the caller can rerun against it.
pub(super) fn revalidate_targets(entries: &[TransactionEntry]) -> Result<(), String> {
    for entry in entries {
        let current = fingerprint_path(&entry.final_path)?;
        if current != entry.old_fingerprint {
            return Err(format!(
                "{} changed while the import was staging; rerun the import so the concurrent update is preserved",
                entry.final_path.display()
            ));
        }
    }
    Ok(())
}

/// Re-check only the MCP server names this import touches. Unrelated servers
/// added to `config.json` while staging are preserved by the commit patch, so
/// they do not block the import.
pub(super) fn revalidate_mcp_servers(
    root: &Value,
    names: &BTreeSet<String>,
    planned: &BTreeMap<String, Vec<Value>>,
    config_path: &Path,
) -> Result<(), String> {
    for name in names {
        let current = mcp_name_values(Some(root), name);
        if planned.get(name) != Some(&current) {
            return Err(format!(
                "MCP server {name:?} in {} changed while the import was staging; rerun the import so the concurrent update is preserved",
                config_path.display()
            ));
        }
    }
    Ok(())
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

const MAX_PREVIEW_FILES: usize = 500;
const MAX_PREVIEW_PROMPTS: usize = 12;
const MAX_PREVIEW_PROMPT_CHARS: usize = 4000;

pub(super) fn preview_files(source: &Path) -> (Vec<String>, bool) {
    let mut out = Vec::new();
    let mut truncated = false;
    collect_preview_files(source, source, &mut out, &mut truncated);
    out.sort();
    (out, truncated)
}

fn collect_preview_files(root: &Path, dir: &Path, out: &mut Vec<String>, truncated: &mut bool) {
    if out.len() >= MAX_PREVIEW_FILES {
        *truncated = true;
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.file_name().map(|name| name != ".git").unwrap_or(false))
        .collect();
    paths.sort();
    for path in paths {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_preview_files(root, &path, out, truncated);
            if *truncated {
                return;
            }
        } else if meta.is_file() {
            if out.len() >= MAX_PREVIEW_FILES {
                *truncated = true;
                return;
            }
            let relative = path.strip_prefix(root).unwrap_or(&path);
            let rendered = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            if !rendered.is_empty() {
                out.push(rendered);
            }
        }
    }
}

fn safe_preview_path(source: &Path, relative: &str) -> Option<PathBuf> {
    let path = Path::new(relative);
    if path.is_absolute() {
        return None;
    }
    if path.components().any(|part| {
        matches!(
            part,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return None;
    }
    Some(source.join(path))
}

pub(super) fn preview_prompts(plan: &Plan, source: &Path) -> (Vec<PromptPreview>, bool) {
    let mut out = Vec::new();
    let mut truncated = false;
    if let Some(context) = &plan.context {
        let (origin, text) = match &plan.generated_context {
            Some(generated) => ("generated".to_string(), generated.clone()),
            None => match safe_preview_path(source, context) {
                Some(path) => {
                    let text = fs::read_to_string(&path).unwrap_or_default();
                    (context.clone(), text)
                }
                None => (context.clone(), String::new()),
            },
        };
        if !text.trim().is_empty() {
            push_prompt(
                &mut out,
                &mut truncated,
                "context",
                context.clone(),
                origin,
                &text,
            );
        }
    } else if let Some(generated) = &plan.generated_context {
        if !generated.trim().is_empty() {
            push_prompt(
                &mut out,
                &mut truncated,
                "context",
                "h-agent-context.md".to_string(),
                "generated".to_string(),
                generated,
            );
        }
    }
    for skill in &plan.skills {
        let (origin, text) = match &skill.payload {
            SkillPayload::CopyDir(dir) => {
                let path = dir.join("SKILL.md");
                if path.strip_prefix(source).is_err() {
                    ("".to_string(), String::new())
                } else {
                    let relative = path
                        .strip_prefix(source)
                        .ok()
                        .map(|rel| {
                            rel.components()
                                .map(|part| part.as_os_str().to_string_lossy())
                                .collect::<Vec<_>>()
                                .join("/")
                        })
                        .unwrap_or_else(|| format!("skills/{}/SKILL.md", skill.install_name));
                    (relative, fs::read_to_string(&path).unwrap_or_default())
                }
            }
            SkillPayload::Generated { body, .. } => ("generated".to_string(), body.clone()),
        };
        push_prompt(
            &mut out,
            &mut truncated,
            "skill",
            skill.install_name.clone(),
            origin,
            &text,
        );
    }
    for command in &plan.commands {
        push_prompt(
            &mut out,
            &mut truncated,
            "command",
            command.name.clone(),
            "generated".to_string(),
            &command.body,
        );
    }
    for expert in &plan.experts {
        push_prompt(
            &mut out,
            &mut truncated,
            "expert",
            expert.install_name.clone(),
            "generated".to_string(),
            &expert.markdown,
        );
    }
    (out, truncated)
}

fn push_prompt(
    out: &mut Vec<PromptPreview>,
    truncated: &mut bool,
    kind: &str,
    name: String,
    source: String,
    text: &str,
) {
    if out.len() >= MAX_PREVIEW_PROMPTS {
        *truncated = true;
        return;
    }
    let mut chars = text.chars();
    let preview: String = chars.by_ref().take(MAX_PREVIEW_PROMPT_CHARS).collect();
    let clipped = chars.next().is_some();
    if clipped {
        *truncated = true;
    }
    out.push(PromptPreview {
        kind: kind.to_string(),
        name,
        source,
        text: preview,
        truncated: clipped,
    });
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

/// Refusal text shared by imports and enable/update paths for a package that
/// ships a native same-origin UI module.
pub fn native_ui_trust_error(name: &str) -> String {
    format!(
        "plugin {name:?} contributes a native UI module that runs inside the host page \
         with the same access as built-in UI (it is not confined by an iframe sandbox). \
         Refusing to install or enable it without explicit high-trust confirmation: \
         re-run with --trust-native-ui (CLI) or trustNativeUi: true (API/UI) only if you \
         trust this package's code"
    )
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
