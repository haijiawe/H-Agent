//! Small YAML subset parser used by vendor manifest/patch readers.

use super::*;

#[derive(Debug, Clone)]
pub(super) struct YamlLine {
    indent: usize,
    text: String,
}

pub(super) fn parse_yaml_subset(text: &str) -> Result<Value, String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<YamlLine> = Vec::new();
    for raw in normalized.split('\n') {
        let stripped = strip_yaml_comment(raw).trim_end().to_string();
        let trimmed = stripped.trim();
        if trimmed.is_empty() || trimmed == "---" || trimmed == "..." {
            continue;
        }
        let indent = stripped.chars().take_while(|ch| *ch == ' ').count();
        if stripped[indent..].starts_with('\t') {
            return Err("tab indentation is not supported".to_string());
        }
        lines.push(YamlLine {
            indent,
            text: stripped[indent..].to_string(),
        });
    }
    if lines.is_empty() {
        return Ok(Value::Null);
    }
    let mut parser = YamlParser { lines, idx: 0 };
    let indent = parser.lines[0].indent;
    parser.parse_node(indent)
}

pub(super) struct YamlParser {
    lines: Vec<YamlLine>,
    idx: usize,
}

impl YamlParser {
    fn parse_node(&mut self, indent: usize) -> Result<Value, String> {
        if self.idx >= self.lines.len() {
            return Ok(Value::Null);
        }
        let current = &self.lines[self.idx];
        if current.indent != indent {
            return Err(format!(
                "unexpected indentation at YAML line {}",
                self.idx + 1
            ));
        }
        if current.text == "-" || current.text.starts_with("- ") {
            self.parse_sequence(indent)
        } else {
            self.parse_mapping(indent)
        }
    }

    fn parse_sequence(&mut self, indent: usize) -> Result<Value, String> {
        let mut items = Vec::new();
        while self.idx < self.lines.len() {
            let line = self.lines[self.idx].clone();
            if line.indent != indent || !(line.text == "-" || line.text.starts_with("- ")) {
                break;
            }
            let after_dash = &line.text[1..];
            let spaces = after_dash.chars().take_while(|ch| *ch == ' ').count();
            let rest = after_dash[spaces..].to_string();
            let item_indent = indent + 1 + spaces;
            self.idx += 1;
            if rest.is_empty() {
                if self.idx < self.lines.len() && self.lines[self.idx].indent > indent {
                    let child_indent = self.lines[self.idx].indent;
                    items.push(self.parse_node(child_indent)?);
                } else {
                    items.push(Value::Null);
                }
                continue;
            }
            if let Some((key, raw_value)) = split_yaml_key(&rest) {
                let mut map = Map::new();
                let value = self.parse_mapping_value(&raw_value, item_indent)?;
                map.insert(key, value);
                if self.idx < self.lines.len() && self.lines[self.idx].indent == item_indent {
                    let continuation = self.lines[self.idx].indent;
                    self.parse_mapping_entries(continuation, &mut map)?;
                }
                items.push(Value::Object(map));
            } else {
                items.push(parse_yaml_scalar(&rest)?);
            }
        }
        Ok(Value::Array(items))
    }

    fn parse_mapping(&mut self, indent: usize) -> Result<Value, String> {
        let mut map = Map::new();
        self.parse_mapping_entries(indent, &mut map)?;
        Ok(Value::Object(map))
    }

    fn parse_mapping_entries(
        &mut self,
        indent: usize,
        map: &mut Map<String, Value>,
    ) -> Result<(), String> {
        while self.idx < self.lines.len() {
            let line = self.lines[self.idx].clone();
            if line.indent < indent {
                break;
            }
            if line.indent > indent {
                return Err(format!(
                    "unexpected indentation at YAML line {}",
                    self.idx + 1
                ));
            }
            if line.text == "-" || line.text.starts_with("- ") {
                break;
            }
            let Some((key, raw_value)) = split_yaml_key(&line.text) else {
                return Err(format!(
                    "expected `key: value` at YAML line {}",
                    self.idx + 1
                ));
            };
            self.idx += 1;
            let value = self.parse_mapping_value(&raw_value, indent)?;
            map.insert(key, value);
        }
        Ok(())
    }

