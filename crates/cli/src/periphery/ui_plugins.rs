//! Dynamic UI plugins: operator-installed static bundles. A unified plugin
//! directory under `<dataDir>/plugins/<name>/plugin.json` may declare
//! `contributes.ui: {entry, title}` (entry relative to `<name>/ui/`) alongside
//! its tool runtime; the legacy flat layout under `<dataDir>/ui-plugins/<name>/`
//! keeps working and is read second. The server lists manifests and serves
//! files from inside the plugin directory only; the web client renders each
//! entry in a sandboxed iframe, so a bundle adds a panel without gaining host
//! access.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::store::read_json;
use crate::periphery::Response;

/// Largest single file served from a plugin's browser asset tree. Imported DSH
/// client bundles can include large lazy chunks; 16 MiB keeps a single asset
/// bounded without rejecting ordinary Vite/Rollup fragment splits.
pub(crate) const MAX_ASSET_BYTES: u64 = 16 << 20;
/// Response-level isolation for plugin HTML. The `sandbox` directive applies
/// even when a user opens the plugin URL as a top-level document, not only
/// inside the settings-page iframe: `allow-scripts` keeps inline panels working,
/// while the missing `allow-same-origin` puts the document in an opaque origin
/// with no cookies, storage or authenticated same-origin API access.
///
/// `'self'` is required in the fetch directives: multi-file panels load their
/// own sibling JS/CSS/images from the same plugin directory, and without it
/// the browser blocks every external asset while allowing only inline code.
/// The sandbox's opaque origin still prevents those assets from acting as the
/// host origin; same-origin requests carry no credentials and get no CORS
/// grant.
const UI_PLUGIN_CSP: &str = "sandbox allow-scripts; default-src 'none'; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' data: blob:; font-src 'self' data:; base-uri 'none'; form-action 'none'";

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
    /// Fingerprint of the panel directory, recomputed on every catalog read.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub revision: String,
    /// Directory the entry path is resolved against, relative or absolute.
    /// `None` derives it from the legacy root; listed plugins always carry the
    /// real directory they were read from so the unified `plugins/` layout and
    /// the legacy `ui-plugins/` layout can coexist.
    #[serde(skip)]
    pub root: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
pub struct UiContribution {
    #[serde(default)]
    pub title: String,
    pub entry: String,
}

/// `contributes.client: { entry, css? }` — a same-origin ES module the host web
/// app imports at runtime. Unlike `contributes.ui` this is not an opaque-origin
/// iframe: it runs inside the app and registers native slots through the host
/// runtime it receives. Only the plugin author's own `client/` directory is
/// served; the module itself has the same reach as a host plugin.
#[derive(Debug, Clone, Deserialize)]
pub struct ClientContribution {
    pub entry: String,
    #[serde(default)]
    pub css: String,
}

pub fn client_contribution(value: &Value) -> Option<ClientContribution> {
    let raw = value
        .get("contributes")
        .and_then(|contributes| contributes.get("client"))
        .or_else(|| value.get("client"))?;
    let parsed = serde_json::from_value::<ClientContribution>(raw.clone()).ok()?;
    if !safe_relative(&parsed.entry) {
        return None;
    }
    if !parsed.css.trim().is_empty() && !safe_relative(&parsed.css) {
        return None;
    }
    Some(parsed)
}

/// Resolve `contributes.client` against `<plugin>/client/` for a unified
/// plugin directory. Missing files or unsafe paths mean no contribution.
pub fn client_for_plugin_dir(dir: &Path, _name: &str) -> Option<ClientContribution> {
    let value = read_json(&dir.join("plugin.json"))?;
    let client = client_contribution(&value)?;
    let root = dir.join("client");
    if !root.is_dir() || !root.join(&client.entry).is_file() {
        return None;
    }
    if !client.css.trim().is_empty() && !root.join(&client.css).is_file() {
        return None;
    }
    Some(ClientContribution {
        entry: client.entry,
        css: client.css,
    })
}

