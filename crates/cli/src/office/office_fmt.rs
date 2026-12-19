//! Native OOXML read/write for the `h-agent office` command.
//!
//! This is the Python-free path: DOCX and XLSX can be created and read back;
//! PPTX can be read and written as title-and-bullet text slides. The package
//! layer uses `zip` only, and the XML is generated directly so the tool has no
//! Office engine, no Python, and no GUI dependency.
//!
//! The public surface is deliberately JSON-shaped. The CLI owns argument
//! parsing; this module owns the file format and the error codes.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub const CODE_OFFICE_FORMAT: &str = "office_format";
pub const CODE_OFFICE_UNSUPPORTED: &str = "office_unsupported";
pub const CODE_OFFICE_MALFORMED: &str = "office_malformed";
pub const CODE_OFFICE_IO: &str = "office_io";
pub const CODE_OFFICE_SPEC: &str = "office_spec";

/// A single OOXML part larger than this is rejected instead of inflated into
/// memory. Real document parts are far smaller; the cap turns a zip bomb into
/// `office_malformed` rather than an OOM.
const MAX_PART_BYTES: u64 = 64 * 1024 * 1024;
/// The sum across every XML part a workbook reader inflates. A package full of
/// individually legal 64 MiB parts is still a memory bomb.
const MAX_TOTAL_XML_BYTES: u64 = 128 * 1024 * 1024;
const MAX_SHEETS: usize = 64;
const MAX_ROWS: usize = 100_000;

static OFFICE_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct OfficeError {
    code: &'static str,
    message: String,
}

impl OfficeError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn code(&self) -> &'static str {
        self.code
    }
}

impl std::fmt::Display for OfficeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OfficeError {}

