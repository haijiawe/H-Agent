//! ESM rewriting and generated runtime shims for imported vendor plugins.

use super::*;

pub(super) fn write_dsh_client(staging: &Path, client: &DshClientPlan) -> Result<(), String> {
    let source_path = staging.join(&client.relative);
    let bytes = fs::read(&source_path)
        .map_err(|err| format!("read DSH client bundle {}: {err}", source_path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let mode = if text.contains("__ModuleLoader__") {
        "loader"
    } else if text.contains("export ")
        || text.contains("export{")
        || text.contains("export default")
        || text.contains("import ")
        || text.contains("import{")
    {
        "esm"
    } else {
        "loader"
    };
    let client_dir = staging.join("client");
    fs::create_dir_all(&client_dir)
        .map_err(|err| format!("create {}: {err}", client_dir.display()))?;
    let bundle_dir = Path::new(&client.relative)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    for sidecar in &client.sidecars {
        let source = staging.join(&bundle_dir).join(sidecar);
        let destination = client_dir.join(sidecar);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        fs::copy(&source, &destination).map_err(|err| {
            format!(
                "copy DSH client sidecar {} to {}: {err}",
                source.display(),
                destination.display()
            )
        })?;
    }
    let bundle_path = client_dir.join("h-agent-dsh-bundle.js");
    fs::write(&bundle_path, &bytes)
        .map_err(|err| format!("write {}: {err}", bundle_path.display()))?;
    if mode == "esm" {
        rewrite_dsh_esm_assets(&client_dir, &client.package_name)?;
    }
    let package_literal = serde_json::to_string(&client.package_name)
        .map_err(|err| format!("serialize DSH package name: {err}"))?;
    let mode_literal =
        serde_json::to_string(mode).map_err(|err| format!("serialize DSH client mode: {err}"))?;
    let script = DSH_CLIENT_TEMPLATE
        .replace("__HA_DSH_PACKAGE_NAME__", &package_literal)
        .replace("__HA_DSH_BUNDLE_MODE__", &mode_literal);
    let adapter = client_dir.join("h-agent-dsh-client.js");
    fs::write(&adapter, script).map_err(|err| format!("write {}: {err}", adapter.display()))
}

pub(super) fn write_vendor_shims(
    staging: &Path,
    runtime: &VendorRuntimePlan,
) -> Result<(), String> {
    if runtime.kind == "vscode" {
        let dir = staging.join("node_modules").join("vscode");
        fs::create_dir_all(&dir).map_err(|err| format!("create {}: {err}", dir.display()))?;
        let package_json = serde_json::json!({
            "name": "vscode",
            "version": "0.0.0-h-agent",
            "main": "index.cjs",
            "exports": {
                ".": {
                    "import": "./index.mjs",
                    "require": "./index.cjs",
                    "default": "./index.cjs"
                }
            }
        });
        fs::write(
            dir.join("package.json"),
            serde_json::to_vec_pretty(&package_json)
                .map_err(|err| format!("serialize vscode shim: {err}"))?,
        )
        .map_err(|err| format!("write vscode shim package.json: {err}"))?;
        fs::write(dir.join("index.cjs"), VSCODE_SHIM_CJS)
            .map_err(|err| format!("write vscode shim: {err}"))?;
        fs::write(dir.join("index.mjs"), VSCODE_SHIM_ESM)
            .map_err(|err| format!("write vscode shim ESM facade: {err}"))?;
        return Ok(());
    }
    let shims: Vec<(&str, &str)> = match runtime.kind.as_str() {
        "cline" => vec![(
            "@cline/sdk",
            r#"export function createTool(definition) {
  const tool = definition && typeof definition === "object" ? definition : {};
  if (!tool.inputSchema && tool.parameters) tool.inputSchema = tool.parameters;
  if (!tool.parameters && tool.inputSchema) tool.parameters = tool.inputSchema;
  return tool;
}
export function defineTool(definition) { return createTool(definition); }
export const types = {};
export default { createTool, defineTool, types };
"#,
        )],
        "opencode" => vec![
            (
                "@opencode/plugin",
                r#"export const Plugin = {
  define(definition) { return { ...(definition || {}), __opencodeDefine: true }; },
};
export function define(definition) { return Plugin.define(definition); }
export default { Plugin, define };
"#,
            ),
            (
                "@opencode-ai/plugin",
                r#"export const Plugin = {
  define(definition) { return { ...(definition || {}), __opencodeDefine: true }; },
};
export function define(definition) { return Plugin.define(definition); }
export default { Plugin, define };
"#,
            ),
        ],
        _ => return Ok(()),
    };
    for (package, source) in shims {
        let dir = staging.join("node_modules").join(package);
        fs::create_dir_all(&dir).map_err(|err| format!("create {}: {err}", dir.display()))?;
        let package_json = serde_json::json!({
            "name": package,
            "version": "0.0.0-h-agent",
            "type": "module",
            "main": "index.mjs",
            "exports": { ".": "./index.mjs" }
        });
        fs::write(
            dir.join("package.json"),
            serde_json::to_vec_pretty(&package_json)
                .map_err(|err| format!("serialize {package} shim: {err}"))?,
        )
        .map_err(|err| format!("write {package} shim package.json: {err}"))?;
        fs::write(dir.join("index.mjs"), source)
            .map_err(|err| format!("write {package} shim: {err}"))?;
    }
    Ok(())
}

