//! Mode-level plugin configuration and the sandbox bridge for plugin children.
//!
//! A workbench's `plugins:` list selects plugins; `<dataDir>/workbenches/<slug>/plugins.json`
//! configures the external ones for that mode:
//!
//! ```json
//! {
//!   "weather": {
//!     "config": { "units": "metric" },
//!     "env": { "WEATHER_KEY": "..." },
//!     "permissions": ["network"]
//!   }
//! }
//! ```
//!
//! The file is validated before any plugin starts: a key that the mode does
//! not list, a built-in plugin id, an unknown entry field, a non-string env
//! value, or an unknown permission is refused. `permissions` can only narrow
//! what `plugin.json` declared; the host intersects the two.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use h_agent_plugin::{LoadOptions, ProcessIsolation};
use h_agent_sandbox::{Enforcer, Mode, Spec};
use h_agent_workbench::Workbench;
use serde_json::{json, Value};

use super::Notes;

/// One plugin entry resolved from a mode's `plugins.json`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModePluginEntry {
    pub config: Value,
    pub env: Vec<(String, String)>,
    pub permissions: Option<Vec<String>>,
}

/// The path a mode's optional plugin-configuration file lives at.
pub fn mode_config_path(data_dir: &Path, slug: &str) -> PathBuf {
    data_dir.join("workbenches").join(slug).join("plugins.json")
}

