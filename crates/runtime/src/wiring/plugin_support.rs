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
use std::sync::Arc;

use h_agent_plugin::{LoadOptions, ProcessIsolation};
use h_agent_sandbox::{Enforcer, Mode, Spec};
use h_agent_workbench::Workbench;
use serde_json::{json, Value};

use super::Notes;

/// One plugin entry resolved from a mode's `plugins.json`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ModePluginEntry {
    pub config: Value,
    pub env: Vec<(String, String)>,
    pub permissions: Option<Vec<String>>,
}

/// The path a mode's optional plugin-configuration file lives at.
pub(super) fn mode_config_path(data_dir: &Path, slug: &str) -> PathBuf {
    data_dir.join("workbenches").join(slug).join("plugins.json")
}

/// Load and validate `<dataDir>/workbenches/<slug>/plugins.json`.
///
/// Missing file means "no config". Every other I/O or JSON failure is an error:
/// a mistyped config must fail the turn, not silently run a plugin unconfigured.
pub(super) fn load_mode_config(
    data_dir: &Path,
    pack: &Workbench,
) -> std::result::Result<BTreeMap<String, ModePluginEntry>, String> {
    let path = mode_config_path(data_dir, &pack.slug);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    let root: Value = serde_json::from_slice(&bytes)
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

/// Bridge one `h-agent-sandbox` enforcer onto the plugin crate's trait.
pub(super) struct SandboxIsolation {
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
/// Where this host has no working backend the plugin still gets the curated
/// environment, and the note says OS confinement was not installed.
pub(super) fn isolation_for(
    manifest: &h_agent_plugin::Manifest,
    plugin_data: &Path,
    notes: &mut Notes,
) -> Option<Arc<dyn ProcessIsolation>> {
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
    if let Ok(argv) = manifest.command_line() {
        if let Some(program) = resolve_program(&argv[0]) {
            if let Some(parent) = program.parent() {
                spec.extra_read.push(parent.display().to_string());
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
            Some(Arc::new(SandboxIsolation {
                enforcer: Arc::from(enforcer),
                enforcement,
            }))
        }
        Err(error) => {
            notes.push(format!(
                "plugin {}: OS sandbox unavailable ({}); running with environment isolation only",
                manifest.name,
                error.message()
            ));
            None
        }
    }
}

/// Build the `LoadOptions` for one mode-selected plugin.
pub(super) fn load_options_for(
    entry: Option<&ModePluginEntry>,
    mode: &str,
    plugin_data: &Path,
    manifest: Option<&h_agent_plugin::Manifest>,
    os_sandbox_available: bool,
    notes: &mut Notes,
) -> LoadOptions {
    let _ = std::fs::create_dir_all(plugin_data);
    let isolation = if os_sandbox_available {
        manifest.and_then(|manifest| isolation_for(manifest, plugin_data, notes))
    } else {
        None
    };
    LoadOptions {
        config: entry.map(|entry| entry.config.clone()),
        mode: Some(mode.to_string()),
        data_dir: Some(plugin_data.to_path_buf()),
        extra_env: entry.map(|entry| entry.env.clone()).unwrap_or_default(),
        permissions: entry.and_then(|entry| entry.permissions.clone()),
        isolation,
    }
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