// ---- native ESM client bundles -------------------------------------------
//
// DSH's own loader bundles use `window.__ModuleLoader__` and receive a
// `require` function, so bare package names resolve through the adapter's
// module table. A plain browser ES module cannot do that: `import ... from
// "react"` asks the browser to fetch `/react`. For ESM bundles we rewrite every
// bare static/dynamic import specifier to a generated shim module that reads
// the same adapter module table at runtime. Relative chunks and assets stay
// untouched and keep resolving through their original paths.

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum JsTokenKind {
    Ident,
    String,
    Template,
    Punct,
    Regex,
}

#[derive(Clone, Copy)]
pub(super) struct JsToken {
    kind: JsTokenKind,
    start: usize,
    end: usize,
}

pub(super) fn js_word_allows_regex(word: &str) -> bool {
    matches!(
        word,
        "return"
            | "throw"
            | "case"
            | "delete"
            | "void"
            | "typeof"
            | "instanceof"
            | "in"
            | "of"
            | "new"
            | "yield"
            | "await"
            | "else"
            | "do"
    )
}

pub(super) fn js_tokens(source: &str) -> Vec<JsToken> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < len {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if byte == b'/' && index + 1 < len && bytes[index + 1] == b'/' {
            index += 2;
            while index < len && bytes[index] != b'\n' && bytes[index] != b'\r' {
                index += 1;
            }
            continue;
        }
        if byte == b'/' && index + 1 < len && bytes[index + 1] == b'*' {
            index += 2;
            while index + 1 < len && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(len);
            continue;
        }
        let start = index;
        if byte == b'\'' || byte == b'"' {
            index += 1;
            while index < len {
                if bytes[index] == b'\\' {
                    index = (index + 2).min(len);
                    continue;
                }
                if bytes[index] == byte {
                    index += 1;
                    break;
                }
                index += 1;
            }
            tokens.push(JsToken {
                kind: JsTokenKind::String,
                start,
                end: index,
            });
            continue;
        }
        if byte == b'`' {
            index += 1;
            while index < len {
                if bytes[index] == b'\\' {
                    index = (index + 2).min(len);
                    continue;
                }
                if bytes[index] == b'`' {
                    index += 1;
                    break;
                }
                index += 1;
            }
            tokens.push(JsToken {
                kind: JsTokenKind::Template,
                start,
                end: index,
            });
            continue;
        }
        if byte == b'/' {
            let regex_allowed = match tokens.last() {
                None => true,
                Some(previous) => match previous.kind {
                    JsTokenKind::Ident => {
                        js_word_allows_regex(&source[previous.start..previous.end])
                    }
                    JsTokenKind::String | JsTokenKind::Template | JsTokenKind::Regex => false,
                    JsTokenKind::Punct => !matches!(
                        &source[previous.start..previous.end],
                        ")" | "]" | "++" | "--" | "."
                    ),
                },
            };
            if regex_allowed {
                index += 1;
                let mut in_class = false;
                while index < len {
                    let current = bytes[index];
                    if current == b'\\' {
                        index = (index + 2).min(len);
                        continue;
                    }
                    if current == b'[' {
                        in_class = true;
                    } else if current == b']' {
                        in_class = false;
                    } else if current == b'/' && !in_class {
                        index += 1;
                        while index < len
                            && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
                        {
                            index += 1;
                        }
                        break;
                    } else if current == b'\n' || current == b'\r' {
                        break;
                    }
                    index += 1;
                }
                tokens.push(JsToken {
                    kind: JsTokenKind::Regex,
                    start,
                    end: index,
                });
                continue;
            }
        }
        if byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$' || byte >= 0x80 {
            index += 1;
            while index < len {
                let current = bytes[index];
                if current.is_ascii_alphanumeric()
                    || current == b'_'
                    || current == b'$'
                    || current >= 0x80
                {
                    index += 1;
                } else {
                    break;
                }
            }
            tokens.push(JsToken {
                kind: JsTokenKind::Ident,
                start,
                end: index,
            });
            continue;
        }
        let width = source[index..]
            .chars()
            .next()
            .map(char::len_utf8)
            .unwrap_or(1);
        index += width;
        tokens.push(JsToken {
            kind: JsTokenKind::Punct,
            start,
            end: index,
        });
    }
    tokens
}

