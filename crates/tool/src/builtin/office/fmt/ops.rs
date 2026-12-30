//! Native DOCX merge and split.
//!
//! Both operations stay inside the package layer: merge inserts complete
//! top-level `<w:p>`/`<w:tbl>` blocks from appended documents before the base
//! document's final `<w:sectPr>`, and split partitions those same blocks into
//! separate copies of the package. Nothing is converted through a model or
//! dropped silently: appended documents with parts or references that cannot
//! be re-bound (images, headers/footers, comments, styles that differ) are
//! refused before any output is written.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{
    format_from_path, open_zip, read, tag_attrs, write_zip_bytes, OfficeError, OfficeResult,
    CODE_OFFICE_EXISTS, CODE_OFFICE_FORMAT, CODE_OFFICE_IO, CODE_OFFICE_MALFORMED,
    CODE_OFFICE_SPEC, CODE_OFFICE_UNSUPPORTED, MAX_PART_BYTES, MAX_TOTAL_XML_BYTES,
};

const MAX_SPLIT_PARTS: usize = 200;

/// Report from `merge_docx`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeSummary {
    pub path: String,
    pub format: String,
    pub bytes: u64,
    pub inputs: usize,
    pub paragraphs: usize,
    pub tables: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheets: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slides: Option<usize>,
}

/// One file produced by `split_docx`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitPart {
    pub path: String,
    pub bytes: u64,
    pub paragraphs: usize,
    pub tables: usize,
    #[serde(default)]
    pub slides: usize,
    #[serde(default)]
    pub sheets: usize,
}

/// Report from `split_docx`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitSummary {
    pub path: String,
    pub format: String,
    pub by: String,
    pub parts: Vec<SplitPart>,
}

/// How `split_docx` decides where one part ends and the next begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitMode {
    /// Start a new part at every top-level paragraph styled `HeadingN`.
    Heading(usize),
    /// Put at most this many top-level blocks in each part.
    Blocks(usize),
}

/// Parts an appended document may carry into a merge. Everything else is
/// refused before any output is written; relationships are re-bound below.
fn is_supported_appended_part(name: &str) -> bool {
    if matches!(
        name,
        "[Content_Types].xml"
            | "_rels/.rels"
            | "word/document.xml"
            | "word/styles.xml"
            | "word/_rels/document.xml.rels"
            | "word/comments.xml"
            | "word/footnotes.xml"
            | "word/endnotes.xml"
            | "word/numbering.xml"
            | "word/_rels/numbering.xml.rels"
            | "docProps/core.xml"
            | "docProps/app.xml"
    ) {
        return true;
    }
    if name.starts_with("word/media/") || name.starts_with("word/embeddings/") {
        return true;
    }
    let stem = if let Some(rest) = name.strip_prefix("word/_rels/") {
        rest.strip_suffix(".xml.rels")
    } else if let Some(rest) = name.strip_prefix("word/") {
        rest.strip_suffix(".xml")
    } else {
        None
    };
    let Some(stem) = stem else {
        return false;
    };
    ["header", "footer"].iter().any(|kind| {
        stem.strip_prefix(kind)
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit()))
    })
}

const REL_TYPE_STYLES: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles";
const REL_TYPE_HEADER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/header";
const REL_TYPE_FOOTER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer";
const REL_TYPE_IMAGE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
const REL_TYPE_HYPERLINK: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink";
const REL_TYPE_COMMENTS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments";
const REL_TYPE_FOOTNOTES: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes";
const REL_TYPE_ENDNOTES: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/endnotes";
const REL_TYPE_NUMBERING: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering";
const REL_TYPE_OLE_OBJECT: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject";
const REL_TYPE_PACKAGE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/package";

/// Raw body features that still cannot be transplanted into another document.
/// Images, hyperlinks, comments, headers/footers and differing styles are
/// re-bound by `merge_docx`; these features still need a mapping or package
/// surface it does not provide.
const APPEND_UNSUPPORTED: &[(&str, &str)] = &[
    ("r:dm=", "relationship references"),
    ("r:lo=", "relationship references"),
    ("r:qs=", "relationship references"),
    ("r:cs=", "relationship references"),
];

#[derive(Clone, Debug)]
struct Relationship {
    id: String,
    rel_type: String,
    target: String,
    mode: Option<String>,
}

fn parse_relationships(xml: &str, label: &str) -> OfficeResult<Vec<Relationship>> {
    let mut relationships = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative) = xml[cursor..].find("<Relationship") {
        let start = cursor + relative;
        let after = xml[start + "<Relationship".len()..].chars().next();
        if !after.is_some_and(|ch| ch.is_whitespace() || ch == '>') {
            cursor = start + "<Relationship".len();
            continue;
        }
        let end = find_tag_end(xml, start)?;
        let tag = &xml[start..=end];
        let attrs = tag_attrs(tag, "<Relationship");
        let id = attrs.get("Id").cloned().unwrap_or_default();
        let rel_type = attrs.get("Type").cloned().unwrap_or_default();
        let target = attrs.get("Target").cloned().unwrap_or_default();
        if id.is_empty() || rel_type.is_empty() || target.is_empty() {
            return Err(malformed(format!(
                "{label}: malformed relationship entry {tag}"
            )));
        }
        relationships.push(Relationship {
            id,
            rel_type,
            target,
            mode: attrs.get("TargetMode").cloned(),
        });
        cursor = end + 1;
    }
    Ok(relationships)
}

fn relationships_xml(relationships: &[Relationship]) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for rel in relationships {
        out.push_str(&format!(
            r#"<Relationship Id="{}" Type="{}" Target="{}""#,
            rel.id, rel.rel_type, rel.target
        ));
        if let Some(mode) = &rel.mode {
            out.push_str(&format!(r#" TargetMode="{mode}""#));
        }
        out.push_str("/>");
    }
    out.push_str("</Relationships>");
    out
}

fn target_path(base_dir: &str, target: &str, label: &str) -> OfficeResult<String> {
    let raw = target.trim_start_matches('/');
    if raw.is_empty() || raw.contains("://") {
        return Err(unsupported(format!(
            "{label}: relationship target {target:?} is not a package part"
        )));
    }
    let mut segments: Vec<&str> = if target.starts_with('/') {
        Vec::new()
    } else {
        base_dir.split('/').filter(|s| !s.is_empty()).collect()
    };
    for segment in raw.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() {
                    return Err(unsupported(format!(
                        "{label}: relationship target {target:?} escapes the package"
                    )));
                }
            }
            other => segments.push(other),
        }
    }
    Ok(segments.join("/"))
}

fn relative_target(from_dir: &str, path: &str) -> String {
    path.strip_prefix(from_dir)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(path)
        .to_string()
}

fn read_attr_values(xml: &str, attr: &str) -> Vec<String> {
    let mut values = Vec::new();
    let needle = format!("{attr}=");
    let mut cursor = 0usize;
    while let Some(relative) = xml[cursor..].find(&needle) {
        let pos = cursor + relative;
        let preceded_by_space = xml[..pos]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace);
        if !preceded_by_space {
            cursor = pos + needle.len();
            continue;
        }
        let after = &xml[pos + needle.len()..];
        let quote = after.chars().next().unwrap_or('"');
        if quote != '"' && quote != '\'' {
            cursor = pos + needle.len();
            continue;
        }
        let Some(end) = after[1..].find(quote) else {
            break;
        };
        values.push(after[1..1 + end].to_string());
        cursor = pos + needle.len() + 1 + end + 1;
    }
    values
}

fn rewrite_attrs(xml: &str, attr: &str, map: &BTreeMap<String, String>) -> String {
    if !map.iter().any(|(old, new)| old != new) {
        return xml.to_string();
    }
    let needle = format!("{attr}=");
    let mut out = String::with_capacity(xml.len());
    let mut cursor = 0usize;
    while let Some(relative) = xml[cursor..].find(&needle) {
        let pos = cursor + relative;
        let preceded_by_space = xml[..pos]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace);
        if !preceded_by_space {
            let next = pos + needle.len();
            out.push_str(&xml[cursor..next]);
            cursor = next;
            continue;
        }
        let after = &xml[pos + needle.len()..];
        let quote = after.chars().next().unwrap_or('"');
        if quote != '"' && quote != '\'' {
            let next = pos + needle.len();
            out.push_str(&xml[cursor..next]);
            cursor = next;
            continue;
        }
        let Some(end) = after[1..].find(quote) else {
            break;
        };
        let value = &after[1..1 + end];
        out.push_str(&xml[cursor..pos]);
        if let Some(new) = map.get(value).filter(|new| new.as_str() != value) {
            out.push_str(&format!("{attr}={quote}{new}{quote}"));
        } else {
            out.push_str(&xml[pos..pos + needle.len() + 1 + end + 1]);
        }
        cursor = pos + needle.len() + 1 + end + 1;
    }
    out.push_str(&xml[cursor..]);
    out
}

fn rewrite_selected_tags(
    xml: &str,
    tag_names: &[&str],
    attr: &str,
    map: &BTreeMap<String, String>,
) -> String {
    if !map.iter().any(|(old, new)| old != new) {
        return xml.to_string();
    }
    let mut out = String::with_capacity(xml.len());
    let mut cursor = 0usize;
    while let Some(relative) = xml[cursor..].find('<') {
        let start = cursor + relative;
        out.push_str(&xml[cursor..start]);
        let Some(end_rel) = xml[start..].find('>') else {
            out.push_str(&xml[start..]);
            return out;
        };
        let end = start + end_rel;
        let tag = &xml[start..=end];
        let name = tag
            .trim_start_matches('<')
            .trim_start_matches('/')
            .split(|ch: char| ch.is_whitespace() || ch == '>' || ch == '/')
            .next()
            .unwrap_or("");
        if tag_names.contains(&name) {
            out.push_str(&rewrite_attrs(tag, attr, map));
        } else {
            out.push_str(tag);
        }
        cursor = end + 1;
    }
    out.push_str(&xml[cursor..]);
    out
}

fn check_relationship_refs(xml: &str, known: &BTreeSet<String>, label: &str) -> OfficeResult<()> {
    for attr in ["r:id", "r:embed", "r:link"] {
        for value in read_attr_values(xml, attr) {
            if !known.contains(&value) {
                return Err(unsupported(format!(
                    "{label}: relationship {value:?} used by {attr} is not declared in the document relationships"
                )));
            }
        }
    }
    Ok(())
}

fn style_blocks(xml: &str, label: &str) -> OfficeResult<Vec<(String, String)>> {
    let mut blocks = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative) = xml[cursor..].find("<w:style") {
        let start = cursor + relative;
        let after = xml[start + "<w:style".len()..].chars().next();
        if !after.is_some_and(|ch| ch.is_whitespace() || ch == '>') {
            cursor = start + "<w:style".len();
            continue;
        }
        let tag_end = find_tag_end(xml, start)?;
        let tag = &xml[start..=tag_end];
        let attrs = tag_attrs(tag, "<w:style");
        let Some(id) = attrs.get("w:styleId").cloned() else {
            return Err(malformed(format!("{label}: <w:style> without w:styleId")));
        };
        let self_closing = tag.trim_end().ends_with("/>");
        let end = if self_closing {
            tag_end + 1
        } else {
            find_matching_end(xml, tag_end + 1, "w:style")?
        };
        blocks.push((id, xml[start..end].to_string()));
        cursor = end;
    }
    Ok(blocks)
}