/// Serve files from the plugin's `client/` directory for native module loading.
/// `parts` are the decoded segments after `/api/periphery/client`. No sandbox
/// CSP is attached because the module is deliberately same-origin; operator
/// installation is the trust boundary, exactly like a host process plugin.
pub fn handle_client_get(data_dir: &Path, parts: &[&str]) -> Response {
    let Some(name) = parts.first() else {
        let mut plugins: Vec<Value> = Vec::new();
        if let Ok(entries) = fs::read_dir(plugins_root(data_dir)) {
            for entry in entries.flatten() {
                let dir = entry.path();
                if !dir.is_dir() {
                    continue;
                }
                let Some(value) = read_json(&dir.join("plugin.json")) else {
                    continue;
                };
                let Some(name) = value.get("name").and_then(Value::as_str) else {
                    continue;
                };
                if !valid_name(name) || dir.file_name().and_then(|part| part.to_str()) != Some(name)
                {
                    continue;
                }
                let Some(contribution) = client_for_plugin_dir(&dir, name) else {
                    continue;
                };
                let revision = dir_revision(&dir.join("client"));
                plugins.push(json!({
                    "name": name,
                    "title": value.get("description").and_then(Value::as_str).unwrap_or(name),
                    "description": value.get("description").and_then(Value::as_str).unwrap_or_default(),
                    "version": value.get("version").and_then(Value::as_str).unwrap_or_default(),
                    "entry": contribution.entry,
                    "css": contribution.css,
                    "revision": revision,
                    "url": format!("/api/periphery/client/{name}/{}", contribution.entry),
                }));
            }
        }
        plugins.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        return Response::json(200, &json!({ "plugins": plugins }));
    };
    let name = *name;
    if !valid_name(name) {
        return Response::error(400, "bad_request", "invalid plugin name");
    }
    let directory = plugins_root(data_dir).join(name).join("client");
    if !directory.is_dir() {
        return Response::error(404, "not_found", format!("unknown client plugin {name:?}"));
    }
    let relative = parts[1..].join("/");
    if !safe_relative(&relative) {
        return Response::error(400, "bad_request", "invalid client asset path");
    }
    let Ok(base) = fs::canonicalize(&directory) else {
        return Response::error(404, "not_found", "plugin client directory disappeared");
    };
    let Ok(resolved) = fs::canonicalize(directory.join(&relative)) else {
        return Response::error(404, "not_found", "client asset not found");
    };
    if !resolved.starts_with(&base) || !resolved.is_file() {
        return Response::error(
            404,
            "not_found",
            "client asset is outside the plugin directory",
        );
    }
    let metadata = match fs::metadata(&resolved) {
        Ok(metadata) => metadata,
        Err(_) => return Response::error(404, "not_found", "client asset not found"),
    };
    if metadata.len() > MAX_ASSET_BYTES {
        return Response::error(
            413,
            "payload_too_large",
            format!("plugin client asset exceeds {MAX_ASSET_BYTES} bytes"),
        );
    }
    match fs::read(&resolved) {
        Ok(bytes) => {
            let content_type = content_type(&resolved);
            let bytes = if content_type.starts_with("text/javascript") {
                let revision = dir_revision(&base);
                match String::from_utf8(bytes) {
                    Ok(source) => rewrite_relative_imports(&source, &revision).into_bytes(),
                    Err(error) => error.into_bytes(),
                }
            } else {
                bytes
            };
            Response::bytes(200, content_type, bytes)
                .with_header("Cache-Control", "no-store")
                .with_header("X-Content-Type-Options", "nosniff")
        }
        Err(err) => Response::error(500, "internal_error", format!("read client asset: {err}")),
    }
}

