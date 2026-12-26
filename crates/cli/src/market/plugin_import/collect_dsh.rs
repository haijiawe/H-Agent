//! DSH/Cordis runtime and client bundle resolution.

use super::*;

pub(super) fn collect_dsh_runtime(
    source: &Path,
    package: Option<&Value>,
    plan: &mut Plan,
) -> Result<(), String> {
    let Some(package) = package else {
        plan.partial = true;
        plan.warnings.push(
            "DSH package has no package.json; only declarative assets were imported".to_string(),
        );
        return Ok(());
    };
    let package_name = package
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let Some(dsh) = package.get("dsh") else {
        plan.partial = true;
        plan.warnings.push(
            "DSH package has no `dsh` manifest field; only declarative assets were imported"
                .to_string(),
        );
        return Ok(());
    };
    let mut docs: Vec<(String, Value)> = Vec::new();
    let mut direct: Vec<(String, String)> = Vec::new();
    match dsh.get("bundle") {
        Some(Value::Object(bundle)) => {
            if let Some(patch) = bundle.get("patch") {
                collect_patch_docs(source, "dsh.bundle.patch", patch, &mut docs, plan)?;
            } else if let Some(entry) = bundle
                .get("entry")
                .or_else(|| bundle.get("main"))
                .and_then(Value::as_str)
            {
                direct.push((package_name.clone(), entry.to_string()));
            } else {
                plan.warnings
                    .push("DSH `dsh.bundle` has neither `patch` nor `entry`; skipped".to_string());
            }
        }
        Some(Value::String(text)) => {
            let lower = text.to_ascii_lowercase();
            if lower.ends_with(".yml") || lower.ends_with(".yaml") {
                collect_patch_docs(
                    source,
                    "dsh.bundle",
                    &Value::String(text.clone()),
                    &mut docs,
                    plan,
                )?;
            } else {
                direct.push((package_name.clone(), text.clone()));
            }
        }
        Some(Value::Array(items)) => {
            let patch = Value::Array(items.clone());
            collect_patch_docs(source, "dsh.bundle", &patch, &mut docs, plan)?;
        }
        _ => {}
    }
    if let Some(server) = dsh.get("server").and_then(Value::as_str) {
        direct.push((format!("{package_name}-server"), server.to_string()));
    }
    if let Some(client) = dsh.get("client") {
        let client_package_name = if package_name.is_empty() {
            "dsh-client".to_string()
        } else {
            package_name.clone()
        };
        match resolve_dsh_client_bundle(source, package, client, plan) {
            Ok(Some((relative, sidecars))) => {
                plan.dsh_client = Some(DshClientPlan {
                    package_name: client_package_name,
                    relative,
                    sidecars,
                });
            }
            Ok(None) => {}
            Err(reason) => {
                plan.partial = true;
                plan.warnings
                    .push(format!("DSH client bundle was not imported: {reason}"));
            }
        }
    }
    if let Some(patch) = dsh.get("patch") {
        collect_patch_docs(source, "dsh.patch", patch, &mut docs, plan)?;
    }

    let mut entries: Vec<DshRuntimeEntry> = Vec::new();
    let mut disabled: BTreeSet<String> = BTreeSet::new();
    let mut counter = 0usize;
    for (label, document) in &docs {
        apply_dsh_patch_document(
            source,
            package,
            &package_name,
            label,
            document,
            &mut entries,
            &mut disabled,
            &mut counter,
            plan,
        );
    }
    for (id, spec) in direct {
        if disabled.contains(&id) {
            continue;
        }
        match resolve_dsh_module(source, package, &package_name, &spec) {
            Ok(path) => push_dsh_entry(
                source,
                DshRuntimeEntry {
                    id: if id.is_empty() {
                        format!("entry-{}", entries.len() + 1)
                    } else {
                        id
                    },
                    path,
                    config: json!({}),
                    disabled: None,
                },
                &mut entries,
                plan,
            ),
            Err(reason) => {
                plan.partial = true;
                plan.warnings.push(format!(
                    "DSH runtime entry {spec:?} was not imported: {reason}"
                ));
            }
        }
    }
    if entries.is_empty() {
        if plan.dsh_client.is_none() {
            if plan.skills.is_empty()
                && plan.mcp.is_empty()
                && plan.hooks.is_empty()
                && plan.context.is_none()
                && plan.commands.is_empty()
            {
                return Ok(());
            }
            plan.partial = true;
            plan.warnings.push(
                "DSH/Cordis bundle has no loadable runtime module entry that could be adapted; \
             only declarative assets were imported"
                    .to_string(),
            );
        }
    } else {
        plan.dsh_runtime = entries;
    }
    Ok(())
}

