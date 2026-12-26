//! The host's plugin catalog: one list that answers "what capabilities exist"
//! across the three places a capability can live — compiled-in preset plugins,
//! installed stdio plugin packages, and iframe UI plugins.
//!
//! Discovery never starts a plugin process. A manifest that parses is `ready`;
//! one that does not is reported in `errors` and left out of the list. A mode's
//! `plugins:` list is resolved against this same catalog by the settings view,
//! so a mode that names an uninstalled plugin shows up as `missing` instead of
//! looking like a typo.

use std::path::Path;

use h_agent_protocol::{
    PluginCatalog, PluginClient, PluginCommandInfo, PluginInfo, PluginUi, WorkbenchDetail,
    WorkbenchPluginDetail,
};
use h_agent_workbench::Workbench;

use crate::periphery::ui_plugins;

/// Package directory names a unified plugin may use for its UI bundle.
fn ui_for_plugin_dir(dir: &Path, name: &str) -> Option<PluginUi> {
    let bytes = std::fs::read(dir.join("plugin.json")).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let ui = ui_plugins::ui_contribution(&value)?;
    if !ui_plugins::safe_relative(&ui.entry) {
        return None;
    }
    let root = dir.join("ui");
    if !root.is_dir() || !root.join(&ui.entry).is_file() {
        return None;
    }
    let title = if ui.title.trim().is_empty() {
        name.to_string()
    } else {
        ui.title
    };
    Some(PluginUi {
        entry: ui.entry,
        title,
        revision: ui_plugins::dir_revision(&root),
    })
}

fn commands_for_plugin_dir(dir: &Path) -> Vec<PluginCommandInfo> {
    let Ok(bytes) = std::fs::read(dir.join("plugin.json")) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Vec::new();
    };
    let Some(items) = value.get("commands").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let name = item
                .get("name")?
                .as_str()?
                .trim()
                .trim_start_matches('/')
                .to_string();
            if name.is_empty() {
                return None;
            }
            let tool = item
                .get("tool")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("command_{}", name.replace('-', "_")));
            Some(PluginCommandInfo {
                name,
                description: item
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                argument_hint: item
                    .get("argumentHint")
                    .and_then(|v| v.as_str())
                    .filter(|v| !v.trim().is_empty())
                    .map(str::to_string),
                tool,
            })
        })
        .collect()
}

fn client_for_plugin_dir(dir: &Path, _name: &str) -> Option<PluginClient> {
    let client = ui_plugins::client_for_plugin_dir(dir, _name)?;
    Some(PluginClient {
        entry: client.entry,
        css: client.css,
        revision: ui_plugins::dir_revision(&dir.join("client")),
    })
}

