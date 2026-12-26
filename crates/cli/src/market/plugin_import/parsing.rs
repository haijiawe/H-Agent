//! Shared value resolution, frontmatter/TOML parsing and name sanitizers.

use super::*;

pub(super) struct ResolvedValue {
    pub(super) value: String,
    pub(super) leftover: String,
    pub(super) cwd_ok: bool,
}

pub(super) fn resolve_value(value: &str, installed_root: &Path) -> ResolvedValue {
    let root = installed_root.to_string_lossy().into_owned();
    let separator = if cfg!(windows) { "\\" } else { "/" };
    let mut output = value.replace("${/}", separator);
    for token in [
        "${CLAUDE_PLUGIN_ROOT}",
        "${CODEX_PLUGIN_ROOT}",
        "${DSH_PLUGIN_ROOT}",
        "${extensionPath}",
        "${PLUGIN_ROOT}",
        "$CLAUDE_PLUGIN_ROOT",
        "$CODEX_PLUGIN_ROOT",
        "${extensionPath}",
    ] {
        output = output.replace(token, &root);
    }
    // Codex/Agent Plugins placeholders are resolved relative to the package
    // root too. Unknown `${...}` expressions are not guessed: they usually name
    // interactive user_config values this importer cannot invent.
    let leftover = first_placeholder(&output);
    let cwd_ok = leftover.is_empty();
    ResolvedValue {
        value: output,
        leftover,
        cwd_ok,
    }
}

pub(super) fn first_placeholder(text: &str) -> String {
    let Some(start) = text.find("${") else {
        return String::new();
    };
    let rest = &text[start + 2..];
    let Some(end) = rest.find('}') else {
        return text[start..].to_string();
    };
    text[start..start + 2 + end + 1].to_string()
}

pub(super) fn shell_split(command: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in command.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch.is_whitespace() {
                    if !current.is_empty() {
                        parts.push(std::mem::take(&mut current));
                    }
                } else {
                    current.push(ch);
                }
            }
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

pub(super) fn split_frontmatter(text: &str) -> (BTreeMap<String, String>, String) {
    let cleaned = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    let mut fields = BTreeMap::new();
    let rest = if let Some(after) = cleaned.strip_prefix("---\n") {
        match after.find("\n---\n") {
            Some(end) => {
                let block = &after[..end];
                for line in block.lines() {
                    if let Some((key, value)) = line.split_once(':') {
                        let key = key.trim();
                        if key.is_empty() || key.starts_with('#') || key.starts_with(' ') {
                            continue;
                        }
                        fields.insert(key.to_string(), unquote(value.trim()));
                    }
                }
                after[end + "\n---\n".len()..].to_string()
            }
            None if after.ends_with("\n---") => {
                let block = &after[..after.len() - "\n---".len()];
                for line in block.lines() {
                    if let Some((key, value)) = line.split_once(':') {
                        let key = key.trim();
                        if key.is_empty() || key.starts_with('#') || key.starts_with(' ') {
                            continue;
                        }
                        fields.insert(key.to_string(), unquote(value.trim()));
                    }
                }
                String::new()
            }
            None => cleaned,
        }
    } else {
        cleaned
    };
    (fields, rest)
}

#[derive(Debug, Default)]
pub(super) struct CommandMeta {
    pub(super) argument_hint: Option<String>,
    pub(super) allowed_tools: Vec<String>,
    pub(super) model: Option<String>,
}

pub(super) fn command_tool_name(slug: &str) -> String {
    let mut name = String::from("command_");
    for ch in slug.chars() {
        if ch.is_ascii_alphanumeric() {
            name.push(ch.to_ascii_lowercase());
        } else {
            name.push('_');
        }
    }
    while name.ends_with('_') {
        name.pop();
    }
    if name == "command_" {
        name.push_str("item");
    }
    name
}

/// Read a list-valued frontmatter field (`allowed-tools: [Read, Write]`,
/// comma/space separated, or a YAML `- item` block). The plain key/value
/// frontmatter map cannot represent lists, so command/agent metadata is read
/// from the raw block without changing the parser used by ordinary skills.
pub(super) fn frontmatter_tool_list(
    text: &str,
    first: Option<&str>,
    second: Option<&str>,
) -> Vec<String> {
    let cleaned = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n");
    let Some(after) = cleaned.strip_prefix("---\n") else {
        return parse_tool_list(first.or(second).unwrap_or(""));
    };
    let block = match after.find("\n---\n") {
        Some(end) => &after[..end],
        None => match after.rfind("\n---") {
            Some(end) => &after[..end],
            None => return parse_tool_list(first.or(second).unwrap_or("")),
        },
    };
    let mut items = Vec::new();
    let mut collecting = false;
    for line in block.lines() {
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented {
            let trimmed = line.trim();
            if let Some((key, value)) = trimmed.split_once(':') {
                collecting = matches!(key.trim(), "allowed-tools" | "allowedTools");
                if collecting {
                    items.extend(parse_tool_list(value));
                }
                continue;
            }
        }
        if collecting {
            let trimmed = line.trim();
            if let Some(item) = trimmed.strip_prefix('-') {
                let item = unquote(item.trim()).trim().to_string();
                if !item.is_empty() {
                    items.push(item);
                }
            }
        }
    }
    if items.is_empty() {
        if let Some(raw) = first.or(second) {
            items = parse_tool_list(raw);
        }
    }
    let mut seen = BTreeSet::new();
    items
        .into_iter()
        .filter(|item| !item.is_empty() && seen.insert(item.clone()))
        .collect()
}