pub(super) fn collect_patch_docs(
    source: &Path,
    label: &str,
    value: &Value,
    docs: &mut Vec<(String, Value)>,
    plan: &mut Plan,
) -> Result<(), String> {
    match value {
        Value::String(relative) => {
            let candidate = source.join(relative);
            let Ok(relative_confined) = confined_relative(source, &candidate) else {
                plan.partial = true;
                plan.warnings.push(format!(
                    "DSH patch path {relative:?} escapes the plugin directory; skipped"
                ));
                return Ok(());
            };
            let path = source.join(relative_confined);
            match fs::read_to_string(&path) {
                Ok(text) => match parse_yaml_subset(&text) {
                    Ok(document) => docs.push((relative.clone(), document)),
                    Err(reason) => {
                        plan.partial = true;
                        plan.skipped.push(format!(
                            "DSH patch {relative} could not be parsed: {reason}; skipped"
                        ));
                    }
                },
                Err(_) => {
                    plan.partial = true;
                    plan.warnings.push(format!(
                        "DSH {label} patch {relative:?} does not exist; skipped"
                    ));
                }
            }
        }
        Value::Array(items) => {
            let all_strings = items.iter().all(Value::is_string);
            if all_strings {
                for item in items {
                    collect_patch_docs(source, label, item, docs, plan)?;
                }
            } else {
                docs.push((label.to_string(), Value::Array(items.clone())));
            }
        }
        Value::Object(_) => docs.push((label.to_string(), value.clone())),
        _ => {
            plan.partial = true;
            plan.warnings
                .push(format!("DSH {label} has an unsupported value; skipped"));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_dsh_patch_document(
    source: &Path,
    package: &Value,
    package_name: &str,
    label: &str,
    document: &Value,
    entries: &mut Vec<DshRuntimeEntry>,
    disabled: &mut BTreeSet<String>,
    counter: &mut usize,
    plan: &mut Plan,
) {
    let operations: Vec<&Value> = match document {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![document],
        _ => {
            plan.partial = true;
            plan.skipped.push(format!(
                "DSH patch {label} is not a sequence or map; skipped"
            ));
            return;
        }
    };
    for operation in operations {
        let Some(object) = operation.as_object() else {
            continue;
        };
        if let Some(insert) = object.get("insert") {
            let rows: Vec<&Value> = match insert {
                Value::Array(items) => items.iter().collect(),
                Value::Object(_) => vec![insert],
                _ => Vec::new(),
            };
            for row in rows {
                process_dsh_row(
                    source,
                    package,
                    package_name,
                    label,
                    row,
                    entries,
                    disabled,
                    counter,
                    plan,
                );
            }
            continue;
        }
        if let Some(disable) = object.get("disable").or_else(|| object.get("remove")) {
            for id in string_list(Some(disable)) {
                disabled.insert(id.clone());
                entries.retain(|entry| entry.id != id);
            }
            continue;
        }
        if object.contains_key("name") {
            process_dsh_row(
                source,
                package,
                package_name,
                label,
                operation,
                entries,
                disabled,
                counter,
                plan,
            );
        } else if !object.contains_key("id") {
            let known = object
                .keys()
                .any(|key| matches!(key.as_str(), "insert" | "disable" | "remove"));
            if !known && !object.is_empty() {
                plan.partial = true;
                plan.warnings.push(format!(
                    "DSH patch {label} has an unsupported operation ({}); skipped",
                    object.keys().cloned().collect::<Vec<_>>().join(", ")
                ));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn process_dsh_row(
    source: &Path,
    package: &Value,
    package_name: &str,
    label: &str,
    row: &Value,
    entries: &mut Vec<DshRuntimeEntry>,
    disabled: &mut BTreeSet<String>,
    counter: &mut usize,
    plan: &mut Plan,
) {
    let Some(object) = row.as_object() else {
        if let Some(spec) = row.as_str() {
            *counter += 1;
            let id = format!("entry-{}", *counter);
            match resolve_dsh_module(source, package, package_name, spec) {
                Ok(path) => push_dsh_entry(
                    source,
                    DshRuntimeEntry {
                        id,
                        path,
                        config: json!({}),
                        disabled: None,
                    },
                    entries,
                    plan,
                ),
                Err(reason) => {
                    plan.partial = true;
                    plan.warnings.push(format!(
                        "DSH runtime entry {spec:?} was not imported: {reason}"
                    ));
                }
            }
        }
        return;
    };
    *counter += 1;
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("entry-{}", *counter));
    let mut dynamic_disabled = None;
    if let Some(value) = object.get("disabled") {
        match value {
            Value::Bool(true) => {
                // Static disable: drop any earlier definition so a later
                // re-enable can insert the row again.
                disabled.insert(id.clone());
                entries.retain(|entry| entry.id != id);
                return;
            }
            Value::Bool(false) | Value::Null => {
                disabled.remove(&id);
            }
            _ => {
                // Dynamic/non-boolean `disabled` (for example `!!js ...` or a
                // `!!js/function`). Keep the row and let the runtime evaluate
                // it in the plugin context before mounting.
                disabled.remove(&id);
                dynamic_disabled = Some(value.clone());
            }
        }
    }
    let Some(spec) = object.get("name").and_then(Value::as_str) else {
        plan.skipped.push(format!(
            "DSH runtime entry {id:?} in {label} has no `name`; skipped"
        ));
        return;
    };
    let mut config = object.get("config").cloned().unwrap_or_else(|| json!({}));
    if config.is_null() {
        config = json!({});
    }
    match resolve_dsh_module(source, package, package_name, spec) {
        Ok(path) => {
            disabled.remove(&id);
            let entry = DshRuntimeEntry {
                id: id.clone(),
                path,
                config,
                disabled: dynamic_disabled,
            };
            push_dsh_entry(source, entry, entries, plan);
        }
        Err(reason) => {
            plan.partial = true;
            plan.warnings.push(format!(
                "DSH runtime entry {id:?} ({spec:?}) was not imported: {reason}"
            ));
        }
    }
}

pub(super) fn push_dsh_entry(
    source: &Path,
    entry: DshRuntimeEntry,
    entries: &mut Vec<DshRuntimeEntry>,
    plan: &mut Plan,
) {
    let _ = source;
    if entries.iter().any(|existing| existing.id == entry.id) {
        plan.warnings.push(format!(
            "DSH runtime entry id {:?} appeared more than once; the later definition replaces the earlier one",
            entry.id
        ));
        entries.retain(|existing| existing.id != entry.id);
    }
    entries.push(entry);
}

pub(super) fn exports_subpath_entry(exports: &Value, subpath: &str) -> Option<String> {
    let map = exports.as_object()?;
    let target = map.get(subpath)?;
    exports_entry(target)
}

pub(super) fn collect_dsh_client_sidecars(
    source: &Path,
    bundle: &Path,
    plan: &mut Plan,
) -> Vec<String> {
    const MAX_SIDECARS: usize = 512;
    const MAX_SIDECAR_BYTES: u64 = 32 << 20;
    let Some(directory) = bundle.parent() else {
        return Vec::new();
    };
    let mut stack = vec![directory.to_path_buf()];
    let mut files = Vec::new();
    let mut total = 0u64;
    let mut truncated = false;
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name == "node_modules" || name == ".git" || name.starts_with('.') {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if path == bundle || name == "h-agent-dsh-bundle.js" || name == "h-agent-dsh-client.js"
            {
                continue;
            }
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if !matches!(
                extension.as_str(),
                "js" | "mjs"
                    | "cjs"
                    | "css"
                    | "json"
                    | "wasm"
                    | "woff"
                    | "woff2"
                    | "ttf"
                    | "otf"
                    | "eot"
                    | "png"
                    | "jpg"
                    | "jpeg"
                    | "gif"
                    | "svg"
                    | "webp"
                    | "ico"
                    | "avif"
                    | "bmp"
                    | "mp3"
                    | "mp4"
                    | "webm"
            ) {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.len() > crate::periphery::ui_plugins::MAX_ASSET_BYTES {
                plan.partial = true;
                plan.warnings.push(format!(
                    "DSH client sidecar {:?} is {} bytes, larger than the {} byte client asset limit; it was not copied",
                    path.strip_prefix(source).unwrap_or(&path),
                    metadata.len(),
                    crate::periphery::ui_plugins::MAX_ASSET_BYTES
                ));
                continue;
            }
            if files.len() >= MAX_SIDECARS
                || total.saturating_add(metadata.len()) > MAX_SIDECAR_BYTES
            {
                truncated = true;
                break;
            }
            let Ok(relative) = path.strip_prefix(directory) else {
                continue;
            };
            files.push(relative.to_string_lossy().replace('\\', "/"));
            total = total.saturating_add(metadata.len());
        }
        if truncated {
            break;
        }
    }
    if truncated {
        plan.partial = true;
        plan.warnings.push(format!(
            "DSH client sidecar tree was truncated at {} files / {} bytes; some lazy chunks or assets may be missing",
            MAX_SIDECARS, MAX_SIDECAR_BYTES
        ));
    }
    files.sort();
    files
}

pub(super) fn resolve_dsh_client_bundle(
    source: &Path,
    package: &Value,
    client: &Value,
    plan: &mut Plan,
) -> Result<Option<(String, Vec<String>)>, String> {
    let mut candidate: Option<String> = None;
    if let Some(text) = client.as_str() {
        candidate = Some(text.trim().to_string());
    } else if let Some(object) = client.as_object() {
        if let Some(platform) = object.get("platform").and_then(Value::as_str) {
            let lower = platform.to_ascii_lowercase();
            if !matches!(lower.as_str(), "web" | "browser" | "universal") {
                plan.partial = true;
                plan.warnings.push(format!(
                    "DSH client platform {platform:?} is not web; browser UI was not imported"
                ));
                return Ok(None);
            }
        }
        if let Some(path) = object
            .get("entry")
            .or_else(|| object.get("main"))
            .and_then(Value::as_str)
        {
            if !path.trim().is_empty() {
                candidate = Some(path.trim().to_string());
            }
        }
    }
    if candidate.is_none() {
        candidate = package
            .get("exports")
            .and_then(|exports| exports_subpath_entry(exports, "./client"));
    }
    let Some(spec) = candidate.filter(|value| !value.trim().is_empty()) else {
        return Err(
            "package.json declares `dsh.client` but has no `exports[\"./client\"]` entry"
                .to_string(),
        );
    };
    let candidate_path = source.join(&spec);
    let relative = confined_relative(source, &candidate_path)
        .map_err(|_| format!("DSH client entry {spec:?} escapes the plugin directory"))?;
    let full = source.join(&relative);
    let file = resolve_file_candidate(&full)
        .ok_or_else(|| format!("DSH client bundle {spec:?} does not exist"))?;
    let canonical = file
        .canonicalize()
        .map_err(|err| format!("cannot resolve DSH client bundle {spec:?}: {err}"))?;
    if !canonical.starts_with(source) {
        return Err(format!(
            "DSH client bundle {spec:?} resolves outside the plugin directory"
        ));
    }
    let relative = canonical
        .strip_prefix(source)
        .map_err(|_| format!("DSH client bundle {spec:?} resolves outside the plugin directory"))?
        .to_string_lossy()
        .replace('\\', "/");
    if let Ok(metadata) = fs::metadata(&canonical) {
        if metadata.len() > crate::periphery::ui_plugins::MAX_ASSET_BYTES {
            plan.partial = true;
            plan.warnings.push(format!(
                "DSH client bundle {relative:?} is {} bytes, larger than the {} byte client asset limit; browser UI was not imported",
                metadata.len(),
                crate::periphery::ui_plugins::MAX_ASSET_BYTES
            ));
            return Ok(None);
        }
    }
    let sidecars = collect_dsh_client_sidecars(source, &canonical, plan);
    Ok(Some((relative, sidecars)))
}
pub(super) fn resolve_dsh_module(
    source: &Path,
    package: &Value,
    package_name: &str,
    spec: &str,
) -> Result<String, String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("empty module name".to_string());
    }
    if spec.starts_with('.') || Path::new(spec).is_absolute() {
        let candidate = source.join(spec);
        let relative = confined_relative(source, &candidate)
            .map_err(|_| "relative module path escapes the plugin directory".to_string())?;
        let full = source.join(&relative);
        let file = resolve_file_candidate(&full)
            .ok_or_else(|| format!("module file {spec:?} does not exist"))?;
        let canonical = file
            .canonicalize()
            .map_err(|err| format!("cannot resolve {spec:?}: {err}"))?;
        if !canonical.starts_with(source) {
            return Err(format!(
                "module {spec:?} resolves outside the plugin directory"
            ));
        }
        let relative = canonical
            .strip_prefix(source)
            .map_err(|_| format!("module {spec:?} resolves outside the plugin directory"))?;
        return Ok(relative.to_string_lossy().replace('\\', "/"));
    }
    if spec == package_name || package_name.is_empty() {
        let file = package_entry_file(source, package)
            .ok_or_else(|| format!("package entry for {spec:?} could not be found"))?;
        let canonical = file
            .canonicalize()
            .map_err(|err| format!("cannot resolve package entry: {err}"))?;
        if !canonical.starts_with(source) {
            return Err("package entry resolves outside the plugin directory".to_string());
        }
        let relative = canonical
            .strip_prefix(source)
            .map_err(|_| "package entry resolves outside the plugin directory".to_string())?;
        return Ok(relative.to_string_lossy().replace('\\', "/"));
    }
    // A bundled dependency: resolve from the plugin's own node_modules only.
    let dep_dir = source.join("node_modules").join(spec);
    let dep_package_path = dep_dir.join("package.json");
    let dep_package = match read_json_file(&dep_package_path)? {
        Some(package) => package,
        None => {
            if let Some((_, relative)) = DSH_BUILTIN_HOST_MODULES
                .iter()
                .find(|(name, _)| *name == spec)
            {
                return Ok((*relative).to_string());
            }
            return Err(format!("module {spec:?} is not bundled under node_modules"));
        }
    };
    let file = package_entry_file(&dep_dir, &dep_package)
        .ok_or_else(|| format!("module {spec:?} has no resolvable entry file"))?;
    let canonical = file
        .canonicalize()
        .map_err(|err| format!("cannot resolve bundled module {spec:?}: {err}"))?;
    if !canonical.starts_with(source) {
        return Err(format!(
            "bundled module {spec:?} resolves outside the plugin directory"
        ));
    }
    let relative = canonical
        .strip_prefix(source)
        .map_err(|_| format!("bundled module {spec:?} resolves outside the plugin directory"))?;
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

pub(super) fn package_entry_file(package_dir: &Path, package: &Value) -> Option<PathBuf> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(exports) = package.get("exports") {
        if let Some(target) = exports_entry(exports) {
            candidates.push(target);
        }
    }
    for field in ["module", "main"] {
        if let Some(target) = package.get(field).and_then(Value::as_str) {
            if !candidates.iter().any(|existing| existing == target) {
                candidates.push(target.to_string());
            }
        }
    }
    for candidate in candidates {
        let path = package_dir.join(candidate);
        if let Some(file) = resolve_file_candidate(&path) {
            return Some(file);
        }
    }
    for fallback in [
        "index.js",
        "index.mjs",
        "index.cjs",
        "index.ts",
        "index.mts",
        "index.cts",
        "index.tsx",
    ] {
        let path = package_dir.join(fallback);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

pub(super) fn exports_entry(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => items.iter().find_map(exports_entry),
        Value::Object(map) => {
            if let Some(dot) = map.get(".") {
                if let Some(target) = exports_entry(dot) {
                    return Some(target);
                }
            }
            for key in ["import", "node", "default", "require", "module"] {
                if let Some(target) = map.get(key).and_then(exports_entry) {
                    return Some(target);
                }
            }
            None
        }
        _ => None,
    }
}

pub(super) fn resolve_file_candidate(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    if path.is_dir() {
        let package_path = path.join("package.json");
        if let Ok(Some(value)) = read_json_file(&package_path) {
            if let Some(file) = package_entry_file(path, &value) {
                return Some(file);
            }
        }
        for fallback in [
            "index.js",
            "index.mjs",
            "index.cjs",
            "index.ts",
            "index.mts",
            "index.cts",
            "index.tsx",
        ] {
            let candidate = path.join(fallback);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        return None;
    }
    let raw = path.as_os_str();
    for extension in ["js", "mjs", "cjs", "ts", "mts", "cts", "tsx"] {
        let mut candidate = raw.to_os_string();
        candidate.push(".");
        candidate.push(extension);
        let candidate = PathBuf::from(candidate);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