/// Load and validate `<dataDir>/workbenches/<slug>/plugins.json`.
///
/// Missing file means "no config". Every other I/O or JSON failure is an error:
/// a mistyped config must fail the turn, not silently run a plugin unconfigured.
pub fn load_mode_config(
    data_dir: &Path,
    pack: &Workbench,
) -> std::result::Result<BTreeMap<String, ModePluginEntry>, String> {
    let path = mode_config_path(data_dir, &pack.slug);
    match std::fs::read(&path) {
        Ok(bytes) => parse_config_bytes(&bytes, &path, pack),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

fn parse_config_bytes(
    bytes: &[u8],
    path: &Path,
    pack: &Workbench,
) -> std::result::Result<BTreeMap<String, ModePluginEntry>, String> {
    let root: Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("{} is not valid JSON: {error}", path.display()))?;
    let object = root.as_object().ok_or_else(|| {
        format!(
            "{} must be a JSON object keyed by plugin name, for example {{\"my-plugin\": {{\"config\": {{}}}}}}",
            path.display()
        )
    })?;

    let external: BTreeSet<&str> = pack.external_plugins().into_iter().collect();
    let builtin: BTreeSet<&str> = pack
        .plugins
        .iter()
        .map(String::as_str)
        .filter(|id| pack.is_builtin_plugin(id))
        .collect();
    let mut out = BTreeMap::new();
    for (name, value) in object {
        if builtin.contains(name.as_str()) {
            return Err(format!(
                "{}: {name:?} is a built-in plugin and has no mode configuration; remove the entry",
                path.display()
            ));
        }
        if !external.contains(name.as_str()) {
            let listed = pack
                .external_plugins()
                .iter()
                .map(|id| format!("{id:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "{}: {name:?} is not an external plugin listed in this mode's plugins: ({listed}); add it to plugins: or remove the entry",
                path.display()
            ));
        }
        let entry = value.as_object().ok_or_else(|| {
            format!(
                "{}: entry {name:?} must be an object with optional config, env and permissions fields",
                path.display()
            )
        })?;
        for key in entry.keys() {
            if !matches!(key.as_str(), "config" | "env" | "permissions") {
                return Err(format!(
                    "{}: entry {name:?} has unknown field {key:?}; accepted fields are config, env, permissions",
                    path.display()
                ));
            }
        }
        let config = entry.get("config").cloned().unwrap_or_else(|| json!({}));
        let mut env = Vec::new();
        if let Some(raw_env) = entry.get("env") {
            let env_object = raw_env.as_object().ok_or_else(|| {
                format!(
                    "{}: {name}.env must be an object of string values",
                    path.display()
                )
            })?;
            for (key, value) in env_object {
                let text = value.as_str().ok_or_else(|| {
                    format!(
                        "{}: {name}.env.{key} must be a string value",
                        path.display()
                    )
                })?;
                if key.trim().is_empty() {
                    return Err(format!(
                        "{}: {name}.env has an empty variable name",
                        path.display()
                    ));
                }
                env.push((key.clone(), text.to_string()));
            }
        }
        let permissions = match entry.get("permissions") {
            None => None,
            Some(raw) => {
                let list = raw.as_array().ok_or_else(|| {
                    format!(
                        "{}: {name}.permissions must be an array of permission names",
                        path.display()
                    )
                })?;
                let mut allowed: Vec<String> = Vec::new();
                for item in list {
                    let permission = item.as_str().ok_or_else(|| {
                        format!(
                            "{}: {name}.permissions must contain strings",
                            path.display()
                        )
                    })?;
                    if !h_agent_plugin::PERMISSIONS.contains(&permission) {
                        return Err(format!(
                            "{}: {name}.permissions names {permission:?}; accepted values are {}",
                            path.display(),
                            h_agent_plugin::PERMISSIONS.join(", ")
                        ));
                    }
                    if !allowed.iter().any(|known| known == permission) {
                        allowed.push(permission.to_string());
                    }
                }
                Some(allowed)
            }
        };
        out.insert(
            name.clone(),
            ModePluginEntry {
                config,
                env,
                permissions,
            },
        );
    }
    Ok(out)
}

/// Render validated entries back to the on-disk `plugins.json` shape.
pub fn render_mode_config(
    entries: &BTreeMap<String, ModePluginEntry>,
) -> std::result::Result<String, String> {
    let mut root = serde_json::Map::new();
    for (name, entry) in entries {
        let mut object = serde_json::Map::new();
        if entry.config != Value::Null {
            object.insert("config".into(), entry.config.clone());
        }
        if !entry.env.is_empty() {
            let mut env = serde_json::Map::new();
            for (key, value) in &entry.env {
                env.insert(key.clone(), Value::String(value.clone()));
            }
            object.insert("env".into(), Value::Object(env));
        }
        if let Some(permissions) = &entry.permissions {
            object.insert(
                "permissions".into(),
                Value::Array(
                    permissions
                        .iter()
                        .map(|value| Value::String(value.clone()))
                        .collect(),
                ),
            );
        }
        root.insert(name.clone(), Value::Object(object));
    }
    serde_json::to_string_pretty(&Value::Object(root))
        .map(|mut text| {
            text.push('\n');
            text
        })
        .map_err(|error| format!("cannot encode plugins.json: {error}"))
}

/// Validate and atomically replace `<dataDir>/workbenches/<slug>/plugins.json`.
///
/// An empty map removes the file: absence and `{}` mean the same thing, and
/// leaving an empty file behind would hide that a user just cleared the form.
pub fn save_mode_config(
    data_dir: &Path,
    pack: &Workbench,
    entries: &BTreeMap<String, ModePluginEntry>,
) -> std::result::Result<BTreeMap<String, ModePluginEntry>, String> {
    let path = mode_config_path(data_dir, &pack.slug);
    if entries.is_empty() {
        match std::fs::remove_file(&path) {
            Ok(()) => return Ok(BTreeMap::new()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(BTreeMap::new())
            }
            Err(error) => return Err(format!("cannot remove {}: {error}", path.display())),
        }
    }
    let text = render_mode_config(entries)?;
    let parsed = parse_config_bytes(text.as_bytes(), &path, pack)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    let tmp = path.with_extension(format!(
        "json.tmp-{}",
        h_agent_core::new_id().unwrap_or_else(|_| "save".into())
    ));
    std::fs::write(&tmp, text.as_bytes())
        .map_err(|error| format!("cannot write {}: {error}", tmp.display()))?;
    if let Err(error) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("cannot replace {}: {error}", path.display()));
    }
    Ok(parsed)
}

/// Bridge one `h-agent-sandbox` enforcer onto the plugin crate's trait.
pub struct SandboxIsolation {
    enforcer: Arc<dyn Enforcer>,
    enforcement: &'static str,
}

impl ProcessIsolation for SandboxIsolation {
    fn name(&self) -> &str {
        self.enforcer.name()
    }

    fn enforcement(&self) -> &str {
        self.enforcement
    }