pub type OfficeResult<T> = Result<T, OfficeError>;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct OfficeSummary {
    pub path: String,
    pub format: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paragraphs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<Vec<Vec<String>>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sheets: Vec<SheetSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slides: Vec<SlideSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetSummary {
    pub name: String,
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideSummary {
    pub index: usize,
    pub text: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WriteSpec {
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub blocks: Vec<Block>,
    #[serde(default)]
    pub sheets: Vec<Sheet>,
    #[serde(default)]
    pub slides: Vec<Slide>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Block {
    Paragraph {
        text: String,
        #[serde(default)]
        style: Option<String>,
    },
    Heading {
        text: String,
        #[serde(default = "default_heading_level")]
        level: u8,
    },
    Table {
        rows: Vec<Vec<String>>,
    },
}

fn default_heading_level() -> u8 {
    1
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sheet {
    #[serde(default = "default_sheet_name")]
    pub name: String,
    pub rows: Vec<Vec<Value>>,
}

fn default_sheet_name() -> String {
    "Sheet1".into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Slide {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub bullets: Vec<String>,
}

/// Read an Office file into a compact, deterministic summary.
pub fn read(path: &Path) -> OfficeResult<OfficeSummary> {
    let bytes = fs::metadata(path)
        .map_err(|err| OfficeError::new(CODE_OFFICE_IO, format!("metadata: {err}")))?
        .len();
    let mut archive = open_zip(path)?;
    let format = format_from_path(path)?;
    let mut summary = OfficeSummary {
        path: path.display().to_string(),
        format: format.clone(),
        bytes,
        ..OfficeSummary::default()
    };
    match format.as_str() {
        "docx" => read_docx(&mut archive, &mut summary)?,
        "xlsx" => read_xlsx(&mut archive, &mut summary)?,
        "pptx" => read_pptx(&mut archive, &mut summary)?,
        other => {
            return Err(OfficeError::new(
                CODE_OFFICE_UNSUPPORTED,
                format!("unsupported Office format: {other}"),
            ))
        }
    }
    Ok(summary)
}

/// Write a DOCX, XLSX or PPTX from a JSON-shaped specification.
///
/// The PPTX writer emits one title-and-bullets text slide per `slides` entry on
/// a blank 16:9 layout. It does not copy a template, add images or notes, or
/// silently drop a feature it cannot represent.
pub fn write(path: &Path, spec: &WriteSpec) -> OfficeResult<OfficeSummary> {
    let path_format = format_from_path(path)?;
    let format = match spec.format.as_deref() {
        Some(value) if !value.trim().is_empty() => value.trim().to_ascii_lowercase(),
        _ => path_format.clone(),
    };
    if format != path_format {
        return Err(OfficeError::new(
            CODE_OFFICE_FORMAT,
            format!(
                "spec format {format:?} does not match path {}",
                path.display()
            ),
        ));
    }
    match format.as_str() {
        "docx" => {
            if spec.blocks.is_empty() {
                return Err(OfficeError::new(
                    CODE_OFFICE_SPEC,
                    "a docx spec needs at least one block; nothing was written".to_string(),
                ));
            }
            write_docx(path, spec)
        }
        "xlsx" => write_xlsx(path, spec),
        "pptx" => write_pptx(path, spec),
        other => Err(OfficeError::new(
            CODE_OFFICE_UNSUPPORTED,
            format!("unsupported Office format: {other}"),
        )),
    }
}

fn format_from_path(path: &Path) -> OfficeResult<String> {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "docx" | "xlsx" | "pptx" => Ok(ext),
        _ => Err(OfficeError::new(
            CODE_OFFICE_FORMAT,
            format!(
                "expected a .docx, .xlsx or .pptx path, got {}",
                path.display()
            ),
        )),
    }
}

fn open_zip(path: &Path) -> OfficeResult<ZipArchive<fs::File>> {
    let file = fs::File::open(path).map_err(|err| {
        OfficeError::new(CODE_OFFICE_IO, format!("open {}: {err}", path.display()))
    })?;
    ZipArchive::new(file).map_err(|err| {
        OfficeError::new(
            CODE_OFFICE_MALFORMED,
            format!("{} is not a readable OOXML package: {err}", path.display()),
        )
    })
}

fn read_part_budget(
    archive: &mut ZipArchive<fs::File>,
    name: &str,
    total: &mut u64,
) -> OfficeResult<Vec<u8>> {
    let file = archive.by_name(name).map_err(|err| {
        OfficeError::new(
            CODE_OFFICE_MALFORMED,
            format!("package is missing {name}: {err}"),
        )
    })?;
    let mut limited = file.take(MAX_PART_BYTES + 1);
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .map_err(|err| OfficeError::new(CODE_OFFICE_IO, format!("read {name}: {err}")))?;
    if bytes.len() as u64 > MAX_PART_BYTES {
        return Err(OfficeError::new(
            CODE_OFFICE_MALFORMED,
            format!("{name} is larger than {MAX_PART_BYTES} bytes"),
        ));
    }
    *total = total.checked_add(bytes.len() as u64).ok_or_else(|| {
        OfficeError::new(CODE_OFFICE_MALFORMED, "package size overflow".to_string())
    })?;
    if *total > MAX_TOTAL_XML_BYTES {
        return Err(OfficeError::new(
            CODE_OFFICE_MALFORMED,
            format!("package XML exceeds {MAX_TOTAL_XML_BYTES} bytes"),
        ));
    }
    Ok(bytes)
}

fn read_text_part_budget(
    archive: &mut ZipArchive<fs::File>,
    name: &str,
    total: &mut u64,
) -> OfficeResult<String> {
    let bytes = read_part_budget(archive, name, total)?;
    String::from_utf8(bytes).map_err(|err| {
        OfficeError::new(CODE_OFFICE_MALFORMED, format!("{name} is not UTF-8: {err}"))
    })
}

fn read_docx(archive: &mut ZipArchive<fs::File>, summary: &mut OfficeSummary) -> OfficeResult<()> {
    let mut total = 0u64;
    let xml = read_text_part_budget(archive, "word/document.xml", &mut total)?;
    let body = between(&xml, "<w:body", "</w:body>").unwrap_or(xml.as_str());
    let (without_tables, tables) = extract_tables(body);
    summary.tables = tables;
    for paragraph in elements(&without_tables, "<w:p", "</w:p>") {
        let text = collect_tag_text(paragraph, "w:t");
        if !text.trim().is_empty() {
            summary.paragraphs.push(text);
        }
    }
    Ok(())
}

fn extract_tables(body: &str) -> (String, Vec<Vec<Vec<String>>>) {
    let mut remaining = String::with_capacity(body.len());
    let mut tables = Vec::new();
    let mut cursor = 0;
    while let Some(start) = body[cursor..].find("<w:tbl") {
        let start = cursor + start;
        remaining.push_str(&body[cursor..start]);
        let Some(end) = body[start..].find("</w:tbl>") else {
            remaining.push_str(&body[start..]);
            return (remaining, tables);
        };
        let end = start + end + "</w:tbl>".len();
        let table_xml = &body[start..end];
        let mut rows = Vec::new();
        for row in elements(table_xml, "<w:tr>", "</w:tr>") {
            let mut cells = Vec::new();
            for cell in elements(row, "<w:tc>", "</w:tc>") {
                cells.push(collect_tag_text(cell, "w:t"));
            }
            rows.push(cells);
        }
        tables.push(rows);
        cursor = end;
    }
    remaining.push_str(&body[cursor..]);
    (remaining, tables)
}

fn read_xlsx(archive: &mut ZipArchive<fs::File>, summary: &mut OfficeSummary) -> OfficeResult<()> {
    let mut total = 0u64;
    let has_shared = archive
        .file_names()
        .any(|name| name.is_ok_and(|name| name == "xl/sharedStrings.xml"));
    let shared = if has_shared {
        let xml = read_text_part_budget(archive, "xl/sharedStrings.xml", &mut total)?;
        elements(&xml, "<si", "</si>")
            .into_iter()
            .map(|item| collect_tag_text(item, "t"))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };

    let mut sheets = read_sheet_labels(archive, &mut total);
    if sheets.is_empty() {
        let mut names = archive
            .file_names()
            .filter_map(|name| name.ok().map(|name| name.into_owned()))
            .filter(|name| name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml"))
            .collect::<Vec<_>>();
        names.sort_by_key(|name| sheet_number(name));
        sheets = names
            .into_iter()
            .enumerate()
            .map(|(index, name)| (format!("Sheet{}", index + 1), name))
            .collect();
    }
    if sheets.len() > MAX_SHEETS {
        return Err(OfficeError::new(
            CODE_OFFICE_MALFORMED,
            format!(
                "workbook has {} sheets; maximum is {MAX_SHEETS}",
                sheets.len()
            ),
        ));
    }
    let mut row_count = 0usize;
    for (label, name) in &sheets {
        let xml = read_text_part_budget(archive, name, &mut total)?;
        let mut rows = Vec::new();
        for row in elements(&xml, "<row", "</row>") {
            row_count = row_count.checked_add(1).ok_or_else(|| {
                OfficeError::new(CODE_OFFICE_MALFORMED, "row count overflow".to_string())
            })?;
            if row_count > MAX_ROWS {
                return Err(OfficeError::new(
                    CODE_OFFICE_MALFORMED,
                    format!("workbook has more than {MAX_ROWS} rows"),
                ));
            }
            let mut cells = Vec::new();
            for cell in elements(row, "<c", "</c>") {
                let attrs = tag_attrs(cell, "<c");
                let kind = attrs.get("t").map(String::as_str).unwrap_or("");
                let value = if kind == "inlineStr" {
                    collect_tag_text(cell, "t")
                } else {
                    let raw = collect_tag_text(cell, "v");
                    if kind == "s" {
                        raw.trim()
                            .parse::<usize>()
                            .ok()
                            .and_then(|idx| shared.get(idx).cloned())
                            .unwrap_or_default()
                    } else if kind == "b" {
                        if raw.trim() == "1" {
                            "true".to_string()
                        } else {
                            "false".to_string()
                        }
                    } else if let Some(formula) = between(cell, "<f", "</f>") {
                        let formula = formula.trim();
                        if formula.is_empty() {
                            raw
                        } else {
                            format!("={formula}")
                        }
                    } else {
                        raw
                    }
                };
                cells.push(value);
            }
            rows.push(cells);
        }
        summary.sheets.push(SheetSummary {
            name: label.clone(),
            rows,
        });
    }
    Ok(())
}

/// `(sheet name, package path)` in workbook order, or empty when the workbook
/// parts are absent or unreadable.
fn read_sheet_labels(archive: &mut ZipArchive<fs::File>, total: &mut u64) -> Vec<(String, String)> {
    let Ok(workbook) = read_text_part_budget(archive, "xl/workbook.xml", total) else {
        return Vec::new();
    };
    let rels =
        read_text_part_budget(archive, "xl/_rels/workbook.xml.rels", total).unwrap_or_default();
    let mut targets = BTreeMap::new();
    for tag in self_closing_tags(&rels, "<Relationship") {
        let attrs = tag_attrs(tag, "<Relationship");
        if let Some(kind) = attrs.get("Type") {
            if !kind.ends_with("/worksheet") {
                continue;
            }
        }
        if let (Some(id), Some(target)) = (attrs.get("Id"), attrs.get("Target")) {
            targets.insert(id.clone(), package_path(target, "xl"));
        }
    }
    let mut sheets = Vec::new();
    for tag in self_closing_tags(&workbook, "<sheet ") {
        let attrs = tag_attrs(tag, "<sheet");
        let Some(name) = attrs.get("name") else {
            continue;
        };
        let Some(id) = attrs.get("r:id") else {
            continue;
        };
        if let Some(target) = targets.get(id) {
            sheets.push((unescape_xml(name), target.clone()));
        }
    }
    sheets
}

fn package_path(target: &str, base: &str) -> String {
    let absolute = target.starts_with('/')
        || target
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('/'));
    let mut parts = if absolute {
        Vec::new()
    } else {
        base.split('/')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
    };
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// Every self-closing or opening tag that starts with `open`, cut at its `>`.
fn self_closing_tags<'a>(xml: &'a str, open: &str) -> Vec<&'a str> {
    let mut tags = Vec::new();
    let mut cursor = 0;
    while let Some(start) = xml[cursor..].find(open) {
        let start = cursor + start;
        let after = xml.as_bytes().get(start + open.len()).copied();
        let boundary_ok = open.ends_with('>')
            || open.ends_with(' ')
            || matches!(
                after,
                Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')
            );
        if !boundary_ok {
            cursor = start + open.len();
            continue;
        }
        let Some(end) = xml[start..].find('>') else {
            break;
        };
        let end = start + end + 1;
        tags.push(&xml[start..end]);
        cursor = end;
    }
    tags
}

fn read_pptx(archive: &mut ZipArchive<fs::File>, summary: &mut OfficeSummary) -> OfficeResult<()> {
    let mut total = 0u64;
    let mut names = presentation_slide_parts(archive, &mut total).unwrap_or_default();
    if names.is_empty() {
        names = archive
            .file_names()
            .filter_map(|name| name.ok().map(|name| name.into_owned()))
            .filter(|name| name.starts_with("ppt/slides/slide") && name.ends_with(".xml"))
            .collect::<Vec<_>>();
        names.sort_by_key(|name| slide_number(name));
    }
    for (index, name) in names.iter().enumerate() {
        let xml = read_text_part_budget(archive, name, &mut total)?;
        let text = elements(&xml, "<a:t", "</a:t>")
            .into_iter()
            .filter_map(|item| {
                let start = item.find('>')? + 1;
                let end = item.rfind("</a:t>")?;
                Some(&item[start..end])
            })
            .map(|inner| unescape_xml(inner.trim()))
            .filter(|item| !item.is_empty())
            .collect::<Vec<_>>();
        summary.slides.push(SlideSummary {
            index: index + 1,
            text,
        });
    }
    Ok(())
}

/// The `p:sldIdLst` order is the order a viewer shows slides in. The file names
/// (`slide1.xml`, `slide2.xml`, ...) are only a fallback: after a reorder or a
/// deletion they no longer describe the deck.
fn presentation_slide_parts(
    archive: &mut ZipArchive<fs::File>,
    total: &mut u64,
) -> Option<Vec<String>> {
    let rels = read_text_part_budget(archive, "ppt/_rels/presentation.xml.rels", total).ok()?;
    let mut targets = BTreeMap::new();
    for tag in self_closing_tags(&rels, "<Relationship") {
        let attrs = tag_attrs(tag, "<Relationship");
        if let Some(kind) = attrs.get("Type") {
            if !kind.ends_with("/slide") {
                continue;
            }
        }
        if let (Some(id), Some(target)) = (attrs.get("Id"), attrs.get("Target")) {
            targets.insert(id.clone(), package_path(target, "ppt"));
        }
    }
    let presentation = read_text_part_budget(archive, "ppt/presentation.xml", total).ok()?;
    let mut names = Vec::new();
    for tag in self_closing_tags(&presentation, "<p:sldId") {
        let attrs = tag_attrs(tag, "<p:sldId");
        if let Some(id) = attrs.get("r:id") {
            if let Some(name) = targets.get(id) {
                names.push(name.clone());
            }
        }
    }
    (!names.is_empty()).then_some(names)
}

fn slide_number(name: &str) -> usize {
    name.trim_start_matches("ppt/slides/slide")
        .trim_end_matches(".xml")
        .parse()
        .unwrap_or(usize::MAX)
}

fn sheet_number(name: &str) -> usize {
    name.trim_start_matches("xl/worksheets/sheet")
        .trim_end_matches(".xml")
        .parse()
        .unwrap_or(usize::MAX)
}

fn write_docx(path: &Path, spec: &WriteSpec) -> OfficeResult<OfficeSummary> {
    let mut document = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>"#,
    );
    for block in &spec.blocks {
        match block {
            Block::Paragraph { text, style } => {
                let style = style.as_deref().unwrap_or("Normal");
                document.push_str(&docx_paragraph(text, style));
            }
            Block::Heading { text, level } => {
                let style = format!("Heading{}", (*level).clamp(1, 6));
                document.push_str(&docx_paragraph(text, &style));
            }
            Block::Table { rows } => {
                document.push_str(&docx_table(rows));
            }
        }
    }
    document.push_str(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440"/></w:sectPr></w:body></w:document>"#,
    );

    let files = vec![
        ("[Content_Types].xml".to_string(), content_types_docx().to_string()),
        ("_rels/.rels".to_string(), root_rels_docx().to_string()),
        ("word/document.xml".to_string(), document),
        ("word/styles.xml".to_string(), docx_styles().to_string()),
        (
            "word/_rels/document.xml.rels".to_string(),
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#
                .to_string(),
        ),
        ("docProps/core.xml".to_string(), core_props().to_string()),
        ("docProps/app.xml".to_string(), app_props().to_string()),
    ];
    write_zip(path, files)?;
    let bytes = fs::metadata(path)
        .map_err(|err| OfficeError::new(CODE_OFFICE_IO, format!("metadata: {err}")))?
        .len();
    Ok(OfficeSummary {
        path: path.display().to_string(),
        format: "docx".into(),
        bytes,
        ..OfficeSummary::default()
    })
}

fn docx_paragraph(text: &str, style: &str) -> String {
    format!(
        r#"<w:p><w:pPr><w:pStyle w:val="{}"/></w:pPr><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
        escape_xml(style),
        escape_xml(text)
    )
}

fn docx_table(rows: &[Vec<String>]) -> String {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let width = 9360 / columns as i64;
    let mut out = String::from(
        r#"<w:tbl><w:tblPr><w:tblStyle w:val="TableGrid"/><w:tblW w:w="0" w:type="auto"/></w:tblPr><w:tblGrid>"#,
    );
    for _ in 0..columns {
        out.push_str(&format!(r#"<w:gridCol w:w="{width}"/>"#));
    }
    out.push_str("</w:tblGrid>");
    for row in rows {
        out.push_str("<w:tr>");
        for index in 0..columns {
            let text = row.get(index).map(String::as_str).unwrap_or("");
            out.push_str(&format!(
                r#"<w:tc><w:tcPr><w:tcW w:w="{width}" w:type="dxa"/></w:tcPr><w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p></w:tc>"#,
                escape_xml(text)
            ));
        }
        out.push_str("</w:tr>");
    }
    out.push_str("</w:tbl>");
    // A table immediately followed by another block is legal, but Word is
    // happier when a paragraph separates it from the section properties.
    out.push_str("<w:p/>");
    out
}

fn write_xlsx(path: &Path, spec: &WriteSpec) -> OfficeResult<OfficeSummary> {
    let sheets = if spec.sheets.is_empty() {
        vec![Sheet {
            name: default_sheet_name(),
            rows: Vec::new(),
        }]
    } else {
        spec.sheets.clone()
    };
    let mut files = vec![
        (
            "[Content_Types].xml".to_string(),
            content_types_xlsx(sheets.len()),
        ),
        ("_rels/.rels".to_string(), root_rels_xlsx().to_string()),
        ("xl/workbook.xml".to_string(), workbook_xml(&sheets)),
        (
            "xl/_rels/workbook.xml.rels".to_string(),
            workbook_rels(sheets.len()),
        ),
        ("xl/styles.xml".to_string(), xlsx_styles().to_string()),
    ];
    for (index, sheet) in sheets.iter().enumerate() {
        files.push((
            format!("xl/worksheets/sheet{}.xml", index + 1),
            sheet_xml(sheet),
        ));
    }
    write_zip(path, files)?;
    let bytes = fs::metadata(path)
        .map_err(|err| OfficeError::new(CODE_OFFICE_IO, format!("metadata: {err}")))?
        .len();
    Ok(OfficeSummary {
        path: path.display().to_string(),
        format: "xlsx".into(),
        bytes,
        sheets: sheets
            .iter()
            .map(|sheet| SheetSummary {
                name: sheet.name.clone(),
                rows: Vec::new(),
            })
            .collect(),
        ..OfficeSummary::default()
    })
}

fn write_pptx(path: &Path, spec: &WriteSpec) -> OfficeResult<OfficeSummary> {
    if spec.slides.is_empty() {
        return Err(OfficeError::new(
            CODE_OFFICE_FORMAT,
            "a PPTX write needs at least one slide",
        ));
    }
    let count = spec.slides.len();
    let mut files = vec![
        ("[Content_Types].xml".to_string(), content_types_pptx(count)),
        ("_rels/.rels".to_string(), root_rels_pptx().to_string()),
        (
            "ppt/presentation.xml".to_string(),
            pptx_presentation_xml(count),
        ),
        (
            "ppt/_rels/presentation.xml.rels".to_string(),
            pptx_presentation_rels(count),
        ),
        (
            "ppt/presProps.xml".to_string(),
            pptx_pres_props().to_string(),
        ),
        (
            "ppt/viewProps.xml".to_string(),
            pptx_view_props().to_string(),
        ),
        (
            "ppt/tableStyles.xml".to_string(),
            pptx_table_styles().to_string(),
        ),
        ("ppt/theme/theme1.xml".to_string(), pptx_theme().to_string()),
        (
            "ppt/slideMasters/slideMaster1.xml".to_string(),
            pptx_slide_master().to_string(),
        ),
        (
            "ppt/slideMasters/_rels/slideMaster1.xml.rels".to_string(),
            pptx_slide_master_rels().to_string(),
        ),
        (
            "ppt/slideLayouts/slideLayout1.xml".to_string(),
            pptx_slide_layout().to_string(),
        ),
        (
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels".to_string(),
            pptx_slide_layout_rels().to_string(),
        ),
        ("docProps/core.xml".to_string(), core_props().to_string()),
        ("docProps/app.xml".to_string(), pptx_app_props(count)),
    ];
    for (index, slide) in spec.slides.iter().enumerate() {
        let number = index + 1;
        files.push((
            format!("ppt/slides/slide{number}.xml"),
            pptx_slide_xml(slide),
        ));
        files.push((
            format!("ppt/slides/_rels/slide{number}.xml.rels"),
            pptx_slide_rels().to_string(),
        ));
    }
    write_zip(path, files)?;
    let bytes = fs::metadata(path)
        .map_err(|err| OfficeError::new(CODE_OFFICE_IO, format!("metadata: {err}")))?
        .len();
    Ok(OfficeSummary {
        path: path.display().to_string(),
        format: "pptx".into(),
        bytes,
        ..OfficeSummary::default()
    })
}

fn pptx_slide_xml(slide: &Slide) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>"#,
    );
    if let Some(title) = &slide.title {
        out.push_str(&format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title 1"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="609600" y="365125"/><a:ext cx="10972800" cy="1143000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr wrap="square" anchor="ctr"/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US" sz="3200" b="1"/><a:t xml:space="preserve">{}</a:t></a:r></a:p></p:txBody></p:sp>"#,
            escape_xml(title)
        ));
    }
    if !slide.bullets.is_empty() {
        let (y, height) = if slide.title.is_some() {
            (1600200, 4525963)
        } else {
            (685800, 5486400)
        };
        out.push_str(&format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="3" name="Content 2"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="609600" y="{y}"/><a:ext cx="10972800" cy="{height}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr wrap="square"/><a:lstStyle/>"#
        ));
        for bullet in &slide.bullets {
            out.push_str(&format!(
                r#"<a:p><a:pPr marL="342900" indent="-342900"><a:buFont typeface="Arial"/><a:buChar char="•"/></a:pPr><a:r><a:rPr lang="en-US" sz="2000"/><a:t xml:space="preserve">{}</a:t></a:r></a:p>"#,
                escape_xml(bullet)
            ));
        }
        out.push_str("</p:txBody></p:sp>");
    }
    out.push_str("</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>");
    out
}

fn pptx_presentation_xml(slides: usize) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" saveSubsetFonts="1"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst><p:sldIdLst>"#,
    );
    for index in 0..slides {
        out.push_str(&format!(
            r#"<p:sldId id="{}" r:id="rId{}"/>"#,
            256 + index,
            5 + index
        ));
    }
    out.push_str(
        r#"</p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/><p:notesSz cx="6858000" cy="12192000"/><p:defaultTextStyle><a:lvl1pPr><a:defRPr sz="1800"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill><a:latin typeface="+mn-lt"/><a:ea typeface="+mn-ea"/><a:cs typeface="+mn-cs"/></a:defRPr></a:lvl1pPr></p:defaultTextStyle></p:presentation>"#,
    );
    out
}