/// Build the catalog from built-ins, installed process plugins and UI plugins.
///
/// `plugin_dir` is the configured plugin root (`Config::plugin_root`); the
/// market bundle directory under `data_dir` is scanned as a second root, the
/// same way the runtime's plugin host scans it.
pub fn catalog(data_dir: &Path, plugin_dir: &Path, enabled: &[String]) -> PluginCatalog {
    let is_enabled = |name: &str| enabled.iter().any(|item| item.trim() == name);
    let mut plugins: Vec<PluginInfo> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut builtin_ids: Vec<&'static str> = Vec::new();

    for builtin in h_agent_workbench::plugins::BUILTIN {
        builtin_ids.push(builtin.id);
        plugins.push(PluginInfo {
            id: builtin.id.to_string(),
            name: builtin.name.to_string(),
            source: "builtin".to_string(),
            status: "ready".to_string(),
            enabled: true,
            description: builtin.description.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            homepage: String::new(),
            tools: builtin
                .tools
                .iter()
                .map(|tool| (*tool).to_string())
                .collect(),
            commands: Vec::new(),
            permissions: Vec::new(),
            ui: None,
            client: None,
            path: String::new(),
        });
    }

    let market_root = data_dir.join("market").join("bundles");
    let mut host = h_agent_plugin::Host::start(plugin_dir.to_path_buf());
    host.add_root(market_root.clone());
    let (found, broken) = host.discover();
    for (path, error) in broken {
        errors.push(format!("{}: {}", path.display(), error.message()));
    }
    for manifest in found {
        if builtin_ids.contains(&manifest.name.as_str()) {
            errors.push(format!(
                "{}: plugin {:?} shadows a built-in plugin id; rename it to reference it from a mode",
                manifest.directory.display(),
                manifest.name
            ));
            continue;
        }
        let in_market = manifest.directory.starts_with(&market_root);
        let source = if in_market { "market" } else { "process" };
        let ui = ui_for_plugin_dir(&manifest.directory, &manifest.name);
        let client = client_for_plugin_dir(&manifest.directory, &manifest.name);
        plugins.push(PluginInfo {
            id: manifest.name.clone(),
            name: manifest.name.clone(),
            source: source.to_string(),
            status: "ready".to_string(),
            enabled: is_enabled(&manifest.name),
            description: manifest.description.clone(),
            version: manifest.version.clone(),
            homepage: manifest.homepage.clone(),
            tools: Vec::new(),
            commands: commands_for_plugin_dir(&manifest.directory),
            permissions: manifest.permissions.clone(),
            ui,
            client,
            path: manifest.directory.display().to_string(),
        });
    }

    for ui_plugin in ui_plugins::list(data_dir) {
        let contribution = PluginUi {
            entry: ui_plugin.entry.clone(),
            title: ui_plugin.title.clone(),
            revision: ui_plugin.revision.clone(),
        };
        if let Some(existing) = plugins.iter_mut().find(|entry| entry.id == ui_plugin.name) {
            if existing.ui.is_none() {
                existing.ui = Some(contribution);
            }
            continue;
        }
        let path = ui_plugin
            .root
            .as_ref()
            .map(|root| root.display().to_string())
            .unwrap_or_default();
        plugins.push(PluginInfo {
            id: ui_plugin.name.clone(),
            name: ui_plugin.title.clone(),
            source: "ui".to_string(),
            status: "ready".to_string(),
            enabled: true,
            description: ui_plugin.description.clone(),
            version: ui_plugin.version.clone(),
            homepage: String::new(),
            tools: Vec::new(),
            commands: Vec::new(),
            permissions: Vec::new(),
            ui: Some(contribution),
            client: None,
            path,
        });
    }

    // Built-ins keep their declaration order; everything else sorts by id so a
    // fresh install appears in a predictable place.
    let builtin_count = builtin_ids.len();
    plugins[builtin_count..].sort_by(|left, right| left.id.cmp(&right.id));

    PluginCatalog {
        plugins,
        errors,
        notes: Vec::new(),
    }
}

/// One mode's plugin list resolved against the catalog.
pub fn mode_plugin_details(
    pack: &Workbench,
    catalog: Option<&PluginCatalog>,
) -> Vec<WorkbenchPluginDetail> {
    let mut out = Vec::with_capacity(pack.plugins.len());
    for id in &pack.plugins {
        if let Some(plugin) = h_agent_workbench::plugins::find(id) {
            out.push(WorkbenchPluginDetail {
                id: plugin.id.to_string(),
                name: plugin.name.to_string(),
                description: plugin.description.to_string(),
                tools: plugin
                    .tools
                    .iter()
                    .map(|tool| (*tool).to_string())
                    .collect(),
                prompt: plugin.prompt.to_string(),
                mode: plugin.mode.map(|mode| mode.to_string()),
                source: "builtin".to_string(),
                status: "ready".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                permissions: Vec::new(),
                ui: None,
            });
            continue;
        }
        match catalog.and_then(|catalog| catalog.plugins.iter().find(|entry| &entry.id == id)) {
            Some(entry) => out.push(WorkbenchPluginDetail {
                id: entry.id.clone(),
                name: entry.name.clone(),
                description: entry.description.clone(),
                tools: entry.tools.clone(),
                prompt: String::new(),
                mode: None,
                source: entry.source.clone(),
                status: entry.status.clone(),
                version: entry.version.clone(),
                permissions: entry.permissions.clone(),
                ui: entry.ui.clone(),
            }),
            None => out.push(WorkbenchPluginDetail {
                id: id.clone(),
                name: id.clone(),
                description: "模式引用了这个插件，但当前插件目录里没有找到它。".to_string(),
                tools: Vec::new(),
                prompt: String::new(),
                mode: None,
                source: "missing".to_string(),
                status: "missing".to_string(),
                version: String::new(),
                permissions: Vec::new(),
                ui: None,
            }),
        }
    }
    out
}

/// The full detail payload with a catalog-aware plugin list.
pub fn detail_with_catalog(pack: &Workbench, catalog: Option<&PluginCatalog>) -> WorkbenchDetail {
    let mut detail = crate::workbenches::detail(pack);
    detail.plugin_details = mode_plugin_details(pack, catalog);
    detail
}

