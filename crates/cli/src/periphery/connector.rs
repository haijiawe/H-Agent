//! Connectors: local bundles that compose a third-party CLI account, an
//! optional skill name and a prompt hint into one installable unit.
//!
//! Unlike the plugin host, a connector never runs code by itself: `list` and
//! `check` only read manifests and resolve the command on `PATH`; `run` is the
//! explicit path that executes the resolved absolute executable with a deadline
//! and an output cap.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::store::{parse_json_body, random_token, read_json, write_json};
use super::Response;

pub const USAGE: &str = "usage: h-agent connector <command> [flags]

Connectors are operator-installed bundles under <dataDir>/connectors/<name>/
connector.json. A connector names an executable (resolved to an absolute path),
an optional skill name, a prompt hint and default arguments. Nothing executes
during catalog/list/check; `run` is the explicit execution path.

commands:
  catalog                    built-in connector templates
  list                       installed connectors (flags: --data-dir, --json)
  install <name>             install a built-in template or a custom --command
  remove <name>              remove an installed connector (flags: --data-dir)
  check [name]               resolve the executable path, never execute it
  run <name> [-- <args...>]  run the connector executable with deadline and cap

exit codes: 0 ok, 1 failure, 2 usage
";

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Connector {
    pub name: String,
    pub version: String,
    pub description: String,
    /// Executable name or path. Resolved on PATH when `run` or `check` runs.
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_args: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub skill: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt: String,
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

pub fn templates() -> Vec<Connector> {
    vec![
        Connector {
            name: "feishu".into(),
            version: "1.0.0".into(),
            description: "Feishu / Lark workspace connector through lark-cli".into(),
            command: "lark-cli".into(),
            default_args: Vec::new(),
            skill: "lark-cli".into(),
            prompt:
                "Use the feishu connector (lark-cli) for Feishu documents, sheets and messages."
                    .into(),
        },
        Connector {
            name: "dingtalk".into(),
            version: "1.0.0".into(),
            description: "DingTalk connector through dws".into(),
            command: "dws".into(),
            default_args: Vec::new(),
            skill: String::new(),
            prompt: "Use the dingtalk connector (dws) for DingTalk operations.".into(),
        },
        Connector {
            name: "github".into(),
            version: "1.0.0".into(),
            description: "GitHub connector through the gh CLI".into(),
            command: "gh".into(),
            default_args: Vec::new(),
            skill: String::new(),
            prompt: "Use the github connector (gh) for issues, pull requests and checks.".into(),
        },
        Connector {
            name: "gitlab".into(),
            version: "1.0.0".into(),
            description: "GitLab connector through the glab CLI".into(),
            command: "glab".into(),
            default_args: Vec::new(),
            skill: String::new(),
            prompt: "Use the gitlab connector (glab) for merge requests and pipelines.".into(),
        },
    ]
}

fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("connectors")
}

pub fn list(data_dir: &Path) -> Vec<Connector> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(root(data_dir)) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path().join("connector.json");
        let Some(value) = read_json(&path) else {
            continue;
        };
        if let Ok(connector) = serde_json::from_value::<Connector>(value) {
            if valid_name(&connector.name) {
                out.push(connector);
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn report(data_dir: &Path) -> Value {
    let rows: Vec<Value> = list(data_dir)
        .into_iter()
        .map(|connector| {
            let path = resolve_command(&connector.command);
            json!({
                "name": connector.name,
                "version": connector.version,
                "description": connector.description,
                "command": connector.command,
                "defaultArgs": connector.default_args,
                "skill": connector.skill,
                "prompt": connector.prompt,
                "available": path.is_some(),
                "path": path,
            })
        })
        .collect();
    json!({ "connectors": rows, "templates": templates() })
}

pub fn handle_install(data_dir: &Path, body: &[u8]) -> Response {
    let payload = match parse_json_body(body) {
        Ok(value) => value,
        Err(message) => return Response::error(400, "bad_request", message),
    };
    let Some(name) = payload
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return Response::error(400, "bad_request", "connector install requires a name");
    };
    let command = payload.get("command").and_then(Value::as_str);
    let description = payload.get("description").and_then(Value::as_str);
    let force = payload
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    match install(data_dir, name, command, description, force) {
        Ok(connector) => {
            let report = report(data_dir);
            let row = report["connectors"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["name"] == connector.name))
                .cloned()
                .unwrap_or_else(|| json!(connector));
            Response::json(201, &json!({ "connector": row }))
        }
        Err(message) if message.contains("already installed") => {
            Response::error(409, "conflict", message)
        }
        Err(message) if message.contains("connector name") => {
            Response::error(422, "unprocessable", message)
        }
        Err(message) => Response::error(422, "unprocessable", message),
    }
}