/// Put the client directory revision on relative static and dynamic module
/// specifiers. The entry URL is revisioned by the browser runtime; rewriting
/// its dependency graph keeps ESM's URL-keyed module cache from serving an old
/// chunk after an in-place plugin update.
fn rewrite_relative_imports(source: &str, revision: &str) -> String {
    if revision.is_empty() {
        return source.to_string();
    }
    let mut out = String::with_capacity(source.len() + 64);
    let mut chars = source.char_indices().peekable();
    let mut last_word = String::new();
    let mut in_word = false;
    while let Some((_, ch)) = chars.next() {
        // Skip comments without interpreting quoted text inside them.
        if ch == '/' {
            if let Some((_, next)) = chars.peek().copied() {
                if next == '/' || next == '*' {
                    out.push(ch);
                    out.push(next);
                    chars.next();
                    let block = next == '*';
                    let mut previous = '\0';
                    for (_, c) in chars.by_ref() {
                        out.push(c);
                        if block && previous == '*' && c == '/' {
                            break;
                        }
                        if !block && c == '\n' {
                            break;
                        }
                        previous = c;
                    }
                    // Comments are trivia: keep the pending import context
                    // (`import(/* ... */ './x')`, `from /* ... */ './x'`).
                    in_word = false;
                    continue;
                }
            }
        }
        if ch == '\'' || ch == '"' {
            let quote = ch;
            let mut literal = String::new();
            let mut escaped = false;
            for (_, c) in chars.by_ref() {
                if escaped {
                    literal.push(c);
                    escaped = false;
                    continue;
                }
                if c == '\\' {
                    literal.push(c);
                    escaped = true;
                    continue;
                }
                if c == quote {
                    break;
                }
                literal.push(c);
            }
            let import_context = last_word == "from" || last_word == "import";
            let relative = literal.starts_with("./") || literal.starts_with("../");
            out.push(quote);
            out.push_str(&literal);
            if import_context && relative && !literal.contains('?') && !literal.contains('#') {
                out.push('?');
                out.push_str("v=");
                out.push_str(revision);
            }
            out.push(quote);
            last_word.clear();
            in_word = false;
            continue;
        }
        out.push(ch);
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '$' {
            if !in_word {
                last_word.clear();
            }
            last_word.push(ch);
            in_word = true;
        } else if ch.is_whitespace() {
            in_word = false;
        } else {
            in_word = false;
            // Keep `import` visible for the immediately following literal.
            if !(ch == '(' && last_word == "import") {
                last_word.clear();
            }
        }
    }
    out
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

/// Fingerprint every file under one panel directory.
///
/// The revision is opaque to callers: it only has to change when a file's path,
/// length or modification time changes. Dry-run outputs and dependency caches
/// (`node_modules`, `.git`, Python caches) are skipped so a large tree does not
/// turn a catalog read into a disk walk.
pub fn dir_revision(directory: &Path) -> String {
    let Ok(base) = fs::canonicalize(directory) else {
        return String::new();
    };
    let mut rows: Vec<String> = Vec::new();
    let mut stack = vec![base.clone()];
    let mut visited = 0usize;
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if matches!(
                    name.as_ref(),
                    "node_modules" | ".git" | "__pycache__" | ".venv" | "target"
                ) {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !metadata.is_file() {
                continue;
            }
            visited += 1;
            if visited > 20_000 {
                rows.push("…truncated".to_string());
                stack.clear();
                break;
            }
            let relative = path
                .strip_prefix(&base)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            rows.push(format!("{relative}|{}|{modified}", metadata.len()));
        }
    }
    rows.sort();
    let joined = rows.join("\n");
    h_agent_core::fingerprint(joined.as_bytes())
}

/// Root of unified plugin packages (`<dataDir>/plugins`). A package here is a
/// process plugin whose `plugin.json` may also declare `contributes.ui`.
pub fn plugins_root(data_dir: &Path) -> PathBuf {
    data_dir.join("plugins")
}

/// Read one unified package's `contributes.ui` (or top-level `ui`) object.
/// Returns `None` when the manifest declares no UI contribution.
pub fn ui_contribution(value: &Value) -> Option<UiContribution> {
    let raw = value
        .get("contributes")
        .and_then(|contributes| contributes.get("ui"))
        .or_else(|| value.get("ui"))?;
    serde_json::from_value::<UiContribution>(raw.clone()).ok()
}