fn style_reference_tags() -> &'static [&'static str] {
    &[
        "w:basedOn",
        "w:next",
        "w:link",
        "w:pStyle",
        "w:rStyle",
        "w:tblStyle",
        "w:numStyleLink",
        "w:styleLink",
    ]
}

#[derive(Default)]
struct StyleMerger {
    existing: BTreeMap<String, String>,
    new_blocks: Vec<String>,
    counter: usize,
}

impl StyleMerger {
    fn new(base_xml: &str) -> OfficeResult<Self> {
        let mut existing = BTreeMap::new();
        for (id, block) in style_blocks(base_xml, "base styles.xml")? {
            existing.insert(id, block);
        }
        Ok(Self {
            existing,
            new_blocks: Vec::new(),
            counter: 0,
        })
    }

    fn unique_id(&mut self, original: &str) -> String {
        loop {
            self.counter += 1;
            let candidate = format!("Merged{}_{}", self.counter, original);
            if !self.existing.contains_key(&candidate) {
                return candidate;
            }
        }
    }

    /// Add the styles of one appended document and return old-id -> output-id
    /// for every style whose id changed.
    fn merge(&mut self, xml: &str, label: &str) -> OfficeResult<BTreeMap<String, String>> {
        let blocks = style_blocks(xml, label)?;
        let mut full_map: BTreeMap<String, String> = BTreeMap::new();
        let mut changed: BTreeMap<String, String> = BTreeMap::new();
        let mut plan: Vec<(String, String, String)> = Vec::new();
        for (id, block) in blocks {
            match self.existing.get(&id) {
                Some(existing) if existing.trim() == block.trim() => {
                    full_map.insert(id.clone(), id);
                }
                Some(_) => {
                    let new_id = self.unique_id(&id);
                    full_map.insert(id.clone(), new_id.clone());
                    changed.insert(id.clone(), new_id.clone());
                    plan.push((id, new_id, block));
                }
                None => {
                    full_map.insert(id.clone(), id.clone());
                    plan.push((id.clone(), id, block));
                }
            }
        }
        for (old_id, new_id, block) in plan {
            let mut rewritten = block;
            if new_id != old_id {
                let mut rename = BTreeMap::new();
                rename.insert(old_id.clone(), new_id.clone());
                rewritten = rewrite_selected_tags(&rewritten, &["w:style"], "w:styleId", &rename);
                if let Some(name_tag) = rewritten.find("<w:name").map(|start| &rewritten[start..]) {
                    if let Some(tag_end) = name_tag.find('>') {
                        let name_tag = &name_tag[..=tag_end];
                        if let Some(old_name) = tag_attrs(name_tag, "<w:name").get("w:val") {
                            let mut name_map = BTreeMap::new();
                            name_map.insert(old_name.clone(), new_id.clone());
                            rewritten =
                                rewrite_selected_tags(&rewritten, &["w:name"], "w:val", &name_map);
                        }
                    }
                }
            }
            rewritten =
                rewrite_selected_tags(&rewritten, style_reference_tags(), "w:val", &full_map);
            self.existing.insert(new_id, rewritten.clone());
            self.new_blocks.push(rewritten);
        }
        Ok(changed)
    }

    fn render(&self, base_xml: &str) -> String {
        if self.new_blocks.is_empty() {
            return base_xml.to_string();
        }
        let Some(close) = base_xml.rfind("</w:styles>") else {
            return base_xml.to_string();
        };
        let mut out = String::with_capacity(base_xml.len() + self.new_blocks.len() * 64);
        out.push_str(&base_xml[..close]);
        for block in &self.new_blocks {
            out.push_str(block);
        }
        out.push_str(&base_xml[close..]);
        out
    }
}

struct DocxDocument {
    prefix: String,
    suffix: String,
    blocks: Vec<String>,
    section: Option<String>,
}

fn malformed(message: impl Into<String>) -> OfficeError {
    OfficeError::new(CODE_OFFICE_MALFORMED, message)
}

fn unsupported(message: impl Into<String>) -> OfficeError {
    OfficeError::new(CODE_OFFICE_UNSUPPORTED, message)
}

/// Read every zip entry as bytes, preserving package order, under the same
/// per-part and total memory bounds as the reader.
pub(super) fn read_package(path: &Path) -> OfficeResult<Vec<(String, Vec<u8>)>> {
    let mut archive = open_zip(path)?;
    let mut total = 0u64;
    let mut seen = BTreeSet::new();
    let mut parts = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|err| {
            malformed(format!(
                "{}: cannot read zip entry {index}: {err}",
                path.display()
            ))
        })?;
        if entry.is_dir() {
            continue;
        }
        let name = entry
            .name()
            .map_err(|err| malformed(format!("{}: zip entry {index} name: {err}", path.display())))?
            .into_owned();
        if !seen.insert(name.clone()) {
            return Err(malformed(format!(
                "{}: duplicate package part {name}",
                path.display()
            )));
        }
        let mut bytes = Vec::new();
        (&mut entry)
            .take(MAX_PART_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| {
                OfficeError::new(
                    CODE_OFFICE_IO,
                    format!("{}: read {name}: {err}", path.display()),
                )
            })?;
        if bytes.len() as u64 > MAX_PART_BYTES {
            return Err(malformed(format!(
                "{}: {name} is larger than {MAX_PART_BYTES} bytes",
                path.display()
            )));
        }
        total = total
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| malformed(format!("{}: package size overflow", path.display())))?;
        if total > MAX_TOTAL_XML_BYTES * 2 {
            return Err(malformed(format!(
                "{}: package exceeds {} bytes",
                path.display(),
                MAX_TOTAL_XML_BYTES * 2
            )));
        }
        parts.push((name, bytes));
    }
    Ok(parts)
}

fn named<'a>(parts: &'a [(String, Vec<u8>)], name: &str) -> Option<&'a [u8]> {
    parts
        .iter()
        .find(|(entry, _)| entry == name)
        .map(|(_, bytes)| bytes.as_slice())
}

fn styles_bytes<'a>(parts: &'a [(String, Vec<u8>)], path: &Path) -> OfficeResult<&'a [u8]> {
    named(parts, "word/styles.xml").ok_or_else(|| {
        unsupported(format!(
            "{} has no word/styles.xml; merge only supports plain DOCX packages with a styles part",
            path.display()
        ))
    })
}

fn document_xml<'a>(parts: &'a [(String, Vec<u8>)], path: &Path) -> OfficeResult<&'a str> {
    let bytes = named(parts, "word/document.xml")
        .ok_or_else(|| malformed(format!("{} is missing word/document.xml", path.display())))?;
    std::str::from_utf8(bytes).map_err(|err| {
        malformed(format!(
            "{}: word/document.xml is not UTF-8: {err}",
            path.display()
        ))
    })
}

fn find_tag_end(xml: &str, start: usize) -> OfficeResult<usize> {
    let mut quote: Option<char> = None;
    for (offset, ch) in xml[start..].char_indices() {
        match ch {
            '"' | '\'' if quote.is_none() => quote = Some(ch),
            ch if quote == Some(ch) => quote = None,
            '>' if quote.is_none() => return Ok(start + offset),
            _ => {}
        }
    }
    Err(malformed("unterminated XML tag in DOCX document"))
}

fn tag_name(tag: &str) -> OfficeResult<(String, bool)> {
    let inner = tag
        .strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
        .ok_or_else(|| malformed("malformed XML tag in DOCX document"))?;
    let trimmed = inner.trim_end();
    let self_closing = trimmed.ends_with('/');
    let body = trimmed.strip_suffix('/').unwrap_or(trimmed).trim_start();
    if body.starts_with('/') || body.starts_with('!') || body.starts_with('?') {
        return Err(malformed(format!("unexpected XML tag {tag:?}")));
    }
    let name = body
        .split(|ch: char| ch.is_whitespace() || ch == '/')
        .next()
        .unwrap_or("");
    if name.is_empty() {
        return Err(malformed("empty XML tag name in DOCX document"));
    }
    Ok((name.to_string(), self_closing))
}

fn find_matching_end(xml: &str, from: usize, name: &str) -> OfficeResult<usize> {
    let mut depth = 1usize;
    let mut cursor = from;
    while cursor < xml.len() {
        let Some(relative) = xml[cursor..].find('<') else {
            break;
        };
        cursor += relative;
        if xml[cursor..].starts_with("<!--") {
            let end = xml[cursor + 4..]
                .find("-->")
                .ok_or_else(|| malformed("unterminated XML comment in DOCX body"))?;
            cursor += 4 + end + 3;
            continue;
        }
        if xml[cursor..].starts_with("<![CDATA[") {
            let end = xml[cursor + 9..]
                .find("]]>")
                .ok_or_else(|| malformed("unterminated CDATA in DOCX body"))?;
            cursor += 9 + end + 3;
            continue;
        }
        if xml[cursor..].starts_with("<?") {
            let end = xml[cursor + 2..]
                .find("?>")
                .ok_or_else(|| malformed("unterminated XML instruction in DOCX body"))?;
            cursor += 2 + end + 2;
            continue;
        }
        let tag_end = find_tag_end(xml, cursor)?;
        let tag = &xml[cursor..=tag_end];
        if tag.starts_with("</") {
            let closing = tag[2..tag.len() - 1].trim();
            let close_name = closing.split_whitespace().next().unwrap_or("");
            if close_name == name {
                depth -= 1;
                if depth == 0 {
                    return Ok(tag_end + 1);
                }
            }
        } else if !tag.starts_with("<!") {
            let (open_name, self_closing) = tag_name(tag)?;
            if open_name == name && !self_closing {
                depth += 1;
            }
        }
        cursor = tag_end + 1;
    }
    Err(malformed(format!(
        "unterminated <{name}> element in DOCX body"
    )))
}

fn find_body_open(xml: &str) -> Option<usize> {
    let mut cursor = 0;
    while let Some(relative) = xml[cursor..].find("<w:body") {
        let start = cursor + relative;
        let after = xml[start + "<w:body".len()..].chars().next();
        if after.is_some_and(|ch| ch == '>' || ch == '/' || ch.is_whitespace()) {
            return Some(start);
        }
        cursor = start + "<w:body".len();
    }
    None
}