pub(super) fn js_string_value(source: &str, token: &JsToken) -> Option<String> {
    if token.kind != JsTokenKind::String || token.end <= token.start + 1 {
        return None;
    }
    let inner = source.get(token.start + 1..token.end - 1)?;
    Some(
        inner
            .replace("\\/", "/")
            .replace("\\\"", "\"")
            .replace("\\'", "'"),
    )
}

pub(super) fn is_bare_esm_specifier(specifier: &str) -> bool {
    let value = specifier.trim();
    if value.is_empty() || value.starts_with('.') || value.starts_with('/') {
        return false;
    }
    if value.starts_with("data:") || value.starts_with("blob:") || value.contains("://") {
        return false;
    }
    true
}

pub(super) fn esm_shim_file_name(specifier: &str) -> String {
    let mut name = String::from("m-");
    for byte in specifier.as_bytes() {
        use std::fmt::Write as _;
        let _ = write!(name, "{byte:02x}");
    }
    name.push_str(".mjs");
    name
}

pub(super) fn esm_shim_relative(from_relative: &str, specifier: &str) -> String {
    let depth = Path::new(from_relative)
        .parent()
        .map(|parent| {
            parent
                .components()
                .filter(|component| matches!(component, Component::Normal(_)))
                .count()
        })
        .unwrap_or(0);
    let mut path = String::new();
    if depth == 0 {
        path.push_str("./");
    } else {
        for _ in 0..depth {
            path.push_str("../");
        }
    }
    path.push_str("h-agent-dsh-shims/");
    path.push_str(&esm_shim_file_name(specifier));
    path
}

pub(super) fn react_namespace_exports(specifier: &str) -> &'static [&'static str] {
    match specifier {
        "react" => &[
            "Children",
            "Component",
            "Fragment",
            "Profiler",
            "PureComponent",
            "StrictMode",
            "Suspense",
            "act",
            "cloneElement",
            "createContext",
            "createElement",
            "createFactory",
            "createRef",
            "forwardRef",
            "isValidElement",
            "lazy",
            "memo",
            "startTransition",
            "use",
            "useActionState",
            "useCallback",
            "useContext",
            "useDebugValue",
            "useDeferredValue",
            "useEffect",
            "useId",
            "useImperativeHandle",
            "useInsertionEffect",
            "useLayoutEffect",
            "useMemo",
            "useOptimistic",
            "useReducer",
            "useRef",
            "useState",
            "useSyncExternalStore",
            "useTransition",
            "version",
        ],
        "react/jsx-runtime" | "react/jsx-dev-runtime" => {
            &["Fragment", "jsx", "jsxs", "jsxDEV", "createElement"]
        }
        "react-dom" => &[
            "createPortal",
            "findDOMNode",
            "flushSync",
            "render",
            "unmountComponentAtNode",
            "unstable_batchedUpdates",
            "version",
        ],
        "react-dom/client" => &["createRoot", "hydrateRoot"],
        _ => &[],
    }
}

pub(super) type EsmRequests = BTreeMap<String, BTreeSet<String>>;

pub(super) fn remember_esm_request(requests: &mut EsmRequests, specifier: &str, name: &str) {
    requests
        .entry(specifier.to_string())
        .or_default()
        .insert(name.to_string());
}

pub(super) fn remember_namespace_exports(requests: &mut EsmRequests, specifier: &str) {
    for name in react_namespace_exports(specifier) {
        remember_esm_request(requests, specifier, name);
    }
}

