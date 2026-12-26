//! Hook document collection and phase mapping.

use super::*;

pub(super) fn collect_hooks(
    source: &Path,
    kind: SourceKind,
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
    let mut hook_files: Vec<&str> = vec!["hooks/hooks.json"];
    if kind == SourceKind::Copilot {
        hook_files.push(".github/hooks/hooks.json");
        hook_files.push("com.github.copilot/hooks/hooks.json");
    }
    if kind == SourceKind::Cursor {
        hook_files.push(".cursor/hooks.json");
    }
    if kind == SourceKind::OpenHands {
        hook_files.push(".openhands/hooks.json");
    }
    if kind == SourceKind::GenericAgent {
        hook_files.push("hooks.json");
        hook_files.push(".agents/hooks.json");
        hook_files.push(".agent/hooks.json");
    }
    for relative in hook_files {
        let path = source.join(relative);
        if path.is_file() {
            if let Some(value) = read_json_file(&path)? {
                documents.push((relative.to_string(), value));
            }
        }
    }
    if kind == SourceKind::Kiro {
        let hooks_dir = source.join(".kiro").join("hooks");
        if hooks_dir.is_dir() {
            let mut files: Vec<PathBuf> = fs::read_dir(&hooks_dir)
                .map_err(|err| format!("read {}: {err}", hooks_dir.display()))?
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                })
                .collect();
            files.sort();
            for file in files {
                if let Some(document) = read_json_file(&file)? {
                    let converted = convert_kiro_hooks(&document);
                    if converted.as_object().is_some_and(|map| !map.is_empty()) {
                        let label = file
                            .strip_prefix(source)
                            .unwrap_or(&file)
                            .to_string_lossy()
                            .replace('\\', "/");
                        documents.push((label, converted));
                    }
                }
            }
        }
    }
    if documents.is_empty() {
        return Ok(());
    }
    let mut unsupported_events: BTreeSet<String> = BTreeSet::new();
    let mut skipped_unsupported_hooks = 0usize;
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
            let normalized_event = event.to_ascii_lowercase().replace(['_', '-', '.', ':'], "");
            let phase = match normalized_event.as_str() {
                "pretooluse" | "beforetool" | "toolcallbefore" => "before_tool",
                "posttooluse" | "aftertool" | "toolcallafter" => "after_tool",
                "userpromptsubmit" | "beforesubmitprompt" | "beforeturn" | "promptsubmit" => {
                    "before_turn"
                }
                _ => {
                    unsupported_events.insert(event.clone());
                    continue;
                }
            };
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
