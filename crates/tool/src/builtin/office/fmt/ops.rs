//! Native DOCX merge and split.
//!
//! Both operations stay inside the package layer: merge inserts complete
//! top-level `<w:p>`/`<w:tbl>` blocks from appended documents before the base
//! document's final `<w:sectPr>`, and split partitions those same blocks into
//! separate copies of the package. Nothing is converted through a model or
//! dropped silently: appended documents with parts or references that cannot
//! be re-bound (images, headers/footers, comments, styles that differ) are
//! refused before any output is written.

use std::collections::BTreeSet;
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
}

/// One file produced by `split_docx`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitPart {
    pub path: String,
    pub bytes: u64,
    pub paragraphs: usize,
    pub tables: usize,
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

/// Plain appended documents are the only ones whose blocks can be lifted into
/// another package without re-binding relationships. These are exactly the
/// parts `fmt::write` emits for a text/table DOCX, plus optional properties.
const PLAIN_DOCX_PARTS: &[&str] = &[
    "[Content_Types].xml",
    "_rels/.rels",
    "word/document.xml",
    "word/styles.xml",
    "word/_rels/document.xml.rels",
    "docProps/core.xml",
    "docProps/app.xml",
];

/// Raw body features that reference another package part or store a state we
/// cannot safely transplant into a different document. Base documents keep
/// their own package and may use all of them; appended ones may not.
const APPEND_UNSUPPORTED: &[(&str, &str)] = &[
    ("<w:drawing", "embedded drawings/images"),
    ("<w:pict", "legacy pictures"),
    ("<w:object", "embedded objects"),
    ("<w:txbxContent", "text boxes"),
    ("<w:commentRangeStart", "comments"),
    ("<w:commentRangeEnd", "comments"),
    ("<w:commentReference", "comments"),
    ("<w:headerReference", "headers/footers"),
    ("<w:footerReference", "headers/footers"),
    ("<w:footnoteReference", "footnotes"),
    ("<w:endnoteReference", "endnotes"),
    ("<w:hyperlink", "hyperlinks"),
    ("<w:bookmarkStart", "bookmarks"),
    ("<w:bookmarkEnd", "bookmarks"),
    ("<w:numPr", "numbering"),
    ("<w:fldSimple", "fields"),
    ("<w:fldChar", "fields"),
    ("<w:instrText", "fields"),
    ("<w:sectPr", "section breaks"),
    ("<mc:AlternateContent", "alternate content"),
    ("<w:ins ", "tracked changes"),
    ("<w:del ", "tracked changes"),
    ("r:id=", "relationship references"),
    ("r:embed=", "relationship references"),
    ("r:link=", "relationship references"),
    ("r:dm=", "relationship references"),
    ("r:lo=", "relationship references"),
    ("r:qs=", "relationship references"),
    ("r:cs=", "relationship references"),
];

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
fn read_package(path: &Path) -> OfficeResult<Vec<(String, Vec<u8>)>> {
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

fn ensure_plain_appended_parts(parts: &[(String, Vec<u8>)], path: &Path) -> OfficeResult<()> {
    for (name, _) in parts {
        if !PLAIN_DOCX_PARTS.contains(&name.as_str()) {
            return Err(unsupported(format!(
                "{} contains package part {name}; merging appended documents only supports plain DOCX packages (paragraphs/tables, no images, headers/footers, comments or custom parts)",
                path.display()
            )));
        }
    }
    let rels = named(parts, "word/_rels/document.xml.rels").ok_or_else(|| {
        unsupported(format!(
            "{} has no word/_rels/document.xml.rels styles relationship",
            path.display()
        ))
    })?;
    let text = std::str::from_utf8(rels).map_err(|err| {
        malformed(format!(
            "{}: document relationships are not UTF-8: {err}",
            path.display()
        ))
    })?;
    let relationships = text.matches("<Relationship ").count();
    if relationships != 1 || !text.contains("relationships/styles") {
        return Err(unsupported(format!(
            "{} has relationships other than styles; merging appended documents refuses to re-bind them",
            path.display()
        )));
    }
    Ok(())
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

/// Merge two or more DOCX files by appending every top-level block of each
/// later document before the base document's final section properties.
///
/// The base package is preserved (including its headers, footers, comments
/// and media); appended documents must be plain text/table packages whose
/// `word/styles.xml` is byte-identical to the base. Anything else is refused
/// with `office_unsupported` before the output is written.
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
    let mut base_parts = read_package(&inputs[0])?;
    let base_styles = styles_bytes(&base_parts, &inputs[0])?.to_vec();
    let base_xml = document_xml(&base_parts, &inputs[0])?.to_string();
    let base_document = parse_docx_document(&base_xml, &inputs[0].display().to_string())?;
    let mut merged = base_document.blocks.clone();

    for path in inputs.iter().skip(1) {
        if format_from_path(path)? != "docx" {
            return Err(OfficeError::new(
                CODE_OFFICE_FORMAT,
                format!("merge inputs must be .docx paths, got {}", path.display()),
            ));
        }
        let parts = read_package(path)?;
        ensure_plain_appended_parts(&parts, path)?;
        if styles_bytes(&parts, path)? != base_styles.as_slice() {
            return Err(unsupported(format!(
                "{} has a different word/styles.xml from {}; merge refuses to guess a style mapping",
                path.display(),
                inputs[0].display()
            )));
        }
        let xml = document_xml(&parts, path)?.to_string();
        let document = parse_docx_document(&xml, &path.display().to_string())?;
        for (index, block) in document.blocks.iter().enumerate() {
            ensure_mergeable_block(block, index, path)?;
            merged.push(block.clone());
        }
    }

    let document = document_for_blocks(&base_document, &merged);
    let mut replaced = false;
    for (name, bytes) in &mut base_parts {
        if name == "word/document.xml" {
            *bytes = document.as_bytes().to_vec();
            replaced = true;
            break;
        }
    }
    if !replaced {
        return Err(malformed(format!(
            "{} is missing word/document.xml",
            inputs[0].display()
        )));
    }
    write_zip_bytes(output, base_parts)?;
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