pub(super) fn collect_import_clause_names(
    source: &str,
    tokens: &[JsToken],
    start: usize,
    end: usize,
    requests: &mut EsmRequests,
    specifier: &str,
) {
    let mut in_braces = false;
    let mut expect_name = false;
    let mut seen_alias = false;
    let mut default_seen = false;
    let mut namespace = false;
    let mut namespace_as = false;
    let mut index = start;
    while index < end {
        let token = tokens[index];
        let text = &source[token.start..token.end];
        if token.kind == JsTokenKind::Punct && text == "{" {
            in_braces = true;
            expect_name = true;
            seen_alias = false;
        } else if token.kind == JsTokenKind::Punct && text == "}" {
            in_braces = false;
        } else if namespace && !in_braces {
            // `* as ns`: skip `as` and the namespace binding so it is not
            // mistaken for a default import.
            if token.kind == JsTokenKind::Ident && text == "as" {
                namespace_as = true;
            } else if namespace_as {
                namespace_as = false;
            }
        } else if in_braces {
            if token.kind == JsTokenKind::Punct && text == "," {
                expect_name = true;
                seen_alias = false;
            } else if token.kind == JsTokenKind::Ident {
                if text == "as" {
                    seen_alias = true;
                } else if text == "type" && expect_name {
                    // Type-only import specifier; browsers never see one in a
                    // built bundle, but skipping it keeps the parser harmless.
                } else if expect_name && !seen_alias {
                    remember_esm_request(requests, specifier, text);
                    expect_name = false;
                }
            } else if token.kind == JsTokenKind::String && expect_name {
                if let Some(name) = js_string_value(source, &token) {
                    remember_esm_request(requests, specifier, &name);
                }
                expect_name = false;
            }
        } else if token.kind == JsTokenKind::Punct && text == "*" {
            namespace = true;
        } else if token.kind == JsTokenKind::Ident {
            if text == "from" {
                break;
            }
            if !default_seen && text != "as" {
                remember_esm_request(requests, specifier, "default");
                default_seen = true;
            }
        }
        index += 1;
    }
    if namespace {
        remember_namespace_exports(requests, specifier);
        // A namespace-only import may never touch a member in the source that
        // is scanned here (or may only pass the namespace object around). Keep
        // an entry so the rewritten specifier always has a generated shim;
        // an empty set still emits the default export and avoids a dangling
        // `h-agent-dsh-shims/...` import at runtime.
        requests.entry(specifier.to_string()).or_default();
    }
}

pub(super) fn collect_export_clause_names(
    source: &str,
    tokens: &[JsToken],
    start: usize,
    end: usize,
    requests: &mut EsmRequests,
    specifier: &str,
) {
    let mut expect_name = false;
    let mut seen_alias = false;
    let mut index = start;
    while index < end {
        let token = tokens[index];
        let text = &source[token.start..token.end];
        if token.kind == JsTokenKind::Punct && (text == "{" || text == ",") {
            expect_name = true;
            seen_alias = false;
        } else if token.kind == JsTokenKind::Ident {
            if text == "as" {
                seen_alias = true;
            } else if expect_name && !seen_alias {
                remember_esm_request(requests, specifier, text);
                expect_name = false;
            }
        } else if token.kind == JsTokenKind::String && expect_name {
            if let Some(name) = js_string_value(source, &token) {
                remember_esm_request(requests, specifier, &name);
            }
            expect_name = false;
        }
        index += 1;
    }
}

pub(super) fn collect_esm_namespace_uses(
    source: &str,
    tokens: &[JsToken],
    requests: &mut EsmRequests,
) {
    // `import * as ns from 'pkg'` followed by `ns.Component` needs
    // `Component` to exist as a named export in the generated ESM shim,
    // otherwise the browser refuses to link the shim before any code runs.
    // Record the concrete member names the file actually touches.
    let mut namespaces: Vec<(String, String)> = Vec::new();
    let mut index = 0usize;
    while index + 5 < tokens.len() {
        let token = tokens[index];
        if token.kind != JsTokenKind::Ident || &source[token.start..token.end] != "import" {
            index += 1;
            continue;
        }
        let star = tokens[index + 1];
        let kw_as = tokens[index + 2];
        let binding = tokens[index + 3];
        let from = tokens[index + 4];
        let spec = tokens[index + 5];
        if star.kind == JsTokenKind::Punct
            && &source[star.start..star.end] == "*"
            && kw_as.kind == JsTokenKind::Ident
            && &source[kw_as.start..kw_as.end] == "as"
            && binding.kind == JsTokenKind::Ident
            && from.kind == JsTokenKind::Ident
            && &source[from.start..from.end] == "from"
            && spec.kind == JsTokenKind::String
        {
            if let Some(specifier) = js_string_value(source, &spec) {
                if is_bare_esm_specifier(&specifier) {
                    namespaces.push((source[binding.start..binding.end].to_string(), specifier));
                }
            }
        }
        index += 1;
    }
    if namespaces.is_empty() {
        return;
    }
    let mut index = 0usize;
    while index + 2 < tokens.len() {
        let token = tokens[index];
        if token.kind != JsTokenKind::Ident {
            index += 1;
            continue;
        }
        let name = &source[token.start..token.end];
        let Some((_, specifier)) = namespaces.iter().find(|(binding, _)| binding == name) else {
            index += 1;
            continue;
        };
        let dot = tokens[index + 1];
        let property = tokens[index + 2];
        if dot.kind == JsTokenKind::Punct && &source[dot.start..dot.end] == "." {
            if property.kind == JsTokenKind::Ident {
                remember_esm_request(requests, specifier, &source[property.start..property.end]);
            }
        } else if dot.kind == JsTokenKind::Punct
            && &source[dot.start..dot.end] == "["
            && property.kind == JsTokenKind::String
        {
            if let Some(property_name) = js_string_value(source, &property) {
                remember_esm_request(requests, specifier, &property_name);
            }
        }
        index += 1;
    }
}

