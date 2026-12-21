//! Import plugins written for other coding agents into H-Agent's native
//! extension directories.
//!
//! Supported package layouts:
//!
//! - H-Agent native (`plugin.json` with `runtime` and `entry`/`command`) —
//!   copied as-is;
//! - Agent Plugins 1.0 / OpenAI Codex portable (`plugin.json`,
//!   `.codex-plugin/plugin.json`, `skills/`, `mcp.json`, `hooks/hooks.json`);
//! - Claude Code (`.claude-plugin/plugin.json` or auto-discovered `commands/`,
//!   `agents/`, `skills/`, `hooks/hooks.json`, `.mcp.json`);
//! - Gemini CLI extensions (`gemini-extension.json`, `commands/*.toml`,
//!   `contextFileName`, inline `mcpServers`);
//! - DSH / Cordis bundles (`package.json` with `dsh.bundle` / `dsh.client`):
//!   declarative parts are imported, the Cordis runtime is reported as not
//!   transferable because H-Agent plugins run out-of-process.
//!
//! Everything that H-Agent already models natively stays native: skills (and
//! vendor commands/agents, converted to generated skills) go under
//! `<dataDir>/skills/`, MCP servers are merged into `config.json`'s
//! `mcp.servers`, and a small adapter plugin carries context prompts and the
//! three hook phases the H-Agent plugin protocol supports. Nothing in the
//! source package is executed during import.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use h_agent_config::MCPServerConfig;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::configio;

const ADAPTER_TEMPLATE: &str = include_str!("../../templates/plugin/compat_adapter.mjs");
const MARKER: &str = ".h-agent-import.json";
const MAX_SOURCE_FILES: usize = 5000;
const MAX_SOURCE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_SCAN_DEPTH: usize = 6;

