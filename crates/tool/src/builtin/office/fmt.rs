//! Native OOXML read/write shared by the `h-agent office` command and the
//! built-in `office_read` / `office_write` / `office_edit` tools.
//!
//! This is the Python-free path: DOCX, XLSX and PPTX can be created and read
//! back, and an existing package can be edited in place by replacing text
//! inside its text elements (`edit_replace`). The package layer uses `zip`
//! only, and the XML is generated directly so the tool has no Office engine,
//! no Python, and no GUI dependency.
//!
//! Depth beyond plain text: DOCX blocks can embed PNG/JPEG images or fill a
//! `{{key}}` template; XLSX sheets can carry column widths, a bold header row
//! and a frozen header; PPTX slides can carry speaker notes (written and read
//! back). Everything not named here is still refused or dropped loudly rather
//! than approximated.
//!
//! The public surface is deliberately JSON-shaped. The CLI owns argument
//! parsing; this module owns the file format and the error codes.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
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
/// An embedded image is capped so a single picture cannot make a document
/// unopenable or exhaust memory while it is read.
const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
/// `1 cm` in English Metric Units, the unit `wp:extent` uses.
const EMU_PER_CM: f64 = 360_000.0;
/// 96 dpi: `1 px` in EMU when no width is given.
const EMU_PER_PIXEL: f64 = 9_525.0;
/// 6.5 in of text column: the widest an image may be on the default page.
const MAX_IMAGE_WIDTH_EMU: f64 = 5_943_600.0;

static OFFICE_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct OfficeError {
    code: &'static str,
    message: String,
}

impl OfficeError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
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
    /// How many `{{key}}` placeholders a DOCX template fill replaced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced: Option<usize>,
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
    /// Speaker notes, one entry per note paragraph; absent when the slide has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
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
    /// DOCX only: an existing .docx whose `{{key}}` placeholders are replaced
    /// by `values`; the result is a copy, the template is never modified.
    #[serde(default)]
    pub template: Option<String>,
    /// DOCX template fill values: placeholder key (without braces) to text.
    #[serde(default)]
    pub values: BTreeMap<String, String>,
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
    /// A PNG or JPEG image embedded in the DOCX. `path` is absolute, relative
    /// to the .docx's directory, or (through the tool) workspace-relative.
    Image {
        path: String,
        #[serde(default, alias = "widthCm")]
        width_cm: Option<f64>,
        #[serde(default)]
        alt: Option<String>,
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
    /// Column widths in characters, applied left to right as `<cols>`.
    #[serde(default)]
    pub widths: Vec<f64>,
    /// Bold the first row (style index 1).
    #[serde(default)]
    pub header: bool,
    /// Freeze the first row (`<pane ySplit="1" .../>`).
    #[serde(default)]
    pub freeze_header: bool,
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
    /// Speaker notes, one paragraph per entry.
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Result of an in-place text edit (`edit_replace`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditSummary {
    pub path: String,
    pub format: String,
    pub bytes: u64,
    pub replacements: usize,
    pub parts_changed: usize,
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
/// DOCX: heading/paragraph/table/image blocks, or a `template` + `values` fill
/// that copies an existing .docx replacing `{{key}}` placeholders. XLSX: sheets
/// with optional column `widths`, bold `header` row and `freezeHeader`. PPTX:
/// title-and-bullet text slides with optional speaker `notes` on a blank 16:9
/// layout. A feature this writer cannot represent is refused, never dropped.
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
    let template = spec
        .template
        .as_deref()
        .map(str::trim)
        .filter(|template| !template.is_empty());
    if template.is_some() && format != "docx" {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            "`template` fill is supported for docx only".to_string(),
        ));
    }
    if template.is_none() && !spec.values.is_empty() {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            "`values` needs a `template` to fill".to_string(),
        ));
    }
    match format.as_str() {
        "docx" => {
            if let Some(template) = template {
                if !spec.blocks.is_empty() {
                    return Err(OfficeError::new(
                        CODE_OFFICE_SPEC,
                        "a docx template fill takes `values`, not `blocks`; put the content in the template or drop `template`".to_string(),
                    ));
                }
                if spec.values.is_empty() {
                    return Err(OfficeError::new(
                        CODE_OFFICE_SPEC,
                        "a docx template fill needs at least one key in `values`".to_string(),
                    ));
                }
                return write_docx_template(path, template, &spec.values);
            }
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
        let text = slide_text_runs(&xml);
        let notes = read_slide_notes(archive, name, &mut total);
        summary.slides.push(SlideSummary {
            index: index + 1,
            text,
            notes,
        });
    }
    Ok(())
}

fn slide_text_runs(xml: &str) -> Vec<String> {
    elements(xml, "<a:t", "</a:t>")
        .into_iter()
        .filter_map(|item| {
            let start = item.find('>')? + 1;
            let end = item.rfind("</a:t>")?;
            Some(&item[start..end])
        })
        .map(|inner| unescape_xml(inner.trim()))
        .filter(|item| !item.is_empty())
        .collect()
}

/// `ppt/slides/slide1.xml` -> `ppt/slides/_rels/slide1.xml.rels`.
fn rels_path_for(part: &str) -> Option<String> {
    let (dir, file) = part.rsplit_once('/')?;
    Some(format!("{dir}/_rels/{file}.rels"))
}