pub(super) fn rewrite_esm_source(
    source: &str,
    from_relative: &str,
    requests: &mut EsmRequests,
) -> String {
    let tokens = js_tokens(source);
    collect_esm_namespace_uses(source, &tokens, requests);
    let mut replacements: Vec<(usize, usize, String)> = Vec::new();
    let mut index = 0usize;
    while index < tokens.len() {
        let token = tokens[index];
        if token.kind != JsTokenKind::Ident {
            index += 1;
            continue;
        }
        let word = &source[token.start..token.end];
        if word == "import" {
            let previous_is_dot = index > 0
                && tokens[index - 1].kind == JsTokenKind::Punct
                && &source[tokens[index - 1].start..tokens[index - 1].end] == ".";
            if previous_is_dot {
                index += 1;
                continue;
            }
            let Some(next) = tokens.get(index + 1).copied() else {
                index += 1;
                continue;
            };
            let next_text = &source[next.start..next.end];
            if next.kind == JsTokenKind::String {
                if let Some(specifier) = js_string_value(source, &next) {
                    if is_bare_esm_specifier(&specifier) {
                        remember_esm_request(requests, &specifier, "default");
                        replacements.push((
                            next.start,
                            next.end,
                            format!("\"{}\"", esm_shim_relative(from_relative, &specifier)),
                        ));
                    }
                }
                index += 1;
                continue;
            }
            if next.kind == JsTokenKind::Punct && next_text == "(" {
                if let Some(spec) = tokens.get(index + 2).copied() {
                    if spec.kind == JsTokenKind::String {
                        if let Some(specifier) = js_string_value(source, &spec) {
                            if is_bare_esm_specifier(&specifier) {
                                remember_esm_request(requests, &specifier, "default");
                                replacements.push((
                                    spec.start,
                                    spec.end,
                                    format!("\"{}\"", esm_shim_relative(from_relative, &specifier)),
                                ));
                            }
                        }
                    }
                }
                index += 1;
                continue;
            }
            if next.kind == JsTokenKind::Punct && next_text == "." {
                index += 1;
                continue;
            }
            // Static import declaration: find `from "<spec>"`.
            let mut cursor = index + 1;
            while cursor + 1 < tokens.len() {
                let candidate = tokens[cursor];
                let candidate_text = &source[candidate.start..candidate.end];
                if candidate.kind == JsTokenKind::Punct && candidate_text == ";" {
                    break;
                }
                if candidate.kind == JsTokenKind::Ident && candidate_text == "from" {
                    let spec_token = tokens[cursor + 1];
                    if spec_token.kind == JsTokenKind::String {
                        if let Some(specifier) = js_string_value(source, &spec_token) {
                            if is_bare_esm_specifier(&specifier) {
                                collect_import_clause_names(
                                    source,
                                    &tokens,
                                    index + 1,
                                    cursor,
                                    requests,
                                    &specifier,
                                );
                                replacements.push((
                                    spec_token.start,
                                    spec_token.end,
                                    format!("\"{}\"", esm_shim_relative(from_relative, &specifier)),
                                ));
                            }
                        }
                        index = cursor + 1;
                        break;
                    }
                }
                cursor += 1;
            }
            if cursor + 1 >= tokens.len() {
                index += 1;
            } else {
                index = index.max(cursor + 1);
            }
            continue;
        }
        if word == "export" {
            let Some(next) = tokens.get(index + 1).copied() else {
                break;
            };
            let next_text = &source[next.start..next.end];
            if next.kind == JsTokenKind::Punct && next_text == "{" {
                // `export { a as b } from "spec"`.
                let mut cursor = index + 2;
                let mut close = None;
                while cursor < tokens.len() {
                    let token = tokens[cursor];
                    let text = &source[token.start..token.end];
                    if token.kind == JsTokenKind::Punct && text == "}" {
                        close = Some(cursor);
                        break;
                    }
                    cursor += 1;
                }
                if let Some(close_index) = close {
                    if close_index + 2 < tokens.len() {
                        let from_token = tokens[close_index + 1];
                        let spec_token = tokens[close_index + 2];
                        if from_token.kind == JsTokenKind::Ident
                            && &source[from_token.start..from_token.end] == "from"
                            && spec_token.kind == JsTokenKind::String
                        {
                            if let Some(specifier) = js_string_value(source, &spec_token) {
                                if is_bare_esm_specifier(&specifier) {
                                    collect_export_clause_names(
                                        source,
                                        &tokens,
                                        index + 1,
                                        close_index + 1,
                                        requests,
                                        &specifier,
                                    );
                                    replacements.push((
                                        spec_token.start,
                                        spec_token.end,
                                        format!(
                                            "\"{}\"",
                                            esm_shim_relative(from_relative, &specifier)
                                        ),
                                    ));
                                }
                            }
                            index = close_index + 2;
                            continue;
                        }
                    }
                    index = close_index + 1;
                    continue;
                }
            } else if next.kind == JsTokenKind::Punct && next_text == "*" {
                let mut cursor = index + 2;
                if cursor < tokens.len()
                    && tokens[cursor].kind == JsTokenKind::Ident
                    && &source[tokens[cursor].start..tokens[cursor].end] == "as"
                {
                    cursor += 1;
                    if cursor < tokens.len() {
                        cursor += 1;
                    }
                }
                if cursor + 1 < tokens.len()
                    && tokens[cursor].kind == JsTokenKind::Ident
                    && &source[tokens[cursor].start..tokens[cursor].end] == "from"
                    && tokens[cursor + 1].kind == JsTokenKind::String
                {
                    let spec_token = tokens[cursor + 1];
                    if let Some(specifier) = js_string_value(source, &spec_token) {
                        if is_bare_esm_specifier(&specifier) {
                            remember_namespace_exports(requests, &specifier);
                            replacements.push((
                                spec_token.start,
                                spec_token.end,
                                format!("\"{}\"", esm_shim_relative(from_relative, &specifier)),
                            ));
                        }
                    }
                    index = cursor + 1;
                    continue;
                }
            }
            index += 1;
            continue;
        }
        index += 1;
    }
    if replacements.is_empty() {
        return source.to_string();
    }
    replacements.sort_by_key(|(start, _, _)| *start);
    let mut output = String::with_capacity(source.len() + 64);
    let mut cursor = 0usize;
    for (start, end, replacement) in replacements {
        if start < cursor || end > source.len() {
            continue;
        }
        output.push_str(&source[cursor..start]);
        output.push_str(&replacement);
        cursor = end;
    }
    output.push_str(&source[cursor..]);
    output
}