    fn parse_mapping_value(
        &mut self,
        raw_value: &str,
        parent_indent: usize,
    ) -> Result<Value, String> {
        let raw = raw_value.trim();
        if raw.is_empty() {
            if self.idx < self.lines.len() && self.lines[self.idx].indent > parent_indent {
                let child_indent = self.lines[self.idx].indent;
                return self.parse_node(child_indent);
            }
            return Ok(Value::Null);
        }
        if raw.starts_with('|') || raw.starts_with('>') {
            let folded = raw.starts_with('>');
            let mut collected: Vec<String> = Vec::new();
            let mut base_indent: Option<usize> = None;
            while self.idx < self.lines.len() && self.lines[self.idx].indent > parent_indent {
                let line = &self.lines[self.idx];
                let base = *base_indent.get_or_insert(line.indent);
                let extra = line.indent.saturating_sub(base);
                collected.push(format!("{}{}", " ".repeat(extra), line.text));
                self.idx += 1;
            }
            let text = if folded {
                collected.join(" ")
            } else {
                format!("\n{}\n", collected.join("\n"))
            };
            return Ok(Value::String(text));
        }
        parse_yaml_scalar(raw)
    }
}

pub(super) fn strip_yaml_comment(line: &str) -> String {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut out = String::with_capacity(line.len());
    let mut previous = '\0';
    for ch in line.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
            previous = ch;
            continue;
        }
        if let Some(active) = quote {
            if ch == '\\' && active == '"' {
                escaped = true;
            } else if ch == active {
                quote = None;
            }
            out.push(ch);
            previous = ch;
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            out.push(ch);
        } else if ch == '#' && (previous == '\0' || previous.is_whitespace()) {
            break;
        } else {
            out.push(ch);
        }
        previous = ch;
    }
    out
}

pub(super) fn split_yaml_key(text: &str) -> Option<(String, String)> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(active) = quote {
            if ch == '\\' && active == '"' {
                escaped = true;
            } else if ch == active {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            continue;
        }
        if ch == ':' {
            let before = text[..index].trim();
            let after = &text[index + 1..];
            if before.is_empty() {
                return None;
            }
            if after.chars().next().is_some_and(|ch| !ch.is_whitespace()) {
                continue;
            }
            let key = parse_yaml_scalar(before)
                .ok()
                .and_then(|value| match value {
                    Value::String(text) => Some(text),
                    _ => None,
                })
                .unwrap_or_else(|| before.to_string());
            return Some((key, after.trim_start().to_string()));
        }
    }
    None
}

pub(super) fn parse_yaml_scalar(raw: &str) -> Result<Value, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    if raw.starts_with("!!js") {
        return Ok(Value::String(raw.to_string()));
    }
    if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
        let inner = &raw[1..raw.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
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
        return Ok(Value::String(out));
    }
    if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 {
        return Ok(Value::String(raw[1..raw.len() - 1].replace("''", "'")));
    }
    if raw == "null" || raw == "~" || raw == "Null" || raw == "NULL" {
        return Ok(Value::Null);
    }
    if raw == "true" || raw == "True" || raw == "TRUE" {
        return Ok(Value::Bool(true));
    }
    if raw == "false" || raw == "False" || raw == "FALSE" {
        return Ok(Value::Bool(false));
    }
    if raw.starts_with('[') && raw.ends_with(']') {
        if let Ok(value) = serde_json::from_str::<Value>(raw) {
            return Ok(value);
        }
        let inner = &raw[1..raw.len() - 1];
        let mut items = Vec::new();
        if !inner.trim().is_empty() {
            for part in split_flow_parts(inner) {
                items.push(parse_yaml_scalar(part.trim())?);
            }
        }
        return Ok(Value::Array(items));
    }
    if raw.starts_with('{') && raw.ends_with('}') {
        if let Ok(value) = serde_json::from_str::<Value>(raw) {
            return Ok(value);
        }
        let inner = &raw[1..raw.len() - 1];
        let mut map = Map::new();
        if !inner.trim().is_empty() {
            for part in split_flow_parts(inner) {
                let Some((key, value)) = split_yaml_key(part.trim()) else {
                    return Err(format!("invalid YAML inline map entry {part:?}"));
                };
                map.insert(key, parse_yaml_scalar(&value)?);
            }
        }
        return Ok(Value::Object(map));
    }
    if let Ok(value) = raw.parse::<i64>() {
        return Ok(Value::Number(value.into()));
    }
    if let Ok(value) = raw.parse::<f64>() {
        if value.is_finite() && raw.contains('.') {
            if let Some(number) = serde_json::Number::from_f64(value) {
                return Ok(Value::Number(number));
            }
        }
    }
    Ok(Value::String(raw.to_string()))
}

pub(super) fn split_flow_parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(active) = quote {
            if ch == '\\' && active == '"' {
                escaped = true;
            } else if ch == active {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}