/// Split a DOCX body into complete top-level paragraphs/tables plus its final
/// body-level `sectPr`. Unknown top-level elements are refused so a split can
/// never silently drop content.
fn parse_docx_document(xml: &str, label: &str) -> OfficeResult<DocxDocument> {
    let body_start = find_body_open(xml)
        .ok_or_else(|| malformed(format!("{label}: missing <w:body> element")))?;
    let body_open_end = find_tag_end(xml, body_start)?;
    let body_close = xml
        .rfind("</w:body>")
        .filter(|close| *close > body_open_end)
        .ok_or_else(|| malformed(format!("{label}: missing </w:body> element")))?;
    let prefix = xml[..=body_open_end].to_string();
    let suffix = xml[body_close..].to_string();
    let body = &xml[body_open_end + 1..body_close];

    let mut blocks = Vec::new();
    let mut section = None;
    let mut cursor = 0usize;
    while cursor < body.len() {
        let rest = &body[cursor..];
        if rest.trim().is_empty() {
            break;
        }
        cursor += rest.len() - rest.trim_start().len();
        if body[cursor..].starts_with("<!--") {
            let end = body[cursor + 4..]
                .find("-->")
                .ok_or_else(|| malformed(format!("{label}: unterminated XML comment")))?;
            cursor += 4 + end + 3;
            continue;
        }
        if body[cursor..].starts_with("<?") {
            let end = body[cursor + 2..]
                .find("?>")
                .ok_or_else(|| malformed(format!("{label}: unterminated XML instruction")))?;
            cursor += 2 + end + 2;
            continue;
        }
        if !body[cursor..].starts_with('<') {
            return Err(malformed(format!(
                "{label}: unexpected text at the top level of <w:body>"
            )));
        }
        let tag_end = find_tag_end(body, cursor)?;
        let tag = &body[cursor..=tag_end];
        if tag.starts_with("</") || tag.starts_with("<!") {
            return Err(malformed(format!(
                "{label}: unexpected XML tag {tag:?} in <w:body>"
            )));
        }
        let (name, self_closing) = tag_name(tag)?;
        let start = cursor;
        let end = if self_closing {
            tag_end + 1
        } else {
            find_matching_end(body, tag_end + 1, &name)?
        };
        let raw = body[start..end].to_string();
        cursor = end;
        if name == "w:sectPr" {
            if section.is_some() {
                return Err(unsupported(format!(
                    "{label}: multiple body-level <w:sectPr> elements are not supported"
                )));
            }
            if !body[cursor..].trim().is_empty() {
                return Err(unsupported(format!(
                    "{label}: a body-level <w:sectPr> must be the final body element"
                )));
            }
            section = Some(raw);
            break;
        }
        match name.as_str() {
            "w:p" | "w:tbl" => blocks.push(raw),
            _ => {
                return Err(unsupported(format!(
                    "{label}: unsupported top-level DOCX element <{name}>; merge/split only handle w:p, w:tbl and a final w:sectPr"
                )));
            }
        }
    }
    Ok(DocxDocument {
        prefix,
        suffix,
        blocks,
        section,
    })
}

fn set_part(parts: &mut Vec<(String, Vec<u8>)>, name: &str, bytes: Vec<u8>) {
    if let Some((_, existing)) = parts.iter_mut().find(|(entry, _)| entry == name) {
        *existing = bytes;
    } else {
        parts.push((name.to_string(), bytes));
    }
}

fn split_comments_root<'a>(xml: &'a str, label: &str) -> OfficeResult<(&'a str, &'a str)> {
    let Some(start) = xml.find("<w:comments") else {
        return Err(malformed(format!(
            "{label}: comments part has no <w:comments> root"
        )));
    };
    let after = xml[start + "<w:comments".len()..].chars().next();
    if !after.is_some_and(|ch| ch.is_whitespace() || ch == '>') {
        return Err(malformed(format!(
            "{label}: comments part has no <w:comments> root"
        )));
    }
    let open_end = find_tag_end(xml, start)?;
    let close = xml
        .rfind("</w:comments>")
        .filter(|close| *close > open_end)
        .ok_or_else(|| malformed(format!("{label}: comments part has no </w:comments>")))?;
    Ok((&xml[start..=open_end], &xml[open_end + 1..close]))
}

fn comment_elements(inner: &str, label: &str) -> OfficeResult<Vec<(String, String)>> {
    let mut comments = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative) = inner[cursor..].find("<w:comment") {
        let start = cursor + relative;
        let after = inner[start + "<w:comment".len()..].chars().next();
        if !after.is_some_and(|ch| ch.is_whitespace() || ch == '>') {
            cursor = start + "<w:comment".len();
            continue;
        }
        let tag_end = find_tag_end(inner, start)?;
        let tag = &inner[start..=tag_end];
        let attrs = tag_attrs(tag, "<w:comment");
        let Some(id) = attrs.get("w:id").cloned() else {
            return Err(malformed(format!("{label}: <w:comment> without w:id")));
        };
        let self_closing = tag.trim_end().ends_with("/>");
        let end = if self_closing {
            tag_end + 1
        } else {
            find_matching_end(inner, tag_end + 1, "w:comment")?
        };
        comments.push((id, inner[start..end].to_string()));
        cursor = end;
    }
    Ok(comments)
}

fn section_break_paragraph(section: &str) -> String {
    format!("<w:p><w:pPr>{section}</w:pPr></w:p>")
}

fn source_content_type(
    source_parts: &[(String, Vec<u8>)],
    source_part: &str,
    label: &str,
) -> OfficeResult<(&'static str, String)> {
    let bytes = named(source_parts, "[Content_Types].xml")
        .ok_or_else(|| unsupported(format!("{label} has no [Content_Types].xml")))?;
    let xml = std::str::from_utf8(bytes)
        .map_err(|err| malformed(format!("{label}: [Content_Types].xml is not UTF-8: {err}")))?;
    let wanted = format!("/{source_part}");
    let mut cursor = 0usize;
    while let Some(relative) = xml[cursor..].find("<Override") {
        let start = cursor + relative;
        let after = xml[start + "<Override".len()..].chars().next();
        if !after.is_some_and(|ch| ch.is_whitespace() || ch == '>') {
            cursor = start + "<Override".len();
            continue;
        }
        let end = find_tag_end(xml, start)?;
        let attrs = tag_attrs(&xml[start..=end], "<Override");
        if attrs.get("PartName").is_some_and(|part| part == &wanted) {
            let ct = attrs.get("ContentType").cloned().unwrap_or_default();
            if !ct.is_empty() {
                return Ok(("override", ct));
            }
        }
        cursor = end + 1;
    }
    let extension = source_part
        .rsplit('.')
        .next()
        .filter(|ext| !ext.contains('/'))
        .unwrap_or("");
    let mut cursor = 0usize;
    while let Some(relative) = xml[cursor..].find("<Default") {
        let start = cursor + relative;
        let after = xml[start + "<Default".len()..].chars().next();
        if !after.is_some_and(|ch| ch.is_whitespace() || ch == '>') {
            cursor = start + "<Default".len();
            continue;
        }
        let end = find_tag_end(xml, start)?;
        let attrs = tag_attrs(&xml[start..=end], "<Default");
        if attrs
            .get("Extension")
            .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
        {
            let ct = attrs.get("ContentType").cloned().unwrap_or_default();
            if !ct.is_empty() {
                return Ok(("default", ct));
            }
        }
        cursor = end + 1;
    }
    Err(unsupported(format!(
        "{label}: [Content_Types].xml does not declare a content type for {source_part}"
    )))
}

struct MergePackage {
    parts: Vec<(String, Vec<u8>)>,
    content_types: String,
    document_rels: Vec<Relationship>,
    next_rel_id: usize,
    next_media: usize,
    next_embedding: usize,
    next_header: usize,
    next_footer: usize,
}

impl MergePackage {
    fn new(base_parts: Vec<(String, Vec<u8>)>, label: &str) -> OfficeResult<Self> {
        let content_types = named(&base_parts, "[Content_Types].xml")
            .ok_or_else(|| unsupported(format!("{label} has no [Content_Types].xml")))?;
        let content_types = std::str::from_utf8(content_types)
            .map_err(|err| malformed(format!("{label}: [Content_Types].xml is not UTF-8: {err}")))?
            .to_string();
        let document_rels = match named(&base_parts, "word/_rels/document.xml.rels") {
            Some(bytes) => {
                let xml = std::str::from_utf8(bytes).map_err(|err| {
                    malformed(format!(
                        "{label}: document relationships are not UTF-8: {err}"
                    ))
                })?;
                parse_relationships(xml, label)?
            }
            None => Vec::new(),
        };
        let mut next_rel_id = 1usize;
        for rel in &document_rels {
            if let Some(number) = rel
                .id
                .strip_prefix("rId")
                .and_then(|n| n.parse::<usize>().ok())
            {
                next_rel_id = next_rel_id.max(number + 1);
            }
        }
        Ok(Self {
            parts: base_parts,
            content_types,
            document_rels,
            next_rel_id,
            next_media: 1,
            next_embedding: 1,
            next_header: 1,
            next_footer: 1,
        })
    }

    fn has_part(&self, name: &str) -> bool {
        self.parts.iter().any(|(entry, _)| entry == name)
            || name == "[Content_Types].xml"
            || name == "word/_rels/document.xml.rels"
    }

    fn insert_content_type_fragment(&mut self, fragment: &str) {
        let Some(close) = self.content_types.rfind("</Types>") else {
            return;
        };
        self.content_types.insert_str(close, fragment);
    }