/// Follow a slide's `notesSlide` relationship and return its text runs. A
/// slide without notes, or with notes stored in a part this reader cannot
/// parse, simply has no notes.
fn read_slide_notes(
    archive: &mut ZipArchive<fs::File>,
    slide_part: &str,
    total: &mut u64,
) -> Vec<String> {
    let Some(rels_name) = rels_path_for(slide_part) else {
        return Vec::new();
    };
    let Ok(rels) = read_text_part_budget(archive, &rels_name, total) else {
        return Vec::new();
    };
    let base = slide_part
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or("");
    let mut notes = Vec::new();
    for tag in self_closing_tags(&rels, "<Relationship") {
        let attrs = tag_attrs(tag, "<Relationship");
        let Some(kind) = attrs.get("Type") else {
            continue;
        };
        if !kind.ends_with("/notesSlide") {
            continue;
        }
        let Some(target) = attrs.get("Target") else {
            continue;
        };
        let part = package_path(target, base);
        let Ok(xml) = read_text_part_budget(archive, &part, total) else {
            continue;
        };
        notes.extend(slide_text_runs(&xml));
    }
    notes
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
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let mut document = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>"#,
    );
    let mut rels: Vec<(String, String, &'static str)> = vec![(
        "rId1".to_string(),
        "styles.xml".to_string(),
        REL_DOCX_STYLES,
    )];
    let mut media: Vec<(String, Vec<u8>)> = Vec::new();
    let mut image_count = 0usize;
    let mut has_png = false;
    let mut has_jpeg = false;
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
            Block::Image {
                path: raw,
                width_cm,
                alt,
            } => {
                let image_path = if Path::new(raw).is_absolute() {
                    PathBuf::from(raw)
                } else {
                    base.join(raw)
                };
                let (bytes, kind) = read_embed_image(&image_path)?;
                let (px_w, px_h) = image_size(&bytes, kind).ok_or_else(|| {
                    OfficeError::new(
                        CODE_OFFICE_MALFORMED,
                        format!(
                            "cannot read the pixel size of {}; is it a complete PNG/JPEG?",
                            image_path.display()
                        ),
                    )
                })?;
                if px_w == 0 || px_h == 0 {
                    return Err(OfficeError::new(
                        CODE_OFFICE_MALFORMED,
                        format!("image {} has zero width or height", image_path.display()),
                    ));
                }
                image_count += 1;
                let ext = kind.extension();
                match kind {
                    ImageKind::Png => has_png = true,
                    ImageKind::Jpeg => has_jpeg = true,
                }
                let media_name = format!("image{image_count}.{ext}");
                let rel_id = format!("rId{}", rels.len() + 1);
                rels.push((
                    rel_id.clone(),
                    format!("media/{media_name}"),
                    REL_DOCX_IMAGE,
                ));
                let cx = match width_cm {
                    Some(cm) if cm.is_finite() && *cm > 0.0 => *cm * EMU_PER_CM,
                    _ => px_w as f64 * EMU_PER_PIXEL,
                };
                let cx = cx.clamp(1.0, MAX_IMAGE_WIDTH_EMU).round();
                let cy = (cx * px_h as f64 / px_w as f64).max(1.0).round();
                document.push_str(&docx_image(
                    &rel_id,
                    cx as i64,
                    cy as i64,
                    &media_name,
                    alt.as_deref().unwrap_or(""),
                    image_count,
                ));
                media.push((format!("word/media/{media_name}"), bytes));
            }
        }
    }
    document.push_str(
        r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440"/></w:sectPr></w:body></w:document>"#,
    );

    let mut files: Vec<(String, Vec<u8>)> = vec![
        (
            "[Content_Types].xml".to_string(),
            content_types_docx(has_png, has_jpeg).into_bytes(),
        ),
        (
            "_rels/.rels".to_string(),
            root_rels_docx().as_bytes().to_vec(),
        ),
        ("word/document.xml".to_string(), document.into_bytes()),
        (
            "word/styles.xml".to_string(),
            docx_styles().as_bytes().to_vec(),
        ),
        (
            "word/_rels/document.xml.rels".to_string(),
            docx_document_rels(&rels).into_bytes(),
        ),
        (
            "docProps/core.xml".to_string(),
            core_props().as_bytes().to_vec(),
        ),
        (
            "docProps/app.xml".to_string(),
            app_props().as_bytes().to_vec(),
        ),
    ];
    files.extend(media);
    write_zip_bytes(path, files)?;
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

const REL_DOCX_STYLES: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles";
const REL_DOCX_IMAGE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

fn docx_document_rels(rels: &[(String, String, &'static str)]) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for (id, target, kind) in rels {
        out.push_str(&format!(
            r#"<Relationship Id="{id}" Type="{kind}" Target="{target}"/>"#
        ));
    }
    out.push_str("</Relationships>");
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageKind {
    Png,
    Jpeg,
}

impl ImageKind {
    fn extension(self) -> &'static str {
        match self {
            ImageKind::Png => "png",
            ImageKind::Jpeg => "jpeg",
        }
    }
}

/// Read an image to embed: PNG/JPEG magic is checked before the bytes are
/// handed to the writer, and the size cap is enforced before reading.
fn read_embed_image(path: &Path) -> OfficeResult<(Vec<u8>, ImageKind)> {
    let meta = fs::metadata(path).map_err(|err| {
        OfficeError::new(CODE_OFFICE_IO, format!("image {}: {err}", path.display()))
    })?;
    if meta.len() > MAX_IMAGE_BYTES {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            format!(
                "image {} is {} bytes, above the {MAX_IMAGE_BYTES} byte limit; downscale it first",
                path.display(),
                meta.len()
            ),
        ));
    }
    let bytes = fs::read(path).map_err(|err| {
        OfficeError::new(CODE_OFFICE_IO, format!("image {}: {err}", path.display()))
    })?;
    let kind = if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        ImageKind::Png
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ImageKind::Jpeg
    } else {
        return Err(OfficeError::new(
            CODE_OFFICE_UNSUPPORTED,
            format!(
                "image {} is not PNG or JPEG; those are the formats this writer embeds",
                path.display()
            ),
        ));
    };
    Ok((bytes, kind))
}

fn image_size(bytes: &[u8], kind: ImageKind) -> Option<(u32, u32)> {
    match kind {
        ImageKind::Png => {
            if bytes.len() >= 24 && &bytes[12..16] == b"IHDR" {
                let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
                let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
                Some((width, height))
            } else {
                None
            }
        }
        ImageKind::Jpeg => jpeg_size(bytes),
    }
}

