//! `haijiawe config`: read the effective config and write one key.
//!
//! The file is JSON, but the command is deliberately smaller than a JSON editor:
//! `get` reads the value the process would actually use (defaults included),
//! `set` patches the on-disk document, validates it by loading a temporary copy
//! through `Config`, and only then renames it into place. Unknown keys already in
//! the file are preserved; a key the command writes must survive the round trip
//! or the write fails.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::{one_line, wants_help};

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

pub const USAGE: &str = "usage: haijiawe config <command> [flags]

Commands:
  get [key]           print the effective config, or one dotted key
  set <key> <value>   write one dotted key; value is JSON if it parses, else a string

Flags for get:
  --json              print JSON even for a string value

A dotted key walks objects; a numeric segment indexes an array:
  config get model
  config get mcp.servers.0.command
  config set model gpt-4o-mini
  config set sandbox \"workspace-write\"
  config set debug true
";

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(first) = args.first() else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    };
    match first.as_str() {
        "-h" | "--help" | "help" => {
            let _ = stdout.write_all(USAGE.as_bytes());
            EXIT_OK
        }
        "get" => run_get(&args[1..], stdout, stderr),
        "set" => run_set(&args[1..], stdout, stderr),
        other => {
            let _ = writeln!(
                stderr,
                "haijiawe config: unknown command {other:?}\n\n{USAGE}"
            );
            EXIT_USAGE
        }
    }
}

fn config_path() -> Result<PathBuf, String> {
    haijiawe_config::default_path()
        .map_err(|err| format!("resolve config path: {}", one_line(err.message())))
}

fn run_get(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let mut json = false;
    let mut key: Option<String> = None;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            other if other.starts_with('-') => {
                let _ = writeln!(
                    stderr,
                    "haijiawe config get: unknown flag {other:?}\n\n{USAGE}"
                );
                return EXIT_USAGE;
            }
            other => {
                if key.is_some() {
                    let _ = writeln!(
                        stderr,
                        "haijiawe config get: expected at most one key\n\n{USAGE}"
                    );
                    return EXIT_USAGE;
                }
                key = Some(other.to_string());
            }
        }
    }
    let path = match config_path() {
        Ok(path) => path,
        Err(message) => {
            let _ = writeln!(stderr, "haijiawe config get: {message}");
            return EXIT_FAILURE;
        }
    };
    let cfg = match haijiawe_config::Config::load(&path) {
        Ok(cfg) => cfg,
        Err(err) => {
            let _ = writeln!(stderr, "haijiawe config get: {}", one_line(err.message()));
            return EXIT_FAILURE;
        }
    };
    let root = match serde_json::to_value(&cfg) {
        Ok(root) => root,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "haijiawe config get: encode: {}",
                one_line(&err.to_string())
            );
            return EXIT_FAILURE;
        }
    };

    let Some(key) = key else {
        let text = if json {
            serde_json::to_string(&root)
        } else {
            serde_json::to_string_pretty(&root)
        };
        return match text {
            Ok(text) => write_line(stdout, stderr, "get", &text),
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "haijiawe config get: encode: {}",
                    one_line(&err.to_string())
                );
                EXIT_FAILURE
            }
        };
    };
    let segments = match split_key(&key) {
        Ok(segments) => segments,
        Err(message) => {
            let _ = writeln!(stderr, "haijiawe config get: {message}\n\n{USAGE}");
            return EXIT_USAGE;
        }
    };
    let Some(value) = lookup(&root, &segments) else {
        let _ = writeln!(stderr, "haijiawe config get: no such key {key:?}");
        return EXIT_FAILURE;
    };
    if !json {
        if let Value::String(text) = value {
            return write_line(stdout, stderr, "get", text);
        }
    }
    let text = if json {
        serde_json::to_string(value)
    } else {
        serde_json::to_string_pretty(value)
    };
    match text {
        Ok(text) => write_line(stdout, stderr, "get", &text),
        Err(err) => {
            let _ = writeln!(
                stderr,
                "haijiawe config get: encode: {}",
                one_line(&err.to_string())
            );
            EXIT_FAILURE
        }
    }
}