fn pptx_presentation_rels(slides: usize) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/presProps" Target="presProps.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/viewProps" Target="viewProps.xml"/><Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/tableStyles" Target="tableStyles.xml"/>"#,
    );
    for index in 0..slides {
        out.push_str(&format!(
            r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide{}.xml"/>"#,
            5 + index,
            index + 1
        ));
    }
    out.push_str("</Relationships>");
    out
}

fn pptx_slide_master() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sldMaster xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:bg><p:bgRef idx="1001"><a:schemeClr val="bg1"/></p:bgRef></p:bg><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr></p:spTree></p:cSld><p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst><p:hf sldNum="0" hdr="0" ftr="0" dt="0"/><p:txStyles><p:titleStyle><a:lvl1pPr algn="ctr"><a:defRPr sz="4400" b="1"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill><a:latin typeface="+mj-lt"/><a:ea typeface="+mj-ea"/><a:cs typeface="+mj-cs"/></a:defRPr></a:lvl1pPr></p:titleStyle><p:bodyStyle><a:lvl1pPr marL="342900" indent="-342900"><a:buFont typeface="Arial"/><a:buChar char="•"/><a:defRPr sz="2400"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill><a:latin typeface="+mn-lt"/><a:ea typeface="+mn-ea"/><a:cs typeface="+mn-cs"/></a:defRPr></a:lvl1pPr></p:bodyStyle><p:otherStyle><a:defPPr><a:defRPr lang="en-US"/></a:defPPr><a:lvl1pPr><a:defRPr sz="1800"/></a:lvl1pPr></p:otherStyle></p:txStyles></p:sldMaster>"#
}