/// Walk JPEG segments until a Start-Of-Frame marker carries the dimensions.
fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut index = 2usize;
    while index + 1 < bytes.len() {
        if bytes[index] != 0xFF {
            index += 1;
            continue;
        }
        let marker = *bytes.get(index + 1)?;
        if marker == 0xFF {
            index += 1;
            continue;
        }
        if marker == 0x01 || (0xD0..=0xD9).contains(&marker) {
            index += 2;
            continue;
        }
        if marker == 0xDA {
            return None; // SOS reached without a frame header
        }
        let length = u16::from_be_bytes([*bytes.get(index + 2)?, *bytes.get(index + 3)?]) as usize;
        if length < 2 {
            return None;
        }
        let is_sof = (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if is_sof {
            let height =
                u16::from_be_bytes([*bytes.get(index + 5)?, *bytes.get(index + 6)?]) as u32;
            let width = u16::from_be_bytes([*bytes.get(index + 7)?, *bytes.get(index + 8)?]) as u32;
            return Some((width, height));
        }
        index += 2 + length;
    }
    None
}

fn docx_image(rel_id: &str, cx: i64, cy: i64, name: &str, alt: &str, id: usize) -> String {
    let name = escape_xml(name);
    let alt = escape_xml(alt);
    format!(
        r#"<w:p><w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:docPr id="{id}" name="{name}" descr="{alt}"/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{id}" name="{name}" descr="{alt}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rel_id}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
    )
}

/// Fill a DOCX template: every `word/*.xml` part has `{{key}}` replaced by the
/// XML-escaped value, and every other part is copied byte for byte. The
/// template itself is only read.
fn write_docx_template(
    path: &Path,
    template: &str,
    values: &BTreeMap<String, String>,
) -> OfficeResult<OfficeSummary> {
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let template_path = if Path::new(template).is_absolute() {
        PathBuf::from(template)
    } else {
        base.join(template)
    };
    if format_from_path(&template_path)? != "docx" {
        return Err(OfficeError::new(
            CODE_OFFICE_FORMAT,
            format!("template {} must be a .docx file", template_path.display()),
        ));
    }
    let mut archive = open_zip(&template_path)?;
    if archive.len() > 512 {
        return Err(OfficeError::new(
            CODE_OFFICE_MALFORMED,
            format!(
                "template {} has {} parts; at most 512 are accepted",
                template_path.display(),
                archive.len()
            ),
        ));
    }
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut total = 0u64;
    let mut replaced = 0usize;
    let mut has_document = false;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|err| {
            OfficeError::new(
                CODE_OFFICE_MALFORMED,
                format!("template entry {index}: {err}"),
            )
        })?;
        if entry.is_dir() {
            continue;
        }
        let name = entry
            .name()
            .map_err(|err| {
                OfficeError::new(
                    CODE_OFFICE_MALFORMED,
                    format!("template entry {index} name: {err}"),
                )
            })?
            .into_owned();
        let mut bytes = Vec::new();
        (&mut entry)
            .take(MAX_PART_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| {
                OfficeError::new(CODE_OFFICE_IO, format!("read template part {name}: {err}"))
            })?;
        if bytes.len() as u64 > MAX_PART_BYTES {
            return Err(OfficeError::new(
                CODE_OFFICE_MALFORMED,
                format!("template part {name} is larger than {MAX_PART_BYTES} bytes"),
            ));
        }
        total = total.saturating_add(bytes.len() as u64);
        if total > MAX_TOTAL_XML_BYTES {
            return Err(OfficeError::new(
                CODE_OFFICE_MALFORMED,
                format!("template exceeds {MAX_TOTAL_XML_BYTES} bytes"),
            ));
        }
        if name == "word/document.xml" {
            has_document = true;
        }
        let editable =
            name.starts_with("word/") && name.ends_with(".xml") && !name.contains("_rels/");
        if editable {
            if let Ok(text) = std::str::from_utf8(&bytes) {
                let mut updated = text.to_string();
                let mut changed = false;
                for (key, value) in values {
                    let mut needle = String::from("{{");
                    needle.push_str(key);
                    needle.push_str("}}");
                    let hits = updated.matches(&needle).count();
                    if hits > 0 {
                        replaced += hits;
                        updated = updated.replace(&needle, &escape_xml(value));
                        changed = true;
                    }
                }
                if changed {
                    files.push((name, updated.into_bytes()));
                    continue;
                }
            }
        }
        files.push((name, bytes));
    }
    if !has_document {
        return Err(OfficeError::new(
            CODE_OFFICE_MALFORMED,
            format!(
                "template {} has no word/document.xml; it is not a DOCX package",
                template_path.display()
            ),
        ));
    }
    write_zip_bytes(path, files)?;
    let bytes = fs::metadata(path)
        .map_err(|err| OfficeError::new(CODE_OFFICE_IO, format!("metadata: {err}")))?
        .len();
    Ok(OfficeSummary {
        path: path.display().to_string(),
        format: "docx".into(),
        bytes,
        replaced: Some(replaced),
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
            widths: Vec::new(),
            header: false,
            freeze_header: false,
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
    let note_counts: Vec<usize> = spec.slides.iter().map(|slide| slide.notes.len()).collect();
    let notes: usize = note_counts.iter().filter(|entries| **entries > 0).count();
    let has_notes = notes > 0;
    let mut files = vec![
        (
            "[Content_Types].xml".to_string(),
            content_types_pptx(count, &note_counts),
        ),
        ("_rels/.rels".to_string(), root_rels_pptx().to_string()),
        (
            "ppt/presentation.xml".to_string(),
            pptx_presentation_xml(count, has_notes),
        ),
        (
            "ppt/_rels/presentation.xml.rels".to_string(),
            pptx_presentation_rels(count, has_notes),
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
        ("docProps/app.xml".to_string(), pptx_app_props(count, notes)),
    ];
    if has_notes {
        files.push((
            "ppt/notesMasters/notesMaster1.xml".to_string(),
            pptx_notes_master().to_string(),
        ));
        files.push((
            "ppt/notesMasters/_rels/notesMaster1.xml.rels".to_string(),
            pptx_notes_master_rels().to_string(),
        ));
    }
    for (index, slide) in spec.slides.iter().enumerate() {
        let number = index + 1;
        let has_slide_notes = !slide.notes.is_empty();
        files.push((
            format!("ppt/slides/slide{number}.xml"),
            pptx_slide_xml(slide),
        ));
        files.push((
            format!("ppt/slides/_rels/slide{number}.xml.rels"),
            pptx_slide_rels(number, has_slide_notes),
        ));
        if has_slide_notes {
            files.push((
                format!("ppt/notesSlides/notesSlide{number}.xml"),
                pptx_notes_slide_xml(&slide.notes),
            ));
            files.push((
                format!("ppt/notesSlides/_rels/notesSlide{number}.xml.rels"),
                pptx_notes_slide_rels(number),
            ));
        }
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

fn pptx_presentation_xml(slides: usize, has_notes: bool) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" saveSubsetFonts="1"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst>"#,
    );
    if has_notes {
        out.push_str(&format!(
            r#"<p:notesMasterIdLst><p:notesMasterId r:id="rId{}"/></p:notesMasterIdLst>"#,
            5 + slides
        ));
    }
    out.push_str("<p:sldIdLst>");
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

fn pptx_presentation_rels(slides: usize, has_notes: bool) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/presProps" Target="presProps.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/viewProps" Target="viewProps.xml"/><Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/tableStyles" Target="tableStyles.xml"/>"#,
    );
    if has_notes {
        out.push_str(&format!(
            r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesMaster" Target="notesMasters/notesMaster1.xml"/>"#,
            5 + slides
        ));
    }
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

fn pptx_slide_rels(number: usize, has_notes: bool) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>"#,
    );
    if has_notes {
        out.push_str(&format!(
            r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide{number}.xml"/>"#
        ));
    }
    out.push_str("</Relationships>");
    out
}

