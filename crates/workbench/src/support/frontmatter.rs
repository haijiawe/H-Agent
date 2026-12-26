//! The closed frontmatter subset a workbench pack is written in.
//!
//! Private to the crate on purpose: the pack reader is the only caller, and a
//! general YAML parser is not something this workspace wants to own. What is
//! accepted is deliberately small, and everything outside it is **refused with
//! the file name and the fix**, never skipped:
//!
//! * an opening line of exactly `---` and a later closing line of exactly `---`;
//! * `key: scalar` at column 1, one layer of matching quotes removed;
//! * `key: [a, b]`, a flow list of scalars;
//! * `key:` followed by `- item` lines at column 1, a block list of scalars;
//! * blank lines and `#` comment lines; a trailing ` #` comment after an
//!   unquoted value.
//!
//! Refused: block scalars (`|`, `>`), nested maps or lists, flow mappings,
//! anchors and tags, multiple documents, tab indentation, a stray indented line,
//! a duplicate key, a key with no value, an unclosed fence, and bytes that are
//! not UTF-8. A BOM before the fence is stripped.
//!
//! No escape sequences are interpreted inside quotes: what you typed between the
//! quotes is what the pack says. That is a limitation, and it is stated here so
//! nobody has to discover it by reading a prompt back.
//!
//! **The body is bytes.** Everything after the closing fence is returned
//! verbatim — CRLF, tabs, lines that look like fences, a missing final newline.
//! A prompt is content; normalising it would change what the model is told.

use crate::error::{Error, ErrorKind, Result};
use h_agent_markdown::frontmatter::{split_flow, unquote};

/// One frontmatter value: a scalar or a flat list of scalars. Nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Value {
    Scalar(String),
    List(Vec<String>),
}

impl Value {
    /// The scalar text, or `None` when this is a list.
    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Value::Scalar(text) => Some(text),
            Value::List(_) => None,
        }
    }

    /// The list items, or `None` when this is a scalar.
    pub(crate) fn as_list(&self) -> Option<&[String]> {
        match self {
            Value::Scalar(_) => None,
            Value::List(items) => Some(items),
        }
    }

    /// What this value is, for a refusal message that names the mismatch.
    pub(crate) fn shape(&self) -> &'static str {
        match self {
            Value::Scalar(_) => "a scalar",
            Value::List(_) => "a list",
        }
    }
}

/// A parsed pack header plus the untouched body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Frontmatter {
    fields: Vec<(String, Value)>,
    /// Everything after the closing fence, byte for byte.
    pub(crate) body: String,
}

impl Frontmatter {
    /// Look up one key.
    pub(crate) fn get(&self, key: &str) -> Option<&Value> {
        self.fields
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    /// Every key in file order, so the reader can refuse unknown ones.
    pub(crate) fn fields(&self) -> &[(String, Value)] {
        &self.fields
    }
}

/// One physical line, with the byte offsets needed to slice the body verbatim.
struct Line<'a> {
    text: &'a str,
    end: usize,
}

fn bad(source: &str, detail: String) -> Error {
    Error::new(ErrorKind::BadFrontmatter, format!("{source}: {detail}"))
}

/// Parse a pack file. `source` is the display path every refusal names.
pub(crate) fn parse(data: &[u8], source: &str) -> Result<Frontmatter> {
    let text = std::str::from_utf8(data).map_err(|_| {
        Error::new(
            ErrorKind::Unreadable,
            format!("{source}: not UTF-8; save the pack as UTF-8"),
        )
    })?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);

    let mut lines: Vec<Line<'_>> = Vec::new();
    let mut start = 0usize;
    for piece in text.split_inclusive('\n') {
        let end = start + piece.len();
        let without_lf = piece.strip_suffix('\n').unwrap_or(piece);
        let body = without_lf.strip_suffix('\r').unwrap_or(without_lf);
        lines.push(Line { text: body, end });
        start = end;
    }

    let first = lines.first().ok_or_else(|| {
        Error::new(
            ErrorKind::MissingFrontmatter,
            format!("{source}: empty file; a pack starts with a line containing only ---"),
        )
    })?;
    if first.text != "---" {
        return Err(Error::new(
            ErrorKind::MissingFrontmatter,
            format!(
                "{source}: no frontmatter fence; the first line is {:?}, and a pack starts with a line containing only ---",
                first.text
            ),
        ));
    }

    let close = lines
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, line)| line.text == "---")
        .map(|(index, _)| index)
        .ok_or_else(|| {
            bad(
                source,
                "the frontmatter fence is never closed; add a line containing only ---".to_string(),
            )
        })?;

    let fields = parse_fields(&lines, close, source)?;
    let body = text[lines[close].end..].to_string();
    Ok(Frontmatter { fields, body })
}