pub fn handle_remove(data_dir: &Path, name: &str) -> Response {
    match remove(data_dir, name) {
        Ok(()) => Response::json(200, &json!({ "removed": true, "name": name })),
        Err(message) if message.contains("not installed") => {
            Response::error(404, "not_found", message)
        }
        Err(message) => Response::error(422, "unprocessable", message),
    }
}

pub fn install(
    data_dir: &Path,
    name: &str,
    command_override: Option<&str>,
    description: Option<&str>,
    force: bool,
) -> Result<Connector, String> {
    if !valid_name(name) {
        return Err(format!(
            "connector name {name:?} is not ^[a-z0-9][a-z0-9._-]{{0,63}}$"
        ));
    }
    let directory = root(data_dir).join(name);
    let manifest_path = directory.join("connector.json");
    if manifest_path.exists() && !force {
        return Err(format!(
            "connector {name:?} is already installed; pass --force to replace it"
        ));
    }
    let mut connector = templates()
        .into_iter()
        .find(|item| item.name == name)
        .unwrap_or_else(|| Connector {
            name: name.to_string(),
            version: "1.0.0".into(),
            description: description.unwrap_or("Custom connector").to_string(),
            command: command_override.unwrap_or(name).to_string(),
            default_args: Vec::new(),
            skill: String::new(),
            prompt: String::new(),
        });
    if let Some(command) = command_override {
        if command.trim().is_empty() {
            return Err("--command must not be empty".into());
        }
        connector.command = command.trim().to_string();
    }
    if let Some(description) = description {
        connector.description = description.trim().to_string();
    }
    fs::create_dir_all(&directory)
        .map_err(|err| format!("create {}: {err}", directory.display()))?;
    let value =
        serde_json::to_value(&connector).map_err(|err| format!("encode connector: {err}"))?;
    write_json(&manifest_path, &value)?;
    Ok(connector)
}

pub fn remove(data_dir: &Path, name: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err(format!("invalid connector name {name:?}"));
    }
    let directory = root(data_dir).join(name);
    if !directory.is_dir() {
        return Err(format!("connector {name:?} is not installed"));
    }
    fs::remove_dir_all(&directory).map_err(|err| format!("remove {}: {err}", directory.display()))
}

/// Resolve an executable to an absolute path without running it. On Windows
/// PATHEXT suffixes are tried; elsewhere the literal name is enough.
pub fn resolve_command(command: &str) -> Option<String> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    let direct = Path::new(command);
    if direct.is_file() {
        return fs::canonicalize(direct).ok().map(|path| {
            path.to_string_lossy()
                .trim_start_matches("\\\\?\\")
                .to_string()
        });
    }
    let mut extensions: Vec<String> = vec![String::new()];
    if cfg!(windows) {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        for ext in pathext.split(';').filter(|ext| !ext.trim().is_empty()) {
            let ext = ext.trim().to_ascii_lowercase();
            if !extensions.contains(&ext) {
                extensions.push(ext);
            }
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for extension in &extensions {
            let candidate = dir.join(format!("{command}{extension}"));
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().to_string());
            }
        }
    }
    None
}

/// Run a connector with a bounded deadline. The executable is resolved first;
/// the caller's extra arguments are appended after the manifest's defaults.
pub fn run_connector(
    data_dir: &Path,
    name: &str,
    extra: &[String],
) -> Result<h_agent_exec::Result, String> {
    let connector = list(data_dir)
        .into_iter()
        .find(|item| item.name == name)
        .ok_or_else(|| format!("connector {name:?} is not installed"))?;
    let program = resolve_command(&connector.command).ok_or_else(|| {
        format!(
            "connector command {:?} was not found on PATH",
            connector.command
        )
    })?;
    let mut args = connector.default_args;
    args.extend(extra.iter().cloned());
    let command = h_agent_exec::Command::new(program)
        .args(args)
        .timeout(Duration::from_secs(60))
        .max_output_bytes(1 << 20);
    h_agent_exec::Pipe
        .run(command)
        .map_err(|err| format!("run connector: {}", err.message()))
}