    fn apply(&self, command: &mut std::process::Command) -> h_agent_plugin::Result<()> {
        self.enforcer.apply(command).map_err(|error| {
            h_agent_plugin::Error::new(
                h_agent_plugin::Kind::SpawnFailed,
                format!(
                    "plugin sandbox {} refused the child: {}",
                    self.enforcer.name(),
                    error.message()
                ),
            )
        })
    }

    fn abort_apply(&self) {
        self.enforcer.abort_apply();
    }

    fn after_start(&self, pid: u32) -> h_agent_plugin::Result<()> {
        self.enforcer.after_start(pid).map_err(|error| {
            h_agent_plugin::Error::new(
                h_agent_plugin::Kind::SpawnFailed,
                format!(
                    "plugin sandbox {} could not adopt the child: {}",
                    self.enforcer.name(),
                    error.message()
                ),
            )
        })
    }
}

/// Build the OS isolation for one plugin from its declared permissions.
///
/// * `filesystem` absent: read-only inside the plugin's own directory.
/// * `filesystem` present: writes only inside the plugin directory, its private
///   data directory and the per-process temp directory.
/// * `network` absent: no network. Present: network allowed.
///
/// Where this host has no working backend, loading fails closed: an enabled
/// plugin is not started without the OS confinement its permissions assume.
/// Callers that are deliberately asking for a degraded load (a host with no
/// execution sandbox wired at all) never reach this function; they get the
/// environment-only note from [`load_options_for`].
pub fn isolation_for(
    manifest: &h_agent_plugin::Manifest,
    plugin_data: &Path,
    notes: &mut Notes,
) -> std::result::Result<Arc<dyn ProcessIsolation>, String> {
    let workspace =
        std::fs::canonicalize(&manifest.directory).unwrap_or_else(|_| manifest.directory.clone());
    let filesystem = manifest.allows("filesystem");
    let mut spec = Spec::new(if filesystem {
        Mode::WorkspaceWrite
    } else {
        Mode::ReadOnly
    });
    spec.workspace = workspace.display().to_string();
    spec.allow_net = manifest.allows("network");
    spec.allow_spawn = manifest.allows("spawn");
    if filesystem {
        let data = std::fs::canonicalize(plugin_data).unwrap_or_else(|_| plugin_data.to_path_buf());
        if data.is_absolute() {
            spec.extra_write.push(data.display().to_string());
        }
        let temp = std::env::temp_dir();
        if let Ok(temp) = std::fs::canonicalize(&temp) {
            spec.extra_write.push(temp.display().to_string());
        }
    } else if let Ok(data) = std::fs::canonicalize(plugin_data) {
        spec.extra_read.push(data.display().to_string());
    }
    let runtime_home = private_runtime_root(plugin_data);
    let mut used_private_runtime = false;
    if let Ok(argv) = manifest.command_line() {
        if let Some(program) = resolve_program(&argv[0]) {
            // On Windows an AppContainer may read only paths whose DACL names
            // its package SID. Interpreter directories installed under Program
            // Files or a read-only drive cannot be changed by a normal user, so
            // `load_options_for` stages the interpreter in the user's data dir
            // and puts that directory on PATH. Grant that staged directory
            // instead of the unmodifiable original.
            if let (Some(file_name), Some(root)) = (program.file_name(), runtime_home.as_ref()) {
                if root.join(file_name).is_file() && !program_parent_writable(&program) {
                    if let Ok(canonical) = std::fs::canonicalize(root) {
                        spec.extra_read.push(canonical.display().to_string());
                        used_private_runtime = true;
                    }
                }
            }
            if !used_private_runtime {
                if let Some(parent) = program.parent() {
                    spec.extra_read.push(parent.display().to_string());
                }
            }
        }
    }
    match h_agent_sandbox::new(spec, None) {
        Ok(enforcer) => {
            let enforcement = match enforcer.enforcement() {
                h_agent_sandbox::Enforcement::Full => "full",
                h_agent_sandbox::Enforcement::Partial => "partial",
                h_agent_sandbox::Enforcement::None => "none",
            };
            if !manifest.allows("spawn") && !enforcer.can_deny_spawn() {
                notes.push(format!(
                    "plugin {}: spawn is not declared, but backend {} cannot deny child processes; process creation stays unconfined",
                    manifest.name,
                    enforcer.name()
                ));
            }
            Ok(Arc::new(SandboxIsolation {
                enforcer: Arc::from(enforcer),
                enforcement,
            }) as Arc<dyn ProcessIsolation>)
        }
        Err(error) => Err(format!(
            "plugin {}: OS sandbox unavailable ({}); refusing to load without OS confinement",
            manifest.name,
            error.message()
        )),
    }
}