fn pptx_notes_master() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:notesMaster xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:bg><p:bgRef idx="1001"><a:schemeClr val="bg1"/></p:bgRef></p:bg><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr></p:spTree></p:cSld><p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:notesStyle><a:lvl1pPr marL="0" algn="l" defTabSz="914400" rtl="0" eaLnBrk="1" latinLnBrk="0" hangingPunct="1"><a:defRPr sz="1200" kern="1200"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill><a:latin typeface="+mn-lt"/><a:ea typeface="+mn-ea"/><a:cs typeface="+mn-cs"/></a:defRPr></a:lvl1pPr></p:notesStyle></p:notesMaster>"#
}

fn pptx_notes_master_rels() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="../theme/theme1.xml"/></Relationships>"#
}

fn pptx_notes_slide_xml(notes: &[String]) -> String {
    let mut paragraphs = String::new();
    for note in notes {
        paragraphs.push_str(&format!(
            r#"<a:p><a:r><a:rPr lang="en-US"/><a:t xml:space="preserve">{}</a:t></a:r></a:p>"#,
            escape_xml(note)
        ));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:notes xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr><p:sp><p:nvSpPr><p:cNvPr id="2" name="Notes Placeholder 1"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/>{paragraphs}</p:txBody></p:sp></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:notes>"#
    )
}

fn pptx_notes_slide_rels(number: usize) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="../slides/slide{number}.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesMaster" Target="../notesMasters/notesMaster1.xml"/></Relationships>"#
    )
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

fn content_types_pptx(slides: usize, note_counts: &[usize]) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/><Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/><Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/><Override PartName="/ppt/presProps.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presProps+xml"/><Override PartName="/ppt/viewProps.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.viewProps+xml"/><Override PartName="/ppt/tableStyles.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.tableStyles+xml"/>"#,
    );
    if note_counts.iter().any(|count| *count > 0) {
        out.push_str(
            r#"<Override PartName="/ppt/notesMasters/notesMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.notesMaster+xml"/>"#,
        );
    }
    for index in 1..=slides {
        out.push_str(&format!(
            r#"<Override PartName="/ppt/slides/slide{index}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>"#
        ));
    }
    for (index, count) in note_counts.iter().enumerate() {
        if *count > 0 {
            out.push_str(&format!(
                r#"<Override PartName="/ppt/notesSlides/notesSlide{}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml"/>"#,
                index + 1
            ));
        }
    }
    out.push_str(r#"<Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/></Types>"#);
    out
}

fn root_rels_pptx() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/></Relationships>"#
}

fn pptx_app_props(slides: usize, notes: usize) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>h</Application><PresentationFormat>Widescreen</PresentationFormat><Slides>{slides}</Slides><Notes>{notes}</Notes><HiddenSlides>0</HiddenSlides><MMClips>0</MMClips><ScaleCrop>false</ScaleCrop><Company></Company><LinksUpToDate>false</LinksUpToDate><SharedDoc>false</SharedDoc><HyperlinksChanged>false</HyperlinksChanged><AppVersion>16.0000</AppVersion></Properties>"#
    )
}