pub fn list(data_dir: &Path) -> Vec<UiPlugin> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    // Unified packages first: `<dataDir>/plugins/<name>/plugin.json` with
    // `contributes.ui.entry` relative to `<name>/ui/`.
    if let Ok(entries) = fs::read_dir(plugins_root(data_dir)) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let Some(value) = read_json(&dir.join("plugin.json")) else {
                continue;
            };
            let Some(ui) = ui_contribution(&value) else {
                continue;
            };
            let Some(name) = value.get("name").and_then(Value::as_str) else {
                continue;
            };
            if !valid_name(name) || !safe_relative(&ui.entry) {
                continue;
            }
            if dir.file_name().and_then(|part| part.to_str()) != Some(name) {
                continue;
            }
            let root = dir.join("ui");
            if !root.is_dir() || !root.join(&ui.entry).is_file() {
                continue;
            }
            let title = if ui.title.trim().is_empty() {
                name.to_string()
            } else {
                ui.title
            };
            let description = value
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let version = value
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if seen.insert(name.to_string()) {
                let revision = dir_revision(&root);
                out.push(UiPlugin {
                    name: name.to_string(),
                    title,
                    description,
                    entry: ui.entry,
                    version,
                    revision,
                    root: Some(root),
                });
            }
        }
    }
    // Legacy flat layout: `<dataDir>/ui-plugins/<name>/plugin.json`.
    if let Ok(entries) = fs::read_dir(root(data_dir)) {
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
            if !seen.insert(plugin.name.clone()) {
                continue;
            }
            plugin.root = Some(dir.clone());
            plugin.revision = dir_revision(&dir);
            out.push(plugin);
        }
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
                "revision": plugin.revision,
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
    let directory = plugin
        .root
        .clone()
        .unwrap_or_else(|| root(data_dir).join(name));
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
        Ok(bytes) => Response::bytes(200, content_type(&resolved), bytes)
            .with_header("Cache-Control", "no-store")
            .with_header("Content-Security-Policy", UI_PLUGIN_CSP)
            .with_header("X-Content-Type-Options", "nosniff")
            .with_header("Referrer-Policy", "no-referrer"),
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
    fn panel_revision_changes_when_an_asset_changes_and_stays_stable_otherwise() {
        let dir = temp_dir("revision");
        let plugin_dir = root(&dir).join("demo");
        fs::create_dir_all(plugin_dir.join("assets")).expect("plugin dir");
        fs::write(
            plugin_dir.join("plugin.json"),
            r#"{"name":"demo","title":"Demo","entry":"index.html"}"#,
        )
        .expect("manifest");
        fs::write(plugin_dir.join("index.html"), "<h1>one</h1>").expect("entry");
        fs::write(plugin_dir.join("assets/app.js"), "console.log(1)").expect("asset");
        let first = list(&dir).remove(0).revision;
        assert!(!first.is_empty());
        assert_eq!(first, list(&dir).remove(0).revision);
        assert_eq!(
            list_report(&dir)["plugins"][0]["revision"].as_str(),
            Some(first.as_str())
        );

        fs::write(plugin_dir.join("assets/app.js"), "console.log(1 + 2)").expect("edit");
        let second = list(&dir).remove(0).revision;
        assert_ne!(first, second, "an asset edit must move the revision");

        fs::create_dir_all(plugin_dir.join("assets/node_modules/pkg")).expect("cache");
        fs::write(plugin_dir.join("assets/node_modules/pkg/x.js"), "noise").expect("cache file");
        assert_eq!(second, list(&dir).remove(0).revision);
        let _ = fs::remove_dir_all(&dir);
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
        let csp = entry
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("Content-Security-Policy"))
            .map(|(_, value)| value.as_str())
            .expect("plugin assets carry a CSP");
        assert!(csp.contains("sandbox allow-scripts"), "{csp}");
        assert!(!csp.contains("allow-same-origin"), "{csp}");
        for directive in [
            "style-src 'self'",
            "script-src 'self'",
            "img-src 'self'",
            "media-src 'self'",
            "font-src 'self'",
        ] {
            assert!(
                csp.contains(directive),
                "multi-file plugin panels must be able to load their own assets: missing {directive:?} in {csp}"
            );
        }
        assert!(entry.headers.iter().any(|(name, value)| name
            .eq_ignore_ascii_case("X-Content-Type-Options")
            && value == "nosniff"));
        assert_eq!(handle_get(&dir, &["demo", "..", "secret.txt"]).status, 400);
        assert_eq!(handle_get(&dir, &["missing"]).status, 404);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unified_package_panels_are_listed_and_served_from_their_ui_directory() {
        let dir = temp_dir("unified");
        let package = dir.join("plugins").join("canvas");
        fs::create_dir_all(package.join("ui/assets")).expect("package ui dir");
        fs::write(
            package.join("plugin.json"),
            r#"{
              "name": "canvas",
              "version": "0.4.0",
              "description": "draws things",
              "runtime": "node",
              "entry": "index.js",
              "contributes": { "ui": { "entry": "index.html", "title": "画板" } }
            }"#,
        )
        .expect("manifest");
        fs::write(package.join("ui/index.html"), "<h1>canvas</h1>").expect("entry");
        fs::write(package.join("ui/assets/app.js"), "console.log(1)").expect("asset");
        let outside = dir.join("secret.txt");
        fs::write(&outside, "outside").expect("outside");

        // Legacy directory with the same name loses to the unified package.
        let shadowed = dir.join("ui-plugins").join("canvas");
        fs::create_dir_all(&shadowed).expect("legacy dir");
        fs::write(
            shadowed.join("plugin.json"),
            r#"{"name":"canvas","title":"Legacy","entry":"index.html"}"#,
        )
        .expect("legacy manifest");
        fs::write(shadowed.join("index.html"), "<h1>legacy</h1>").expect("legacy entry");

        let listed = list(&dir);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "canvas");
        assert_eq!(listed[0].title, "画板");
        assert_eq!(listed[0].version, "0.4.0");
        assert_eq!(listed[0].description, "draws things");

        let entry = handle_get(&dir, &["canvas"]);
        assert_eq!(entry.status, 200);
        assert_eq!(String::from_utf8_lossy(&entry.body), "<h1>canvas</h1>");
        assert_eq!(
            handle_get(&dir, &["canvas", "assets", "app.js"]).status,
            200
        );
        assert_eq!(
            handle_get(&dir, &["canvas", "..", "..", "secret.txt"]).status,
            400
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn native_client_contribution_is_listed_and_served_without_sandbox_csp() {
        let dir = temp_dir("client");
        let package = dir.join("plugins").join("drawer");
        fs::create_dir_all(package.join("client")).expect("client dir");
        fs::write(
            package.join("plugin.json"),
            r#"{
              "name": "drawer",
              "version": "1.2.0",
              "description": "draws natively",
              "runtime": "node",
              "entry": "index.js",
              "contributes": { "client": { "entry": "client.js", "css": "client.css" } }
            }"#,
        )
        .expect("manifest");
        fs::write(
            package.join("client/client.js"),
            "export function activate() {}",
        )
        .expect("entry");
        fs::write(package.join("client/client.css"), ".drawer { color: red; }").expect("css");
        fs::write(dir.join("secret.txt"), "outside").expect("outside");

        let listed = handle_client_get(&dir, &[]);
        assert_eq!(listed.status, 200);
        let report: Value = serde_json::from_slice(&listed.body).expect("json");
        let plugins = report["plugins"].as_array().expect("plugins");
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0]["name"], "drawer");
        assert_eq!(plugins[0]["entry"], "client.js");
        assert_eq!(plugins[0]["css"], "client.css");
        assert!(
            plugins[0]["revision"]
                .as_str()
                .is_some_and(|revision| !revision.is_empty()),
            "listed client contribution carries a revision"
        );

        let entry = handle_client_get(&dir, &["drawer", "client.js"]);
        assert_eq!(entry.status, 200);
        assert_eq!(
            String::from_utf8_lossy(&entry.body),
            "export function activate() {}"
        );
        let content_type = entry
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("Content-Type"))
            .map(|(_, value)| value.as_str())
            .expect("content type");
        assert!(content_type.contains("javascript"), "{content_type}");
        assert!(
            !entry
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("Content-Security-Policy")),
            "native client modules are same-origin and must not get the iframe sandbox CSP"
        );
        assert_eq!(
            handle_client_get(&dir, &["drawer", "client.css"]).status,
            200
        );
        assert_eq!(
            handle_client_get(&dir, &["drawer", "..", "..", "secret.txt"]).status,
            400
        );
        assert_eq!(
            handle_client_get(&dir, &["drawer", "missing.js"]).status,
            404
        );
        // A plugin without a client contribution is not listed.
        assert_eq!(handle_client_get(&dir, &["absent", "x.js"]).status, 404);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn revision_rewrites_relative_module_graph_but_not_plain_strings() {
        let source = r#"
import defaultExport from './default.js';
import { one } from './one.js';
export { two } from "../two.js";
const lazy = () => import('./lazy.js');
const loaded = require('./not-rewritten.js');
const label = './not-a-module.js';
const absolute = "https://example.com/x.js";
// import './comment.js';
"#;
        let rewritten = rewrite_relative_imports(source, "rev123");
        assert!(rewritten.contains("from './default.js?v=rev123'"));
        assert!(rewritten.contains("from './one.js?v=rev123'"));
        assert!(rewritten.contains("from \"../two.js?v=rev123\""));
        assert!(rewritten.contains("import('./lazy.js?v=rev123')"));
        assert!(rewritten.contains("require('./not-rewritten.js')"));
        assert!(rewritten.contains("const label = './not-a-module.js'"));
        assert!(rewritten.contains("const absolute = \"https://example.com/x.js\""));
        assert!(rewritten.contains("// import './comment.js'"));
        assert_eq!(rewrite_relative_imports(source, ""), source);
    }
}