/// Whether this host can actually start a child under the OS sandbox.
///
/// [`h_agent_sandbox::available`] only asks whether the mechanism exists
/// (AppContainer profile derivable, etc.). On some Windows hosts process creation
/// inside the container never completes, which would make every sandboxed plugin
/// load hang until its timeout. This runs one trivial command through the real
/// enforcer with a short deadline and caches the answer for the process.
pub fn os_sandbox_available() -> bool {
    static USABLE: OnceLock<bool> = OnceLock::new();
    *USABLE.get_or_init(|| {
        if !h_agent_sandbox::available().filesystem {
            return false;
        }
        if !cfg!(windows) {
            return true;
        }
        probe_sandbox_launch()
    })
}

#[cfg(windows)]
fn probe_sandbox_launch() -> bool {
    let mut spec = Spec::new(Mode::ReadOnly);
    let workspace = std::env::temp_dir();
    let workspace = std::fs::canonicalize(&workspace).unwrap_or(workspace);
    spec.workspace = workspace.display().to_string();
    spec.wrapper = std::env::current_exe()
        .ok()
        .map(|path| path.display().to_string());
    let Ok(enforcer) = h_agent_sandbox::new(spec, None) else {
        return false;
    };
    let mut command = std::process::Command::new("cmd");
    command
        .args(["/c", "exit", "0"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if enforcer.apply(&mut command).is_err() {
        return false;
    }
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2500);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(not(windows))]
fn probe_sandbox_launch() -> bool {
    true
}

/// Build the `LoadOptions` for one mode-selected plugin.
///
/// When the host wired an execution sandbox (`os_sandbox_available`), a plugin
/// whose confinement cannot be installed is refused (`Err`) rather than loaded
/// unconfined. A host that wired no sandbox at all loads the plugin with
/// environment isolation only and records that explicitly in `notes`.
pub fn load_options_for(
    entry: Option<&ModePluginEntry>,
    mode: &str,
    plugin_data: &Path,
    manifest: Option<&h_agent_plugin::Manifest>,
    os_sandbox_available: bool,
    notes: &mut Notes,
) -> std::result::Result<LoadOptions, String> {
    let _ = std::fs::create_dir_all(plugin_data);
    let mut extra_env = entry.map(|entry| entry.env.clone()).unwrap_or_default();
    if os_sandbox_available {
        if let Some(manifest) = manifest {
            prepare_private_runtime(manifest, plugin_data, &mut extra_env, notes);
        }
    }
    let isolation = if os_sandbox_available {
        match manifest {
            Some(manifest) => Some(isolation_for(manifest, plugin_data, notes)?),
            None => None,
        }
    } else {
        if let Some(manifest) = manifest {
            notes.push(format!(
                "plugin {}: host supplied no execution sandbox; loading with environment isolation only",
                manifest.name
            ));
        }
        None
    };
    Ok(LoadOptions {
        config: entry.map(|entry| entry.config.clone()),
        mode: Some(mode.to_string()),
        data_dir: Some(plugin_data.to_path_buf()),
        extra_env,
        permissions: entry.and_then(|entry| entry.permissions.clone()),
        isolation,
    })
}

/// Load one already-rooted plugin with the same OS confinement policy as
/// mode-selected plugins (fail closed when the backend cannot confine it).
/// Used by host-managed paths outside `build`: CLI provider/auth flows and
/// admin control hosts, so none of them silently start an unconfined child.
pub fn load_isolated(
    host: &h_agent_plugin::Host,
    plugin: &str,
    mode: &str,
    plugin_data: &Path,
) -> std::result::Result<h_agent_plugin::Loaded, String> {
    let (manifests, _) = host.discover();
    let manifest = manifests
        .into_iter()
        .find(|manifest| manifest.name == plugin)
        .ok_or_else(|| format!("unknown plugin {plugin:?}"))?;
    let mut notes = Vec::new();
    let options = load_options_for(
        None,
        mode,
        plugin_data,
        Some(&manifest),
        os_sandbox_available(),
        &mut notes,
    )?;
    host.load_with(plugin, options)
        .map_err(|error| error.message().to_string())
}

/// Where an interpreter copy can live without fighting the ACL of its original
/// install directory. `plugin_data` is `<dataDir>/plugin-data/<name>`.
fn private_runtime_root(plugin_data: &Path) -> Option<PathBuf> {
    Some(plugin_data.parent()?.parent()?.join("plugin-runtime"))
}

/// Whether the current user can modify the DACL of `program`'s directory.
///
/// Creating a probe file is a cheap conservative proxy: read-only install
/// directories (Program Files, a shared tools drive) refuse it, while user
/// owned directories accept both the probe and an AppContainer ACE.
fn program_parent_writable(program: &Path) -> bool {
    let Some(parent) = program.parent() else {
        return false;
    };
    let probe = parent.join(format!(
        ".h-agent-acl-probe-{}",
        h_agent_core::new_id().unwrap_or_else(|_| "probe".into())
    ));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Stage an interpreter under `<dataDir>/plugin-runtime` when its install
/// directory cannot receive an AppContainer read grant, and prepend that copy
/// to PATH so the sandboxed child resolves the interpreter from there.
fn prepare_private_runtime(
    manifest: &h_agent_plugin::Manifest,
    plugin_data: &Path,
    extra_env: &mut Vec<(String, String)>,
    notes: &mut Notes,
) {
    if manifest.runtime == h_agent_plugin::Runtime::Exec {
        return;
    }
    let Ok(argv) = manifest.command_line() else {
        return;
    };
    let Some(program) = resolve_program(&argv[0]) else {
        return;
    };
    if program_parent_writable(&program) {
        return;
    }
    let Some(root) = private_runtime_root(plugin_data) else {
        return;
    };
    let Some(file_name) = program.file_name() else {
        return;
    };
    let target = root.join(file_name);
    if let Err(error) = stage_runtime_file(&program, &target, manifest.runtime) {
        notes.push(format!(
            "plugin {}: cannot stage a sandbox-readable {} runtime in {} ({error}); the OS sandbox may refuse to start it",
            manifest.name,
            manifest.runtime.as_str(),
            root.display()
        ));
        return;
    }
    let existing = std::env::var_os("PATH").unwrap_or_default();
    let mut path = std::ffi::OsString::from(root.as_os_str());
    path.push(";");
    path.push(existing);
    extra_env.retain(|(key, _)| !key.eq_ignore_ascii_case("PATH"));
    extra_env.push(("PATH".to_string(), path.to_string_lossy().into_owned()));
    if manifest.runtime == h_agent_plugin::Runtime::Python {
        let parent = program.parent();
        if let Some(parent) = parent {
            if let Err(error) = stage_runtime_tree(parent, &root) {
                notes.push(format!(
                    "plugin {}: python runtime tree was only partially staged ({error})",
                    manifest.name
                ));
            }
        }
    }
}

fn stage_runtime_file(
    source: &Path,
    target: &Path,
    runtime: h_agent_plugin::Runtime,
) -> std::result::Result<(), String> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    // Node is a single executable; Python needs sibling DLLs and stdlib, which
    // stage_runtime_tree copies after this check.
    if runtime == h_agent_plugin::Runtime::Python && target.is_file() {
        return Ok(());
    }
    let fresh = match (std::fs::metadata(source), std::fs::metadata(target)) {
        (Ok(src), Ok(dst)) => src.len() == dst.len() && src.modified().ok() == dst.modified().ok(),
        _ => false,
    };
    if fresh {
        return Ok(());
    }
    let tmp = target.with_extension(format!(
        "tmp-{}",
        h_agent_core::new_id().unwrap_or_else(|_| "runtime".into())
    ));
    std::fs::copy(source, &tmp).map_err(|error| format!("copy {}: {error}", source.display()))?;
    if let Err(error) = std::fs::rename(&tmp, target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("replace {}: {error}", target.display()));
    }
    Ok(())
}