fn pptx_slide_master_rels() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="../theme/theme1.xml"/></Relationships>"#
}

fn pptx_slide_layout() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sldLayout xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" type="blank" preserve="1"><p:cSld name="Blank"><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"#
}

fn pptx_slide_layout_rels() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/></Relationships>"#
}

fn pptx_slide_rels() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/></Relationships>"#
}

fn pptx_pres_props() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:presentationPr xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"/>"#
}

fn pptx_view_props() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:viewPr xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" lastView="sldView"><p:normalViewPr><p:restoredLeft sz="15611"/><p:restoredTop sz="94610"/></p:normalViewPr><p:slideViewPr><p:cSldViewPr><p:cViewPr varScale="1"><p:scale><a:sx n="100" d="100"/><a:sy n="100" d="100"/></p:scale><p:origin x="0" y="0"/></p:cViewPr><p:guideLst/></p:cSldViewPr></p:slideViewPr><p:gridSpacing cx="76200" cy="76200"/></p:viewPr>"#
}

fn pptx_table_styles() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><a:tblStyleLst xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" def="{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}"/>"#
}

fn pptx_theme() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="H"><a:themeElements><a:clrScheme name="H"><a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="1F2937"/></a:dk2><a:lt2><a:srgbClr val="E5E7EB"/></a:lt2><a:accent1><a:srgbClr val="2563EB"/></a:accent1><a:accent2><a:srgbClr val="EA580C"/></a:accent2><a:accent3><a:srgbClr val="6B7280"/></a:accent3><a:accent4><a:srgbClr val="CA8A04"/></a:accent4><a:accent5><a:srgbClr val="0891B2"/></a:accent5><a:accent6><a:srgbClr val="16A34A"/></a:accent6><a:hlink><a:srgbClr val="2563EB"/></a:hlink><a:folHlink><a:srgbClr val="9333EA"/></a:folHlink></a:clrScheme><a:fontScheme name="H"><a:majorFont><a:latin typeface="Calibri Light"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="H"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"><a:tint val="50000"/></a:schemeClr></a:solidFill><a:solidFill><a:schemeClr val="phClr"><a:shade val="50000"/></a:schemeClr></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w="6350"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="12700"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="19050"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"><a:tint val="95000"/></a:schemeClr></a:solidFill><a:solidFill><a:schemeClr val="phClr"><a:shade val="90000"/></a:schemeClr></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements><a:objectDefaults/><a:extraClrSchemeLst/></a:theme>"#
}