pub(super) fn collect_esm_asset_files(directory: &Path) -> Vec<String> {
    fn walk(root: &Path, current: &Path, files: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if entry.file_name().to_string_lossy() == "h-agent-dsh-shims" {
                    continue;
                }
                walk(root, &path, files);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if extension != "js" && extension != "mjs" {
                continue;
            }
            if let Ok(relative) = path.strip_prefix(root) {
                files.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut files = Vec::new();
    walk(directory, directory, &mut files);
    files.sort();
    files
}

pub(super) fn rewrite_dsh_esm_assets(client_dir: &Path, package_name: &str) -> Result<(), String> {
    let mut requests: EsmRequests = BTreeMap::new();
    for relative in collect_esm_asset_files(client_dir) {
        let path = client_dir.join(&relative);
        let bytes = fs::read(&path)
            .map_err(|err| format!("read DSH client asset {}: {err}", path.display()))?;
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let rewritten = rewrite_esm_source(&text, &relative, &mut requests);
        if rewritten != text {
            fs::write(&path, rewritten)
                .map_err(|err| format!("write {}: {err}", path.display()))?;
        }
    }
    if requests.is_empty() {
        return Ok(());
    }
    let shim_dir = client_dir.join("h-agent-dsh-shims");
    fs::create_dir_all(&shim_dir).map_err(|err| format!("create {}: {err}", shim_dir.display()))?;
    let package_literal = serde_json::to_string(package_name)
        .map_err(|err| format!("serialize DSH package name: {err}"))?;
    for (specifier, names) in requests {
        let spec_literal = serde_json::to_string(&specifier)
            .map_err(|err| format!("serialize module specifier: {err}"))?;
        let mut script = String::new();
        script.push_str(
            "// Generated by h-agent plugin import for a native ESM DSH client bundle.\n",
        );
        script.push_str("const __registry = globalThis.__H_AGENT_DSH_ESM_MODULES__;\n");
        script.push_str("const __resolve = __registry && typeof __registry.get === 'function' ? __registry.get(");
        script.push_str(&package_literal);
        script.push_str(") : undefined;\n");
        script.push_str("const __mod = (typeof __resolve === 'function' ? __resolve(");
        script.push_str(&spec_literal);
        script.push_str(") : undefined) || {};\n");
        let mut counter = 0usize;
        for name in names {
            if name == "default" {
                continue;
            }
            let key_literal = serde_json::to_string(&name)
                .map_err(|err| format!("serialize module export name: {err}"))?;
            let alias = format!("__ha_export_{counter}");
            counter += 1;
            script.push_str(&format!("const {alias} = __mod[{key_literal}];\n"));
            script.push_str(&format!("export {{ {alias} as {name} }};\n"));
        }
        script.push_str("export default __mod.default !== undefined ? __mod.default : __mod;\n");
        let path = shim_dir.join(esm_shim_file_name(&specifier));
        fs::write(&path, script).map_err(|err| format!("write {}: {err}", path.display()))?;
    }
    Ok(())
}

/// Make the Cordis compatibility packages resolvable without overwriting a
/// bundle's own dependencies. Node walks up from an imported module to these
/// `node_modules` directories, so the original plugin files stay untouched.
pub(super) fn write_dsh_shims(staging: &Path) -> Result<(), String> {
    let root = staging.join("node_modules");
    let files: [(&str, &str); 20] = [
        ("@deepseek-ai/dsh-tools/index.mjs", DSH_SHIM_TOOLS),
        ("@deepseek-ai/cordis/index.mjs", DSH_SHIM_CORDIS),
        ("@deepseek-ai/schemastery/index.mjs", DSH_SHIM_SCHEMASTERY),
        ("@deepseek-ai/dsh-error/index.mjs", DSH_SHIM_ERROR),
        (
            "@deepseek-ai/dsh-typert-protocol/index.mjs",
            DSH_SHIM_TYPERT_PROTOCOL,
        ),
        ("@deepseek-ai/dsh-fs-env/index.mjs", DSH_SHIM_FS_ENV),
        (
            "@deepseek-ai/dsh-fs-exec-host/index.mjs",
            DSH_SHIM_FS_EXEC_HOST,
        ),
        ("@deepseek-ai/dsh-environment/index.mjs", DSH_SHIM_ENVIRONMENT),
        (
            "@deepseek-ai/dsh-environment-ssh-config/index.mjs",
            DSH_SHIM_ENVIRONMENT_SSH_CONFIG,
        ),
        (
            "@deepseek-ai/dsh-tool-environment/index.mjs",
            DSH_SHIM_TOOL_ENVIRONMENT,
        ),
        ("@deepseek-ai/dsh-exec-host/index.mjs", DSH_SHIM_EXEC_HOST),
        (
            "@deepseek-ai/dsh-exec-host-ssh-config/index.mjs",
            DSH_SHIM_EXEC_HOST_SSH_CONFIG,
        ),
        (
            "@deepseek-ai/dsh-tool-exec-host/index.mjs",
            DSH_SHIM_TOOL_EXEC_HOST,
        ),
        (
            "@h-agent/cordis-jsx-runtime/index.mjs",
            r#"// Lightweight automatic JSX runtime for imported .tsx plugins. Uses the
// plugin's own React when it can resolve one; otherwise produces plain element
// descriptors so the module still loads in an out-of-process host that does
// not render React UI.
let runtime = null;
try {
  const mod = await import('react/jsx-runtime');
  if (mod && typeof mod.jsx === 'function') runtime = mod;
  else if (mod && mod.default && typeof mod.default.jsx === 'function') runtime = mod.default;
} catch (error) {
  runtime = null;
}
function fallback(type, props, key) {
  return { $$typeof: Symbol.for('h-agent.jsx'), type, props: props || {}, key: key === undefined ? null : key };
}
export const Fragment = runtime && runtime.Fragment ? runtime.Fragment : Symbol.for('h-agent.fragment');
export function jsx(type, props, key) {
  return runtime && typeof runtime.jsx === 'function' ? runtime.jsx(type, props, key) : fallback(type, props, key);
}
export function jsxs(type, props, key) {
  return runtime && typeof runtime.jsxs === 'function' ? runtime.jsxs(type, props, key) : fallback(type, props, key);
}
export function createElement(type, props, ...children) {
  if (runtime && typeof runtime.createElement === 'function') return runtime.createElement(type, props, ...children);
  const merged = { ...(props || {}) };
  if (children.length === 1) merged.children = children[0];
  else if (children.length > 1) merged.children = children;
  return fallback(type, merged, merged.key);
}
export default { Fragment, jsx, jsxs, createElement };
"#,
        ),
        (
            "@h-agent/cordis-jsx-runtime/jsx-runtime.mjs",
            "export { Fragment, jsx, jsxs, createElement } from './index.mjs';\nexport { jsx as jsxDEV } from './index.mjs';\n",
        ),
        (
            "@h-agent/cordis-jsx-runtime/jsx-dev-runtime.mjs",
            "export { Fragment, jsx, jsxs, createElement } from './index.mjs';\nexport { jsx as jsxDEV } from './index.mjs';\n",
        ),
        (
            "cordis/index.mjs",
            "export * from '@deepseek-ai/cordis';\nexport { default } from '@deepseek-ai/cordis';\n",
        ),
        (
            "schemastery/index.mjs",
            "export * from '@deepseek-ai/schemastery';\nexport { default } from '@deepseek-ai/schemastery';\n",
        ),
        ("@deepseek-ai/cordis/package.json", SHIM_PACKAGE_JSON),
        ("@deepseek-ai/dsh-tools/package.json", SHIM_PACKAGE_JSON),
    ];
    for (relative, body) in files {
        let path = root.join(relative);
        if path.exists() {
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        fs::write(&path, body).map_err(|err| format!("write {}: {err}", path.display()))?;
    }
    // The schema package and the two unscoped aliases need only package.json
    // when they are written; give every shim package the same ESM marker.
    for relative in [
        "@deepseek-ai/schemastery/package.json",
        "cordis/package.json",
        "schemastery/package.json",
        "@deepseek-ai/dsh-error/package.json",
        "@deepseek-ai/dsh-typert-protocol/package.json",
        "@deepseek-ai/dsh-fs-env/package.json",
        "@deepseek-ai/dsh-fs-exec-host/package.json",
        "@deepseek-ai/dsh-environment/package.json",
        "@deepseek-ai/dsh-environment-ssh-config/package.json",
        "@deepseek-ai/dsh-tool-environment/package.json",
        "@deepseek-ai/dsh-exec-host/package.json",
        "@deepseek-ai/dsh-exec-host-ssh-config/package.json",
        "@deepseek-ai/dsh-tool-exec-host/package.json",
    ] {
        let path = root.join(relative);
        if path.exists() {
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        fs::write(&path, SHIM_PACKAGE_JSON)
            .map_err(|err| format!("write {}: {err}", path.display()))?;
    }
    let jsx_package = root.join("@h-agent/cordis-jsx-runtime/package.json");
    if let Some(parent) = jsx_package.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    fs::write(&jsx_package, JSX_SHIM_PACKAGE_JSON)
        .map_err(|err| format!("write {}: {err}", jsx_package.display()))?;
    Ok(())
}

pub(super) const SHIM_PACKAGE_JSON: &str = r#"{
  "name": "h-agent-dsh-shim",
  "private": true,
  "type": "module",
  "main": "index.mjs",
  "exports": { ".": "./index.mjs" }
}
"#;

pub(super) const JSX_SHIM_PACKAGE_JSON: &str = r#"{
  "name": "@h-agent/cordis-jsx-runtime",
  "private": true,
  "type": "module",
  "main": "index.mjs",
  "exports": {
    ".": "./index.mjs",
    "./jsx-runtime": "./jsx-runtime.mjs",
    "./jsx-dev-runtime": "./jsx-dev-runtime.mjs"
  }
}
"#;