fn stage_runtime_tree(source_dir: &Path, target_dir: &Path) -> std::result::Result<(), String> {
    let entries = std::fs::read_dir(source_dir)
        .map_err(|error| format!("read {}: {error}", source_dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name();
        if name.eq_ignore_ascii_case("__pycache__") || name.eq_ignore_ascii_case("site-packages") {
            continue;
        }
        let source = entry.path();
        let target = target_dir.join(&name);
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        if file_type.is_dir() {
            std::fs::create_dir_all(&target)
                .map_err(|error| format!("create {}: {error}", target.display()))?;
            stage_runtime_tree(&source, &target)?;
        } else if file_type.is_file() && !target.is_file() {
            std::fs::copy(&source, &target)
                .map_err(|error| format!("copy {}: {error}", source.display()))?;
        }
    }
    Ok(())
}

/// Resolve a bare command name (`node`, `python`) through PATH for read grants.
fn resolve_program(program: &str) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.is_absolute() || program.contains('/') || program.contains('\\') {
        return std::fs::canonicalize(path).ok();
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(program);
        if candidate.is_file() {
            if let Ok(resolved) = std::fs::canonicalize(&candidate) {
                return Some(resolved);
            }
        }
        #[cfg(windows)]
        {
            let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into());
            for ext in pathext.split(';') {
                let ext = ext.trim();
                if ext.is_empty() {
                    continue;
                }
                let candidate = dir.join(format!("{program}{ext}"));
                if candidate.is_file() {
                    if let Ok(resolved) = std::fs::canonicalize(&candidate) {
                        return Some(resolved);
                    }
                }
            }
        }
    }
    None
}