    fn copy_content_type(
        &mut self,
        source_parts: &[(String, Vec<u8>)],
        source_part: &str,
        target_part: &str,
        label: &str,
    ) -> OfficeResult<()> {
        let (kind, ct) = source_content_type(source_parts, source_part, label)?;
        if kind == "override" {
            let fragment = format!(r#"<Override PartName="/{target_part}" ContentType="{ct}"/>"#);
            if !self
                .content_types
                .contains(&format!(r#"PartName="/{target_part}""#))
            {
                self.insert_content_type_fragment(&fragment);
            }
            return Ok(());
        }
        let extension = target_part
            .rsplit('.')
            .next()
            .filter(|ext| !ext.contains('/'))
            .unwrap_or("");
        if !extension.is_empty()
            && !self
                .content_types
                .contains(&format!(r#"Extension="{extension}""#))
        {
            let fragment = format!(r#"<Default Extension="{extension}" ContentType="{ct}"/>"#);
            self.insert_content_type_fragment(&fragment);
        } else {
            let fragment = format!(r#"<Override PartName="/{target_part}" ContentType="{ct}"/>"#);
            if !self
                .content_types
                .contains(&format!(r#"PartName="/{target_part}""#))
            {
                self.insert_content_type_fragment(&fragment);
            }
        }
        Ok(())
    }

    fn add_document_relationship(
        &mut self,
        rel_type: &str,
        target: &str,
        mode: Option<&str>,
    ) -> String {
        loop {
            let id = format!("rId{}", self.next_rel_id);
            self.next_rel_id += 1;
            if self.document_rels.iter().all(|rel| rel.id != id) {
                self.document_rels.push(Relationship {
                    id: id.clone(),
                    rel_type: rel_type.to_string(),
                    target: target.to_string(),
                    mode: mode.map(str::to_string),
                });
                return id;
            }
        }
    }

    fn ensure_relationship(&mut self, rel_type: &str, target: &str) -> String {
        if let Some(existing) = self
            .document_rels
            .iter()
            .find(|rel| rel.rel_type == rel_type)
        {
            return existing.id.clone();
        }
        self.add_document_relationship(rel_type, target, None)
    }

    fn ensure_comments_relationship(&mut self) -> String {
        self.ensure_relationship(REL_TYPE_COMMENTS, "comments.xml")
    }

    fn copy_image(
        &mut self,
        source_parts: &[(String, Vec<u8>)],
        source_part: &str,
        label: &str,
    ) -> OfficeResult<String> {
        let bytes = named(source_parts, source_part)
            .ok_or_else(|| malformed(format!("{label}: missing image part {source_part}")))?
            .to_vec();
        let extension = source_part
            .rsplit('.')
            .next()
            .filter(|ext| {
                !ext.contains('/')
                    && !ext.is_empty()
                    && ext.chars().all(|ch| ch.is_ascii_alphanumeric())
            })
            .unwrap_or("bin");
        let target = loop {
            let candidate = format!("word/media/merged-{}.{extension}", self.next_media);
            self.next_media += 1;
            if !self.has_part(&candidate) {
                break candidate;
            }
        };
        self.copy_content_type(source_parts, source_part, &target, label)?;
        self.parts.push((target.clone(), bytes));
        Ok(target)
    }

    fn copy_embedded(
        &mut self,
        source_parts: &[(String, Vec<u8>)],
        source_part: &str,
        label: &str,
    ) -> OfficeResult<String> {
        let bytes = named(source_parts, source_part)
            .ok_or_else(|| malformed(format!("{label}: missing embedded part {source_part}")))?
            .to_vec();
        let extension = source_part
            .rsplit('.')
            .next()
            .filter(|ext| {
                !ext.contains('/')
                    && !ext.is_empty()
                    && ext.chars().all(|ch| ch.is_ascii_alphanumeric())
            })
            .unwrap_or("bin");
        let target = loop {
            let candidate = format!("word/embeddings/merged-{}.{extension}", self.next_embedding);
            self.next_embedding += 1;
            if !self.has_part(&candidate) {
                break candidate;
            }
        };
        self.copy_content_type(source_parts, source_part, &target, label)?;
        self.parts.push((target.clone(), bytes));
        Ok(target)
    }

    fn copy_header_footer(
        &mut self,
        source_parts: &[(String, Vec<u8>)],
        source_part: &str,
        kind: &str,
        style_map: &BTreeMap<String, String>,
        revision_map: &BTreeMap<String, String>,
        label: &str,
    ) -> OfficeResult<String> {
        let bytes = named(source_parts, source_part)
            .ok_or_else(|| malformed(format!("{label}: missing part {source_part}")))?;
        let xml = std::str::from_utf8(bytes)
            .map_err(|err| malformed(format!("{label}: {source_part} is not UTF-8: {err}")))?;
        let file_name = source_part.rsplit('/').next().unwrap_or(source_part);
        let rels_part = format!("word/_rels/{file_name}.rels");
        let mut new_rels = Vec::new();
        let mut known_ids = BTreeSet::new();
        if let Some(rels_bytes) = named(source_parts, &rels_part) {
            let rels_xml = std::str::from_utf8(rels_bytes)
                .map_err(|err| malformed(format!("{label}: {rels_part} is not UTF-8: {err}")))?;
            for rel in parse_relationships(rels_xml, label)? {
                if rel.rel_type == REL_TYPE_IMAGE && rel.mode.is_none() {
                    let image_path = target_path("word", &rel.target, label)?;
                    let new_image = self.copy_image(source_parts, &image_path, label)?;
                    known_ids.insert(rel.id.clone());
                    new_rels.push(Relationship {
                        id: rel.id,
                        rel_type: rel.rel_type,
                        target: relative_target("word", &new_image),
                        mode: None,
                    });
                } else if rel.rel_type == REL_TYPE_HYPERLINK
                    && rel.mode.as_deref() == Some("External")
                {
                    known_ids.insert(rel.id.clone());
                    new_rels.push(rel);
                } else {
                    return Err(unsupported(format!(
                        "{label}: {source_part} has relationship {:?} to {}, which merge cannot re-bind inside a header/footer",
                        rel.rel_type, rel.target
                    )));
                }
            }
        }
        check_relationship_refs(xml, &known_ids, &format!("{}: {source_part}", label))?;
        let mut rewritten = rewrite_selected_tags(xml, style_reference_tags(), "w:val", style_map);
        rewritten = rewrite_selected_tags(&rewritten, REVISION_TAGS, "w:id", revision_map);
        let target = loop {
            let candidate = if kind == "header" {
                let name = format!("word/header{}.xml", self.next_header);
                self.next_header += 1;
                name
            } else {
                let name = format!("word/footer{}.xml", self.next_footer);
                self.next_footer += 1;
                name
            };
            if !self.has_part(&candidate) {
                break candidate;
            }
        };
        self.copy_content_type(source_parts, source_part, &target, label)?;
        self.parts.push((target.clone(), rewritten.into_bytes()));
        if !new_rels.is_empty() {
            let target_name = target.rsplit('/').next().unwrap_or(&target);
            let rels_target = format!("word/_rels/{target_name}.rels");
            self.parts
                .push((rels_target, relationships_xml(&new_rels).into_bytes()));
        }
        Ok(target)
    }

    fn copy_document_relationships(
        &mut self,
        source_parts: &[(String, Vec<u8>)],
        style_map: &BTreeMap<String, String>,
        revision_map: &BTreeMap<String, String>,
        label: &str,
    ) -> OfficeResult<(BTreeMap<String, String>, BTreeSet<String>)> {
        let Some(rels_bytes) = named(source_parts, "word/_rels/document.xml.rels") else {
            return Ok((BTreeMap::new(), BTreeSet::new()));
        };
        let rels_xml = std::str::from_utf8(rels_bytes).map_err(|err| {
            malformed(format!(
                "{label}: document relationships are not UTF-8: {err}"
            ))
        })?;
        let rels = parse_relationships(rels_xml, label)?;
        let mut map = BTreeMap::new();
        let mut all_ids = BTreeSet::new();
        for rel in rels {
            all_ids.insert(rel.id.clone());
            if rel.rel_type == REL_TYPE_STYLES {
                continue;
            }
            if rel.rel_type == REL_TYPE_COMMENTS
                || rel.rel_type == REL_TYPE_FOOTNOTES
                || rel.rel_type == REL_TYPE_ENDNOTES
                || rel.rel_type == REL_TYPE_NUMBERING
            {
                continue;
            }
            let new_id = if rel.rel_type == REL_TYPE_HEADER || rel.rel_type == REL_TYPE_FOOTER {
                if rel.mode.as_deref() == Some("External") {
                    return Err(unsupported(format!(
                        "{label}: external header/footer relationship is not supported"
                    )));
                }
                let kind = if rel.rel_type == REL_TYPE_HEADER {
                    "header"
                } else {
                    "footer"
                };
                let source_path = target_path("word", &rel.target, label)?;
                let new_part = self.copy_header_footer(
                    source_parts,
                    &source_path,
                    kind,
                    style_map,
                    revision_map,
                    label,
                )?;
                self.add_document_relationship(
                    &rel.rel_type,
                    &relative_target("word", &new_part),
                    None,
                )
            } else if rel.rel_type == REL_TYPE_IMAGE {
                if rel.mode.is_some() {
                    return Err(unsupported(format!(
                        "{label}: external image relationship is not supported; merge needs a package image part"
                    )));
                }
                let source_path = target_path("word", &rel.target, label)?;
                let new_part = self.copy_image(source_parts, &source_path, label)?;
                self.add_document_relationship(
                    &rel.rel_type,
                    &relative_target("word", &new_part),
                    None,
                )
            } else if (rel.rel_type == REL_TYPE_OLE_OBJECT || rel.rel_type == REL_TYPE_PACKAGE)
                && rel.mode.as_deref() != Some("External")
            {
                let source_path = target_path("word", &rel.target, label)?;
                if !source_path.starts_with("word/embeddings/") {
                    return Err(unsupported(format!(
                        "{label}: embedded relationship target {:?} is outside word/embeddings",
                        rel.target
                    )));
                }
                let new_part = self.copy_embedded(source_parts, &source_path, label)?;
                self.add_document_relationship(
                    &rel.rel_type,
                    &relative_target("word", &new_part),
                    None,
                )
            } else if rel.rel_type == REL_TYPE_HYPERLINK && rel.mode.as_deref() == Some("External")
            {
                self.add_document_relationship(&rel.rel_type, &rel.target, Some("External"))
            } else {
                return Err(unsupported(format!(
                    "{label}: document relationship {:?} to {} is not supported by merge",
                    rel.rel_type, rel.target
                )));
            };
            map.insert(rel.id, new_id);
        }
        Ok((map, all_ids))
    }

    fn write_parts(mut self) -> Vec<(String, Vec<u8>)> {
        set_part(
            &mut self.parts,
            "[Content_Types].xml",
            self.content_types.into_bytes(),
        );
        set_part(
            &mut self.parts,
            "word/_rels/document.xml.rels",
            relationships_xml(&self.document_rels).into_bytes(),
        );
        self.parts
    }
}

/// Collect `(w:id, w:name)` from every `<w:bookmarkStart>` tag in these blocks.
const REVISION_TAGS: &[&str] = &["w:ins", "w:del"];

fn revision_bearing_part(name: &str) -> bool {
    matches!(
        name,
        "word/document.xml" | "word/comments.xml" | "word/footnotes.xml" | "word/endnotes.xml"
    ) || ((name.starts_with("word/header") || name.starts_with("word/footer"))
        && name.ends_with(".xml"))
}

/// Revision ids from the document, comments, notes and headers/footers.
fn collect_revision_ids_from_parts(
    parts: &[(String, Vec<u8>)],
    label: &str,
) -> OfficeResult<BTreeSet<i64>> {
    let mut ids = BTreeSet::new();
    for (name, bytes) in parts {
        if !revision_bearing_part(name) {
            continue;
        }
        let text = std::str::from_utf8(bytes)
            .map_err(|err| malformed(format!("{label}: {name} is not UTF-8: {err}")))?;
        let mut cursor = 0usize;
        while let Some(relative) = text[cursor..].find('<') {
            let start = cursor + relative;
            let Some(relative_end) = text[start..].find('>') else {
                break;
            };
            let end = start + relative_end;
            let tag = &text[start..=end];
            if let Some(tag_name) = REVISION_TAGS.iter().find(|tag_name| {
                tag.strip_prefix('<')
                    .and_then(|rest| rest.strip_prefix(*tag_name))
                    .is_some_and(|rest| {
                        rest.starts_with(|ch: char| ch.is_whitespace() || ch == '>' || ch == '/')
                    })
            }) {
                if let Some(id) = tag_attrs(tag, &format!("<{tag_name}")).get("w:id") {
                    let number = id
                        .parse::<i64>()
                        .map_err(|_| malformed(format!("{label}: invalid revision id {id:?}")))?;
                    ids.insert(number);
                }
            }
            cursor = end + 1;
        }
    }
    Ok(ids)
}

fn collect_bookmark_starts(blocks: &[String]) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for block in blocks {
        let mut cursor = 0usize;
        while let Some(relative) = block[cursor..].find("<w:bookmarkStart") {
            let start = cursor + relative;
            let rest = &block[start + "<w:bookmarkStart".len()..];
            if !rest.starts_with(|ch: char| ch.is_whitespace() || ch == '>' || ch == '/') {
                cursor = start + "<w:bookmarkStart".len();
                continue;
            }
            let Some(relative_end) = block[start..].find('>') else {
                break;
            };
            let end = start + relative_end;
            let attrs = tag_attrs(&block[start..=end], "<w:bookmarkStart");
            let id = attrs.get("w:id").cloned().unwrap_or_default();
            if !id.is_empty() {
                found.push((id, attrs.get("w:name").cloned().unwrap_or_default()));
            }
            cursor = end + 1;
        }
    }
    found
}

/// A fresh bookmark name for a document whose original name already exists in
/// the merged body. Word caps bookmark names at 40 characters; the `mN_` prefix
/// goes first so truncation keeps names distinct.
fn fresh_bookmark_name(name: &str, taken: &BTreeSet<String>) -> String {
    let mut suffix = 1usize;
    loop {
        let prefix = format!("m{suffix}_");
        let room = 40usize.saturating_sub(prefix.chars().count());
        let mut candidate = prefix;
        candidate.extend(name.chars().take(room));
        if !taken.contains(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

fn ensure_mergeable_block(block: &str, index: usize, path: &Path) -> OfficeResult<()> {
    for (needle, feature) in APPEND_UNSUPPORTED {
        if block.contains(needle) {
            return Err(unsupported(format!(
                "{}: block {} uses {feature}, which cannot be merged into another DOCX package without re-binding relationships",
                path.display(),
                index + 1
            )));
        }
    }
    Ok(())
}

fn document_for_blocks(document: &DocxDocument, blocks: &[String]) -> String {
    let mut out = String::with_capacity(document.prefix.len() + document.suffix.len());
    out.push_str(&document.prefix);
    for block in blocks {
        out.push_str(block);
    }
    if let Some(section) = &document.section {
        out.push_str(section);
    }
    out.push_str(&document.suffix);
    out
}

fn split_note_root<'a>(xml: &'a str, root: &str, label: &str) -> OfficeResult<(&'a str, &'a str)> {
    let open_needle = format!("<{root}");
    let Some(start) = xml.find(&open_needle) else {
        return Err(malformed(format!(
            "{label}: notes part has no <{root}> root"
        )));
    };
    let after = xml[start + open_needle.len()..].chars().next();
    if !after.is_some_and(|ch| ch.is_whitespace() || ch == '>' || ch == '/') {
        return Err(malformed(format!(
            "{label}: notes part has no <{root}> root"
        )));
    }
    let Some(relative_end) = xml[start..].find('>') else {
        return Err(malformed(format!(
            "{label}: notes part has no <{root}> root"
        )));
    };
    let open_end = start + relative_end + 1;
    let close_needle = format!("</{root}>");
    let Some(close_start) = xml.rfind(&close_needle) else {
        return Err(malformed(format!("{label}: notes part has no </{root}>")));
    };
    if close_start < open_end {
        return Err(malformed(format!("{label}: notes part has no </{root}>")));
    }
    Ok((&xml[start..open_end], &xml[open_end..close_start]))
}

fn note_elements(inner: &str, child: &str, label: &str) -> OfficeResult<Vec<(String, String)>> {
    let open = format!("<{child}");
    let mut found = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative) = inner[cursor..].find(&open) {
        let start = cursor + relative;
        let after = &inner[start + open.len()..];
        if !after.starts_with(|ch: char| ch.is_whitespace() || ch == '>' || ch == '/') {
            cursor = start + open.len();
            continue;
        }
        let tag_end = find_tag_end(inner, start)?;
        let tag = &inner[start..=tag_end];
        let attrs = tag_attrs(tag, &open);
        let id = attrs
            .get("w:id")
            .cloned()
            .ok_or_else(|| malformed(format!("{label}: <{child}> has no w:id")))?;
        let end = if tag.ends_with("/>") {
            tag_end + 1
        } else {
            find_matching_end(inner, tag_end + 1, child)?
        };
        found.push((id, inner[start..end].to_string()));
        cursor = end;
    }
    Ok(found)
}

/// Merges footnotes or endnotes from appended packages: special separator ids
/// (`-1`, `0`) are copied once, real notes are renumbered from the base's
/// highest id, and references in appended body blocks follow the same map.
struct NoteMerger {
    part: &'static str,
    root: &'static str,
    child: &'static str,
    rel_type: &'static str,
    open: Option<String>,
    inner: String,
    next_id: usize,
    seen_ids: BTreeSet<i64>,
    typed: bool,
    added: bool,
}

impl NoteMerger {
    fn from_base(
        part: &'static str,
        root: &'static str,
        child: &'static str,
        rel_type: &'static str,
        base_parts: &[(String, Vec<u8>)],
        label: &str,
    ) -> OfficeResult<NoteMerger> {
        let mut merger = NoteMerger {
            part,
            root,
            child,
            rel_type,
            open: None,
            inner: String::new(),
            next_id: 1,
            seen_ids: BTreeSet::new(),
            typed: false,
            added: false,
        };
        if let Some(bytes) = named(base_parts, part) {
            let text = std::str::from_utf8(bytes)
                .map_err(|err| malformed(format!("{label}: {part} is not UTF-8: {err}")))?;
            let (open, inner) = split_note_root(text, root, label)?;
            merger.open = Some(open.to_string());
            merger.inner.push_str(inner);
            merger.typed = true;
            for (id, _) in note_elements(inner, child, label)? {
                let Ok(number) = id.parse::<i64>() else {
                    return Err(malformed(format!("{label}: invalid {child} id {id:?}")));
                };
                merger.seen_ids.insert(number);
                if number >= 0 {
                    merger.next_id = merger.next_id.max((number as usize) + 1);
                }
            }
        }
        Ok(merger)
    }

    #[allow(clippy::too_many_arguments)]
    fn append(
        &mut self,
        package: &mut MergePackage,
        source_parts: &[(String, Vec<u8>)],
        label: &str,
        rel_map: &BTreeMap<String, String>,
        style_changes: &BTreeMap<String, String>,
        rel_ids: &BTreeSet<String>,
        revision_map: &BTreeMap<String, String>,
    ) -> OfficeResult<BTreeMap<String, String>> {
        let Some(bytes) = named(source_parts, self.part) else {
            return Ok(BTreeMap::new());
        };
        let text = std::str::from_utf8(bytes)
            .map_err(|err| malformed(format!("{label}: {} is not UTF-8: {err}", self.part)))?;
        let (open, source_inner) = split_note_root(text, self.root, label)?;
        if self.open.is_none() {
            self.open = Some(open.to_string());
        }
        let mut map = BTreeMap::new();
        let mut source_seen = BTreeSet::new();
        for (old_id, element) in note_elements(source_inner, self.child, label)? {
            let Ok(id) = old_id.parse::<i64>() else {
                return Err(malformed(format!(
                    "{label}: invalid {} id {old_id:?}",
                    self.child
                )));
            };
            if id <= 0 {
                if self.seen_ids.contains(&id) {
                    continue;
                }
                self.seen_ids.insert(id);
                let mut rewritten = element;
                rewritten = rewrite_selected_tags(&rewritten, REVISION_TAGS, "w:id", revision_map);
                for attr in ["r:id", "r:embed", "r:link"] {
                    rewritten = rewrite_attrs(&rewritten, attr, rel_map);
                }
                rewritten = rewrite_selected_tags(
                    &rewritten,
                    style_reference_tags(),
                    "w:val",
                    style_changes,
                );
                self.inner.push_str(&rewritten);
                self.added = true;
                continue;
            }
            if !source_seen.insert(id) {
                return Err(malformed(format!(
                    "{label}: duplicate {} id {:?}",
                    self.child, old_id
                )));
            }
            let new_id = self.next_id;
            self.next_id += 1;
            self.seen_ids.insert(new_id as i64);
            let mut id_map = BTreeMap::new();
            id_map.insert(old_id.clone(), new_id.to_string());
            let mut rewritten = rewrite_selected_tags(&element, &[self.child], "w:id", &id_map);
            rewritten = rewrite_selected_tags(&rewritten, REVISION_TAGS, "w:id", revision_map);
            check_relationship_refs(
                &rewritten,
                rel_ids,
                &format!("{label}: {} {old_id}", self.child),
            )?;
            for attr in ["r:id", "r:embed", "r:link"] {
                rewritten = rewrite_attrs(&rewritten, attr, rel_map);
            }
            rewritten =
                rewrite_selected_tags(&rewritten, style_reference_tags(), "w:val", style_changes);
            self.inner.push_str(&rewritten);
            map.insert(old_id, new_id.to_string());
            self.added = true;
        }
        if self.added && !self.typed {
            package.copy_content_type(source_parts, self.part, self.part, label)?;
            self.typed = true;
        }
        Ok(map)
    }

    fn finish(self, package: &mut MergePackage) {
        if !self.added {
            return;
        }
        if let Some(open) = &self.open {
            let close = format!("</{}>", self.root);
            set_part(
                &mut package.parts,
                self.part,
                format!("{open}{}{close}", self.inner).into_bytes(),
            );
        }
        if let Some(target) = self.part.strip_prefix("word/") {
            package.ensure_relationship(self.rel_type, target);
        }
    }
}

fn split_numbering_root<'a>(xml: &'a str, label: &str) -> OfficeResult<(&'a str, &'a str)> {
    let Some(start) = xml.find("<w:numbering") else {
        return Err(malformed(format!(
            "{label}: numbering part has no <w:numbering> root"
        )));
    };
    let after = xml[start + "<w:numbering".len()..].chars().next();
    if !after.is_some_and(|ch| ch.is_whitespace() || ch == '>') {
        return Err(malformed(format!(
            "{label}: numbering part has no <w:numbering> root"
        )));
    }
    let open_end = find_tag_end(xml, start)?;
    let close = xml
        .rfind("</w:numbering>")
        .filter(|close| *close > open_end)
        .ok_or_else(|| malformed(format!("{label}: numbering part has no </w:numbering>")))?;
    Ok((&xml[start..=open_end], &xml[open_end + 1..close]))
}

fn numbering_elements(inner: &str, tag: &str, label: &str) -> OfficeResult<Vec<(String, String)>> {
    let needle = format!("<{tag}");
    let id_attr = match tag {
        "w:num" => "w:numId",
        "w:numPicBullet" => "w:numPicBulletId",
        _ => "w:abstractNumId",
    };
    let mut elements = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative) = inner[cursor..].find(&needle) {
        let start = cursor + relative;
        let after = inner[start + needle.len()..].chars().next();
        if !after.is_some_and(|ch| ch.is_whitespace() || ch == '>' || ch == '/') {
            cursor = start + needle.len();
            continue;
        }
        let tag_end = find_tag_end(inner, start)?;
        let open = &inner[start..=tag_end];
        let attrs = tag_attrs(open, &needle);
        let Some(id) = attrs.get(id_attr).cloned() else {
            return Err(malformed(format!("{label}: <{tag}> without {id_attr}")));
        };
        let self_closing = open.trim_end().ends_with("/>");
        let end = if self_closing {
            tag_end + 1
        } else {
            find_matching_end(inner, tag_end + 1, tag)?
        };
        elements.push((id, inner[start..end].to_string()));
        cursor = end;
    }
    Ok(elements)
}

fn numbering_value_refs(xml: &str, tag: &str, label: &str) -> OfficeResult<Vec<String>> {
    let needle = format!("<{tag}");
    let mut refs = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative) = xml[cursor..].find(&needle) {
        let start = cursor + relative;
        let after = xml[start + needle.len()..].chars().next();
        if !after.is_some_and(|ch: char| ch.is_whitespace() || ch == '>' || ch == '/') {
            cursor = start + needle.len();
            continue;
        }
        let end = find_tag_end(xml, start)?;
        let attrs = tag_attrs(&xml[start..=end], &needle);
        let Some(value) = attrs.get("w:val").cloned() else {
            return Err(malformed(format!("{label}: <{tag}> without w:val")));
        };
        refs.push(value);
        cursor = end + 1;
    }
    Ok(refs)
}

fn merge_root_namespaces(
    open: &mut String,
    root_tag: &str,
    source_open: &str,
    label: &str,
) -> OfficeResult<()> {
    let source_prefix = format!("<{root_tag}");
    let base_attrs = tag_attrs(open, &source_prefix);
    let end = find_tag_end(open, 0)?;
    let mut declarations = String::new();
    for (name, uri) in tag_attrs(source_open, &source_prefix) {
        if !name.starts_with("xmlns:") {
            continue;
        }
        if let Some(existing) = base_attrs.get(&name) {
            if existing != &uri {
                return Err(unsupported(format!(
                    "{label}: namespace prefix {name:?} is bound to {existing:?} in base and {uri:?} in appended part"
                )));
            }
            continue;
        }
        declarations.push_str(&format!(" {name}=\"{uri}\""));
    }
    open.insert_str(end, &declarations);
    Ok(())
}

/// Merges `word/numbering.xml`: appended picture bullets, abstract definitions
/// and numbering instances get fresh ids, related images are copied, and body
/// `w:numId` references follow the instance map.
struct NumberingMerger {
    open: Option<String>,
    base_inner: String,
    pic_bullets_added: String,
    abstract_added: String,
    num_added: String,
    next_pic_bullet: usize,
    next_abstract: usize,
    next_num: usize,
    numbering_rels: Vec<Relationship>,
    next_rel_id: usize,
    rels_modified: bool,
    typed: bool,
    added: bool,
}

impl NumberingMerger {
    fn from_base(base_parts: &[(String, Vec<u8>)], label: &str) -> OfficeResult<NumberingMerger> {
        let mut merger = NumberingMerger {
            open: None,
            base_inner: String::new(),
            pic_bullets_added: String::new(),
            abstract_added: String::new(),
            num_added: String::new(),
            next_pic_bullet: 1,
            next_abstract: 1,
            next_num: 1,
            numbering_rels: Vec::new(),
            next_rel_id: 1,
            rels_modified: false,
            typed: false,
            added: false,
        };
        if let Some(bytes) = named(base_parts, "word/numbering.xml") {
            let text = std::str::from_utf8(bytes).map_err(|err| {
                malformed(format!("{label}: word/numbering.xml is not UTF-8: {err}"))
            })?;
            let (open, inner) = split_numbering_root(text, label)?;
            merger.open = Some(open.to_string());
            merger.base_inner.push_str(inner);
            merger.typed = true;
            for (id, _) in numbering_elements(inner, "w:numPicBullet", label)? {
                let number = id
                    .parse::<usize>()
                    .map_err(|_| malformed(format!("{label}: invalid w:numPicBulletId {id:?}")))?;
                merger.next_pic_bullet = merger.next_pic_bullet.max(number + 1);
            }
            for (id, _) in numbering_elements(inner, "w:abstractNum", label)? {
                let number = id
                    .parse::<usize>()
                    .map_err(|_| malformed(format!("{label}: invalid w:abstractNumId {id:?}")))?;
                merger.next_abstract = merger.next_abstract.max(number + 1);
            }
            for (id, _) in numbering_elements(inner, "w:num", label)? {
                let number = id
                    .parse::<usize>()
                    .map_err(|_| malformed(format!("{label}: invalid w:numId {id:?}")))?;
                merger.next_num = merger.next_num.max(number + 1);
            }
        }
        if let Some(bytes) = named(base_parts, "word/_rels/numbering.xml.rels") {
            let text = std::str::from_utf8(bytes).map_err(|err| {
                malformed(format!(
                    "{label}: numbering relationships are not UTF-8: {err}"
                ))
            })?;
            merger.numbering_rels = parse_relationships(text, label)?;
            for rel in &merger.numbering_rels {
                if let Some(number) = rel
                    .id
                    .strip_prefix("rId")
                    .and_then(|n| n.parse::<usize>().ok())
                {
                    merger.next_rel_id = merger.next_rel_id.max(number + 1);
                }
            }
        }
        Ok(merger)
    }

    fn add_numbering_rel(&mut self, rel_type: &str, target: &str) -> String {
        let id = format!("rId{}", self.next_rel_id);
        self.next_rel_id += 1;
        self.numbering_rels.push(Relationship {
            id: id.clone(),
            rel_type: rel_type.to_string(),
            target: target.to_string(),
            mode: None,
        });
        self.rels_modified = true;
        id
    }

    fn append(
        &mut self,
        package: &mut MergePackage,
        source_parts: &[(String, Vec<u8>)],
        label: &str,
        style_changes: &BTreeMap<String, String>,
    ) -> OfficeResult<BTreeMap<String, String>> {
        let Some(bytes) = named(source_parts, "word/numbering.xml") else {
            return Ok(BTreeMap::new());
        };
        let text = std::str::from_utf8(bytes)
            .map_err(|err| malformed(format!("{label}: word/numbering.xml is not UTF-8: {err}")))?;
        let (source_open, source_inner) = split_numbering_root(text, label)?;
        if let Some(open) = self.open.as_mut() {
            merge_root_namespaces(open, "w:numbering", source_open, label)?;
        } else {
            self.open = Some(source_open.to_string());
        }

        let mut source_rel_ids = BTreeSet::new();
        let mut rel_map: BTreeMap<String, String> = BTreeMap::new();
        if let Some(rel_bytes) = named(source_parts, "word/_rels/numbering.xml.rels") {
            let rel_text = std::str::from_utf8(rel_bytes).map_err(|err| {
                malformed(format!(
                    "{label}: numbering relationships are not UTF-8: {err}"
                ))
            })?;
            for rel in parse_relationships(rel_text, label)? {
                source_rel_ids.insert(rel.id.clone());
                if rel.rel_type != REL_TYPE_IMAGE || rel.mode.is_some() {
                    return Err(unsupported(format!(
                        "{label}: numbering relationship {:?} to {} is not supported by merge",
                        rel.rel_type, rel.target
                    )));
                }
                let source_path = target_path("word", &rel.target, label)?;
                let new_part = package.copy_image(source_parts, &source_path, label)?;
                let new_id =
                    self.add_numbering_rel(&rel.rel_type, &relative_target("word", &new_part));
                rel_map.insert(rel.id, new_id);
            }
        }

        let mut pic_bullet_map: BTreeMap<String, String> = BTreeMap::new();
        for (old_id, element) in numbering_elements(source_inner, "w:numPicBullet", label)? {
            if pic_bullet_map.contains_key(&old_id) {
                return Err(malformed(format!(
                    "{label}: duplicate numPicBulletId {old_id:?}"
                )));
            }
            check_relationship_refs(
                &element,
                &source_rel_ids,
                &format!("{label}: numPicBullet {old_id}"),
            )?;
            let new_id = self.next_pic_bullet;
            self.next_pic_bullet += 1;
            let mut id_map = BTreeMap::new();
            id_map.insert(old_id.clone(), new_id.to_string());
            let mut rewritten =
                rewrite_selected_tags(&element, &["w:numPicBullet"], "w:numPicBulletId", &id_map);
            for attr in ["r:id", "r:embed", "r:link"] {
                rewritten = rewrite_attrs(&rewritten, attr, &rel_map);
            }
            self.pic_bullets_added.push_str(&rewritten);
            pic_bullet_map.insert(old_id, new_id.to_string());
            self.added = true;
        }

        let abstracts = numbering_elements(source_inner, "w:abstractNum", label)?;
        let nums = numbering_elements(source_inner, "w:num", label)?;
        let mut abstract_map: BTreeMap<String, String> = BTreeMap::new();
        for (old_id, element) in abstracts {
            if abstract_map.contains_key(&old_id) {
                return Err(malformed(format!(
                    "{label}: duplicate abstractNumId {old_id:?}"
                )));
            }
            for reference in numbering_value_refs(&element, "w:lvlPicBulletId", label)? {
                if !pic_bullet_map.contains_key(&reference) {
                    return Err(malformed(format!(
                        "{label}: abstractNumId {old_id:?} references missing numPicBulletId {reference:?}"
                    )));
                }
            }
            let new_id = self.next_abstract;
            self.next_abstract += 1;
            let mut id_map = BTreeMap::new();
            id_map.insert(old_id.clone(), new_id.to_string());
            let mut rewritten =
                rewrite_selected_tags(&element, &["w:abstractNum"], "w:abstractNumId", &id_map);
            rewritten =
                rewrite_selected_tags(&rewritten, &["w:lvlPicBulletId"], "w:val", &pic_bullet_map);
            rewritten =
                rewrite_selected_tags(&rewritten, style_reference_tags(), "w:val", style_changes);
            self.abstract_added.push_str(&rewritten);
            abstract_map.insert(old_id, new_id.to_string());
            self.added = true;
        }
        let mut num_map: BTreeMap<String, String> = BTreeMap::new();
        for (old_id, element) in nums {
            if num_map.contains_key(&old_id) {
                return Err(malformed(format!("{label}: duplicate numId {old_id:?}")));
            }
            let refs = numbering_value_refs(&element, "w:abstractNumId", label)?;
            if refs.is_empty() {
                return Err(malformed(format!(
                    "{label}: <w:num w:numId={old_id:?}> has no w:abstractNumId"
                )));
            }
            for reference in &refs {
                if !abstract_map.contains_key(reference) {
                    return Err(malformed(format!(
                        "{label}: <w:num w:numId={old_id:?}> references missing abstractNumId {reference:?}"
                    )));
                }
            }
            let new_id = self.next_num;
            self.next_num += 1;
            let mut id_map = BTreeMap::new();
            id_map.insert(old_id.clone(), new_id.to_string());
            let mut rewritten = rewrite_selected_tags(&element, &["w:num"], "w:numId", &id_map);
            rewritten =
                rewrite_selected_tags(&rewritten, &["w:abstractNumId"], "w:val", &abstract_map);
            rewritten =
                rewrite_selected_tags(&rewritten, style_reference_tags(), "w:val", style_changes);
            self.num_added.push_str(&rewritten);
            num_map.insert(old_id, new_id.to_string());
            self.added = true;
        }
        if self.added && !self.typed {
            package.copy_content_type(
                source_parts,
                "word/numbering.xml",
                "word/numbering.xml",
                label,
            )?;
            self.typed = true;
        }
        Ok(num_map)
    }

    fn finish(self, package: &mut MergePackage) {
        if !self.added {
            return;
        }
        let mut inner = self.base_inner;
        let pic_position = inner
            .find("<w:abstractNum")
            .or_else(|| inner.find("<w:num "))
            .unwrap_or(inner.len());
        inner.insert_str(pic_position, &self.pic_bullets_added);
        let abstract_position = inner.find("<w:num ").unwrap_or(inner.len());
        inner.insert_str(abstract_position, &self.abstract_added);
        if let Some(position) = inner.find("<w:numIdMacAtCleanup") {
            inner.insert_str(position, &self.num_added);
        } else {
            inner.push_str(&self.num_added);
        }
        if let Some(open) = &self.open {
            set_part(
                &mut package.parts,
                "word/numbering.xml",
                format!("{open}{inner}</w:numbering>").into_bytes(),
            );
        }
        if self.rels_modified {
            set_part(
                &mut package.parts,
                "word/_rels/numbering.xml.rels",
                relationships_xml(&self.numbering_rels).into_bytes(),
            );
        }
        package.ensure_relationship(REL_TYPE_NUMBERING, "numbering.xml");
    }
}

fn document_namespaces(prefix: &str, label: &str) -> OfficeResult<BTreeMap<String, String>> {
    let start = prefix
        .find("<w:document")
        .ok_or_else(|| malformed(format!("{label}: document has no <w:document> root")))?;
    let after = prefix[start + "<w:document".len()..].chars().next();
    if !after.is_some_and(|ch| ch.is_whitespace() || ch == '>') {
        return Err(malformed(format!(
            "{label}: document has no <w:document> root"
        )));
    }
    let end = find_tag_end(prefix, start)?;
    Ok(tag_attrs(&prefix[start..=end], "<w:document")
        .into_iter()
        .filter(|(name, _)| name.starts_with("xmlns:"))
        .collect())
}

fn add_document_namespaces(
    prefix: &mut String,
    base_namespaces: &BTreeMap<String, String>,
    added: &BTreeMap<String, String>,
) -> OfficeResult<()> {
    if added.is_empty() {
        return Ok(());
    }
    let start = prefix
        .find("<w:document")
        .ok_or_else(|| malformed("base document has no <w:document> root"))?;
    let end = find_tag_end(prefix, start)?;
    let mut declarations = String::new();
    for (name, uri) in added {
        if let Some(existing) = base_namespaces.get(name) {
            if existing != uri {
                return Err(unsupported(format!(
                    "namespace prefix {name:?} is bound to {existing:?} in base and {uri:?} in appended document"
                )));
            }
            continue;
        }
        declarations.push_str(&format!(" {name}=\"{uri}\""));
    }
    prefix.insert_str(end, &declarations);
    Ok(())
}

/// Merge two or more DOCX files by appending every top-level block of each
/// later document before the base document's final section properties.
///
/// The base package is preserved. Appended documents may carry images,
/// hyperlinks, comments, footnotes/endnotes, numbering, fields, headers/footers
/// and their own style definitions: media, header/footer and note parts are
/// copied under fresh names with their relationships re-bound, numbering
/// definitions (including picture bullets and their images) get fresh ids with
/// body `w:numId` references following,
/// mid-document section breaks keep their `w:pPr/w:sectPr` (header/footer
/// relations rebound), tracked `w:ins`/`w:del` revisions in the document,
/// comments, notes and headers/footers are preserved with their
/// `w:id` values renumbered, text boxes / VML pict / `mc:AlternateContent`
/// keep their markup and any namespace declarations missing from the base root
/// are added (conflicting prefix bindings are refused), OLE/embedded object
/// parts (`word/embeddings/*`) are copied under fresh names with their
/// document relationships re-bound,
/// style ids that differ from
/// the base are imported under a `MergedN_` id (or reused when identical),
/// comment and footnote/endnote ids are renumbered with body references
/// following, appended bookmark ids/names are remapped (internal hyperlink
/// anchors follow renamed bookmarks) and each appended section keeps its own
/// section properties. Features that would need a mapping this function does
/// not provide (e.g. unrecognized package parts) are still refused with `office_unsupported` before the output is
/// written.
pub fn merge_docx(output: &Path, inputs: &[PathBuf]) -> OfficeResult<MergeSummary> {
    if format_from_path(output)? != "docx" {
        return Err(OfficeError::new(
            CODE_OFFICE_FORMAT,
            format!(
                "merge output must be a .docx path, got {}",
                output.display()
            ),
        ));
    }
    if inputs.len() < 2 {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            "merge needs at least two .docx inputs".to_string(),
        ));
    }
    let base_label = inputs[0].display().to_string();
    let base_parts = read_package(&inputs[0])?;
    let base_styles_bytes = styles_bytes(&base_parts, &inputs[0])?;
    let base_styles_xml = std::str::from_utf8(base_styles_bytes)
        .map_err(|err| malformed(format!("{base_label}: word/styles.xml is not UTF-8: {err}")))?
        .to_string();
    let mut style_merger = StyleMerger::new(&base_styles_xml)?;
    let base_xml = document_xml(&base_parts, &inputs[0])?.to_string();
    let mut base_document = parse_docx_document(&base_xml, &base_label)?;
    let base_namespaces = document_namespaces(&base_document.prefix, &base_label)?;
    let mut merged_namespaces = base_namespaces.clone();
    let base_revisions = collect_revision_ids_from_parts(&base_parts, &base_label)?;
    let mut next_revision_id = base_revisions
        .iter()
        .filter(|id| **id >= 0)
        .map(|id| (*id as usize) + 1)
        .max()
        .unwrap_or(1);
    let mut next_bookmark_id = 1usize;
    let mut bookmark_names: BTreeSet<String> = BTreeSet::new();
    for (id, name) in collect_bookmark_starts(&base_document.blocks) {
        if let Ok(number) = id.parse::<usize>() {
            next_bookmark_id = next_bookmark_id.max(number + 1);
        }
        if !name.is_empty() {
            bookmark_names.insert(name);
        }
    }

    let mut footnotes = NoteMerger::from_base(
        "word/footnotes.xml",
        "w:footnotes",
        "w:footnote",
        REL_TYPE_FOOTNOTES,
        &base_parts,
        &base_label,
    )?;
    let mut endnotes = NoteMerger::from_base(
        "word/endnotes.xml",
        "w:endnotes",
        "w:endnote",
        REL_TYPE_ENDNOTES,
        &base_parts,
        &base_label,
    )?;
    let mut numbering = NumberingMerger::from_base(&base_parts, &base_label)?;
    let base_had_comments = named(&base_parts, "word/comments.xml").is_some();
    let mut comments_open: Option<String> = None;
    let mut comments_inner = String::new();
    let mut next_comment_id = 0usize;
    if let Some(bytes) = named(&base_parts, "word/comments.xml") {
        let text = std::str::from_utf8(bytes)
            .map_err(|err| malformed(format!("{base_label}: comments are not UTF-8: {err}")))?;
        let (open, inner) = split_comments_root(text, &base_label)?;
        comments_open = Some(open.to_string());
        comments_inner.push_str(inner);
        for (id, _) in comment_elements(inner, &base_label)? {
            if let Ok(number) = id.parse::<usize>() {
                next_comment_id = next_comment_id.max(number + 1);
            }
        }
    }
    let mut comments_added = false;
    let mut comments_typed = base_had_comments;

    let mut package = MergePackage::new(base_parts, &base_label)?;
    let mut merged_blocks = base_document.blocks.clone();
    let mut current_section = base_document.section.clone();

    for path in inputs.iter().skip(1) {
        if format_from_path(path)? != "docx" {
            return Err(OfficeError::new(
                CODE_OFFICE_FORMAT,
                format!("merge inputs must be .docx paths, got {}", path.display()),
            ));
        }
        let label = path.display().to_string();
        let parts = read_package(path)?;
        for (name, _) in &parts {
            if !is_supported_appended_part(name) {
                return Err(unsupported(format!(
                    "{label} contains package part {name}; merge supports text/table DOCX with images, hyperlinks, comments, headers/footers and styles, not this part"
                )));
            }
        }
        let source_styles = styles_bytes(&parts, path)?;
        let source_styles_xml = std::str::from_utf8(source_styles)
            .map_err(|err| malformed(format!("{label}: word/styles.xml is not UTF-8: {err}")))?;
        let style_changes = style_merger.merge(source_styles_xml, &label)?;
        let source_revisions = collect_revision_ids_from_parts(&parts, &label)?;
        let mut revision_map: BTreeMap<String, String> = BTreeMap::new();
        for id in source_revisions {
            let new_id = next_revision_id;
            next_revision_id += 1;
            revision_map.insert(id.to_string(), new_id.to_string());
        }
        let (rel_map, rel_ids) =
            package.copy_document_relationships(&parts, &style_changes, &revision_map, &label)?;
        let numbering_map = numbering.append(&mut package, &parts, &label, &style_changes)?;

        let mut comment_map: BTreeMap<String, String> = BTreeMap::new();
        if let Some(bytes) = named(&parts, "word/comments.xml") {
            let text = std::str::from_utf8(bytes)
                .map_err(|err| malformed(format!("{label}: comments are not UTF-8: {err}")))?;
            let (open, source_inner) = split_comments_root(text, &label)?;
            if comments_open.is_none() {
                comments_open = Some(open.to_string());
            }
            for (old_id, element) in comment_elements(source_inner, &label)? {
                if comment_map.contains_key(&old_id) {
                    return Err(malformed(format!(
                        "{label}: duplicate comment id {old_id:?}"
                    )));
                }
                let new_id = next_comment_id;
                next_comment_id += 1;
                let mut id_map = BTreeMap::new();
                id_map.insert(old_id.clone(), new_id.to_string());
                let mut rewritten =
                    rewrite_selected_tags(&element, &["w:comment"], "w:id", &id_map);
                rewritten = rewrite_selected_tags(&rewritten, REVISION_TAGS, "w:id", &revision_map);
                for attr in ["r:id", "r:embed", "r:link"] {
                    rewritten = rewrite_attrs(&rewritten, attr, &rel_map);
                }
                rewritten = rewrite_selected_tags(
                    &rewritten,
                    style_reference_tags(),
                    "w:val",
                    &style_changes,
                );
                comment_map.insert(old_id, new_id.to_string());
                comments_inner.push_str(&rewritten);
                comments_added = true;
            }
            if comments_added && !comments_typed {
                package.copy_content_type(
                    &parts,
                    "word/comments.xml",
                    "word/comments.xml",
                    &label,
                )?;
                comments_typed = true;
            }
            package.ensure_comments_relationship();
        }

        let xml = document_xml(&parts, path)?.to_string();
        let document = parse_docx_document(&xml, &label)?;
        for (name, uri) in document_namespaces(&document.prefix, &label)? {
            if let Some(existing) = base_namespaces.get(&name) {
                if existing != &uri {
                    return Err(unsupported(format!(
                        "{label}: namespace prefix {name:?} is bound to {existing:?} here but {uri:?} in the base document"
                    )));
                }
            } else {
                merged_namespaces.entry(name).or_insert(uri);
            }
        }
        let footnote_map = footnotes.append(
            &mut package,
            &parts,
            &label,
            &rel_map,
            &style_changes,
            &rel_ids,
            &revision_map,
        )?;
        let endnote_map = endnotes.append(
            &mut package,
            &parts,
            &label,
            &rel_map,
            &style_changes,
            &rel_ids,
            &revision_map,
        )?;
        let mut bookmark_id_map: BTreeMap<String, String> = BTreeMap::new();
        let mut bookmark_name_map: BTreeMap<String, String> = BTreeMap::new();
        let mut source_bookmark_ids: BTreeSet<String> = BTreeSet::new();
        for (old_id, name) in collect_bookmark_starts(&document.blocks) {
            if !source_bookmark_ids.insert(old_id.clone()) {
                return Err(malformed(format!(
                    "{label}: duplicate bookmark id {old_id:?}"
                )));
            }
            let new_id = next_bookmark_id.to_string();
            next_bookmark_id += 1;
            bookmark_id_map.insert(old_id, new_id);
            if !name.is_empty() {
                let new_name = if bookmark_names.contains(&name) {
                    fresh_bookmark_name(&name, &bookmark_names)
                } else {
                    name.clone()
                };
                bookmark_names.insert(new_name.clone());
                if new_name != name {
                    bookmark_name_map.insert(name, new_name);
                }
            }
        }
        let mut appended_blocks = Vec::with_capacity(document.blocks.len());
        for (index, block) in document.blocks.iter().enumerate() {
            ensure_mergeable_block(block, index, path)?;
            check_relationship_refs(block, &rel_ids, &format!("{label}: block {}", index + 1))?;
            let mut rewritten = block.clone();
            for attr in ["r:id", "r:embed", "r:link"] {
                rewritten = rewrite_attrs(&rewritten, attr, &rel_map);
            }
            rewritten = rewrite_selected_tags(
                &rewritten,
                &[
                    "w:commentRangeStart",
                    "w:commentRangeEnd",
                    "w:commentReference",
                ],
                "w:id",
                &comment_map,
            );
            rewritten = rewrite_selected_tags(
                &rewritten,
                &["w:bookmarkStart", "w:bookmarkEnd"],
                "w:id",
                &bookmark_id_map,
            );
            rewritten = rewrite_selected_tags(
                &rewritten,
                &["w:bookmarkStart"],
                "w:name",
                &bookmark_name_map,
            );
            rewritten = rewrite_attrs(&rewritten, "w:anchor", &bookmark_name_map);
            rewritten = rewrite_selected_tags(&rewritten, REVISION_TAGS, "w:id", &revision_map);
            rewritten = rewrite_selected_tags(&rewritten, &["w:numId"], "w:val", &numbering_map);
            rewritten =
                rewrite_selected_tags(&rewritten, &["w:footnoteReference"], "w:id", &footnote_map);
            rewritten =
                rewrite_selected_tags(&rewritten, &["w:endnoteReference"], "w:id", &endnote_map);
            rewritten =
                rewrite_selected_tags(&rewritten, style_reference_tags(), "w:val", &style_changes);
            appended_blocks.push(rewritten);
        }
        let rewritten_section = if let Some(section) = document.section {
            check_relationship_refs(&section, &rel_ids, &format!("{label}: section"))?;
            let mut rewritten = section;
            for attr in ["r:id", "r:embed", "r:link"] {
                rewritten = rewrite_attrs(&rewritten, attr, &rel_map);
            }
            Some(rewritten)
        } else {
            None
        };
        if let Some(section) = rewritten_section {
            if current_section.as_deref() != Some(section.as_str()) {
                let prior = current_section
                    .clone()
                    .unwrap_or_else(|| "<w:sectPr/>".to_string());
                merged_blocks.push(section_break_paragraph(&prior));
                current_section = Some(section);
            }
            merged_blocks.extend(appended_blocks);
        } else {
            merged_blocks.extend(appended_blocks);
        }
    }

    numbering.finish(&mut package);
    footnotes.finish(&mut package);
    endnotes.finish(&mut package);
    if comments_added || base_had_comments {
        package.ensure_comments_relationship();
        if let Some(open) = comments_open {
            set_part(
                &mut package.parts,
                "word/comments.xml",
                format!("{open}{comments_inner}</w:comments>").into_bytes(),
            );
        }
    }
    let updated_styles = style_merger.render(&base_styles_xml);
    set_part(
        &mut package.parts,
        "word/styles.xml",
        updated_styles.into_bytes(),
    );

    let mut added_namespaces = BTreeMap::new();
    for (name, uri) in &merged_namespaces {
        if !base_namespaces.contains_key(name) {
            added_namespaces.insert(name.clone(), uri.clone());
        }
    }
    add_document_namespaces(
        &mut base_document.prefix,
        &base_namespaces,
        &added_namespaces,
    )?;
    let mut document = String::new();
    document.push_str(&base_document.prefix);
    for block in &merged_blocks {
        document.push_str(block);
    }
    if let Some(section) = &current_section {
        document.push_str(section);
    }
    document.push_str(&base_document.suffix);
    set_part(
        &mut package.parts,
        "word/document.xml",
        document.into_bytes(),
    );
    let parts = package.write_parts();
    write_zip_bytes(output, parts)?;
    let summary = read(output)?;
    let bytes = fs::metadata(output)
        .map_err(|err| {
            OfficeError::new(
                CODE_OFFICE_IO,
                format!("metadata {}: {err}", output.display()),
            )
        })?
        .len();
    Ok(MergeSummary {
        path: output.display().to_string(),
        format: "docx".to_string(),
        bytes,
        inputs: inputs.len(),
        paragraphs: summary.paragraphs.len(),
        tables: summary.tables.len(),
        sheets: None,
        slides: None,
    })
}

fn is_heading_level(block: &str, level: usize) -> bool {
    if !block.starts_with("<w:p>") && !block.starts_with("<w:p ") {
        return false;
    }
    let value = tag_attrs(block, "<w:pStyle")
        .get("w:val")
        .cloned()
        .unwrap_or_default();
    let Some(digits) = value
        .strip_prefix("Heading")
        .or_else(|| value.strip_prefix("heading"))
    else {
        return false;
    };
    digits.parse::<usize>().ok() == Some(level)
}

fn split_groups(document: &DocxDocument, mode: SplitMode) -> OfficeResult<Vec<Vec<String>>> {
    let groups: Vec<Vec<String>> = match mode {
        SplitMode::Heading(level) => {
            if !(1..=6).contains(&level) {
                return Err(OfficeError::new(
                    CODE_OFFICE_SPEC,
                    format!("split heading level must be 1-6, got {level}"),
                ));
            }
            let mut groups: Vec<Vec<String>> = Vec::new();
            let mut current: Vec<String> = Vec::new();
            for block in &document.blocks {
                if is_heading_level(block, level) && !current.is_empty() {
                    groups.push(std::mem::take(&mut current));
                }
                current.push(block.clone());
            }
            if !current.is_empty() {
                groups.push(current);
            }
            if groups.len() < 2 {
                return Err(OfficeError::new(
                    CODE_OFFICE_SPEC,
                    format!(
                        "no Heading{level} boundary produced more than one part; use --by blocks --blocks N for a fixed-size split"
                    ),
                ));
            }
            groups
        }
        SplitMode::Blocks(size) => {
            if size == 0 {
                return Err(OfficeError::new(
                    CODE_OFFICE_SPEC,
                    "split block size must be at least 1".to_string(),
                ));
            }
            if document.blocks.len() <= size {
                return Err(OfficeError::new(
                    CODE_OFFICE_SPEC,
                    format!(
                        "document has {} block(s); --blocks {size} leaves a single part",
                        document.blocks.len()
                    ),
                ));
            }
            document
                .blocks
                .chunks(size)
                .map(|chunk| chunk.to_vec())
                .collect()
        }
    };
    if groups.len() > MAX_SPLIT_PARTS {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            format!(
                "split would create {} parts; the limit is {MAX_SPLIT_PARTS}",
                groups.len()
            ),
        ));
    }
    Ok(groups)
}

/// Split a DOCX into `stem-01.docx`, `stem-02.docx`, ... in `into`.
///
/// Every output keeps a complete copy of the input package (styles, headers,
/// footers, media, comments, relationships) with only `word/document.xml`
/// rewritten to the blocks of that part. Existing outputs are refused before
/// any file is written unless `overwrite` is true.
pub fn split_docx(
    input: &Path,
    into: &Path,
    mode: SplitMode,
    overwrite: bool,
) -> OfficeResult<SplitSummary> {
    if format_from_path(input)? != "docx" {
        return Err(OfficeError::new(
            CODE_OFFICE_FORMAT,
            format!("split only supports .docx input, got {}", input.display()),
        ));
    }
    let parts = read_package(input)?;
    let xml = document_xml(&parts, input)?.to_string();
    let document = parse_docx_document(&xml, &input.display().to_string())?;
    let groups = split_groups(&document, mode)?;

    if into.exists() && !into.is_dir() {
        return Err(OfficeError::new(
            CODE_OFFICE_IO,
            format!("split destination {} is not a directory", into.display()),
        ));
    }
    let stem = input
        .file_stem()
        .and_then(|value| value.to_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("document");
    let width = groups.len().to_string().len().max(2);
    let targets: Vec<PathBuf> = (0..groups.len())
        .map(|index| into.join(format!("{stem}-{:0width$}.docx", index + 1, width = width)))
        .collect();
    if !overwrite {
        if let Some(existing) = targets.iter().find(|target| target.exists()) {
            return Err(OfficeError::new(
                CODE_OFFICE_EXISTS,
                format!(
                    "{} already exists; pass overwrite/--overwrite to replace it",
                    existing.display()
                ),
            ));
        }
    }
    fs::create_dir_all(into).map_err(|err| {
        OfficeError::new(CODE_OFFICE_IO, format!("create {}: {err}", into.display()))
    })?;

    let mut split_parts = Vec::with_capacity(groups.len());
    for (index, group) in groups.iter().enumerate() {
        let xml = document_for_blocks(&document, group);
        let files: Vec<(String, Vec<u8>)> = parts
            .iter()
            .map(|(name, bytes)| {
                if name == "word/document.xml" {
                    (name.clone(), xml.as_bytes().to_vec())
                } else {
                    (name.clone(), bytes.clone())
                }
            })
            .collect();
        let target = &targets[index];
        write_zip_bytes(target, files)?;
        let summary = read(target)?;
        let bytes = fs::metadata(target)
            .map_err(|err| {
                OfficeError::new(
                    CODE_OFFICE_IO,
                    format!("metadata {}: {err}", target.display()),
                )
            })?
            .len();
        split_parts.push(SplitPart {
            path: target.display().to_string(),
            bytes,
            paragraphs: summary.paragraphs.len(),
            tables: summary.tables.len(),
            slides: 0,
            sheets: 0,
        });
    }
    let by = match mode {
        SplitMode::Heading(_) => "heading",
        SplitMode::Blocks(_) => "blocks",
    };
    Ok(SplitSummary {
        path: input.display().to_string(),
        format: "docx".to_string(),
        by: by.to_string(),
        parts: split_parts,
    })
}