fn sheet_xml(sheet: &Sheet) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
    );
    if sheet.freeze_header {
        out.push_str(
            r#"<sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews>"#,
        );
    }
    let widths: Vec<String> = sheet
        .widths
        .iter()
        .filter(|width| width.is_finite())
        .map(|width| {
            let clamped = width.clamp(0.0, 255.0);
            if clamped.fract() == 0.0 {
                format!("{}", clamped as i64)
            } else {
                format!("{clamped}")
            }
        })
        .collect();
    if !widths.is_empty() {
        out.push_str("<cols>");
        for (index, width) in widths.iter().enumerate() {
            out.push_str(&format!(
                r#"<col min="{0}" max="{0}" width="{width}" customWidth="1"/>"#,
                index + 1
            ));
        }
        out.push_str("</cols>");
    }
    out.push_str("<sheetData>");
    for (row_index, row) in sheet.rows.iter().enumerate() {
        out.push_str(&format!(r#"<row r="{}">"#, row_index + 1));
        let style = (sheet.header && row_index == 0).then_some(1u8);
        for (col_index, value) in row.iter().enumerate() {
            let reference = format!("{}{}", column_name(col_index), row_index + 1);
            out.push_str(&cell_xml(&reference, value, style));
        }
        out.push_str("</row>");
    }
    out.push_str("</sheetData></worksheet>");
    out
}

fn cell_xml(reference: &str, value: &Value, style: Option<u8>) -> String {
    let style = style
        .map(|index| format!(r#" s="{index}""#))
        .unwrap_or_default();
    match value {
        Value::Null => format!(r#"<c r="{reference}"{style}/>"#),
        Value::Bool(boolean) => format!(
            r#"<c r="{reference}"{style} t="b"><v>{}</v></c>"#,
            if *boolean { 1 } else { 0 }
        ),
        Value::Number(number) => format!(r#"<c r="{reference}"{style}><v>{number}</v></c>"#),
        Value::String(text) => {
            if let Some(formula) = text.strip_prefix('=') {
                format!(
                    r#"<c r="{reference}"{style}><f>{}</f></c>"#,
                    escape_xml(formula)
                )
            } else {
                format!(
                    r#"<c r="{reference}"{style} t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
                    escape_xml(text)
                )
            }
        }
        other => format!(
            r#"<c r="{reference}"{style} t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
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
    write_zip_bytes(
        path,
        files
            .into_iter()
            .map(|(name, body)| (name, body.into_bytes()))
            .collect(),
    )
}

fn write_zip_bytes(path: &Path, files: Vec<(String, Vec<u8>)>) -> OfficeResult<()> {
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
            zip.write_all(&body).map_err(|err| {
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

/// Replace plain-text `find` with `replace` inside the existing text elements
/// of a DOCX, XLSX or PPTX, in place. Every other zip part is copied byte for
/// byte, so styles, images, notes and unknown parts survive untouched.
///
/// Only the content of one text element at a time is matched (`w:t`, `t` in
/// shared strings/worksheets, `a:t` in slides and notes); a phrase that a
/// third-party editor split across several runs is not stitched back together.
pub fn edit_replace(path: &Path, find: &str, replace: &str) -> OfficeResult<EditSummary> {
    let format = format_from_path(path)?;
    if find.is_empty() {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            "`find` must not be empty".to_string(),
        ));
    }
    let mut archive = open_zip(path)?;
    if archive.len() > 512 {
        return Err(OfficeError::new(
            CODE_OFFICE_MALFORMED,
            format!(
                "package {} has {} parts; at most 512 are accepted",
                path.display(),
                archive.len()
            ),
        ));
    }
    let needle = escape_xml(find);
    let replacement = escape_xml(replace);
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut total = 0u64;
    let mut replacements = 0usize;
    let mut parts_changed = 0usize;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|err| {
            OfficeError::new(
                CODE_OFFICE_MALFORMED,
                format!("package entry {index}: {err}"),
            )
        })?;
        if entry.is_dir() {
            continue;
        }
        let name = entry
            .name()
            .map_err(|err| {
                OfficeError::new(
                    CODE_OFFICE_MALFORMED,
                    format!("package entry {index} name: {err}"),
                )
            })?
            .into_owned();
        if name.ends_with(".xml") || name.ends_with(".rels") {
            total = total.saturating_add(entry.size());
            if total > MAX_TOTAL_XML_BYTES {
                return Err(OfficeError::new(
                    CODE_OFFICE_MALFORMED,
                    format!(
                        "package {} exceeds {MAX_TOTAL_XML_BYTES} bytes",
                        path.display()
                    ),
                ));
            }
        }
        let mut bytes = Vec::new();
        (&mut entry)
            .take(MAX_PART_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| {
                OfficeError::new(CODE_OFFICE_IO, format!("read package part {name}: {err}"))
            })?;
        if bytes.len() as u64 > MAX_PART_BYTES {
            return Err(OfficeError::new(
                CODE_OFFICE_MALFORMED,
                format!("package part {name} is larger than {MAX_PART_BYTES} bytes"),
            ));
        }
        let Some(tag) = editable_text_tag(&format, &name) else {
            files.push((name, bytes));
            continue;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            files.push((name, bytes));
            continue;
        };
        let (updated, hits) = replace_in_text_elements(text, tag, &needle, &replacement);
        if hits > 0 {
            replacements += hits;
            parts_changed += 1;
            files.push((name, updated.into_bytes()));
        } else {
            files.push((name, bytes));
        }
    }
    if replacements > 0 {
        // Close the source archive before replacing it: Windows refuses to
        // rename a temporary file over a path that still has an open handle.
        drop(archive);
        write_zip_bytes(path, files)?;
    }
    let bytes = fs::metadata(path)
        .map_err(|err| OfficeError::new(CODE_OFFICE_IO, format!("metadata: {err}")))?
        .len();
    Ok(EditSummary {
        path: path.display().to_string(),
        format,
        bytes,
        replacements,
        parts_changed,
    })
}

/// Which parts may be edited for a format, and the text element tag whose
/// content is replaced.
fn editable_text_tag(format: &str, part: &str) -> Option<&'static str> {
    match format {
        "docx" => {
            let word_xml = part.starts_with("word/")
                && part.ends_with(".xml")
                && !part.contains("_rels/")
                && (part == "word/document.xml"
                    || part.starts_with("word/header")
                    || part.starts_with("word/footer")
                    || part == "word/footnotes.xml"
                    || part == "word/endnotes.xml"
                    || part == "word/comments.xml");
            word_xml.then_some("w:t")
        }
        "xlsx" => {
            if part == "xl/sharedStrings.xml"
                || (part.starts_with("xl/worksheets/") && part.ends_with(".xml"))
            {
                Some("t")
            } else {
                None
            }
        }
        "pptx" => {
            let slide = part.starts_with("ppt/slides/slide") && part.ends_with(".xml");
            let notes = part.starts_with("ppt/notesSlides/notesSlide") && part.ends_with(".xml");
            (slide || notes).then_some("a:t")
        }
        _ => None,
    }
}

/// Replace occurrences of `needle` with `replacement` inside every
/// `<tag ...>content</tag>` element of `xml`. Returns the new XML and the
/// number of occurrences replaced. Content is already XML-escaped by callers.
fn replace_in_text_elements(
    xml: &str,
    tag: &str,
    needle: &str,
    replacement: &str,
) -> (String, usize) {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = String::with_capacity(xml.len());
    // `emitted` is what has already been copied to `out`; `scan` only skips
    // ahead over candidate tags that turned out not to be this element.
    let mut emitted = 0usize;
    let mut scan = 0usize;
    let mut hits = 0usize;
    while let Some(offset) = xml[scan..].find(&open) {
        let start = scan + offset;
        let after = xml.as_bytes().get(start + open.len()).copied();
        let boundary_ok = matches!(
            after,
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | Some(b'/')
        );
        if !boundary_ok {
            scan = start + open.len();
            continue;
        }
        let Some(gt_offset) = xml[start..].find('>') else {
            break;
        };
        let content_start = start + gt_offset + 1;
        if xml.as_bytes().get(content_start - 2) == Some(&b'/') {
            // `<tag .../>` is an empty element.
            scan = content_start;
            continue;
        }
        let Some(end_offset) = xml[content_start..].find(&close) else {
            break;
        };
        let content_end = content_start + end_offset;
        out.push_str(&xml[emitted..content_start]);
        let content = &xml[content_start..content_end];
        let count = content.matches(needle).count();
        if count > 0 {
            hits += count;
            out.push_str(&content.replace(needle, replacement));
        } else {
            out.push_str(content);
        }
        out.push_str(&close);
        emitted = content_end + close.len();
        scan = emitted;
    }
    out.push_str(&xml[emitted..]);
    (out, hits)
}

fn content_types_docx(has_png: bool, has_jpeg: bool) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>"#,
    );
    if has_png {
        out.push_str(r#"<Default Extension="png" ContentType="image/png"/>"#);
    }
    if has_jpeg {
        out.push_str(r#"<Default Extension="jpeg" ContentType="image/jpeg"/>"#);
    }
    out.push_str(r#"<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/></Types>"#);
    out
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
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#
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
            template: None,
            values: BTreeMap::new(),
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
            template: None,
            values: BTreeMap::new(),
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
                    widths: Vec::new(),
                    header: false,
                    freeze_header: false,
                },
                Sheet {
                    name: "Notes".into(),
                    rows: vec![vec![json!("ok")]],
                    widths: Vec::new(),
                    header: false,
                    freeze_header: false,
                },
            ],
            slides: Vec::new(),
            template: None,
            values: BTreeMap::new(),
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
            template: None,
            values: BTreeMap::new(),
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
                widths: Vec::new(),
                header: false,
                freeze_header: false,
            })
            .collect();
        write(
            &path,
            &WriteSpec {
                format: None,
                blocks: Vec::new(),
                sheets,
                slides: Vec::new(),
                template: None,
                values: BTreeMap::new(),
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
            template: None,
            values: BTreeMap::new(),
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
                    notes: Vec::new(),
                },
                Slide {
                    title: None,
                    bullets: vec!["second slide".into()],
                    notes: Vec::new(),
                },
            ],
            template: None,
            values: BTreeMap::new(),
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
            template: None,
            values: BTreeMap::new(),
        };
        let error = write(&path, &spec).unwrap_err();
        assert_eq!(error.code(), CODE_OFFICE_FORMAT);
        assert!(!path.exists());
    }

    fn zip_text(path: &Path, name: &str) -> String {
        let mut archive = open_zip(path).expect("open");
        let mut total = 0;
        read_text_part_budget(&mut archive, name, &mut total).expect("read part")
    }

    fn zip_names(path: &Path) -> Vec<String> {
        let archive = open_zip(path).expect("open");
        archive
            .file_names()
            .filter_map(|name| name.ok().map(|name| name.into_owned()))
            .collect()
    }

    /// A header-only PNG: the writer reads the signature and IHDR only.
    fn fake_png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        bytes
    }

    /// SOI + SOF0 with a 4x2 frame; enough for the JPEG size walk.
    fn fake_jpeg(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08];
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1, 0xFF, 0xD9]);
        bytes
    }

    fn spec(blocks: Vec<Block>) -> WriteSpec {
        WriteSpec {
            format: None,
            blocks,
            sheets: Vec::new(),
            slides: Vec::new(),
            template: None,
            values: BTreeMap::new(),
        }
    }

    #[test]
    fn docx_embeds_png_and_jpeg_images() {
        let png_path = temp_path("png");
        let jpeg_path = temp_path("jpeg");
        fs::write(&png_path, fake_png(2, 1)).unwrap();
        fs::write(&jpeg_path, fake_jpeg(4, 2)).unwrap();
        let path = temp_path("docx");
        let write_spec = spec(vec![
            Block::Paragraph {
                text: "before".into(),
                style: None,
            },
            Block::Image {
                path: png_path.display().to_string(),
                width_cm: Some(6.0),
                alt: Some("Logo".into()),
            },
            Block::Image {
                path: jpeg_path.display().to_string(),
                width_cm: None,
                alt: None,
            },
        ]);
        write(&path, &write_spec).unwrap();
        let names = zip_names(&path);
        assert!(
            names.contains(&"word/media/image1.png".to_string()),
            "{names:?}"
        );
        assert!(
            names.contains(&"word/media/image2.jpeg".to_string()),
            "{names:?}"
        );
        let document = zip_text(&path, "word/document.xml");
        assert_eq!(document.matches("<w:drawing>").count(), 2);
        assert!(document.contains(r#"r:embed="rId2""#), "{document}");
        assert!(document.contains(r#"r:embed="rId3""#), "{document}");
        assert!(document.contains(r#"descr="Logo""#));
        // 6 cm in EMU, height follows the 2:1 pixel aspect.
        assert!(
            document.contains(r#"<wp:extent cx="2160000" cy="1080000"/>"#),
            "{document}"
        );
        // 4 px at 96 dpi = 38100 EMU, height 19050.
        assert!(
            document.contains(r#"<wp:extent cx="38100" cy="19050"/>"#),
            "{document}"
        );
        let rels = zip_text(&path, "word/_rels/document.xml.rels");
        assert!(rels.contains("media/image1.png"), "{rels}");
        assert!(rels.contains("media/image2.jpeg"), "{rels}");
        let types = zip_text(&path, "[Content_Types].xml");
        assert!(types.contains(r#"Extension="png""#));
        assert!(types.contains(r#"Extension="jpeg""#));
        let summary = read(&path).unwrap();
        assert_eq!(summary.paragraphs, vec!["before"]);
        for file in [png_path, jpeg_path, path] {
            let _ = fs::remove_file(file);
        }
    }

    #[test]
    fn docx_template_fills_values_and_keeps_other_parts() {
        let template = temp_path("docx");
        let mut files: Vec<(String, Vec<u8>)> = vec![
            (
                "[Content_Types].xml".into(),
                content_types_docx(true, false).into_bytes(),
            ),
            ("_rels/.rels".into(), root_rels_docx().as_bytes().to_vec()),
            (
                "word/document.xml".into(),
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t xml:space="preserve">Hello {{name}}, total {{total}}.</w:t></w:r></w:p></w:body></w:document>"#
                    .as_bytes()
                    .to_vec(),
            ),
            (
                "word/styles.xml".into(),
                docx_styles().as_bytes().to_vec(),
            ),
            (
                "word/media/keep.png".into(),
                vec![0, 159, 146, 150, 1, 2, 3],
            ),
        ];
        files.sort_by(|a, b| a.0.cmp(&b.0));
        write_zip_bytes(&template, files).unwrap();
        let out = temp_path("docx");
        let mut values = BTreeMap::new();
        values.insert("name".to_string(), "Ada & <b>".to_string());
        values.insert("total".to_string(), "42".to_string());
        let summary = write(
            &out,
            &WriteSpec {
                format: None,
                blocks: Vec::new(),
                sheets: Vec::new(),
                slides: Vec::new(),
                template: Some(template.display().to_string()),
                values,
            },
        )
        .unwrap();
        assert_eq!(summary.replaced, Some(2));
        let read_back = read(&out).unwrap();
        assert_eq!(read_back.paragraphs, vec!["Hello Ada & <b>, total 42."]);
        let mut archive = open_zip(&out).unwrap();
        let mut total = 0u64;
        let kept = read_part_budget(&mut archive, "word/media/keep.png", &mut total).unwrap();
        assert_eq!(kept, vec![0, 159, 146, 150, 1, 2, 3]);
        drop(archive);
        let names = zip_names(&out);
        assert!(names.contains(&"word/media/keep.png".to_string()));
        // The template itself is untouched.
        let untouched = read(&template).unwrap();
        assert!(untouched.paragraphs[0].contains("{{name}}"));
        // Blocks and a template cannot be combined.
        let error = write(
            &out,
            &WriteSpec {
                format: None,
                blocks: vec![Block::Paragraph {
                    text: "x".into(),
                    style: None,
                }],
                sheets: Vec::new(),
                slides: Vec::new(),
                template: Some(template.display().to_string()),
                values: BTreeMap::new(),
            },
        )
        .unwrap_err();
        assert_eq!(error.code(), CODE_OFFICE_SPEC);
        let _ = fs::remove_file(template);
        let _ = fs::remove_file(out);
    }

    #[test]
    fn xlsx_header_widths_and_freeze_header_reach_the_sheet_xml() {
        let path = temp_path("xlsx");
        let write_spec = WriteSpec {
            format: None,
            blocks: Vec::new(),
            sheets: vec![Sheet {
                name: "Data".into(),
                rows: vec![
                    vec![json!("name"), json!("score")],
                    vec![json!("ada"), json!(9)],
                ],
                widths: vec![18.0, 12.5, -3.0],
                header: true,
                freeze_header: true,
            }],
            slides: Vec::new(),
            template: None,
            values: BTreeMap::new(),
        };
        write(&path, &write_spec).unwrap();
        let sheet = zip_text(&path, "xl/worksheets/sheet1.xml");
        assert!(
            sheet.contains(
                r#"<pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/>"#
            ),
            "{sheet}"
        );
        assert!(
            sheet.contains(r#"<col min="1" max="1" width="18" customWidth="1"/>"#),
            "{sheet}"
        );
        assert!(
            sheet.contains(r#"<col min="2" max="2" width="12.5" customWidth="1"/>"#),
            "{sheet}"
        );
        assert!(
            sheet.contains(r#"<col min="3" max="3" width="0" customWidth="1"/>"#),
            "{sheet}"
        );
        assert!(
            sheet.contains(r#"<c r="A1" s="1" t="inlineStr">"#),
            "{sheet}"
        );
        assert!(sheet.contains(r#"<c r="A2" t="inlineStr">"#), "{sheet}");
        let styles = zip_text(&path, "xl/styles.xml");
        assert!(styles.contains(r#"<fonts count="2">"#));
        assert!(styles.contains("<b/>"));
        let summary = read(&path).unwrap();
        assert_eq!(summary.sheets[0].rows[1], vec!["ada", "9"]);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn pptx_writes_and_reads_speaker_notes() {
        let path = temp_path("pptx");
        let write_spec = WriteSpec {
            format: None,
            blocks: Vec::new(),
            sheets: Vec::new(),
            slides: vec![
                Slide {
                    title: Some("Status".into()),
                    bullets: vec!["one".into()],
                    notes: vec!["remember & tell".into(), "second line".into()],
                },
                Slide {
                    title: None,
                    bullets: vec!["plain".into()],
                    notes: Vec::new(),
                },
            ],
            template: None,
            values: BTreeMap::new(),
        };
        write(&path, &write_spec).unwrap();
        let names = zip_names(&path);
        assert!(names.contains(&"ppt/notesSlides/notesSlide1.xml".to_string()));
        assert!(!names.contains(&"ppt/notesSlides/notesSlide2.xml".to_string()));
        assert!(names.contains(&"ppt/notesMasters/notesMaster1.xml".to_string()));
        let presentation = zip_text(&path, "ppt/presentation.xml");
        assert!(
            presentation.contains(
                r#"<p:notesMasterIdLst><p:notesMasterId r:id="rId7"/></p:notesMasterIdLst>"#
            ),
            "{presentation}"
        );
        let rels = zip_text(&path, "ppt/_rels/presentation.xml.rels");
        assert!(
            rels.contains(r#"Id="rId7""#) && rels.contains("notesMasters/notesMaster1.xml"),
            "{rels}"
        );
        let slide1_rels = zip_text(&path, "ppt/slides/_rels/slide1.xml.rels");
        assert!(
            slide1_rels.contains("../notesSlides/notesSlide1.xml"),
            "{slide1_rels}"
        );
        let slide2_rels = zip_text(&path, "ppt/slides/_rels/slide2.xml.rels");
        assert!(!slide2_rels.contains("notesSlide"), "{slide2_rels}");
        let types = zip_text(&path, "[Content_Types].xml");
        assert!(types.contains("/ppt/notesMasters/notesMaster1.xml"));
        assert!(types.contains("/ppt/notesSlides/notesSlide1.xml"));
        assert!(!types.contains("notesSlide2"));
        let app = zip_text(&path, "docProps/app.xml");
        assert!(app.contains("<Notes>1</Notes>"), "{app}");
        let read_back = read(&path).unwrap();
        assert_eq!(read_back.slides[0].text, vec!["Status", "one"]);
        assert_eq!(
            read_back.slides[0].notes,
            vec!["remember & tell", "second line"]
        );
        assert!(read_back.slides[1].notes.is_empty());
        let json = serde_json::to_value(&read_back).unwrap();
        assert!(json["slides"][0]["notes"].is_array());
        assert!(json["slides"][1].get("notes").is_none());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn edit_replace_changes_text_in_place_and_keeps_other_parts() {
        let docx = temp_path("docx");
        let write_spec = spec(vec![
            Block::Paragraph {
                text: "Hello world".into(),
                style: None,
            },
            Block::Table {
                rows: vec![vec!["Hello".into()], vec!["other".into()]],
            },
        ]);
        write(&docx, &write_spec).unwrap();
        let edited = edit_replace(&docx, "Hello", "Hi").unwrap();
        assert_eq!(edited.format, "docx");
        assert_eq!(edited.replacements, 2);
        assert_eq!(edited.parts_changed, 1);
        let read_back = read(&docx).unwrap();
        assert_eq!(read_back.paragraphs[0], "Hi world");
        assert_eq!(read_back.tables[0][0][0], "Hi");
        let before = fs::read(&docx).unwrap();
        let unchanged = edit_replace(&docx, "zzz", "x").unwrap();
        assert_eq!(unchanged.replacements, 0);
        assert_eq!(unchanged.parts_changed, 0);
        assert_eq!(
            fs::read(&docx).unwrap(),
            before,
            "a no-op edit rewrites nothing"
        );

        let pptx = temp_path("pptx");
        write(
            &pptx,
            &WriteSpec {
                format: None,
                blocks: Vec::new(),
                sheets: Vec::new(),
                slides: vec![Slide {
                    title: Some("Hello".into()),
                    bullets: vec!["Hello there".into()],
                    notes: vec!["Hello note".into()],
                }],
                template: None,
                values: BTreeMap::new(),
            },
        )
        .unwrap();
        let edited = edit_replace(&pptx, "Hello", "Bye").unwrap();
        assert_eq!(edited.replacements, 3);
        assert_eq!(edited.parts_changed, 2);
        let read_back = read(&pptx).unwrap();
        assert_eq!(read_back.slides[0].text, vec!["Bye", "Bye there"]);
        assert_eq!(read_back.slides[0].notes, vec!["Bye note"]);

        let xlsx = temp_path("xlsx");
        write(
            &xlsx,
            &WriteSpec {
                format: None,
                blocks: Vec::new(),
                sheets: vec![Sheet {
                    name: "S1".into(),
                    rows: vec![vec![json!("Hello"), json!(1)]],
                    widths: Vec::new(),
                    header: false,
                    freeze_header: false,
                }],
                slides: Vec::new(),
                template: None,
                values: BTreeMap::new(),
            },
        )
        .unwrap();
        let edited = edit_replace(&xlsx, "Hello", "Hi").unwrap();
        assert_eq!(edited.replacements, 1);
        let read_back = read(&xlsx).unwrap();
        assert_eq!(read_back.sheets[0].rows, vec![vec!["Hi", "1"]]);

        let error = edit_replace(&docx, "", "x").unwrap_err();
        assert_eq!(error.code(), CODE_OFFICE_SPEC);
        for file in [docx, pptx, xlsx] {
            let _ = fs::remove_file(file);
        }
    }

    #[test]
    fn replace_in_text_elements_respects_tag_boundaries() {
        let xml = r#"<w:tbl><w:t>Hello</w:t><w:t xml:space="preserve">Hello</w:t><w:t/></w:tbl>"#;
        let (out, hits) = replace_in_text_elements(xml, "w:t", "Hello", "Hi");
        assert_eq!(hits, 2);
        assert_eq!(
            out,
            r#"<w:tbl><w:t>Hi</w:t><w:t xml:space="preserve">Hi</w:t><w:t/></w:tbl>"#
        );
        let xlsx = r#"<c r="A1" t="inlineStr"><is><tableParts><t>42</t></tableParts></is></c>"#;
        let (out, hits) = replace_in_text_elements(xlsx, "t", "42", "43");
        assert_eq!(hits, 1);
        assert!(out.contains("<t>43</t>"), "{out}");
        assert!(
            out.contains("<tableParts>"),
            "the longer tag must not be matched: {out}"
        );
    }
}