/// Parse helper used by tests and callers that already have JSON in hand.
#[allow(dead_code)]
pub(super) fn parse_mode_config(
    text: &str,
    pack: &Workbench,
) -> std::result::Result<BTreeMap<String, ModePluginEntry>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("invalid JSON: {error}"))?;
    let _ = value; // actual parsing lives in load_mode_config; keep this hook documented
    let mut tmp = std::env::temp_dir().join(format!(
        "h-agent-plugin-config-{}-{}",
        std::process::id(),
        h_agent_core::new_id().unwrap_or_else(|_| "test".into())
    ));
    let dir = tmp.join("workbenches").join(&pack.slug);
    std::fs::create_dir_all(&dir).map_err(|error| format!("temp config dir: {error}"))?;
    std::fs::write(dir.join("plugins.json"), text)
        .map_err(|error| format!("write temp config: {error}"))?;
    let result = load_mode_config(&tmp, pack);
    let _ = std::fs::remove_dir_all(&mut tmp);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pack_with(plugins: &[&str]) -> Workbench {
        let mut pack = h_agent_workbench::builtin()
            .expect("builtin")
            .get("coding")
            .cloned()
            .expect("coding");
        pack.slug = "mode-config-test".into();
        pack.plugins = plugins.iter().map(|id| (*id).to_string()).collect();
        pack
    }

    #[test]
    fn config_is_validated_and_narrowing_permissions_is_kept() {
        let pack = pack_with(&["files", "weather"]);
        let parsed = parse_mode_config(
            r#"{
                "weather": {
                    "config": {"units": "metric"},
                    "env": {"WEATHER_KEY": "k"},
                    "permissions": ["network", "read_env", "network"]
                }
            }"#,
            &pack,
        )
        .expect("valid config");
        let entry = parsed.get("weather").expect("weather entry");
        assert_eq!(entry.config, json!({"units": "metric"}));
        assert_eq!(
            entry.env,
            vec![("WEATHER_KEY".to_string(), "k".to_string())]
        );
        assert_eq!(
            entry.permissions,
            Some(vec!["network".to_string(), "read_env".to_string()])
        );

        for (text, needle) in [
            (r#"{"weather":{"bogus":1}}"#, "unknown field"),
            (r#"{"weather":{"env":{"K":1}}}"#, "must be a string"),
            (
                r#"{"weather":{"permissions":["teleport"]}}"#,
                "accepted values",
            ),
            (r#"{"weather":"bad"}"#, "must be an object"),
            (r#"{"missing":{"config":{}}}"#, "not an external plugin"),
            (r#"{"files":{"config":{}}}"#, "built-in plugin"),
            (r#"[]"#, "must be a JSON object"),
        ] {
            let error = parse_mode_config(text, &pack).expect_err(needle);
            assert!(error.contains(needle), "{text}: {error}");
        }
    }
}