pub fn run_cli(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let Some(command) = args.first().map(String::as_str) else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    };
    let mut data_dir: Option<PathBuf> = None;
    let mut json = false;
    let mut force = false;
    let mut command_override: Option<String> = None;
    let mut description: Option<String> = None;
    let mut words: Vec<String> = Vec::new();
    let mut after_terminator: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            after_terminator.extend(args[i + 1..].iter().cloned());
            break;
        }
        if let Some(value) = arg.strip_prefix("--data-dir=") {
            data_dir = Some(PathBuf::from(value));
        } else if arg == "--data-dir" {
            i += 1;
            let Some(value) = args.get(i) else {
                let _ = writeln!(stderr, "connector: --data-dir needs a value");
                return EXIT_USAGE;
            };
            data_dir = Some(PathBuf::from(value));
        } else if arg == "--json" {
            json = true;
        } else if arg == "--force" {
            force = true;
        } else if let Some(value) = arg.strip_prefix("--command=") {
            command_override = Some(value.to_string());
        } else if arg == "--command" {
            i += 1;
            let Some(value) = args.get(i) else {
                let _ = writeln!(stderr, "connector: --command needs a value");
                return EXIT_USAGE;
            };
            command_override = Some(value.clone());
        } else if let Some(value) = arg.strip_prefix("--description=") {
            description = Some(value.to_string());
        } else if arg == "--description" {
            i += 1;
            let Some(value) = args.get(i) else {
                let _ = writeln!(stderr, "connector: --description needs a value");
                return EXIT_USAGE;
            };
            description = Some(value.clone());
        } else if arg.starts_with("--") {
            let _ = writeln!(stderr, "connector: unknown flag {arg}");
            return EXIT_USAGE;
        } else {
            words.push(arg.clone());
        }
        i += 1;
    }
    let dir = match data_dir.or_else(|| crate::default_data_dir().ok()) {
        Some(dir) => dir,
        None => {
            let _ = writeln!(
                stderr,
                "connector: no data directory resolved; pass --data-dir"
            );
            return EXIT_FAILURE;
        }
    };
    match command {
        "catalog" => {
            let templates = templates();
            if json {
                let _ = writeln!(stdout, "{}", json!({ "templates": templates }));
            } else {
                for template in templates {
                    let _ = writeln!(
                        stdout,
                        "{}\t{}\t{}",
                        template.name, template.command, template.description
                    );
                }
            }
            EXIT_OK
        }
        "list" => {
            let report = report(&dir);
            if json {
                let _ = writeln!(stdout, "{report}");
            } else {
                let rows = report["connectors"].as_array().cloned().unwrap_or_default();
                if rows.is_empty() {
                    let _ = writeln!(
                        stdout,
                        "no connectors installed under {}",
                        root(&dir).display()
                    );
                }
                for row in rows {
                    let name = row["name"].as_str().unwrap_or("");
                    let command = row["command"].as_str().unwrap_or("");
                    let available = row["available"].as_bool().unwrap_or(false);
                    let path = row["path"].as_str().unwrap_or("-");
                    let _ = writeln!(
                        stdout,
                        "{name}\t{command}\t{}\t{path}",
                        if available { "available" } else { "missing" }
                    );
                }
            }
            EXIT_OK
        }
        "install" => {
            let Some(name) = words.first() else {
                let _ = writeln!(stderr, "connector install: name is required");
                return EXIT_USAGE;
            };
            match install(
                &dir,
                name,
                command_override.as_deref(),
                description.as_deref(),
                force,
            ) {
                Ok(connector) => {
                    if json {
                        let _ = writeln!(stdout, "{}", json!({ "connector": connector }));
                    } else {
                        let _ = writeln!(
                            stdout,
                            "installed connector {} -> {}",
                            connector.name,
                            root(&dir).join(&connector.name).display()
                        );
                    }
                    EXIT_OK
                }
                Err(message) => {
                    let _ = writeln!(stderr, "connector install: {message}");
                    EXIT_FAILURE
                }
            }
        }
        "remove" => {
            let Some(name) = words.first() else {
                let _ = writeln!(stderr, "connector remove: name is required");
                return EXIT_USAGE;
            };
            match remove(&dir, name) {
                Ok(()) => {
                    let _ = writeln!(stdout, "removed connector {name}");
                    EXIT_OK
                }
                Err(message) => {
                    let _ = writeln!(stderr, "connector remove: {message}");
                    EXIT_FAILURE
                }
            }
        }
        "check" => {
            let rows: Vec<Connector> = match words.first() {
                Some(name) => match list(&dir).into_iter().find(|item| &item.name == name) {
                    Some(connector) => vec![connector],
                    None => {
                        let _ = writeln!(stderr, "connector check: {name:?} is not installed");
                        return EXIT_FAILURE;
                    }
                },
                None => list(&dir),
            };
            let reports: Vec<Value> = rows
                .into_iter()
                .map(|connector| {
                    let path = resolve_command(&connector.command);
                    json!({
                        "name": connector.name,
                        "command": connector.command,
                        "available": path.is_some(),
                        "path": path,
                    })
                })
                .collect();
            if json {
                let _ = writeln!(stdout, "{}", json!({ "checks": reports }));
            } else {
                for row in &reports {
                    let _ = writeln!(
                        stdout,
                        "{}\t{}\t{}",
                        row["name"].as_str().unwrap_or(""),
                        if row["available"].as_bool().unwrap_or(false) {
                            "ok"
                        } else {
                            "missing"
                        },
                        row["path"].as_str().unwrap_or("-")
                    );
                }
            }
            if reports
                .iter()
                .all(|row| row["available"].as_bool().unwrap_or(false))
            {
                EXIT_OK
            } else {
                EXIT_FAILURE
            }
        }
        "run" => {
            let Some(name) = words.first() else {
                let _ = writeln!(stderr, "connector run: name is required");
                return EXIT_USAGE;
            };
            let mut extra: Vec<String> = words.iter().skip(1).cloned().collect();
            extra.extend(after_terminator);
            match run_connector(&dir, name, &extra) {
                Ok(result) => {
                    let _ = stdout.write_all(&result.stdout);
                    let _ = stderr.write_all(&result.stderr);
                    if result.exit_code == 0 {
                        EXIT_OK
                    } else {
                        EXIT_FAILURE
                    }
                }
                Err(message) => {
                    let _ = writeln!(stderr, "connector run: {message}");
                    EXIT_FAILURE
                }
            }
        }
        other => {
            let _ = writeln!(stderr, "connector: unknown command {other:?}\n\n{USAGE}");
            EXIT_USAGE
        }
    }
}