/// Look one plugin up by id in a catalog.
pub fn find<'a>(catalog: &'a PluginCatalog, id: &str) -> Option<&'a PluginInfo> {
    catalog.plugins.iter().find(|entry| entry.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_data_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-plugin-catalog-{label}-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_else(|_| "test".into())
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp data dir");
        dir
    }

    fn write_shell_plugin(root: &Path, name: &str, extra: serde_json::Value) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).expect("plugin dir");
        let mut manifest = serde_json::json!({
            "name": name,
            "version": "0.2.0",
            "description": "a shell plugin",
            "runtime": "node",
            "entry": "index.js",
        });
        if let Some(object) = extra.as_object() {
            for (key, value) in object {
                manifest[key] = value.clone();
            }
        }
        std::fs::write(
            dir.join("plugin.json"),
            serde_json::to_string_pretty(&manifest).expect("json"),
        )
        .expect("manifest");
        std::fs::write(dir.join("index.js"), "// stub\n").expect("entry");
    }

    #[test]
    fn catalog_merges_builtins_packages_and_legacy_ui_without_starting_them() {
        let data = temp_data_dir("merge");
        let plugin_dir = data.join("plugins");
        write_shell_plugin(
            &plugin_dir,
            "weather",
            serde_json::json!({
                "contributes": {
                    "ui": { "entry": "index.html", "title": "天气预报" },
                    "client": { "entry": "client.js" }
                }
            }),
        );
        let ui_dir = plugin_dir.join("weather").join("ui");
        std::fs::create_dir_all(&ui_dir).expect("ui dir");
        std::fs::write(ui_dir.join("index.html"), "<h1>weather</h1>").expect("panel");
        let client_dir = plugin_dir.join("weather").join("client");
        std::fs::create_dir_all(&client_dir).expect("client dir");
        std::fs::write(client_dir.join("client.js"), "export const version = 1;\n")
            .expect("client entry");

        // A package using the built-in id files must be flagged, not listed.
        write_shell_plugin(&plugin_dir, "files", serde_json::json!({}));
        // A half-written manifest is reported in errors, not in the list.
        let broken = plugin_dir.join("broken");
        std::fs::create_dir_all(&broken).expect("broken dir");
        std::fs::write(broken.join("plugin.json"), "{ not json").expect("broken manifest");

        // Legacy flat UI plugin layout still works.
        let legacy = data.join("ui-plugins").join("oldpanel");
        std::fs::create_dir_all(&legacy).expect("legacy dir");
        std::fs::write(
            legacy.join("plugin.json"),
            r#"{"name":"oldpanel","title":"旧面板","entry":"index.html"}"#,
        )
        .expect("legacy manifest");
        std::fs::write(legacy.join("index.html"), "<p>old</p>").expect("legacy entry");

        let catalog = catalog(&data, &plugin_dir, &[]);
        let builtin = h_agent_workbench::plugins::BUILTIN.len();
        assert!(catalog.plugins.len() >= builtin + 2);
        let shadowed: Vec<&PluginInfo> = catalog
            .plugins
            .iter()
            .filter(|plugin| plugin.id == "files")
            .collect();
        assert_eq!(shadowed.len(), 1, "built-in id must not be shadowed");
        assert_eq!(shadowed[0].source, "builtin");
        assert!(catalog.plugins.iter().all(|plugin| plugin.id != "broken"));
        assert!(
            catalog
                .errors
                .iter()
                .any(|error| error.contains("shadows a built-in plugin id")
                    && error.contains("files"))
        );
        assert!(catalog.errors.iter().any(|error| error.contains("broken")));

        let weather = find(&catalog, "weather").expect("weather listed");
        assert_eq!(weather.source, "process");
        assert_eq!(weather.status, "ready");
        assert!(!weather.enabled, "not listed in config.plugins.enabled");
        assert!(shadowed[0].enabled, "built-ins have no global switch");
        assert_eq!(weather.version, "0.2.0");
        assert_eq!(
            weather
                .ui
                .as_ref()
                .map(|ui| (ui.entry.as_str(), ui.title.as_str())),
            Some(("index.html", "天气预报"))
        );
        assert!(
            weather
                .ui
                .as_ref()
                .is_some_and(|ui| !ui.revision.is_empty()),
            "the catalog must fingerprint panel assets for in-place refresh"
        );
        let client_revision = weather
            .client
            .as_ref()
            .map(|client| client.revision.clone())
            .expect("client contribution");
        assert!(
            !client_revision.is_empty(),
            "native client assets carry an install revision"
        );
        std::fs::write(
            client_dir.join("client.js"),
            "export const version = 2; // changed length\n",
        )
        .expect("updated client entry");
        let refreshed = super::catalog(&data, &plugin_dir, &[]);
        let refreshed_revision = find(&refreshed, "weather")
            .and_then(|plugin| plugin.client.as_ref())
            .map(|client| client.revision.clone())
            .expect("refreshed client contribution");
        assert_ne!(
            client_revision, refreshed_revision,
            "changing a same-entry client module must move the revision"
        );
        // The unified package also appears in the UI plugin scan as one plugin,
        // and the legacy panel is still listed.
        let ui_list = ui_plugins::list(&data);
        let names: Vec<&str> = ui_list.iter().map(|plugin| plugin.name.as_str()).collect();
        assert_eq!(names, vec!["oldpanel", "weather"]);
        let weather_ui = ui_list
            .iter()
            .find(|plugin| plugin.name == "weather")
            .expect("weather ui");
        assert!(weather_ui
            .root
            .as_ref()
            .is_some_and(|root| root.ends_with(Path::new("weather").join("ui"))));
        // The catalog did not duplicate weather as a separate source="ui" entry.
        assert_eq!(
            catalog
                .plugins
                .iter()
                .filter(|plugin| plugin.id == "weather")
                .count(),
            1
        );
        let oldpanel = find(&catalog, "oldpanel").expect("legacy ui listed");
        assert_eq!(oldpanel.source, "ui");
        assert_eq!(
            oldpanel.ui.as_ref().map(|ui| ui.title.as_str()),
            Some("旧面板")
        );
        assert!(
            oldpanel
                .ui
                .as_ref()
                .is_some_and(|ui| !ui.revision.is_empty()),
            "legacy panels carry a revision too"
        );

        // Built-ins keep their table order at the front.
        for (index, builtin) in h_agent_workbench::plugins::BUILTIN.iter().enumerate() {
            assert_eq!(catalog.plugins[index].id, builtin.id);
            assert_eq!(catalog.plugins[index].source, "builtin");
        }
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn mode_plugin_details_resolve_builtin_external_and_missing_entries_in_order() {
        let data = temp_data_dir("mode");
        let plugin_dir = data.join("plugins");
        write_shell_plugin(
            &plugin_dir,
            "weather",
            serde_json::json!({
                "version": "0.3.0",
                "contributes": { "ui": { "entry": "index.html", "title": "天气" } }
            }),
        );
        let ui_dir = plugin_dir.join("weather").join("ui");
        std::fs::create_dir_all(&ui_dir).expect("ui dir");
        std::fs::write(ui_dir.join("index.html"), "<h1>weather</h1>").expect("panel");

        let catalog = catalog(&data, &plugin_dir, &[]);
        let set = h_agent_workbench::builtin().expect("builtin packs");
        let creator = set.get("creator").expect("creator builtin");
        let details = mode_plugin_details(creator, Some(&catalog));
        assert_eq!(details.len(), creator.plugins.len());
        let dev = details
            .iter()
            .find(|entry| entry.id == "plugin-dev")
            .expect("plugin-dev");
        assert_eq!(dev.source, "builtin");
        assert_eq!(dev.status, "ready");
        assert!(!dev.prompt.is_empty());

        // A custom pack naming an installed package and an unknown one.
        let mut custom = creator.clone();
        custom.plugins = vec![
            "plugin-dev".to_string(),
            "weather".to_string(),
            "not-installed".to_string(),
        ];
        let details = mode_plugin_details(&custom, Some(&catalog));
        assert_eq!(
            details
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["plugin-dev", "weather", "not-installed"]
        );
        let weather = &details[1];
        assert_eq!(weather.source, "process");
        assert_eq!(weather.status, "ready");
        assert_eq!(weather.version, "0.3.0");
        assert_eq!(
            weather.ui.as_ref().map(|ui| ui.title.as_str()),
            Some("天气")
        );
        let missing = &details[2];
        assert_eq!(missing.source, "missing");
        assert_eq!(missing.status, "missing");

        // Without a catalog nothing external can resolve: it reports missing.
        let details = mode_plugin_details(&custom, None);
        assert_eq!(details[1].source, "missing");
        let _ = std::fs::remove_dir_all(&data);
    }
}