fn content_types_pptx(slides: usize) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/><Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/><Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/><Override PartName="/ppt/presProps.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presProps+xml"/><Override PartName="/ppt/viewProps.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.viewProps+xml"/><Override PartName="/ppt/tableStyles.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.tableStyles+xml"/>"#,
    );
    for index in 1..=slides {
        out.push_str(&format!(
            r#"<Override PartName="/ppt/slides/slide{index}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>"#
        ));
    }
    out.push_str(r#"<Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/></Types>"#);
    out
}

fn root_rels_pptx() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/></Relationships>"#
}

fn pptx_app_props(slides: usize) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>h</Application><PresentationFormat>Widescreen</PresentationFormat><Slides>{slides}</Slides><Notes>0</Notes><HiddenSlides>0</HiddenSlides><MMClips>0</MMClips><ScaleCrop>false</ScaleCrop><Company></Company><LinksUpToDate>false</LinksUpToDate><SharedDoc>false</SharedDoc><HyperlinksChanged>false</HyperlinksChanged><AppVersion>16.0000</AppVersion></Properties>"#
    )
}

fn sheet_xml(sheet: &Sheet) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for (row_index, row) in sheet.rows.iter().enumerate() {
        out.push_str(&format!(r#"<row r="{}">"#, row_index + 1));
        for (col_index, value) in row.iter().enumerate() {
            let reference = format!("{}{}", column_name(col_index), row_index + 1);
            out.push_str(&cell_xml(&reference, value));
        }
        out.push_str("</row>");
    }
    out.push_str("</sheetData></worksheet>");
    out
}

fn cell_xml(reference: &str, value: &Value) -> String {
    match value {
        Value::Null => format!(r#"<c r="{reference}"/>"#),
        Value::Bool(boolean) => format!(
            r#"<c r="{reference}" t="b"><v>{}</v></c>"#,
            if *boolean { 1 } else { 0 }
        ),
        Value::Number(number) => format!(r#"<c r="{reference}"><v>{number}</v></c>"#),
        Value::String(text) => {
            if let Some(formula) = text.strip_prefix('=') {
                format!(r#"<c r="{reference}"><f>{}</f></c>"#, escape_xml(formula))
            } else {
                format!(
                    r#"<c r="{reference}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
                    escape_xml(text)
                )
            }
        }
        other => format!(
            r#"<c r="{reference}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
            escape_xml(&other.to_string())
        ),
    }
}

fn column_name(mut index: usize) -> String {
    let mut out = String::new();
    index += 1;
    while index > 0 {
        let rem = (index - 1) % 26;
        out.insert(0, (b'A' + rem as u8) as char);
        index = (index - 1) / 26;
    }
    out
}

fn write_zip(path: &Path, files: Vec<(String, String)>) -> OfficeResult<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "office".to_string());
    let counter = OFFICE_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(
        ".{name}.agent-office-{}-{counter}.tmp",
        std::process::id()
    ));

    let result = (|| -> OfficeResult<()> {
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|err| {
                OfficeError::new(CODE_OFFICE_IO, format!("create {}: {err}", temp.display()))
            })?;
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, body) in files {
            zip.start_file(&name, options).map_err(|err| {
                OfficeError::new(CODE_OFFICE_IO, format!("zip entry {name}: {err}"))
            })?;
            zip.write_all(body.as_bytes()).map_err(|err| {
                OfficeError::new(CODE_OFFICE_IO, format!("zip write {name}: {err}"))
            })?;
        }
        let file = zip
            .finish()
            .map_err(|err| OfficeError::new(CODE_OFFICE_IO, format!("finish zip: {err}")))?;
        file.sync_all().map_err(|err| {
            OfficeError::new(CODE_OFFICE_IO, format!("sync {}: {err}", temp.display()))
        })?;
        fs::rename(&temp, path).map_err(|err| {
            OfficeError::new(CODE_OFFICE_IO, format!("replace {}: {err}", path.display()))
        })
    })();

    if result.is_err() {
        // The old target has not been touched: `File::create` used to truncate
        // it before the first entry, so a failure left a visible half-package.
        let _ = fs::remove_file(&temp);
    }
    result
}

