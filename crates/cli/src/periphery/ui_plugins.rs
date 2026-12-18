//! Dynamic UI plugins: operator-installed static bundles under
//! `<dataDir>/ui-plugins/<name>/`. The server lists manifests and serves files
//! from inside the plugin directory only; the web client renders each entry in
//! a sandboxed iframe, so a bundle adds a panel without gaining host access.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::store::read_json;
use crate::periphery::Response;

const MAX_ASSET_BYTES: u64 = 4 << 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiPlugin {
    pub name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub entry: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
}

fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

/// A relative path with no parent/root/prefix components and no backslashes.
pub fn safe_relative(entry: &str) -> bool {
    let entry = entry.trim();
    if entry.is_empty() || entry.contains('\\') || entry.starts_with('/') {
        return false;
    }
    let path = Path::new(entry);
    if path.is_absolute() {
        return false;
    }
    let mut components = 0;
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let text = part.to_string_lossy();
                if text.is_empty() || text == "." || text == ".." {
                    return false;
                }
                components += 1;
            }
            _ => return false,
        }
    }
    components > 0
}

fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("ui-plugins")
}

pub fn list(data_dir: &Path) -> Vec<UiPlugin> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(root(data_dir)) else {
        return out;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(value) = read_json(&dir.join("plugin.json")) else {
            continue;
        };
        let Ok(mut plugin) = serde_json::from_value::<UiPlugin>(value) else {
            continue;
        };
        if !valid_name(&plugin.name) || !safe_relative(&plugin.entry) {
            continue;
        }
        if plugin.title.trim().is_empty() {
            plugin.title = plugin.name.clone();
        }
        if !dir.join(&plugin.entry).is_file() {
            continue;
        }
        out.push(plugin);
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn list_report(data_dir: &Path) -> Value {
    let plugins: Vec<Value> = list(data_dir)
        .into_iter()
        .map(|plugin| {
            json!({
                "name": plugin.name,
                "title": plugin.title,
                "description": plugin.description,
                "version": plugin.version,
                "entry": plugin.entry,
                "url": format!("/api/periphery/ui/{}/{}", plugin.name, plugin.entry),
            })
        })
        .collect();
    json!({ "plugins": plugins })
}

fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// `parts` are the decoded segments after `/api/periphery/ui`; empty means the
/// manifest list, `[name]` serves the entry file, more parts serve nested files.
pub fn handle_get(data_dir: &Path, parts: &[&str]) -> Response {
    if parts.is_empty() {
        return Response::json(200, &list_report(data_dir));
    }
    let name = parts[0];
    if !valid_name(name) {
        return Response::error(400, "bad_request", "invalid UI plugin name");
    }
    let plugins = list(data_dir);
    let Some(plugin) = plugins.iter().find(|plugin| plugin.name == name) else {
        return Response::error(404, "not_found", format!("unknown UI plugin {name:?}"));
    };
    let relative = if parts.len() == 1 {
        plugin.entry.clone()
    } else {
        let joined = parts[1..].join("/");
        if !safe_relative(&joined) {
            return Response::error(400, "bad_request", "invalid asset path");
        }
        joined
    };
    let directory = root(data_dir).join(name);
    let Ok(base) = fs::canonicalize(&directory) else {
        return Response::error(404, "not_found", "plugin directory disappeared");
    };
    let candidate = directory.join(&relative);
    let Ok(resolved) = fs::canonicalize(&candidate) else {
        return Response::error(404, "not_found", "asset not found");
    };
    if !resolved.starts_with(&base) || !resolved.is_file() {
        return Response::error(404, "not_found", "asset is outside the plugin directory");
    }
    let metadata = match fs::metadata(&resolved) {
        Ok(metadata) => metadata,
        Err(_) => return Response::error(404, "not_found", "asset not found"),
    };
    if metadata.len() > MAX_ASSET_BYTES {
        return Response::error(
            413,
            "payload_too_large",
            format!("UI plugin asset exceeds {MAX_ASSET_BYTES} bytes"),
        );
    }
    match fs::read(&resolved) {
        Ok(bytes) => Response::bytes(200, content_type(&resolved), bytes).with_header(
            "Content-Security-Policy",
            "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:",
        ),
        Err(err) => Response::error(500, "internal_error", format!("read asset: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "h-agent-ui-plugin-{tag}-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_else(|_| "test".into())
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp dir");
        path
    }

    #[test]
    fn path_safety_rejects_traversal_and_absolute_paths() {
        assert!(safe_relative("index.html"));
        assert!(safe_relative("assets/panel.js"));
        assert!(!safe_relative("../secret"));
        assert!(!safe_relative("a/../../secret"));
        assert!(!safe_relative("/etc/passwd"));
        assert!(!safe_relative("C:\\Windows\\win.ini"));
        assert!(!safe_relative("a\\b"));
        assert!(!safe_relative(""));
    }

    #[test]
    fn lists_and_serves_installed_plugin_assets_inside_the_directory() {
        let dir = temp_dir("serve");
        let plugin_dir = root(&dir).join("demo");
        fs::create_dir_all(plugin_dir.join("assets")).expect("plugin dir");
        fs::write(
            plugin_dir.join("plugin.json"),
            r#"{"name":"demo","title":"Demo","entry":"index.html"}"#,
        )
        .expect("manifest");
        fs::write(plugin_dir.join("index.html"), "<h1>demo</h1>").expect("entry");
        fs::write(plugin_dir.join("assets/app.js"), "console.log(1)").expect("asset");
        fs::write(dir.join("secret.txt"), "outside").expect("outside");

        let report = list_report(&dir);
        assert_eq!(report["plugins"].as_array().map(Vec::len), Some(1));
        let entry = handle_get(&dir, &["demo"]);
        assert_eq!(entry.status, 200);
        assert_eq!(
            entry
                .headers
                .iter()
                .find(|(name, _)| name == "Content-Type")
                .map(|(_, value)| value.as_str()),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(handle_get(&dir, &["demo", "assets", "app.js"]).status, 200);
        assert_eq!(handle_get(&dir, &["demo", "..", "secret.txt"]).status, 400);
        assert_eq!(handle_get(&dir, &["missing"]).status, 404);
        let _ = fs::remove_dir_all(&dir);
    }
}