pub(super) fn parse_tool_list(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|text| text.strip_suffix(']'))
        .unwrap_or(trimmed);
    let mut items = Vec::new();
    for part in inner.split([',', '\n']) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        // Some frontmatters separate tool specs with spaces instead of commas.
        if part.contains(char::is_whitespace) && !part.contains('(') {
            for word in part.split_whitespace() {
                let item = unquote(word).trim().to_string();
                if !item.is_empty() {
                    items.push(item);
                }
            }
        } else {
            let item = unquote(part).trim().to_string();
            if !item.is_empty() {
                items.push(item);
            }
        }
    }
    items
}

pub(super) fn unquote(value: &str) -> String {
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        if (bytes[0] == b'"' && bytes[value.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[value.len() - 1] == b'\'')
        {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

pub(super) fn parse_simple_toml(text: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let normalized = text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let mut index = 0usize;
    while index < lines.len() {
        let line = lines[index].trim();
        index += 1;
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((key, raw_value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_string();
        let raw_value = raw_value.trim();
        let (triple, literal) = if raw_value.starts_with("\"\"\"") {
            (Some("\"\"\""), false)
        } else if raw_value.starts_with("'''") {
            (Some("'''"), true)
        } else {
            (None, false)
        };
        if let Some(delimiter) = triple {
            let mut body = raw_value.trim_start_matches(delimiter).to_string();
            if let Some(end) = body.find(delimiter) {
                body.truncate(end);
                fields.insert(key, if literal { body } else { unescape_toml(&body) });
                continue;
            }
            let mut collected = String::new();
            if !body.is_empty() {
                collected.push_str(&body);
                collected.push('\n');
            }
            while index < lines.len() {
                let next = lines[index];
                index += 1;
                if let Some(end) = next.find(delimiter) {
                    collected.push_str(&next[..end]);
                    break;
                }
                collected.push_str(next);
                collected.push('\n');
            }
            let value = collected
                .trim_start_matches('\n')
                .trim_end_matches('\n')
                .to_string();
            fields.insert(
                key,
                if literal {
                    value
                } else {
                    unescape_toml(&value)
                },
            );
        } else if raw_value.starts_with('"') && raw_value.ends_with('"') && raw_value.len() >= 2 {
            fields.insert(key, unescape_toml(&raw_value[1..raw_value.len() - 1]));
        } else if raw_value.starts_with('\'') && raw_value.ends_with('\'') && raw_value.len() >= 2 {
            fields.insert(key, raw_value[1..raw_value.len() - 1].to_string());
        } else {
            fields.insert(key, raw_value.to_string());
        }
    }
    fields
}

pub(super) fn unescape_toml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub(super) fn first_line_summary(body: &str, fallback: &str) -> String {
    for line in body.lines() {
        let trimmed = line.trim().trim_start_matches('#').trim();
        if !trimmed.is_empty() && !trimmed.starts_with("```") {
            return truncate_chars(trimmed, 120);
        }
    }
    fallback.to_string()
}

pub(super) fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

pub(super) fn is_simple_component(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains('\\') {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

pub(super) fn sanitize_plugin_name(raw: &str) -> String {
    let mut name = raw
        .trim()
        .trim_start_matches('@')
        .replace(['/', '\\'], "-")
        .to_ascii_lowercase();
    name = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '-'
            }
        })
        .collect();
    while name.contains("--") {
        name = name.replace("--", "-");
    }
    name = name.trim_matches(['-', '.', '_']).to_string();
    if name.is_empty() {
        return "plugin".to_string();
    }
    if name.as_bytes()[0].is_ascii_digit() || name.as_bytes()[0].is_ascii_lowercase() {
        truncate_name(&name, 64)
    } else {
        format!("p-{}", truncate_name(&name, 62))
    }
}

pub(super) fn sanitize_slug(raw: &str) -> String {
    let mut slug: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '.' || ch == '_' || ch == '-'
            {
                ch
            } else {
                '-'
            }
        })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let slug = slug.trim_matches(['-', '.', '_']).to_string();
    if slug.is_empty() {
        "item".to_string()
    } else {
        slug
    }
}

pub(super) fn truncate_name(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_string();
    }
    let cut = name[..max].trim_end_matches(['-', '.', '_']).to_string();
    if cut.is_empty() {
        "plugin".to_string()
    } else {
        cut
    }
}

pub(super) fn unique_skill_name(
    plugin: &str,
    suffix: &str,
    names: &mut BTreeSet<String>,
) -> String {
    let base = truncate_name(&format!("{plugin}-{suffix}"), 64);
    let mut candidate = base.clone();
    let mut counter = 2;
    while !names.insert(candidate.clone()) {
        let extra = format!("-{counter}");
        let prefix_len = 64usize.saturating_sub(extra.len());
        candidate = format!("{}{}", truncate_name(&base, prefix_len), extra);
        counter += 1;
    }
    candidate
}