fn content_types_docx() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/></Types>"#
}

fn content_types_xlsx(sheets: usize) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#,
    );
    for index in 1..=sheets {
        out.push_str(&format!(
            r#"<Override PartName="/xl/worksheets/sheet{index}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
        ));
    }
    out.push_str("</Types>");
    out
}

fn root_rels_docx() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/></Relationships>"#
}

fn root_rels_xlsx() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
}

fn docx_styles() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="22"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/><w:sz w:val="32"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:outlineLvl w:val="1"/></w:pPr><w:rPr><w:b/><w:sz w:val="28"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading3"><w:name w:val="heading 3"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:outlineLvl w:val="2"/></w:pPr><w:rPr><w:b/><w:sz w:val="24"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading4"><w:name w:val="heading 4"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:outlineLvl w:val="3"/></w:pPr><w:rPr><w:b/><w:sz w:val="22"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading5"><w:name w:val="heading 5"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:outlineLvl w:val="4"/></w:pPr><w:rPr><w:b/><w:sz w:val="22"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading6"><w:name w:val="heading 6"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:outlineLvl w:val="5"/></w:pPr><w:rPr><w:b/><w:sz w:val="22"/></w:rPr></w:style><w:style w:type="table" w:styleId="TableGrid"><w:name w:val="Table Grid"/><w:tblPr><w:tblBorders><w:top w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:left w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:bottom w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:right w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:insideH w:val="single" w:sz="4" w:space="0" w:color="auto"/><w:insideV w:val="single" w:sz="4" w:space="0" w:color="auto"/></w:tblBorders></w:tblPr></w:style></w:styles>"#
}

fn core_props() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator>h</dc:creator><cp:lastModifiedBy>h</cp:lastModifiedBy></cp:coreProperties>"#
}

fn app_props() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>h</Application></Properties>"#
}

fn workbook_xml(sheets: &[Sheet]) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#,
    );
    for (index, sheet) in sheets.iter().enumerate() {
        out.push_str(&format!(
            r#"<sheet name="{}" sheetId="{}" r:id="rId{}"/>"#,
            escape_xml(&sheet.name),
            index + 1,
            index + 1
        ));
    }
    out.push_str("</sheets></workbook>");
    out
}

fn workbook_rels(sheets: usize) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for index in 1..=sheets {
        out.push_str(&format!(
            r#"<Relationship Id="rId{index}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{index}.xml"/>"#
        ));
    }
    out.push_str(&format!(
        r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
        sheets + 1
    ));
    out
}

fn xlsx_styles() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts><fills count="1"><fill><patternFill patternType="none"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#
}