fn run_set(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let mut key: Option<String> = None;
    let mut value: Option<String> = None;
    let mut after_double_dash = false;
    for arg in args {
        if after_double_dash {
            if key.is_none() {
                key = Some(arg.clone());
            } else if value.is_none() {
                value = Some(arg.clone());
            } else {
                let _ = writeln!(
                    stderr,
                    "haijiawe config set: expected a key and one value\n\n{USAGE}"
                );
                return EXIT_USAGE;
            }
            continue;
        }
        match arg.as_str() {
            "--" => after_double_dash = true,
            other if other.starts_with('-') => {
                let _ = writeln!(
                    stderr,
                    "haijiawe config set: unknown flag {other:?}\n\n{USAGE}"
                );
                return EXIT_USAGE;
            }
            other => {
                if key.is_none() {
                    key = Some(other.to_string());
                } else if value.is_none() {
                    value = Some(other.to_string());
                } else {
                    let _ = writeln!(
                        stderr,
                        "haijiawe config set: expected a key and one value\n\n{USAGE}"
                    );
                    return EXIT_USAGE;
                }
            }
        }
    }
    let (Some(key), Some(raw)) = (key, value) else {
        let _ = writeln!(
            stderr,
            "haijiawe config set: needs a key and a value\n\n{USAGE}"
        );
        return EXIT_USAGE;
    };
    let segments = match split_key(&key) {
        Ok(segments) => segments,
        Err(message) => {
            let _ = writeln!(stderr, "haijiawe config set: {message}\n\n{USAGE}");
            return EXIT_USAGE;
        }
    };
    let value = serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw.clone()));
    let path = match config_path() {
        Ok(path) => path,
        Err(message) => {
            let _ = writeln!(stderr, "haijiawe config set: {message}");
            return EXIT_FAILURE;
        }
    };
    let mut root = match read_root(&path) {
        Ok(root) => root,
        Err(message) => {
            let _ = writeln!(stderr, "haijiawe config set: {message}");
            return EXIT_FAILURE;
        }
    };
    if let Err(message) = assign(&mut root, &segments, value.clone()) {
        let _ = writeln!(stderr, "haijiawe config set: {message}\n\n{USAGE}");
        return EXIT_USAGE;
    }
    // Validate the document before the rename: an unknown key must not be
    // written and then reported as a failure, because the file would already
    // have changed. The typed config ignores unknown keys, so compare the key
    // against what it actually serializes back.
    let candidate = match serde_json::from_value::<haijiawe_config::Config>(root.clone()) {
        Ok(cfg) => cfg,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "haijiawe config set: validate: {}",
                one_line(&err.to_string())
            );
            return EXIT_FAILURE;
        }
    };
    if let Err(err) = candidate.validate() {
        let _ = writeln!(
            stderr,
            "haijiawe config set: validate: {}",
            one_line(err.message())
        );
        return EXIT_FAILURE;
    }
    let effective = match serde_json::to_value(&candidate) {
        Ok(effective) => effective,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "haijiawe config set: encode: {}",
                one_line(&err.to_string())
            );
            return EXIT_FAILURE;
        }
    };
    if lookup(&effective, &segments).is_none() {
        let _ = writeln!(
            stderr,
            "haijiawe config set: {key:?} is not a key the runtime reads; nothing was written"
        );
        return EXIT_FAILURE;
    }
    let loaded = match commit(&path, &root) {
        Ok(cfg) => cfg,
        Err(message) => {
            let _ = writeln!(stderr, "haijiawe config set: {message}");
            return EXIT_FAILURE;
        }
    };
    let _ = loaded;
    let shown = serde_json::to_string(&value).unwrap_or_else(|_| raw.clone());
    write_line(stdout, stderr, "set", &format!("{key} = {shown}"))
}

fn write_line(stdout: &mut dyn Write, stderr: &mut dyn Write, command: &str, text: &str) -> i32 {
    match writeln!(stdout, "{text}") {
        Ok(()) => EXIT_OK,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "haijiawe config {command}: write: {}",
                one_line(&err.to_string())
            );
            EXIT_FAILURE
        }
    }
}

fn split_key(key: &str) -> Result<Vec<String>, String> {
    let segments: Vec<String> = key.split('.').map(str::to_string).collect();
    if segments.is_empty() || segments.iter().any(String::is_empty) {
        return Err(format!("{key:?} is not a dotted key"));
    }
    Ok(segments)
}

fn lookup<'a>(root: &'a Value, segments: &[String]) -> Option<&'a Value> {
    let mut current = root;
    for segment in segments {
        current = if let Ok(index) = segment.parse::<usize>() {
            current.as_array()?.get(index)?
        } else {
            current.as_object()?.get(segment)?
        };
    }
    Some(current)
}