fn is_skippable(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.is_empty() || trimmed.starts_with('#')
}

fn parse_fields(lines: &[Line<'_>], close: usize, source: &str) -> Result<Vec<(String, Value)>> {
    let mut fields: Vec<(String, Value)> = Vec::new();
    let mut index = 1usize;
    while index < close {
        let raw = lines[index].text;
        if is_skippable(raw) {
            index += 1;
            continue;
        }
        let number = index + 1;
        if raw.starts_with('\t') {
            return Err(bad(
                source,
                format!(
                    "line {number}: tab indentation; use spaces, or write the list as key: [a, b]"
                ),
            ));
        }
        if raw.starts_with(' ') {
            return Err(bad(
                source,
                format!("line {number}: indented line outside a list; keys start at column 1"),
            ));
        }
        if raw.starts_with('-') {
            return Err(bad(
                source,
                format!("line {number}: a list item with no key above it"),
            ));
        }

        let colon = raw.find(':').ok_or_else(|| {
            bad(
                source,
                format!("line {number}: no colon; a field is written key: value"),
            )
        })?;
        let key = &raw[..colon];
        let rest = &raw[colon + 1..];
        if !valid_key(key) {
            return Err(bad(
                source,
                format!("line {number}: {key:?} is not a legal key; use lowercase letters, digits and dashes"),
            ));
        }
        if fields.iter().any(|(name, _)| name == key) {
            return Err(bad(
                source,
                format!("line {number}: duplicate key {key:?}; keep one"),
            ));
        }
        if !rest.is_empty() && !rest.starts_with(' ') {
            return Err(bad(
                source,
                format!("line {number}: missing space after the colon in {key:?}"),
            ));
        }

        let value_text = strip_comment(rest.trim());
        if value_text.is_empty() {
            let (items, next) = parse_block_list(lines, index + 1, close, source)?;
            if items.is_empty() {
                return Err(bad(
                    source,
                    format!(
                        "line {number}: {key:?} has no value; write {key}: [a, b], or {key}: [] for an empty list"
                    ),
                ));
            }
            fields.push((key.to_string(), Value::List(items)));
            index = next;
            continue;
        }

        let value = parse_inline(value_text, key, number, source)?;
        fields.push((key.to_string(), value));
        index += 1;
    }
    Ok(fields)
}

/// A trailing ` #` comment, but only outside quotes: a quoted value keeps its `#`.
fn strip_comment(text: &str) -> &str {
    if text.starts_with('"') || text.starts_with('\'') {
        return text;
    }
    match text.find(" #") {
        Some(at) => text[..at].trim_end(),
        None => text,
    }
}

fn parse_inline(text: &str, key: &str, number: usize, source: &str) -> Result<Value> {
    if text.starts_with('|') || text.starts_with('>') {
        return Err(bad(
            source,
            format!("line {number}: {key:?} uses a block scalar; write the value on one line, or put the prose in the body after the fence"),
        ));
    }
    if text.starts_with('{') {
        return Err(bad(
            source,
            format!(
                "line {number}: {key:?} uses a flow mapping; only scalars and flat lists are read"
            ),
        ));
    }
    if text.starts_with('&') || text.starts_with('*') || text.starts_with('!') {
        return Err(bad(
            source,
            format!("line {number}: {key:?} uses an anchor, alias or tag; write the value out"),
        ));
    }
    if let Some(inner) = text.strip_prefix('[') {
        let inner = inner.strip_suffix(']').ok_or_else(|| {
            bad(
                source,
                format!("line {number}: {key:?} opens a list that is never closed with ]"),
            )
        })?;
        // `[]` is an empty list, not a list holding one empty item.
        if inner.trim().is_empty() {
            return Ok(Value::List(Vec::new()));
        }
        let mut items = Vec::new();
        for piece in split_flow(inner) {
            let piece = piece.trim();
            if piece.is_empty() {
                return Err(bad(
                    source,
                    format!("line {number}: {key:?} has an empty list item"),
                ));
            }
            if piece.starts_with('[') || piece.starts_with('{') {
                return Err(bad(
                    source,
                    format!("line {number}: {key:?} nests a list or mapping; only flat scalars are read"),
                ));
            }
            items.push(unquote(piece));
        }
        return Ok(Value::List(items));
    }
    Ok(Value::Scalar(unquote(text)))
}

/// Collect `- item` lines at column 1, skipping blanks and comments.
///
/// Returns the items and the index of the first line that is not part of the
/// list, so the caller resumes there.
fn parse_block_list(
    lines: &[Line<'_>],
    mut index: usize,
    close: usize,
    source: &str,
) -> Result<(Vec<String>, usize)> {
    let mut items = Vec::new();
    while index < close {
        let raw = lines[index].text;
        if is_skippable(raw) {
            index += 1;
            continue;
        }
        let Some(item) = raw.strip_prefix('-') else {
            break;
        };
        let number = index + 1;
        if !item.starts_with(' ') {
            return Err(bad(
                source,
                format!("line {number}: missing space after the dash"),
            ));
        }
        let item = item.trim();
        if item.is_empty() {
            return Err(bad(source, format!("line {number}: empty list item")));
        }
        if item.contains(": ") || item.ends_with(':') {
            return Err(bad(
                source,
                format!("line {number}: a list item that is a mapping; only flat scalars are read"),
            ));
        }
        if item.starts_with('[') || item.starts_with('{') {
            return Err(bad(
                source,
                format!("line {number}: a nested list or mapping; only flat scalars are read"),
            ));
        }
        items.push(unquote(item));
        index += 1;
    }
    Ok((items, index))
}

/// A frontmatter key is lowercase ASCII, digits or `-`, starting with a letter.
fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(text: &str) -> Frontmatter {
        parse(text.as_bytes(), "pack.md").expect("must parse")
    }

    #[test]
    fn scalars_lists_and_body() {
        let fm = parse_ok("---\nslug: coding\nname: \"编程\"\ntools: [fs_read, exec]\ndeny:\n- nope\n---\nbody line\n");
        assert_eq!(fm.get("slug").and_then(Value::as_str), Some("coding"));
        assert_eq!(fm.get("name").and_then(Value::as_str), Some("编程"));
        assert_eq!(
            fm.get("tools").and_then(Value::as_list),
            Some(["fs_read".to_string(), "exec".to_string()].as_slice())
        );
        assert_eq!(fm.body, "body line\n");
    }

    #[test]
    fn block_list_at_column_one() {
        let fm = parse_ok("---\ntools:\n- fs_read\n- exec\n---\n");
        assert_eq!(
            fm.get("tools").and_then(Value::as_list),
            Some(["fs_read".to_string(), "exec".to_string()].as_slice())
        );
        assert_eq!(fm.body, "");
    }

    #[test]
    fn the_body_keeps_crlf_and_tabs_and_fence_lookalikes() {
        let fm = parse_ok("---\nslug: a\n---\r\nline one\r\n\tindented\r\n---\r\nno final newline");
        assert_eq!(fm.body, "line one\r\n\tindented\r\n---\r\nno final newline");
    }

    #[test]
    fn a_bom_before_the_fence_is_stripped() {
        let fm = parse_ok("\u{feff}---\nslug: a\n---\nbody");
        assert_eq!(fm.get("slug").and_then(Value::as_str), Some("a"));
        assert_eq!(fm.body, "body");
    }

    #[test]
    fn comments_and_blank_lines_are_skipped() {
        let fm = parse_ok("---\n# a comment\n\nslug: a # trailing\n---\n");
        assert_eq!(fm.get("slug").and_then(Value::as_str), Some("a"));
    }

    #[test]
    fn a_quoted_value_keeps_its_hash() {
        let fm = parse_ok("---\nname: \"a # b\"\n---\n");
        assert_eq!(fm.get("name").and_then(Value::as_str), Some("a # b"));
    }

    #[test]
    fn an_empty_flow_list_is_an_empty_list() {
        let fm = parse_ok("---\ntools: []\n---\n");
        assert_eq!(
            fm.get("tools").and_then(Value::as_list),
            Some([].as_slice())
        );
    }

    #[test]
    fn a_comma_inside_quotes_does_not_split() {
        let fm = parse_ok("---\nname: [\"a,b\", c]\n---\n");
        assert_eq!(
            fm.get("name").and_then(Value::as_list),
            Some(["a,b".to_string(), "c".to_string()].as_slice())
        );
    }

    fn refusal(text: &str) -> Error {
        parse(text.as_bytes(), "pack.md").expect_err("must refuse")
    }

    #[test]
    fn missing_fence_is_named() {
        let err = refusal("slug: a\n");
        assert_eq!(err.kind(), ErrorKind::MissingFrontmatter);
        assert!(err.message().contains("pack.md"));
        assert!(err.message().contains("no frontmatter fence"));
    }

    #[test]
    fn an_empty_file_is_missing_frontmatter() {
        assert_eq!(refusal("").kind(), ErrorKind::MissingFrontmatter);
    }

    #[test]
    fn an_unclosed_fence_is_refused() {
        let err = refusal("---\nslug: a\n");
        assert_eq!(err.kind(), ErrorKind::BadFrontmatter);
        assert!(err.message().contains("never closed"));
    }

    #[test]
    fn a_duplicate_key_is_refused() {
        let err = refusal("---\nslug: a\nslug: b\n---\n");
        assert!(err.message().contains("duplicate key"));
    }

    #[test]
    fn a_key_without_a_value_is_refused() {
        let err = refusal("---\ntools:\n---\n");
        assert!(err.message().contains("has no value"));
    }

    #[test]
    fn a_block_scalar_is_refused_with_a_fix() {
        let err = refusal("---\nname: |\n  prose\n---\n");
        assert!(err.message().contains("block scalar"));
    }

    #[test]
    fn tab_indentation_is_refused() {
        let err = refusal("---\nslug: a\n\tname: b\n---\n");
        assert!(err.message().contains("tab indentation"));
    }

    #[test]
    fn a_stray_indented_line_is_refused() {
        let err = refusal("---\nslug: a\n  name: b\n---\n");
        assert!(err.message().contains("indented line outside a list"));
    }

    #[test]
    fn a_missing_space_after_the_colon_is_refused() {
        let err = refusal("---\nslug:a\n---\n");
        assert!(err.message().contains("missing space after the colon"));
    }

    #[test]
    fn an_unclosed_flow_list_is_refused() {
        let err = refusal("---\ntools: [a, b\n---\n");
        assert!(err.message().contains("never closed with ]"));
    }

    #[test]
    fn a_nested_flow_item_is_refused() {
        let err = refusal("---\ntools: [[a]]\n---\n");
        assert!(err.message().contains("nests a list or mapping"));
    }

    #[test]
    fn a_mapping_item_in_a_block_list_is_refused() {
        let err = refusal("---\ntools:\n- name: a\n---\n");
        assert!(err.message().contains("mapping"));
    }

    #[test]
    fn a_dash_without_a_space_is_refused() {
        let err = refusal("---\ntools:\n-a\n---\n");
        assert!(err.message().contains("missing space after the dash"));
    }

    #[test]
    fn an_anchor_is_refused() {
        let err = refusal("---\nname: &anchor\n---\n");
        assert!(err.message().contains("anchor"));
    }

    #[test]
    fn invalid_utf8_is_unreadable() {
        let err = parse(b"---\nslug: \xff\n---\n", "pack.md").expect_err("must refuse");
        assert_eq!(err.kind(), ErrorKind::Unreadable);
        assert!(err.message().contains("not UTF-8"));
    }

    #[test]
    fn a_line_without_a_colon_is_refused() {
        let err = refusal("---\nslug a\n---\n");
        assert!(err.message().contains("no colon"));
    }

    #[test]
    fn an_orphan_list_item_is_refused() {
        let err = refusal("---\n- a\n---\n");
        assert!(err.message().contains("no key above it"));
    }

    #[test]
    fn value_shapes_are_named_for_messages() {
        assert_eq!(Value::Scalar("a".into()).shape(), "a scalar");
        assert_eq!(Value::List(vec![]).shape(), "a list");
        assert_eq!(Value::List(vec![]).as_str(), None);
        assert_eq!(Value::Scalar("a".into()).as_list(), None);
    }
}