/// Small helper used by tests and by the install wizard: create a random
/// connector manifest name suffix without colliding with an existing install.
#[allow(dead_code)]
pub fn unique_connector_name(prefix: &str) -> String {
    let suffix = random_token(4).unwrap_or_else(|_| "00000000".into());
    format!("{prefix}-{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "h-agent-connector-{tag}-{}-{}",
            std::process::id(),
            random_token(4).unwrap_or_else(|_| "test".into())
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp dir");
        path
    }

    #[test]
    fn install_list_check_and_remove_round_trip() {
        let dir = temp_dir("roundtrip");
        let installed = install(&dir, "feishu", Some("cmd"), Some("demo"), false).expect("install");
        assert_eq!(installed.command, "cmd");
        assert_eq!(list(&dir).len(), 1);
        assert!(resolve_command("cmd").is_some() || cfg!(not(windows)));
        assert!(install(&dir, "feishu", None, None, false).is_err());
        assert!(install(&dir, "feishu", None, None, true).is_ok());
        let report = report(&dir);
        assert_eq!(report["connectors"].as_array().map(Vec::len), Some(1));
        assert!(report["connectors"][0].get("secret").is_none());
        remove(&dir, "feishu").expect("remove");
        assert!(list(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_names_and_unknown_connectors_are_refused() {
        let dir = temp_dir("names");
        assert!(install(&dir, "../evil", None, None, false).is_err());
        assert!(run_connector(&dir, "missing", &[]).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn catalog_exposes_the_builtin_templates() {
        let names: Vec<String> = templates().into_iter().map(|item| item.name).collect();
        assert!(names.contains(&"feishu".to_string()));
        assert!(names.contains(&"gitlab".to_string()));
    }
}