fn elements<'a>(xml: &'a str, open: &str, close: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(start) = xml[cursor..].find(open) {
        let start = cursor + start;
        // A tag name ends at `>` or whitespace; `<w:p` must not match `<w:pPr`.
        // Callers that pass a complete `<tag>` already carry their boundary.
        let after = xml.as_bytes().get(start + open.len()).copied();
        let boundary_ok = open.ends_with('>')
            || matches!(
                after,
                Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')
            );
        if !boundary_ok {
            cursor = start + open.len();
            continue;
        }
        let Some(end) = xml[start..].find(close) else {
            break;
        };
        let end = start + end + close.len();
        out.push(&xml[start..end]);
        cursor = end;
    }
    out
}

fn between<'a>(xml: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = xml.find(open)?;
    let gt = xml[start..].find('>')? + start + 1;
    let end = xml[gt..].find(close)? + gt;
    Some(&xml[gt..end])
}

fn collect_tag_text(xml: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut pieces = Vec::new();
    let mut cursor = 0;
    while let Some(start) = xml[cursor..].find(&open) {
        let start = cursor + start;
        // `<w:t` must not match `<w:tcPr`; the tag name ends at `>` or
        // whitespace, never at another ASCII letter.
        let after = xml.as_bytes().get(start + open.len()).copied();
        if !matches!(
            after,
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')
        ) {
            cursor = start + open.len();
            continue;
        }
        let Some(gt) = xml[start..].find('>') else {
            break;
        };
        let content_start = start + gt + 1;
        let Some(end) = xml[content_start..].find(&close) else {
            break;
        };
        let end = content_start + end;
        pieces.push(unescape_xml(&xml[content_start..end]));
        cursor = end + close.len();
    }
    pieces.join("")
}