fn assign(root: &mut Value, segments: &[String], value: Value) -> Result<(), String> {
    if segments.is_empty() {
        return Err("empty key".to_string());
    }
    if !root.is_object() {
        *root = Value::Object(serde_json::Map::new());
    }
    let (last, parents) = segments.split_last().expect("non-empty");
    let mut current = root;
    for segment in parents {
        if let Ok(index) = segment.parse::<usize>() {
            let array = current
                .as_array_mut()
                .ok_or_else(|| format!("{segment:?} indexes a value that is not an array"))?;
            if index >= array.len() {
                return Err(format!(
                    "index {index} is out of range for an array of {} items",
                    array.len()
                ));
            }
            current = &mut array[index];
        } else {
            let object = current.as_object_mut().ok_or_else(|| {
                format!("{segment:?} descends into a value that is not an object")
            })?;
            current = object
                .entry(segment.clone())
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
        }
    }
    if let Ok(index) = last.parse::<usize>() {
        let array = current
            .as_array_mut()
            .ok_or_else(|| format!("{last:?} indexes a value that is not an array"))?;
        if index >= array.len() {
            return Err(format!(
                "index {index} is out of range for an array of {} items",
                array.len()
            ));
        }
        array[index] = value;
        return Ok(());
    }
    let object = current
        .as_object_mut()
        .ok_or_else(|| format!("{last:?} assigns into a value that is not an object"))?;
    object.insert(last.clone(), value);
    Ok(())
}

fn read_root(path: &Path) -> Result<Value, String> {
    match fs::read_to_string(path) {
        Ok(text) => {
            serde_json::from_str(&text).map_err(|err| format!("parse {}: {err}", path.display()))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(Value::Object(serde_json::Map::new()))
        }
        Err(err) => Err(format!("read {}: {err}", path.display())),
    }
}

/// Validate the patched document through the typed config, then rename it into
/// place. The temporary file is the only thing a crash can leave behind; the
/// real path is either the old document or the new one.
fn commit(path: &Path, root: &Value) -> Result<haijiawe_config::Config, String> {
    let encoded = serde_json::to_vec_pretty(root).map_err(|err| format!("encode config: {err}"))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    let temp = temp_path(path);
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|err| format!("create {}: {err}", temp.display()))?;
        file.write_all(&encoded)
            .map_err(|err| format!("write {}: {err}", temp.display()))?;
        file.sync_all()
            .map_err(|err| format!("sync {}: {err}", temp.display()))?;
    }
    let loaded = haijiawe_config::Config::load(&temp).map_err(|err| {
        let _ = fs::remove_file(&temp);
        format!("validate {}: {}", temp.display(), one_line(err.message()))
    })?;
    if let Err(err) = loaded.validate() {
        let _ = fs::remove_file(&temp);
        return Err(format!(
            "validate {}: {}",
            temp.display(),
            one_line(err.message())
        ));
    }
    if path.exists() {
        let backup = path.with_extension("json.bak");
        fs::copy(path, &backup).map_err(|err| format!("backup {}: {err}", backup.display()))?;
    }
    fs::rename(&temp, path).map_err(|err| {
        let _ = fs::remove_file(&temp);
        format!("replace {}: {err}", path.display())
    })?;
    haijiawe_config::Config::load(path)
        .map_err(|err| format!("reload {}: {}", path.display(), one_line(err.message())))
}

fn temp_path(path: &Path) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    path.with_extension(format!("json.{}.{stamp}.tmp", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn a_scalar_is_read_through_objects_and_arrays() {
        let root = serde_json::json!({"a": {"b": [{"c": 7}]}});
        assert_eq!(
            lookup(&root, &["a".into(), "b".into(), "0".into(), "c".into()]),
            Some(&Value::from(7))
        );
    }

    #[test]
    fn setting_a_missing_object_path_creates_it() {
        let mut root = serde_json::json!({});
        assign(&mut root, &["a".into(), "b".into()], Value::from(1)).expect("assign");
        assert_eq!(
            lookup(&root, &["a".into(), "b".into()]),
            Some(&Value::from(1))
        );
    }

    #[test]
    fn an_array_index_past_the_end_is_refused() {
        let mut root = serde_json::json!({"a": [1]});
        let err = assign(&mut root, &["a".into(), "1".into()], Value::from(2)).expect_err("range");
        assert!(err.contains("out of range"), "{err}");
    }

    #[test]
    fn an_empty_key_is_a_usage_shape_not_a_root_replace() {
        assert!(split_key("").is_err());
        assert!(split_key("a..b").is_err());
        assert_eq!(split_key("mcp.servers.0.command").expect("key").len(), 4);
    }

    #[test]
    fn help_names_both_commands() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run(&args(&["--help"]), &mut out, &mut err), EXIT_OK);
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("get [key]"), "{text}");
        assert!(text.contains("set <key> <value>"), "{text}");
        assert!(err.is_empty());
    }
}