#[derive(Debug, Clone)]
pub struct ImportOptions {
    pub source: PathBuf,
    pub plugin_root: PathBuf,
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    pub name_override: String,
    pub force: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub source: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub plugin_dir: String,
    pub dry_run: bool,
    pub partial: bool,
    pub skills: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub hooks: Vec<String>,
    pub context: Option<String>,
    pub skipped: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HookRecord {
    event: String,
    phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    matcher: Option<String>,
    command: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ImportRecord {
    source: String,
    source_path: String,
    name: String,
    version: String,
    description: String,
    imported_at_unix: u64,
    #[serde(default)]
    skills: Vec<String>,
    #[serde(default)]
    mcp_servers: Vec<String>,
    #[serde(default)]
    hooks: Vec<HookRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context: Option<String>,
    #[serde(default)]
    skipped: Vec<String>,
}

#[derive(Debug, Clone)]
enum SkillPayload {
    CopyDir(PathBuf),
    Generated { description: String, body: String },
}

#[derive(Debug, Clone)]
struct SkillPlan {
    install_name: String,
    payload: SkillPayload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    Native,
    AgentPlugins,
    Codex,
    ClaudeCode,
    GeminiCli,
    Dsh,
}

impl SourceKind {
    fn id(self) -> &'static str {
        match self {
            SourceKind::Native => "h-agent",
            SourceKind::AgentPlugins => "agent-plugins",
            SourceKind::Codex => "codex",
            SourceKind::ClaudeCode => "claude-code",
            SourceKind::GeminiCli => "gemini-cli",
            SourceKind::Dsh => "dsh",
        }
    }
}

#[derive(Debug, Clone)]
struct Plan {
    kind: SourceKind,
    name: String,
    version: String,
    description: String,
    homepage: String,
    skills: Vec<SkillPlan>,
    mcp: Vec<MCPServerConfig>,
    hooks: Vec<HookRecord>,
    context: Option<String>,
    skipped: Vec<String>,
    warnings: Vec<String>,
    partial: bool,
}

/// Import `options.source` and return what was planned or installed.
pub fn import_plugin(options: &ImportOptions) -> Result<ImportReport, String> {
    let source = options
        .source
        .canonicalize()
        .map_err(|err| format!("cannot read {}: {err}", options.source.display()))?;
    if !source.is_dir() {
        return Err(format!("{} is not a directory", source.display()));
    }
    let mut plan = plan_import(&source, options)?;
    let target = options.plugin_root.join(&plan.name);
    let existing = read_record(&target);
    let old_mcp = existing
        .as_ref()
        .map(|record| record.mcp_servers.clone())
        .unwrap_or_default();
    if target.exists() {
        if !options.force {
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
    }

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
    let mut seen_skills = BTreeSet::new();
    if let Some(base) = existing.as_ref() {
        seen_skills.extend(base.skills.iter().cloned());
    }
    for skill in &plan.skills {
        let skill_dir = skill_root.join(&skill.install_name);
        if skill_dir.exists() && !seen_skills.contains(&skill.install_name) {
            return Err(format!(
                "{} already exists and was not installed by an earlier import of {}; \
                 choose a different --as name or move the skill directory away",
                skill_dir.display(),
                plan.name
            ));
        }
        if !seen_skills.insert(skill.install_name.clone()) && existing.is_none() {
            return Err(format!(
                "planned skill name {} is duplicated",
                skill.install_name
            ));
        }
    }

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
    let planned_skill_names: BTreeSet<&str> = report_skills.iter().map(String::as_str).collect();
    // Owned skills that the new version no longer ships are moved aside with
    // the commit (and restored on rollback) instead of lingering forever as
    // orphan directories the next import no longer knows about.
    let stale_skills: Vec<String> = existing
        .as_ref()
        .map(|record| {
            record
                .skills
                .iter()
                .filter(|name| {
                    !planned_skill_names.contains(name.as_str()) && is_simple_component(name)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let report = ImportReport {
        source: plan.kind.id().to_string(),
        name: plan.name.clone(),
        version: plan.version.clone(),
        description: plan.description.clone(),
        plugin_dir: target.to_string_lossy().into_owned(),
        dry_run: options.dry_run,
        partial: plan.partial,
        skills: report_skills.clone(),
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

    let stamp = format!("{}-{}", std::process::id(), nanos());
    let plugin_staging = options
        .plugin_root
        .join(format!(".import-{}-{stamp}.tmp", plan.name));
    if plugin_staging.exists() {
        let _ = fs::remove_dir_all(&plugin_staging);
    }
    let stage_result = (|| -> Result<(), String> {
        stage_plugin(&source, &plugin_staging, &plan)?;
        for skill in &plan.skills {
            let staged = skill_root.join(format!(".import-{}-{stamp}.tmp", skill.install_name));
            if staged.exists() {
                let _ = fs::remove_dir_all(&staged);
            }
            stage_skill(&staged, skill)?;
        }
        Ok(())
    })();
    if let Err(err) = stage_result {
        cleanup_plugin_staging(&plugin_staging, &skill_root, &plan, &stamp);
        return Err(err);
    }

    // The marker must describe the final MCP names and installed skills, and it
    // is written into the staging directory before anything is moved, so a
    // failure to serialize or write it leaves the old installation untouched.
    let record = ImportRecord {
        source: plan.kind.id().to_string(),
        source_path: source.to_string_lossy().into_owned(),
        name: plan.name.clone(),
        version: plan.version.clone(),
        description: plan.description.clone(),
        imported_at_unix: unix_now(),
        skills: report_skills,
        mcp_servers: report_mcp.clone(),
        hooks: plan.hooks.clone(),
        context: plan.context.clone(),
        skipped: plan.skipped.clone(),
    };
    let marker_path = plugin_staging.join(MARKER);
    let marker_bytes = serde_json::to_vec_pretty(&record)
        .map_err(|err| format!("serialize import marker: {err}"))?;
    if let Err(err) = fs::write(&marker_path, marker_bytes) {
        cleanup_plugin_staging(&plugin_staging, &skill_root, &plan, &stamp);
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
        for dir in installed_skills.iter().rev() {
            let _ = fs::remove_dir_all(dir);
        }
        for (final_dir, backup) in skill_backups.iter().rev() {
            let _ = fs::remove_dir_all(final_dir);
            let _ = fs::rename(backup, final_dir);
        }
        if plugin_installed {
            let _ = fs::remove_dir_all(&target);
        }
        if plugin_had_backup {
            let _ = fs::rename(&plugin_backup, &target);
        }
        cleanup_plugin_staging(&plugin_staging, &skill_root, &plan, &stamp);
        return Err(err);
    }

    if plugin_had_backup {
        let _ = fs::remove_dir_all(&plugin_backup);
    }
    for (_, backup) in &skill_backups {
        let _ = fs::remove_dir_all(backup);
    }
    for skill in &plan.skills {
        let staged = skill_root.join(format!(".import-{}-{stamp}.tmp", skill.install_name));
        if staged.exists() {
            let _ = fs::remove_dir_all(&staged);
        }
    }

    Ok(report)
}

fn cleanup_plugin_staging(staging: &Path, skill_root: &Path, plan: &Plan, stamp: &str) {
    let _ = fs::remove_dir_all(staging);
    for skill in &plan.skills {
        let _ = fs::remove_dir_all(
            skill_root.join(format!(".import-{}-{stamp}.tmp", skill.install_name)),
        );
    }
}

fn stage_plugin(source: &Path, staging: &Path, plan: &Plan) -> Result<(), String> {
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
            let manifest = json!({
                "name": plan.name,
                "version": version,
                "description": plan.description,
                "homepage": plan.homepage,
                "runtime": "node",
                "entry": "adapter.mjs",
                "permissions": generated_permissions(plan),
            });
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
        }
    }
    Ok(())
}

fn generated_permissions(plan: &Plan) -> Vec<&'static str> {
    let mut permissions = Vec::new();
    if plan.context.is_some() || plan.hooks.iter().any(|hook| hook.phase == "before_turn") {
        permissions.push("read_prompt");
    }
    if plan.hooks.iter().any(|hook| hook.phase != "before_turn") {
        permissions.push("read_tool");
    }
    if !plan.hooks.is_empty() {
        permissions.extend(["filesystem", "spawn", "network"]);
    }
    permissions
}

fn stage_skill(staging: &Path, skill: &SkillPlan) -> Result<(), String> {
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

fn rewrite_skill_frontmatter_name(text: &str, install_name: &str) -> String {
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

fn yaml_scalar(value: &str) -> String {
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

fn plan_import(source: &Path, options: &ImportOptions) -> Result<Plan, String> {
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
        return Ok(Plan {
            kind: SourceKind::Native,
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            description: manifest.description.clone(),
            homepage: manifest.homepage.clone(),
            skills: Vec::new(),
            mcp: Vec::new(),
            hooks: Vec::new(),
            context: None,
            skipped: Vec::new(),
            warnings: Vec::new(),
            // Native plugins bring their own runtime and need no adapter.
            partial: false,
        });
    }

    let gemini = read_json_file(&source.join("gemini-extension.json"))?;
    let claude_manifest = read_json_file(&source.join(".claude-plugin").join("plugin.json"))?;
    let codex_manifest = read_json_file(&source.join(".codex-plugin").join("plugin.json"))?;
    let package_json = read_json_file(&source.join("package.json"))?;
    let dsh_bundle = package_json
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|package| package.get("dsh"))
        .is_some_and(|dsh| {
            dsh.get("bundle").is_some()
                || dsh.get("client").is_some()
                || dsh.get("server").is_some()
        });

    let (kind, manifest): (SourceKind, Option<&Map<String, Value>>) =
        if let Some(map) = gemini.as_ref().and_then(Value::as_object) {
            (SourceKind::GeminiCli, Some(map))
        } else if let Some(map) = claude_manifest.as_ref().and_then(Value::as_object) {
            (SourceKind::ClaudeCode, Some(map))
        } else if dsh_bundle {
            (
                SourceKind::Dsh,
                package_json.as_ref().and_then(Value::as_object),
            )
        } else if let Some(map) = root_plugin {
            (SourceKind::AgentPlugins, Some(map))
        } else if let Some(map) = codex_manifest.as_ref().and_then(Value::as_object) {
            (SourceKind::Codex, Some(map))
        } else if looks_like_claude_autodiscovery(source) {
            (SourceKind::ClaudeCode, None)
        } else {
            return Err(format!(
                "{} is not a recognized plugin package (looked for native plugin.json, \
             gemini-extension.json, .claude-plugin/plugin.json, .codex-plugin/plugin.json, \
             root plugin.json, package.json with dsh.bundle, and Claude Code component folders)",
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
    let mut plan = Plan {
        kind,
        name: name.clone(),
        version,
        description,
        homepage,
        skills: Vec::new(),
        mcp: Vec::new(),
        hooks: Vec::new(),
        context: None,
        skipped: Vec::new(),
        warnings: Vec::new(),
        partial: kind == SourceKind::Dsh,
    };

    if kind == SourceKind::Dsh {
        plan.warnings.push(
            "DSH/Cordis runtime modules (services, tools, hooks and UI) run in-process inside DSH \
             and cannot execute unchanged in H-Agent; only declarative skills, commands, agents, \
             context and MCP servers were imported"
                .to_string(),
        );
    }

    collect_skills(source, manifest, &name, &mut plan)?;
    collect_commands(source, manifest, &name, &installed_root, &mut plan)?;
    collect_agents(source, manifest, &name, &installed_root, &mut plan)?;
    collect_context(source, kind, manifest, &mut plan);
    collect_mcp(source, manifest, &installed_root, &mut plan)?;
    collect_hooks(source, manifest, &installed_root, &mut plan)?;

    if kind == SourceKind::GeminiCli && manifest.and_then(|map| map.get("excludeTools")).is_some() {
        plan.warnings.push(
            "Gemini `excludeTools` is a Gemini runtime setting and cannot be expressed in an H-Agent package; \
             use H-Agent's sandbox and tool policy for the session"
                .to_string(),
        );
    }
    if manifest.and_then(|map| map.get("apps")).is_some() {
        plan.warnings
            .push("plugin `apps` references already-registered external MCP apps; those are not copied automatically".to_string());
    }

    if plan.skills.is_empty()
        && plan.mcp.is_empty()
        && plan.hooks.is_empty()
        && plan.context.is_none()
    {
        return Err(format!(
            "{} declares the {} layout but has no importable skills, commands, agents, context, hooks or MCP servers",
            source.display(),
            kind.id()
        ));
    }
    Ok(plan)
}

fn looks_like_claude_autodiscovery(source: &Path) -> bool {
    [
        "commands",
        "agents",
        "skills",
        "hooks/hooks.json",
        ".mcp.json",
        "mcp.json",
    ]
    .iter()
    .any(|relative| source.join(relative).exists())
}

fn collect_skills(
    source: &Path,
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

fn collect_manifest_paths(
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

fn collect_commands(
    source: &Path,
    manifest: Option<&Map<String, Value>>,
    plugin: &str,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let roots = collect_manifest_paths(source, manifest, "commands", &["commands"], plan);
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
            let (description, body) = if ext == "md" {
                let text = fs::read_to_string(&file)
                    .map_err(|err| format!("read {}: {err}", file.display()))?;
                let (fields, body) = split_frontmatter(&text);
                let description = fields.get("description").cloned().unwrap_or_else(|| {
                    first_line_summary(&body, "Command imported from another agent")
                });
                (description, body)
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
                (description, prompt)
            } else {
                continue;
            };
            let body = resolve_value(&body, installed_root).value;
            if body.trim().is_empty() {
                plan.skipped.push(format!(
                    "command {} has an empty body; skipped",
                    relative.display()
                ));
                continue;
            }
            if body.contains("$ARGUMENTS") || body.contains("$1") || body.contains("!`") {
                plan.warnings.push(format!(
                    "command {:?} uses vendor-specific placeholders ($ARGUMENTS / $1 / !`...`); \
                     it was imported as a skill and may need manual editing",
                    relative.display()
                ));
            }
            let install_name = unique_skill_name(plugin, &format!("cmd-{slug}"), &mut names);
            plan.skills.push(SkillPlan {
                install_name,
                payload: SkillPayload::Generated { description, body },
            });
        }
    }
    Ok(())
}

fn collect_agents(
    source: &Path,
    manifest: Option<&Map<String, Value>>,
    plugin: &str,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let roots = collect_manifest_paths(source, manifest, "agents", &["agents", "subagents"], plan);
    let mut names: BTreeSet<String> = plan.skills.iter().map(|s| s.install_name.clone()).collect();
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
                .map(|ext| ext.eq_ignore_ascii_case("md"))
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
            let install_name = unique_skill_name(
                plugin,
                &format!("agent-{}", sanitize_slug(&raw)),
                &mut names,
            );
            plan.skills.push(SkillPlan {
                install_name,
                payload: SkillPayload::Generated { description, body },
            });
            converted += 1;
        }
    }
    if converted > 0 {
        plan.warnings.push(format!(
            "{converted} agent definition(s) were converted to skills: the role prompt and description travel, \
             but vendor-specific model/tool/isolation frontmatter does not"
        ));
    }
    Ok(())
}

fn collect_context(
    source: &Path,
    kind: SourceKind,
    manifest: Option<&Map<String, Value>>,
    plan: &mut Plan,
) {
    let candidates: Vec<String> = if kind == SourceKind::GeminiCli {
        let mut names = Vec::new();
        if let Some(name) = manifest
            .and_then(|map| map.get("contextFileName"))
            .and_then(Value::as_str)
        {
            names.push(name.to_string());
        } else if source.join("GEMINI.md").is_file() {
            names.push("GEMINI.md".to_string());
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
                    plan.context = Some(relative.to_string_lossy().replace('\\', "/"));
                    return;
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
}

fn collect_mcp(
    source: &Path,
    manifest: Option<&Map<String, Value>>,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut documents: Vec<(String, Value)> = Vec::new();
    if let Some(field) = manifest.and_then(|map| map.get("mcpServers")) {
        match field {
            Value::String(path) => {
                let resolved = source.join(path);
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
            Value::Object(_) => {
                documents.push(("plugin.json mcpServers".to_string(), field.clone()))
            }
            _ => plan
                .warnings
                .push("manifest `mcpServers` is neither a path nor an object; ignored".to_string()),
        }
    }
    for filename in ["mcp.json", ".mcp.json", "mcp_servers.json"] {
        let path = source.join(filename);
        if path.is_file() {
            if let Some(value) = read_json_file(&path)? {
                documents.push((filename.to_string(), value));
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

fn extract_mcp_servers(document: &Value) -> Vec<(String, Value)> {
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

fn normalize_mcp_server(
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
        oauth: None,
        disabled,
    })
}

fn resolve_mcp_conflicts(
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

fn collect_hooks(
    source: &Path,
    manifest: Option<&Map<String, Value>>,
    installed_root: &Path,
    plan: &mut Plan,
) -> Result<(), String> {
    let mut documents: Vec<(String, Value)> = Vec::new();
    if let Some(field) = manifest.and_then(|map| map.get("hooks")) {
        match field {
            Value::String(relative) => {
                let full = source.join(relative);
                if let Ok(relative) = confined_relative(source, &full) {
                    if let Some(value) = read_json_file(&source.join(&relative))? {
                        documents.push((relative.to_string_lossy().into_owned(), value));
                    } else {
                        plan.skipped.push(format!(
                            "manifest hooks path {relative:?} does not exist; skipped"
                        ));
                    }
                } else {
                    plan.skipped.push(format!(
                        "manifest hooks path {relative:?} escapes the plugin directory; skipped"
                    ));
                }
            }
            Value::Object(_) => documents.push(("plugin.json hooks".to_string(), field.clone())),
            _ => plan
                .warnings
                .push("manifest `hooks` is neither a path nor an object; ignored".to_string()),
        }
    }
    let default = source.join("hooks").join("hooks.json");
    if default.is_file() {
        if let Some(value) = read_json_file(&default)? {
            documents.push(("hooks/hooks.json".to_string(), value));
        }
    }
    if documents.is_empty() {
        return Ok(());
    }
    let mut unsupported_events: BTreeSet<String> = BTreeSet::new();
    let mut skipped_unsupported_hooks = 0usize;
    let mut warned_prompt_block = false;
    let mut seen_docs: BTreeSet<String> = BTreeSet::new();
    for (label, document) in documents {
        let key = serde_json::to_string(&document).unwrap_or_default();
        if !seen_docs.insert(key) {
            continue;
        }
        let root = document
            .as_object()
            .and_then(|map| map.get("hooks"))
            .and_then(Value::as_object)
            .or_else(|| document.as_object());
        let Some(events) = root else {
            plan.skipped.push(format!(
                "hooks document {label} is not a JSON object; skipped"
            ));
            continue;
        };
        for (event, entries) in events {
            let phase = match event.as_str() {
                "PreToolUse" => "before_tool",
                "PostToolUse" => "after_tool",
                "UserPromptSubmit" => "before_turn",
                other => {
                    unsupported_events.insert(other.to_string());
                    continue;
                }
            };
            if phase == "before_turn" && !warned_prompt_block {
                warned_prompt_block = true;
                plan.warnings.push(
                    "UserPromptSubmit hooks map to H-Agent's before_turn phase; they can append context, \
                     but H-Agent plugin hooks cannot block the user turn"
                        .to_string(),
                );
            }
            let Some(entries) = entries.as_array() else {
                plan.skipped.push(format!(
                    "hook event {event} in {label} is not an array; skipped"
                ));
                continue;
            };
            for entry in entries {
                let Some(group) = entry.as_object() else {
                    continue;
                };
                let matcher = group
                    .get("matcher")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let hooks_value = group.get("hooks");
                let hooks_list: Vec<&Value> = if let Some(Value::Array(items)) = hooks_value {
                    items.iter().collect()
                } else {
                    vec![entry]
                };
                for hook in hooks_list {
                    let Some(object) = hook.as_object() else {
                        continue;
                    };
                    let hook_type = object
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("command");
                    if hook_type != "command" {
                        skipped_unsupported_hooks += 1;
                        continue;
                    }
                    let Some(raw_command) = object.get("command").and_then(Value::as_str) else {
                        skipped_unsupported_hooks += 1;
                        continue;
                    };
                    let resolved = resolve_value(raw_command, installed_root);
                    if !resolved.cwd_ok {
                        plan.skipped.push(format!(
                            "hook {event} command has unresolved placeholder {}; skipped",
                            resolved.leftover
                        ));
                        continue;
                    }
                    plan.hooks.push(HookRecord {
                        event: event.clone(),
                        phase: phase.to_string(),
                        matcher: if phase == "before_turn" {
                            None
                        } else {
                            matcher.clone()
                        },
                        command: resolved.value,
                    });
                }
            }
        }
    }
    for event in unsupported_events {
        plan.skipped.push(format!(
            "hook event {event} has no matching H-Agent plugin hook phase; skipped"
        ));
    }
    if skipped_unsupported_hooks > 0 {
        plan.skipped.push(format!(
            "{skipped_unsupported_hooks} non-command hook entry(ies) are not supported; skipped"
        ));
    }
    Ok(())
}

struct ResolvedValue {
    value: String,
    leftover: String,
    cwd_ok: bool,
}

fn resolve_value(value: &str, installed_root: &Path) -> ResolvedValue {
    let root = installed_root.to_string_lossy().into_owned();
    let separator = if cfg!(windows) { "\\" } else { "/" };
    let mut output = value.replace("${/}", separator);
    for token in [
        "${CLAUDE_PLUGIN_ROOT}",
        "${CODEX_PLUGIN_ROOT}",
        "${DSH_PLUGIN_ROOT}",
        "${extensionPath}",
        "${PLUGIN_ROOT}",
        "$CLAUDE_PLUGIN_ROOT",
        "$CODEX_PLUGIN_ROOT",
        "${extensionPath}",
    ] {
        output = output.replace(token, &root);
    }
    // Codex/Agent Plugins placeholders are resolved relative to the package
    // root too. Unknown `${...}` expressions are not guessed: they usually name
    // interactive user_config values this importer cannot invent.
    let leftover = first_placeholder(&output);
    let cwd_ok = leftover.is_empty();
    ResolvedValue {
        value: output,
        leftover,
        cwd_ok,
    }
}

fn first_placeholder(text: &str) -> String {
    let Some(start) = text.find("${") else {
        return String::new();
    };
    let rest = &text[start + 2..];
    let Some(end) = rest.find('}') else {
        return text[start..].to_string();
    };
    text[start..start + 2 + end + 1].to_string()
}

fn shell_split(command: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in command.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch.is_whitespace() {
                    if !current.is_empty() {
                        parts.push(std::mem::take(&mut current));
                    }
                } else {
                    current.push(ch);
                }
            }
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

fn split_frontmatter(text: &str) -> (BTreeMap<String, String>, String) {
    let cleaned = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    let mut fields = BTreeMap::new();
    let rest = if let Some(after) = cleaned.strip_prefix("---\n") {
        match after.find("\n---\n") {
            Some(end) => {
                let block = &after[..end];
                for line in block.lines() {
                    if let Some((key, value)) = line.split_once(':') {
                        let key = key.trim();
                        if key.is_empty() || key.starts_with('#') || key.starts_with(' ') {
                            continue;
                        }
                        fields.insert(key.to_string(), unquote(value.trim()));
                    }
                }
                after[end + "\n---\n".len()..].to_string()
            }
            None if after.ends_with("\n---") => {
                let block = &after[..after.len() - "\n---".len()];
                for line in block.lines() {
                    if let Some((key, value)) = line.split_once(':') {
                        let key = key.trim();
                        if key.is_empty() || key.starts_with('#') || key.starts_with(' ') {
                            continue;
                        }
                        fields.insert(key.to_string(), unquote(value.trim()));
                    }
                }
                String::new()
            }
            None => cleaned,
        }
    } else {
        cleaned
    };
    (fields, rest)
}

fn unquote(value: &str) -> String {
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        if (bytes[0] == b'"' && bytes[value.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[value.len() - 1] == b'\'')
        {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

fn parse_simple_toml(text: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let normalized = text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let mut index = 0usize;
    while index < lines.len() {
        let line = lines[index].trim();
        index += 1;
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((key, raw_value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_string();
        let raw_value = raw_value.trim();
        let (triple, literal) = if raw_value.starts_with("\"\"\"") {
            (Some("\"\"\""), false)
        } else if raw_value.starts_with("'''") {
            (Some("'''"), true)
        } else {
            (None, false)
        };
        if let Some(delimiter) = triple {
            let mut body = raw_value.trim_start_matches(delimiter).to_string();
            if let Some(end) = body.find(delimiter) {
                body.truncate(end);
                fields.insert(key, if literal { body } else { unescape_toml(&body) });
                continue;
            }
            let mut collected = String::new();
            if !body.is_empty() {
                collected.push_str(&body);
                collected.push('\n');
            }
            while index < lines.len() {
                let next = lines[index];
                index += 1;
                if let Some(end) = next.find(delimiter) {
                    collected.push_str(&next[..end]);
                    break;
                }
                collected.push_str(next);
                collected.push('\n');
            }
            let value = collected
                .trim_start_matches('\n')
                .trim_end_matches('\n')
                .to_string();
            fields.insert(
                key,
                if literal {
                    value
                } else {
                    unescape_toml(&value)
                },
            );
        } else if raw_value.starts_with('"') && raw_value.ends_with('"') && raw_value.len() >= 2 {
            fields.insert(key, unescape_toml(&raw_value[1..raw_value.len() - 1]));
        } else if raw_value.starts_with('\'') && raw_value.ends_with('\'') && raw_value.len() >= 2 {
            fields.insert(key, raw_value[1..raw_value.len() - 1].to_string());
        } else {
            fields.insert(key, raw_value.to_string());
        }
    }
    fields
}

fn unescape_toml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn first_line_summary(body: &str, fallback: &str) -> String {
    for line in body.lines() {
        let trimmed = line.trim().trim_start_matches('#').trim();
        if !trimmed.is_empty() && !trimmed.starts_with("```") {
            return truncate_chars(trimmed, 120);
        }
    }
    fallback.to_string()
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn is_simple_component(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains('\\') {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn sanitize_plugin_name(raw: &str) -> String {
    let mut name = raw
        .trim()
        .trim_start_matches('@')
        .replace(['/', '\\'], "-")
        .to_ascii_lowercase();
    name = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    while name.contains("--") {
        name = name.replace("--", "-");
    }
    name = name.trim_matches(['-', '.', '_']).to_string();
    if name.is_empty() {
        return "plugin".to_string();
    }
    if name.as_bytes()[0].is_ascii_digit() || name.as_bytes()[0].is_ascii_lowercase() {
        truncate_name(&name, 64)
    } else {
        format!("p-{}", truncate_name(&name, 62))
    }
}

fn sanitize_slug(raw: &str) -> String {
    let mut slug: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '.' || ch == '_' || ch == '-'
            {
                ch
            } else {
                '-'
            }
        })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let slug = slug.trim_matches(['-', '.', '_']).to_string();
    if slug.is_empty() {
        "item".to_string()
    } else {
        slug
    }
}

fn truncate_name(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_string();
    }
    let cut = name[..max].trim_end_matches(['-', '.', '_']).to_string();
    if cut.is_empty() {
        "plugin".to_string()
    } else {
        cut
    }
}

fn unique_skill_name(plugin: &str, suffix: &str, names: &mut BTreeSet<String>) -> String {
    let base = truncate_name(&format!("{plugin}-{suffix}"), 64);
    let mut candidate = base.clone();
    let mut counter = 2;
    while !names.insert(candidate.clone()) {
        let extra = format!("-{counter}");
        let prefix_len = 64usize.saturating_sub(extra.len());
        candidate = format!("{}{}", truncate_name(&base, prefix_len), extra);
        counter += 1;
    }
    candidate
}

fn read_record(target: &Path) -> Option<ImportRecord> {
    let raw = fs::read(target.join(MARKER)).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn read_json_file(path: &Path) -> Result<Option<Value>, String> {
    match fs::read(path) {
        Ok(bytes) => {
            if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
                return Ok(None);
            }
            serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|err| format!("{} is not valid JSON: {err}", path.display()))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("read {}: {err}", path.display())),
    }
}

fn confined_relative(root: &Path, path: &Path) -> Result<PathBuf, ()> {
    let relative = if let Ok(relative) = path.strip_prefix(root) {
        relative.to_path_buf()
    } else {
        path.to_path_buf()
    };
    if relative.is_absolute() {
        return Err(());
    }
    let mut clean = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return Err(()),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(());
    }
    Ok(clean)
}

#[derive(Default)]
struct CopyStats {
    files: usize,
    bytes: u64,
}

fn copy_tree(
    source: &Path,
    target: &Path,
    stats: &mut CopyStats,
    skip_git: bool,
) -> Result<(), String> {
    fs::create_dir_all(target).map_err(|err| format!("create {}: {err}", target.display()))?;
    let entries =
        fs::read_dir(source).map_err(|err| format!("read {}: {err}", source.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("read {}: {err}", source.display()))?;
        let name = entry.file_name();
        if skip_git && name == ".git" {
            continue;
        }
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("inspect {}: {err}", path.display()))?;
        if file_type.is_symlink() {
            return Err(format!(
                "{} is a symbolic link; the importer copies only regular files and directories",
                path.display()
            ));
        }
        let destination = target.join(&name);
        if file_type.is_dir() {
            copy_tree(&path, &destination, stats, skip_git)?;
        } else if file_type.is_file() {
            stats.files += 1;
            let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            stats.bytes += size;
            if stats.files > MAX_SOURCE_FILES {
                return Err(format!(
                    "plugin has more than {MAX_SOURCE_FILES} files; the importer refuses to copy an unbounded tree"
                ));
            }
            if stats.bytes > MAX_SOURCE_BYTES {
                return Err(format!(
                    "plugin is larger than {} MiB; the importer refuses to copy an unbounded tree",
                    MAX_SOURCE_BYTES / (1024 * 1024)
                ));
            }
            fs::copy(&path, &destination).map_err(|err| {
                format!(
                    "copy {} -> {}: {err}",
                    path.display(),
                    destination.display()
                )
            })?;
        }
    }
    Ok(())
}

fn walk_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if depth > MAX_SCAN_DEPTH {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|err| format!("read {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("read {}: {err}", dir.display()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("inspect {}: {err}", path.display()))?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            walk_files(&path, depth + 1, out)?;
        } else if file_type.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn move_path(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(err) => Err(format!(
            "move {} -> {}: {err}",
            from.display(),
            to.display()
        )),
    }
}

fn servers_array(root: &mut Value) -> Result<&mut Vec<Value>, String> {
    let object = root
        .as_object_mut()
        .ok_or_else(|| "config.json is not an object".to_string())?;
    let mcp = object.entry("mcp".to_string()).or_insert_with(|| json!({}));
    let Some(mcp) = mcp.as_object_mut() else {
        return Err("config.json: mcp is not an object".to_string());
    };
    let servers = mcp
        .entry("servers".to_string())
        .or_insert_with(|| json!([]));
    servers
        .as_array_mut()
        .ok_or_else(|| "config.json: mcp.servers is not an array".to_string())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-plugin-import-{}-{label}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("parent dir");
        }
        fs::write(path, content).expect("write fixture file");
    }

    fn options(source: &Path, root: &Path) -> ImportOptions {
        ImportOptions {
            source: source.to_path_buf(),
            plugin_root: root.join("plugins"),
            data_dir: root.join("data"),
            config_path: root.join("config.json"),
            name_override: String::new(),
            force: false,
            dry_run: false,
        }
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).expect("read json")).expect("parse json")
    }

    #[test]
    fn claude_code_layout_imports_skills_commands_agents_hooks_and_mcp() {
        let root = scratch("claude");
        let source = root.join("source");
        write(
            &source.join(".claude-plugin/plugin.json"),
            r#"{"name":"Review Kit","version":"1.2.3","description":"Review helper"}"#,
        );
        write(
            &source.join("skills/review/SKILL.md"),
            "---\nname: review\ndescription: Review code\n---\n\nReview the diff.\n",
        );
        write(
            &source.join("commands/fix.md"),
            "---\ndescription: Fix issues\n---\nUse $ARGUMENTS to fix the code.\n",
        );
        write(
            &source.join("agents/helper.md"),
            "---\nname: Helper\ndescription: Helper agent\n---\nYou are a careful helper.\n",
        );
        write(&source.join("scripts/check.js"), "console.log('ok');\n");
        write(
            &source.join("hooks/hooks.json"),
            r#"{
              "hooks": {
                "PreToolUse": [
                  {"matcher": "Bash", "hooks": [
                    {"type": "command", "command": "node \"${CLAUDE_PLUGIN_ROOT}/scripts/check.js\""}
                  ]}
                ],
                "Stop": [
                  {"hooks": [{"type": "command", "command": "echo done"}]}
                ]
              }
            }"#,
        );
        write(
            &source.join(".mcp.json"),
            r#"{
              "mcpServers": {
                "docs": {
                  "command": "node",
                  "args": ["${CLAUDE_PLUGIN_ROOT}/server.js"],
                  "env": {"PLUGIN_ROOT": "${CLAUDE_PLUGIN_ROOT}"},
                  "timeout": 5000
                },
                "legacy": {"type": "sse", "url": "https://legacy.example/sse"}
              }
            }"#,
        );

        let mut dry = options(&source, &root);
        dry.dry_run = true;
        let preview = import_plugin(&dry).expect("dry run plan");
        assert_eq!(preview.source, "claude-code");
        assert_eq!(preview.name, "review-kit");
        assert_eq!(preview.version, "1.2.3");
        assert!(preview.dry_run);
        assert!(!preview.partial);
        assert_eq!(
            preview.skills,
            vec![
                "review-kit-review",
                "review-kit-cmd-fix",
                "review-kit-agent-helper"
            ]
        );
        assert_eq!(preview.mcp_servers, vec!["review-kit-docs"]);
        assert_eq!(preview.hooks, vec!["PreToolUse -> before_tool"]);
        assert!(preview.skipped.iter().any(|item| item.contains("SSE")));
        assert!(preview.skipped.iter().any(|item| item.contains("Stop")));
        assert!(preview
            .warnings
            .iter()
            .any(|item| item.contains("$ARGUMENTS")));
        assert!(
            !root.join("plugins").exists(),
            "dry run must not write plugins"
        );
        assert!(!root.join("data").exists(), "dry run must not write skills");
        assert!(
            !root.join("config.json").exists(),
            "dry run must not patch config"
        );

        let opts = options(&source, &root);
        let report = import_plugin(&opts).expect("import");
        assert_eq!(report.source, "claude-code");
        let target = root.join("plugins").join(&report.name);
        let manifest = h_agent_plugin::manifest::read(&target).expect("imported manifest");
        assert_eq!(manifest.name, "review-kit");
        assert_eq!(manifest.runtime, h_agent_plugin::manifest::Runtime::Node);
        assert_eq!(manifest.entry, "adapter.mjs");
        assert!(target.join("adapter.mjs").is_file());
        assert!(target.join(MARKER).is_file());
        assert!(manifest.permissions.contains(&"read_tool".to_string()));
        assert!(!manifest.permissions.contains(&"read_prompt".to_string()));

        let skills_root = root.join("data").join("skills");
        assert!(skills_root
            .join("review-kit-review")
            .join("SKILL.md")
            .is_file());
        let command_skill =
            fs::read_to_string(skills_root.join("review-kit-cmd-fix").join("SKILL.md"))
                .expect("command skill");
        assert!(command_skill.contains("description: Fix issues"));
        assert!(command_skill.contains("Use $ARGUMENTS to fix the code."));
        let agent_skill =
            fs::read_to_string(skills_root.join("review-kit-agent-helper").join("SKILL.md"))
                .expect("agent skill");
        assert!(agent_skill.contains("You are a careful helper."));

        let marker = read_json(&target.join(MARKER));
        assert_eq!(marker["source"], "claude-code");
        assert_eq!(marker["skills"].as_array().map(Vec::len), Some(3));
        let hook_command = marker["hooks"][0]["command"]
            .as_str()
            .expect("hook command");
        assert!(hook_command.contains(&target.to_string_lossy().into_owned()));
        assert!(hook_command.contains("scripts/check.js"));

        let config = read_json(&opts.config_path);
        let servers = config["mcp"]["servers"].as_array().expect("mcp servers");
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0]["name"], "review-kit-docs");
        assert_eq!(servers[0]["command"][0], "node");
        let server_script = servers[0]["command"][1].as_str().expect("server arg");
        assert!(server_script.ends_with("server.js"));
        assert!(server_script.starts_with(&target.to_string_lossy().into_owned()));
        assert_eq!(
            servers[0]["env"][0],
            format!("PLUGIN_ROOT={}", target.to_string_lossy())
        );
        assert_eq!(servers[0]["timeoutMs"], 5000);
        assert!(h_agent_config::Config::load(&opts.config_path).is_ok());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn agent_plugins_and_codex_layouts_import_context_and_http_mcp() {
        let root = scratch("agentplugins");
        let source = root.join("source");
        write(
            &source.join("plugin.json"),
            r#"{
              "name": "Support Kit",
              "version": "0.9.0",
              "description": "Support helper",
              "homepage": "https://example.com/support",
              "skills": "custom-skills",
              "commands": "./ops/run.md",
              "agents": "./roles",
              "context": "context.md",
              "mcpServers": {
                "docs": {
                  "type": "http",
                  "url": "https://mcp.example/v1",
                  "headers": {"X-Token": "abc"}
                }
              },
              "hooks": {
                "PostToolUse": [
                  {"matcher": "Write", "hooks": [
                    {"type": "command", "command": "node ${CLAUDE_PLUGIN_ROOT}/hook.js"}
                  ]}
                ]
              }
            }"#,
        );
        write(&source.join("context.md"), "Always answer with sources.\n");
        write(&source.join("hook.js"), "// hook\n");
        write(
            &source.join("custom-skills/triage/SKILL.md"),
            "---\nname: triage\ndescription: Triage\n---\n\nTriage steps.\n",
        );
        write(
            &source.join("ops/run.md"),
            "---\ndescription: Run playbook\n---\nFollow the runbook.\n",
        );
        write(
            &source.join("roles/ops.md"),
            "---\nname: Ops\ndescription: Ops role\n---\nOperate carefully.\n",
        );
        let opts = options(&source, &root);
        let report = import_plugin(&opts).expect("import");
        assert_eq!(report.source, "agent-plugins");
        assert_eq!(report.name, "support-kit");
        assert_eq!(report.context.as_deref(), Some("context.md"));
        assert_eq!(
            report.skills,
            vec![
                "support-kit-triage",
                "support-kit-cmd-run",
                "support-kit-agent-ops"
            ]
        );
        assert_eq!(report.mcp_servers, vec!["support-kit-docs"]);
        assert_eq!(report.hooks, vec!["PostToolUse -> after_tool"]);
        let target = root.join("plugins").join(&report.name);
        let manifest = h_agent_plugin::manifest::read(&target).expect("manifest");
        assert_eq!(manifest.homepage, "https://example.com/support");
        for permission in ["read_prompt", "read_tool", "filesystem", "spawn", "network"] {
            assert!(
                manifest.permissions.contains(&permission.to_string()),
                "missing permission {permission}"
            );
        }
        let config = read_json(&opts.config_path);
        let server = &config["mcp"]["servers"][0];
        assert_eq!(server["transport"], "http");
        assert_eq!(server["url"], "https://mcp.example/v1");
        assert_eq!(server["headers"]["X-Token"], "abc");
        let _ = fs::remove_dir_all(&root);

        let root = scratch("codex");
        let source = root.join("source");
        write(
            &source.join(".codex-plugin/plugin.json"),
            r#"{"name":"codex-demo","version":"1.0.0","description":"Codex demo"}"#,
        );
        write(
            &source.join("skills/demo/SKILL.md"),
            "---\nname: demo\ndescription: Demo\n---\n\nDemo skill.\n",
        );
        write(
            &source.join("mcp.json"),
            r#"{"mcpServers":{"web":{"url":"https://web.example/mcp"}}}"#,
        );
        let report = import_plugin(&options(&source, &root)).expect("codex import");
        assert_eq!(report.source, "codex");
        assert_eq!(report.skills, vec!["codex-demo-demo"]);
        assert_eq!(report.mcp_servers, vec!["codex-demo-web"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gemini_extension_imports_toml_commands_context_and_http_url() {
        let root = scratch("gemini");
        let source = root.join("source");
        write(
            &source.join("gemini-extension.json"),
            r#"{
              "name": "Gem Demo",
              "version": "0.4.0",
              "description": "Gemini extension",
              "contextFileName": "CONTEXT.md",
              "excludeTools": ["run_shell_command"],
              "mcpServers": {
                "local": {
                  "command": "node",
                  "args": ["${extensionPath}/server.js"],
                  "cwd": "${extensionPath}"
                },
                "remote": {
                  "httpUrl": "https://gem.example/mcp",
                  "headers": {"Authorization": "Bearer ${/}token"}
                }
              }
            }"#,
        );
        write(&source.join("CONTEXT.md"), "Gemini context prompt.\n");
        write(&source.join("server.js"), "// server\n");
        write(
            &source.join("commands/hello.toml"),
            "description = \"Say hello\"\nprompt = \"\"\"\nHello from ${extensionPath}\n\"\"\"\n",
        );
        let opts = options(&source, &root);
        let report = import_plugin(&opts).expect("gemini import");
        assert_eq!(report.source, "gemini-cli");
        assert_eq!(report.name, "gem-demo");
        assert_eq!(report.context.as_deref(), Some("CONTEXT.md"));
        assert_eq!(report.skills, vec!["gem-demo-cmd-hello"]);
        assert_eq!(
            report.mcp_servers,
            vec!["gem-demo-local", "gem-demo-remote"],
            "skipped: {:?}",
            report.skipped
        );
        assert!(report
            .warnings
            .iter()
            .any(|item| item.contains("excludeTools")));
        let target = root.join("plugins").join(&report.name);
        let command_skill =
            fs::read_to_string(root.join("data/skills/gem-demo-cmd-hello/SKILL.md"))
                .expect("toml command skill");
        assert!(command_skill.contains("description: Say hello"));
        assert!(command_skill.contains("Hello from"));
        assert!(command_skill.contains(&target.to_string_lossy().into_owned()));
        let config = read_json(&opts.config_path);
        let servers = config["mcp"]["servers"].as_array().expect("servers");
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0]["transport"], "stdio");
        assert!(servers[0]["command"][1]
            .as_str()
            .expect("arg")
            .starts_with(&target.to_string_lossy().into_owned()));
        assert_eq!(servers[1]["transport"], "http");
        assert_eq!(servers[1]["url"], "https://gem.example/mcp");
        assert_eq!(
            servers[1]["headers"]["Authorization"],
            format!("Bearer {}token", if cfg!(windows) { "\\" } else { "/" })
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dsh_bundle_imports_declarative_assets_and_reports_partial() {
        let root = scratch("dsh");
        let source = root.join("source");
        write(
            &source.join("package.json"),
            r#"{
              "name": "@acme/dsh-notes",
              "version": "2.0.0",
              "description": "DSH notes bundle",
              "dsh": {"bundle": "./lib/index.js"}
            }"#,
        );
        write(
            &source.join("skills/notes/SKILL.md"),
            "---\nname: notes\ndescription: Notes\n---\n\nTake notes.\n",
        );
        write(
            &source.join("commands/summarize.md"),
            "---\ndescription: Summarize\n---\nSummarize the input.\n",
        );
        let opts = options(&source, &root);
        let report = import_plugin(&opts).expect("dsh import");
        assert_eq!(report.source, "dsh");
        assert_eq!(report.name, "acme-dsh-notes");
        assert!(report.partial);
        assert!(report.warnings.iter().any(|item| item.contains("Cordis")));
        assert_eq!(
            report.skills,
            vec!["acme-dsh-notes-notes", "acme-dsh-notes-cmd-summarize"]
        );
        let copied_skill =
            fs::read_to_string(root.join("data/skills/acme-dsh-notes-notes/SKILL.md"))
                .expect("copied skill");
        assert!(copied_skill.contains("name: acme-dsh-notes-notes"));
        assert!(copied_skill.contains("description: Notes"));
        assert!(copied_skill.contains("Take notes."));
        let _ = fs::remove_dir_all(&root);

        let root = scratch("dsh-runtime-only");
        let source = root.join("source");
        write(
            &source.join("package.json"),
            r#"{"name":"dsh-only","version":"1.0.0","dsh":{"server":"./index.js"}}"#,
        );
        write(&source.join("index.js"), "// cordis runtime\n");
        let err = import_plugin(&options(&source, &root)).expect_err("runtime-only must fail");
        assert!(err.contains("no importable"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skill_frontmatter_rewrite_handles_mixed_line_endings() {
        let input = "---\nname: dsh-helper\ndescription: DSH helper\n---\n\nHelp.\r\n";
        let out = rewrite_skill_frontmatter_name(input, "acme-dsh-helper");
        assert_eq!(out.matches("name:").count(), 1, "{out}");
        assert!(out.contains("name: acme-dsh-helper"), "{out}");
        assert!(out.contains("description: DSH helper"), "{out}");
        assert!(out.contains("Help."), "{out}");
    }

    #[test]
    fn native_plugin_copies_as_is_and_rejects_rename() {
        let root = scratch("native");
        let source = root.join("source");
        write(
            &source.join("plugin.json"),
            r#"{
              "name": "native-demo",
              "version": "1.0.0",
              "description": "Native plugin",
              "runtime": "node",
              "entry": "index.mjs",
              "permissions": ["read_prompt"]
            }"#,
        );
        write(&source.join("index.mjs"), "// plugin entry\n");
        let mut opts = options(&source, &root);
        opts.name_override = "other".to_string();
        let err = import_plugin(&opts).expect_err("native rename must fail");
        assert!(err.contains("--as"), "{err}");
        opts.name_override.clear();
        let report = import_plugin(&opts).expect("native import");
        assert_eq!(report.source, "h-agent");
        assert_eq!(report.name, "native-demo");
        assert!(!report.partial);
        assert!(report.skills.is_empty());
        let target = root.join("plugins/native-demo");
        assert!(target.join("index.mjs").is_file());
        assert!(target.join(MARKER).is_file());
        let manifest = h_agent_plugin::manifest::read(&target).expect("native manifest");
        assert_eq!(manifest.permissions, vec!["read_prompt"]);
        assert!(h_agent_plugin::is_valid_name(&report.name));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn force_replacement_rolls_back_when_config_patch_fails() {
        let root = scratch("rollback");
        let source = root.join("source");
        write(
            &source.join("plugin.json"),
            r#"{"name":"tool","version":"1.0.0","description":"Tool","mcpServers":{"srv":{"url":"https://one.example/mcp"}}}"#,
        );
        write(
            &source.join("commands/hello.md"),
            "---\ndescription: Hello v1\n---\nBody v1.\n",
        );
        let opts = options(&source, &root);
        import_plugin(&opts).expect("first import");
        let target = root.join("plugins/tool");
        let skill = root.join("data/skills/tool-cmd-hello/SKILL.md");
        assert!(fs::read_to_string(&skill)
            .expect("v1 skill")
            .contains("Body v1."));
        fs::write(target.join("keep.txt"), "old file\n").expect("marker file for old install");

        let err = import_plugin(&options(&source, &root)).expect_err("re-import without force");
        assert!(err.contains("--force"), "{err}");

        // A second version with a changed skill and an MCP server, imported
        // while config.json cannot be patched, must leave v1 intact.
        write(
            &source.join("plugin.json"),
            r#"{"name":"tool","version":"2.0.0","description":"Tool","mcpServers":{"srv":{"url":"https://two.example/mcp"}}}"#,
        );
        write(
            &source.join("commands/hello.md"),
            "---\ndescription: Hello v2\n---\nBody v2.\n",
        );
        write(&opts.config_path, r#"{"mcp":{"servers":"broken"}}"#);
        let err = import_plugin(&ImportOptions {
            force: true,
            ..options(&source, &root)
        })
        .expect_err("config patch failure");
        assert!(err.contains("not an array"), "{err}");
        assert!(
            target.join("keep.txt").is_file(),
            "old plugin directory restored"
        );
        assert!(fs::read_to_string(&skill)
            .expect("restored skill")
            .contains("Body v1."));
        assert_eq!(
            read_json(&target.join(MARKER))["version"],
            "1.0.0",
            "marker stays at the old version"
        );
        let leftovers: Vec<_> = fs::read_dir(root.join("plugins"))
            .expect("plugins dir")
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "staging leftovers: {leftovers:?}");

        // With a valid config the forced replacement succeeds and rewrites the
        // marker, skill and MCP server in place.
        write(&opts.config_path, "{}");
        let report = import_plugin(&ImportOptions {
            force: true,
            ..options(&source, &root)
        })
        .expect("force import");
        assert_eq!(report.version, "2.0.0");
        assert!(fs::read_to_string(&skill)
            .expect("v2 skill")
            .contains("Body v2."));
        assert!(!target.join("keep.txt").exists());
        let config = read_json(&opts.config_path);
        let server = &config["mcp"]["servers"][0];
        assert_eq!(server["name"], "tool-srv");
        assert_eq!(server["url"], "https://two.example/mcp");

        // A later version that drops the command removes the skill owned by
        // the previous import instead of leaving an orphan behind.
        fs::remove_file(source.join("commands/hello.md")).expect("drop command");
        let report = import_plugin(&ImportOptions {
            force: true,
            ..options(&source, &root)
        })
        .expect("force import removing skill");
        assert!(report.skills.is_empty());
        assert!(!skill.exists(), "stale owned skill must be removed");
        assert_eq!(
            read_json(&target.join(MARKER))["skills"]
                .as_array()
                .map(Vec::len),
            Some(0)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skill_ownership_and_path_escapes_are_refused_without_side_effects() {
        let root = scratch("ownership");
        let source = root.join("source");
        write(
            &source.join("plugin.json"),
            r#"{"name":"mine","version":"1.0.0","description":"Mine","skills":"../outside","mcpServers":{"bad":{"command":"node","args":["${user_config.token}"]}}}"#,
        );
        write(
            &source.join("commands/manual.md"),
            "---\ndescription: Manual\n---\nBody.\n",
        );
        write(&source.join("README.md"), "readme\n");
        // A hand-written skill already occupies the name the importer wants.
        write(
            &root.join("data/skills/mine-cmd-manual/SKILL.md"),
            "---\nname: mine-cmd-manual\ndescription: Hand written\n---\n\nKeep me.\n",
        );
        let opts = options(&source, &root);
        let err = import_plugin(&opts).expect_err("skill collision must fail");
        assert!(err.contains("not installed by an earlier import"), "{err}");
        assert!(!root.join("plugins/mine").exists());
        assert!(!opts.config_path.exists());
        assert!(
            fs::read_to_string(root.join("data/skills/mine-cmd-manual/SKILL.md"))
                .expect("hand-written skill")
                .contains("Keep me.")
        );

        // Remove the colliding skill: the import now succeeds and reports both
        // the escaping skills path and the unresolved MCP placeholder.
        fs::remove_dir_all(root.join("data/skills/mine-cmd-manual")).expect("remove collision");
        let report = import_plugin(&opts).expect("import after collision removed");
        assert_eq!(report.name, "mine");
        assert_eq!(report.skills, vec!["mine-cmd-manual"]);
        assert!(
            report.mcp_servers.is_empty(),
            "placeholder server must be skipped"
        );
        assert!(report
            .skipped
            .iter()
            .any(|item| item.contains("escapes the plugin directory")));
        assert!(report
            .skipped
            .iter()
            .any(|item| item.contains("${user_config.token}")));
        let _ = fs::remove_dir_all(&root);
    }
}