fn tag_attrs(xml: &str, open: &str) -> BTreeMap<String, String> {
    let mut attrs = BTreeMap::new();
    let Some(start) = xml.find(open) else {
        return attrs;
    };
    let Some(gt) = xml[start..].find('>') else {
        return attrs;
    };
    let tag = &xml[start..start + gt];
    // `open` includes the tag name (`<c`); strip it before looking for the
    // first attribute so `c r="A1"` does not become an attribute named "c r".
    let mut rest = tag.trim_start_matches(open).trim_start();
    while let Some(eq) = rest.find('=') {
        let before = &rest[..eq];
        let name = before
            .split_whitespace()
            .last()
            .unwrap_or("")
            .trim()
            .to_string();
        let after = &rest[eq + 1..];
        let quote = after.chars().next().unwrap_or('"');
        if quote != '"' && quote != '\'' {
            break;
        }
        let Some(end) = after[1..].find(quote) else {
            break;
        };
        let value = &after[1..1 + end];
        attrs.insert(name, value.to_string());
        rest = &after[1 + end + 1..];
    }
    attrs
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn unescape_xml(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(ext: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("agent-office-{stamp}.{ext}"))
    }

    fn slide(text: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
        )
    }

    #[test]
    fn a_docx_spec_cannot_silently_ignore_top_level_paragraphs() {
        let text = r#"{"format":"docx","paragraphs":["hello"],"tables":[{"rows":[["a"]]}]}"#;
        let error = serde_json::from_str::<WriteSpec>(text).expect_err("unknown fields");
        let message = error.to_string();
        assert!(message.contains("unknown field"), "{message}");
        assert!(message.contains("paragraphs"), "{message}");
    }

    #[test]
    fn an_empty_spec_is_refused_before_it_writes_an_empty_file() {
        let path = temp_path("docx");
        let spec = WriteSpec {
            format: None,
            blocks: Vec::new(),
            sheets: Vec::new(),
            slides: Vec::new(),
        };
        let error = write(&path, &spec).expect_err("nothing to write");
        assert_eq!(error.code(), CODE_OFFICE_SPEC);
        assert!(error.to_string().contains("at least one block"), "{error}");
        assert!(!path.exists(), "a refused write must not create a file");
    }

    #[test]
    fn docx_round_trips_paragraphs_and_tables() {
        let path = temp_path("docx");
        let spec = WriteSpec {
            format: None,
            blocks: vec![
                Block::Heading {
                    text: "Quarterly report".into(),
                    level: 1,
                },
                Block::Paragraph {
                    text: "First line & <tag>".into(),
                    style: None,
                },
                Block::Table {
                    rows: vec![
                        vec!["region".into(), "total".into()],
                        vec!["north".into(), "1250".into()],
                    ],
                },
            ],
            sheets: Vec::new(),
            slides: Vec::new(),
        };
        write(&path, &spec).unwrap();
        let summary = read(&path).unwrap();
        assert_eq!(summary.format, "docx");
        assert_eq!(
            summary.paragraphs,
            vec!["Quarterly report", "First line & <tag>"]
        );
        assert_eq!(summary.tables.len(), 1);
        assert_eq!(summary.tables[0][1], vec!["north", "1250"]);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn xlsx_round_trips_values_and_formulas() {
        let path = temp_path("xlsx");
        let spec = WriteSpec {
            format: None,
            blocks: Vec::new(),
            sheets: vec![
                Sheet {
                    name: "Summary".into(),
                    rows: vec![
                        vec![json!("region"), json!("total")],
                        vec![json!("north"), json!(1250)],
                        vec![json!("sum"), json!("=SUM(B2:B3)")],
                        vec![json!("flag"), json!(true)],
                    ],
                },
                Sheet {
                    name: "Notes".into(),
                    rows: vec![vec![json!("ok")]],
                },
            ],
            slides: Vec::new(),
        };
        write(&path, &spec).unwrap();
        let summary = read(&path).unwrap();
        assert_eq!(summary.format, "xlsx");
        assert_eq!(summary.sheets.len(), 2);
        assert_eq!(summary.sheets[0].name, "Summary");
        assert_eq!(summary.sheets[0].rows[1], vec!["north", "1250"]);
        assert_eq!(summary.sheets[0].rows[2][1], "=SUM(B2:B3)");
        assert_eq!(summary.sheets[0].rows[3][1], "true");
        assert_eq!(summary.sheets[1].name, "Notes");
        assert_eq!(summary.sheets[1].rows, vec![vec!["ok"]]);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn xlsx_reads_shared_strings_and_the_workbook_sheet_name() {
        let path = temp_path("xlsx");
        write_zip(
            &path,
            vec![
                (
                    "xl/workbook.xml".into(),
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Shared" sheetId="1" r:id="rId1"/></sheets></workbook>"#
                        .into(),
                ),
                (
                    "xl/_rels/workbook.xml.rels".into(),
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#
                        .into(),
                ),
                (
                    "xl/sharedStrings.xml".into(),
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>Hello</t></si><si><t>World</t></si></sst>"#
                        .into(),
                ),
                (
                    "xl/worksheets/sheet1.xml".into(),
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2"><v>42</v></c><c r="B2" t="b"><v>1</v></c></row></sheetData></worksheet>"#
                        .into(),
                ),
            ],
        )
        .unwrap();
        let summary = read(&path).unwrap();
        assert_eq!(summary.sheets.len(), 1);
        assert_eq!(summary.sheets[0].name, "Shared");
        assert_eq!(
            summary.sheets[0].rows,
            vec![
                vec!["Hello".to_string(), "World".to_string()],
                vec!["42".to_string(), "true".to_string()]
            ]
        );
        let _ = fs::remove_file(path);
    }

    #[test]
    fn the_total_xml_budget_is_shared_across_parts() {
        let path = temp_path("docx");
        let spec = WriteSpec {
            format: None,
            blocks: vec![Block::Paragraph {
                text: "one part".into(),
                style: None,
            }],
            sheets: Vec::new(),
            slides: Vec::new(),
        };
        write(&path, &spec).expect("write docx");
        let mut archive = open_zip(&path).expect("open");
        // Another part already consumed nearly the whole package budget; a
        // small part must still be refused because the sum crossed the cap.
        let mut total = MAX_TOTAL_XML_BYTES - 1;
        let error = read_text_part_budget(&mut archive, "word/document.xml", &mut total)
            .expect_err("a shared budget must count the earlier parts");
        assert!(
            error.message.contains("package XML exceeds"),
            "{}",
            error.message
        );
        let _ = fs::remove_file(path);
    }

    #[test]
    fn an_xlsx_with_too_many_sheets_is_refused() {
        let path = temp_path("xlsx");
        let sheets = (0..=MAX_SHEETS)
            .map(|index| Sheet {
                name: format!("S{index}"),
                rows: vec![vec![json!(index)]],
            })
            .collect();
        write(
            &path,
            &WriteSpec {
                format: None,
                blocks: Vec::new(),
                sheets,
                slides: Vec::new(),
            },
        )
        .expect("write many-sheet package");
        let error = read(&path).expect_err("too many sheets must be refused");
        assert_eq!(error.code(), CODE_OFFICE_MALFORMED);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn a_failed_zip_write_leaves_the_old_target_untouched() {
        let path = temp_path("docx");
        fs::write(&path, b"old package").expect("seed");
        let too_long = "x".repeat(70_000);
        let error = write_zip(&path, vec![(too_long, "body".into())])
            .expect_err("an over-long entry name must fail");
        assert_eq!(error.code(), CODE_OFFICE_IO);
        assert_eq!(
            fs::read(&path).expect("old target"),
            b"old package",
            "a failed write truncated the old target"
        );
        let _ = fs::remove_file(path);
    }

    #[test]
    fn a_spec_format_must_match_the_path_extension() {
        let path = temp_path("xlsx");
        let spec = WriteSpec {
            format: Some("docx".into()),
            blocks: vec![Block::Paragraph {
                text: "hello".into(),
                style: None,
            }],
            sheets: Vec::new(),
            slides: Vec::new(),
        };
        let error = write(&path, &spec).expect_err("mismatched format must be refused");
        assert_eq!(error.code(), CODE_OFFICE_FORMAT);
        assert!(!path.exists(), "a refused write must not create a file");
    }

    #[test]
    fn pptx_reads_text_in_slide_number_order() {
        let path = temp_path("pptx");
        write_zip(
            &path,
            vec![
                (
                    "ppt/slides/slide2.xml".to_string(),
                    slide("Second &amp; last"),
                ),
                ("ppt/slides/slide1.xml".to_string(), slide("First")),
            ],
        )
        .unwrap();
        let summary = read(&path).unwrap();
        assert_eq!(summary.format, "pptx");
        assert_eq!(summary.slides.len(), 2);
        assert_eq!(summary.slides[0].index, 1);
        assert_eq!(summary.slides[0].text, vec!["First"]);
        assert_eq!(summary.slides[1].index, 2);
        assert_eq!(summary.slides[1].text, vec!["Second & last"]);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn pptx_reads_slides_in_presentation_order() {
        let path = temp_path("pptx");
        write_zip(
            &path,
            vec![
                (
                    "ppt/presentation.xml".into(),
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:sldIdLst><p:sldId id="256" r:id="rId2"/><p:sldId id="257" r:id="rId1"/></p:sldIdLst></p:presentation>"#
                        .into(),
                ),
                (
                    "ppt/_rels/presentation.xml.rels".into(),
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/></Relationships>"#
                        .into(),
                ),
                ("ppt/slides/slide1.xml".into(), slide("First")),
                ("ppt/slides/slide2.xml".into(), slide("Second")),
            ],
        )
        .unwrap();
        let summary = read(&path).unwrap();
        assert_eq!(summary.slides[0].text, vec!["Second"]);
        assert_eq!(summary.slides[1].text, vec!["First"]);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn pptx_round_trips_title_and_bullets() {
        let path = temp_path("pptx");
        let spec = WriteSpec {
            format: None,
            blocks: Vec::new(),
            sheets: Vec::new(),
            slides: vec![
                Slide {
                    title: Some("Status".into()),
                    bullets: vec!["one".into(), "two & <three>".into()],
                },
                Slide {
                    title: None,
                    bullets: vec!["second slide".into()],
                },
            ],
        };
        let summary = write(&path, &spec).unwrap();
        assert_eq!(summary.format, "pptx");
        assert!(summary.bytes > 0);
        let read_back = read(&path).unwrap();
        assert_eq!(read_back.slides.len(), 2);
        assert_eq!(
            read_back.slides[0].text,
            vec!["Status", "one", "two & <three>"]
        );
        assert_eq!(read_back.slides[1].text, vec!["second slide"]);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn pptx_write_requires_a_slide() {
        let path = temp_path("pptx");
        let spec = WriteSpec {
            format: None,
            blocks: Vec::new(),
            sheets: Vec::new(),
            slides: Vec::new(),
        };
        let error = write(&path, &spec).unwrap_err();
        assert_eq!(error.code(), CODE_OFFICE_FORMAT);
        assert!(!path.exists());
    }
}
