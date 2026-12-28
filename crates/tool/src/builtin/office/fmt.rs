//! Native OOXML read/write shared by the `h-agent office` command and the
//! built-in `office_read` / `office_write` / `office_edit` tools.
//!
//! This is the Python-free path: DOCX, XLSX and PPTX can be created and read
//! back, and an existing package can be edited in place by replacing text
//! inside its text elements (`edit_replace`). The package layer uses `zip`
//! only, and the XML is generated directly so the tool has no Office engine,
//! no Python, and no GUI dependency.
//!
//! Depth beyond plain text: DOCX blocks can embed PNG/JPEG images, add optional
//! running headers/footers, or fill a `{{key}}` template; XLSX sheets can carry
//! column widths, a bold header row and a frozen header; PPTX slides can carry
//! speaker notes (written and read back). Everything not named here is still
//! refused or dropped loudly rather than approximated.
//!
//! The public surface is deliberately JSON-shaped. The CLI owns argument
//! parsing; this module owns the file format and the error codes.

use std::collections::BTreeMap;
use std::fmt::Write as _;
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
pub const CODE_OFFICE_EXISTS: &str = "office_exists";

#[path = "fmt/ops.rs"]
mod ops;
pub use ops::{merge_docx, split_docx, MergeSummary, SplitMode, SplitPart, SplitSummary};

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
/// 1 cm in English Metric Units, the unit `wp:extent` and DrawingML `ext` use.
const EMU_PER_CM: f64 = 360_000.0;
/// 96 dpi: `1 px` in EMU when no width is given.
const EMU_PER_PIXEL: f64 = 9_525.0;
/// 6.5 in of text column: the widest an image may be on the default page.
const MAX_IMAGE_WIDTH_EMU: f64 = 5_943_600.0;
/// Slide content box left edge and width; title occupies the band above it.
const PPTX_CONTENT_X: i64 = 609_600;
const PPTX_CONTENT_WIDTH: i64 = 10_972_800;
/// A slide table is a summary, not a spreadsheet: more rows or columns than
/// this cannot stay legible at slide scale and is refused instead of tiny.
const MAX_PPTX_TABLE_ROWS: usize = 12;
const MAX_PPTX_TABLE_COLS: usize = 8;
/// DOCX comments are bounded so one spec cannot make a document unwieldy.
const MAX_DOCX_COMMENTS: usize = 100;
const MAX_DOCX_COMMENT_CHARS: usize = 2000;
const MAX_DOCX_COMMENT_AUTHOR_CHARS: usize = 80;
const MAX_DOCX_COMMENT_INITIALS_CHARS: usize = 16;
const DEFAULT_DOCX_COMMENT_AUTHOR: &str = "h-agent";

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
    /// DOCX running header text, one entry per paragraph; absent when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// DOCX running footer text, one entry per paragraph; absent when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footer: Option<String>,
    /// DOCX comments in package order; absent when the document has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<DocxCommentSummary>,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DocxCommentSummary {
    /// The OOXML `w:id` that anchors the comment to its paragraph.
    pub id: String,
    /// Comment body text; multi-paragraph comments are joined by newlines.
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initials: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocxComment {
    /// Comment body; required and non-blank, at most 2000 characters.
    pub text: String,
    /// Zero-based index among non-empty paragraph/heading blocks, matching the
    /// order of `paragraphs` returned by `read`.
    pub paragraph: usize,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub initials: Option<String>,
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
    /// DOCX only: optional running header text. Each line becomes a paragraph
    /// in `word/header1.xml`; blank or whitespace-only text is ignored.
    #[serde(default)]
    pub header: Option<String>,
    /// DOCX only: optional running footer text. Each line becomes a paragraph
    /// in `word/footer1.xml`; blank or whitespace-only text is ignored.
    #[serde(default)]
    pub footer: Option<String>,
    /// DOCX only: comments anchored to non-empty paragraph/heading blocks.
    #[serde(default)]
    pub comments: Vec<DocxComment>,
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
    /// Column number format codes (OOXML `formatCode`, e.g. `"#,##0.00"`,
    /// `"0.0%"`, `"yyyy-mm-dd"`), left to right. Empty or blank means General.
    #[serde(default)]
    pub number_formats: Vec<String>,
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
    /// Body picture (PNG or JPEG), scaled to fit the slide content area.
    #[serde(default)]
    pub image: Option<SlideImage>,
    /// Body table; the first row is the bold header row.
    #[serde(default)]
    pub table: Option<SlideTable>,
}

/// A picture placed in a slide's body area. `path` is absolute, relative to
/// the .pptx's directory, or (through the tool) workspace-relative.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideImage {
    pub path: String,
    /// Width in centimetres; without it the picture is scaled to fit.
    #[serde(default)]
    pub width_cm: Option<f64>,
    #[serde(default)]
    pub alt: Option<String>,
}

/// A table placed in a slide's body area. Every row needs the same number of
/// cells; the first row is drawn as the header.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlideTable {
    pub rows: Vec<Vec<String>>,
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
/// DOCX: heading/paragraph/table/image blocks with optional running `header`
/// and `footer` text, or a `template` + `values` fill that copies an existing
/// .docx replacing `{{key}}` placeholders. XLSX: sheets with optional column
/// `widths`, `numberFormats`, bold `header` row and `freezeHeader`. PPTX:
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
    let has_header = spec
        .header
        .as_deref()
        .is_some_and(|text| !text.trim().is_empty());
    let has_footer = spec
        .footer
        .as_deref()
        .is_some_and(|text| !text.trim().is_empty());
    if format != "docx" && (has_header || has_footer) {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            "`header` and `footer` are supported for docx only".to_string(),
        ));
    }
    if format != "docx" && !spec.comments.is_empty() {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            "`comments` are supported for docx only".to_string(),
        ));
    }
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
                if has_header || has_footer {
                    return Err(OfficeError::new(
                        CODE_OFFICE_SPEC,
                        "a docx template fill does not add `header` or `footer`; put them in the template or drop `template`".to_string(),
                    ));
                }
                if !spec.comments.is_empty() {
                    return Err(OfficeError::new(
                        CODE_OFFICE_SPEC,
                        "a docx template fill does not add `comments`; put them in the template or drop `template`".to_string(),
                    ));
                }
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
    summary.header = read_docx_hf(archive, "word/header", &mut total)?;
    summary.footer = read_docx_hf(archive, "word/footer", &mut total)?;
    summary.comments = read_docx_comments(archive, &mut total)?;
    Ok(())
}

/// Read `word/comments.xml` when present. Comments keep their package order
/// and OOXML ids; each `<w:p>` inside a comment is one line of text.
fn read_docx_comments(
    archive: &mut ZipArchive<fs::File>,
    total: &mut u64,
) -> OfficeResult<Vec<DocxCommentSummary>> {
    let has_comments = archive
        .file_names()
        .any(|name| name.is_ok_and(|name| name == "word/comments.xml"));
    if !has_comments {
        return Ok(Vec::new());
    }
    let xml = read_text_part_budget(archive, "word/comments.xml", total)?;
    let mut comments = Vec::new();
    for raw in elements(&xml, "<w:comment", "</w:comment>") {
        let attrs = tag_attrs(raw, "<w:comment");
        let id = attrs.get("w:id").cloned().unwrap_or_default();
        let mut lines = Vec::new();
        for paragraph in elements(raw, "<w:p", "</w:p>") {
            lines.push(collect_tag_text(paragraph, "w:t"));
        }
        let author = attrs
            .get("w:author")
            .map(|value| unescape_xml(value))
            .filter(|value| !value.trim().is_empty());
        let initials = attrs
            .get("w:initials")
            .map(|value| unescape_xml(value))
            .filter(|value| !value.trim().is_empty());
        comments.push(DocxCommentSummary {
            id,
            text: lines.join("\n"),
            author,
            initials,
        });
    }
    Ok(comments)
}

/// Collect the paragraph text from the numeric DOCX header/footer parts.
/// Multiple parts (first/even/odd or per-section) are joined in part order.
fn read_docx_hf(
    archive: &mut ZipArchive<fs::File>,
    prefix: &str,
    total: &mut u64,
) -> OfficeResult<Option<String>> {
    let mut names: Vec<String> = archive
        .file_names()
        .filter_map(|name| name.ok().map(|name| name.into_owned()))
        .filter(|name| {
            let Some(rest) = name
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix(".xml"))
            else {
                return false;
            };
            !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit())
        })
        .collect();
    names.sort_by_key(|name| {
        name[prefix.len()..name.len() - ".xml".len()]
            .parse::<usize>()
            .unwrap_or(usize::MAX)
    });
    let mut paragraphs = Vec::new();
    for name in names {
        let xml = read_text_part_budget(archive, &name, total)?;
        for paragraph in elements(&xml, "<w:p", "</w:p>") {
            let text = collect_tag_text(paragraph, "w:t");
            if !text.trim().is_empty() {
                paragraphs.push(text);
            }
        }
    }
    Ok((!paragraphs.is_empty()).then(|| paragraphs.join("\n")))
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
    let header_text = spec
        .header
        .as_deref()
        .filter(|text| !text.trim().is_empty());
    let footer_text = spec
        .footer
        .as_deref()
        .filter(|text| !text.trim().is_empty());
    let mut section_refs = String::new();
    let mut header_part: Option<String> = None;
    let mut footer_part: Option<String> = None;
    if let Some(text) = header_text {
        let rel_id = format!("rId{}", rels.len() + 1);
        rels.push((rel_id.clone(), "header1.xml".to_string(), REL_DOCX_HEADER));
        section_refs.push_str(&format!(
            r#"<w:headerReference w:type="default" r:id="{rel_id}"/>"#
        ));
        header_part = Some(docx_header_footer_part("hdr", text));
    }
    if let Some(text) = footer_text {
        let rel_id = format!("rId{}", rels.len() + 1);
        rels.push((rel_id.clone(), "footer1.xml".to_string(), REL_DOCX_FOOTER));
        section_refs.push_str(&format!(
            r#"<w:footerReference w:type="default" r:id="{rel_id}"/>"#
        ));
        footer_part = Some(docx_header_footer_part("ftr", text));
    }
    let mut body = String::new();
    let mut text_paragraphs = 0usize;
    for block in &spec.blocks {
        match block {
            Block::Paragraph { text, .. } => {
                if !text.trim().is_empty() {
                    text_paragraphs += 1;
                }
            }
            Block::Heading { text, .. } => {
                if !text.trim().is_empty() {
                    text_paragraphs += 1;
                }
            }
            Block::Table { .. } | Block::Image { .. } => {}
        }
    }
    validate_docx_comments(&spec.comments, text_paragraphs)?;
    let mut comments_by_paragraph: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (id, comment) in spec.comments.iter().enumerate() {
        comments_by_paragraph
            .entry(comment.paragraph)
            .or_default()
            .push(id);
    }
    let comments_part = (!spec.comments.is_empty()).then(|| docx_comments_part(&spec.comments));
    if comments_part.is_some() {
        let rel_id = format!("rId{}", rels.len() + 1);
        rels.push((rel_id, "comments.xml".to_string(), REL_DOCX_COMMENTS));
    }
    let mut media: Vec<(String, Vec<u8>)> = Vec::new();
    let mut image_count = 0usize;
    let mut has_png = false;
    let mut has_jpeg = false;
    let mut paragraph_index = 0usize;
    for block in &spec.blocks {
        match block {
            Block::Paragraph { text, style } => {
                let style = style.as_deref().unwrap_or("Normal");
                let ids = if text.trim().is_empty() {
                    &[][..]
                } else {
                    let ids = comments_by_paragraph
                        .get(&paragraph_index)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    paragraph_index += 1;
                    ids
                };
                body.push_str(&docx_paragraph_commented(text, style, ids));
            }
            Block::Heading { text, level } => {
                let style = format!("Heading{}", (*level).clamp(1, 6));
                let ids = if text.trim().is_empty() {
                    &[][..]
                } else {
                    let ids = comments_by_paragraph
                        .get(&paragraph_index)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    paragraph_index += 1;
                    ids
                };
                body.push_str(&docx_paragraph_commented(text, &style, ids));
            }
            Block::Table { rows } => {
                body.push_str(&docx_table(rows));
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
                rels.push((rel_id.clone(), format!("media/{media_name}"), REL_IMAGE));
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
    document.push_str(&body);
    document.push_str(&format!(
        r#"<w:sectPr>{section_refs}<w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440"/></w:sectPr></w:body></w:document>"#
    ));

    let has_header = header_part.is_some();
    let has_footer = footer_part.is_some();
    let has_comments = comments_part.is_some();
    let mut files: Vec<(String, Vec<u8>)> = vec![
        (
            "[Content_Types].xml".to_string(),
            content_types_docx(has_png, has_jpeg, has_header, has_footer, has_comments)
                .into_bytes(),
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
    if let Some(xml) = header_part {
        files.push(("word/header1.xml".to_string(), xml.into_bytes()));
    }
    if let Some(xml) = footer_part {
        files.push(("word/footer1.xml".to_string(), xml.into_bytes()));
    }
    if let Some(xml) = comments_part {
        files.push(("word/comments.xml".to_string(), xml.into_bytes()));
    }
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
const REL_DOCX_HEADER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/header";
const REL_DOCX_FOOTER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer";
const REL_DOCX_COMMENTS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments";
const REL_IMAGE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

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

fn docx_header_footer_part(root: &str, text: &str) -> String {
    let mut out = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:{root} xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#
    );
    let mut wrote = false;
    for line in text.lines() {
        if line.trim().is_empty() {
            out.push_str("<w:p/>");
        } else {
            out.push_str(&format!(
                r#"<w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
                escape_xml(line)
            ));
        }
        wrote = true;
    }
    if !wrote {
        out.push_str("<w:p/>");
    }
    out.push_str(&format!("</w:{root}>"));
    out
}

fn validate_docx_comments(comments: &[DocxComment], paragraphs: usize) -> OfficeResult<()> {
    if comments.len() > MAX_DOCX_COMMENTS {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            format!(
                "a docx spec accepts at most {MAX_DOCX_COMMENTS} comments, got {}",
                comments.len()
            ),
        ));
    }
    for (index, comment) in comments.iter().enumerate() {
        if comment.text.trim().is_empty() {
            return Err(OfficeError::new(
                CODE_OFFICE_SPEC,
                format!("comment {index} needs non-empty `text`"),
            ));
        }
        if comment.text.chars().count() > MAX_DOCX_COMMENT_CHARS {
            return Err(OfficeError::new(
                CODE_OFFICE_SPEC,
                format!("comment {index} text is longer than {MAX_DOCX_COMMENT_CHARS} characters"),
            ));
        }
        if comment.paragraph >= paragraphs {
            return Err(OfficeError::new(
                CODE_OFFICE_SPEC,
                format!(
                    "comment {index} targets paragraph {} but the document has {paragraphs} non-empty paragraph/heading blocks",
                    comment.paragraph
                ),
            ));
        }
        if comment
            .author
            .as_deref()
            .is_some_and(|author| author.trim().chars().count() > MAX_DOCX_COMMENT_AUTHOR_CHARS)
        {
            return Err(OfficeError::new(
                CODE_OFFICE_SPEC,
                format!(
                    "comment {index} author is longer than {MAX_DOCX_COMMENT_AUTHOR_CHARS} characters"
                ),
            ));
        }
        if comment.initials.as_deref().is_some_and(|initials| {
            initials.trim().chars().count() > MAX_DOCX_COMMENT_INITIALS_CHARS
        }) {
            return Err(OfficeError::new(
                CODE_OFFICE_SPEC,
                format!(
                    "comment {index} initials are longer than {MAX_DOCX_COMMENT_INITIALS_CHARS} characters"
                ),
            ));
        }
    }
    Ok(())
}

fn docx_comments_part(comments: &[DocxComment]) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#,
    );
    for (id, comment) in comments.iter().enumerate() {
        let author = comment
            .author
            .as_deref()
            .map(str::trim)
            .filter(|author| !author.is_empty())
            .unwrap_or(DEFAULT_DOCX_COMMENT_AUTHOR);
        out.push_str(&format!(
            r#"<w:comment w:id="{id}" w:author="{}""#,
            escape_xml(author)
        ));
        if let Some(initials) = comment
            .initials
            .as_deref()
            .map(str::trim)
            .filter(|initials| !initials.is_empty())
        {
            out.push_str(&format!(r#" w:initials="{}""#, escape_xml(initials)));
        }
        out.push('>');
        for line in comment.text.lines() {
            out.push_str(&format!(
                r#"<w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#,
                escape_xml(line)
            ));
        }
        out.push_str("</w:comment>");
    }
    out.push_str("</w:comments>");
    out
}

fn docx_paragraph_commented(text: &str, style: &str, comment_ids: &[usize]) -> String {
    let mut out = format!(
        r#"<w:p><w:pPr><w:pStyle w:val="{}"/></w:pPr>"#,
        escape_xml(style)
    );
    for id in comment_ids {
        out.push_str(&format!(r#"<w:commentRangeStart w:id="{id}"/>"#));
    }
    out.push_str(&format!(
        r#"<w:r><w:t xml:space="preserve">{}</w:t></w:r>"#,
        escape_xml(text)
    ));
    // Close ranges in reverse so nested comments over the same paragraph stay
    // properly nested for Word.
    for id in comment_ids.iter().rev() {
        out.push_str(&format!(
            r#"<w:commentRangeEnd w:id="{id}"/><w:r><w:commentReference w:id="{id}"/></w:r>"#
        ));
    }
    out.push_str("</w:p>");
    out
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
            number_formats: Vec::new(),
        }]
    } else {
        spec.sheets.clone()
    };
    // Validate every format code before anything is written, so a bad spec
    // leaves no half-made package behind.
    let formats = xlsx_number_formats(&sheets)?;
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
        ("xl/styles.xml".to_string(), xlsx_styles(&formats)),
    ];
    for (index, sheet) in sheets.iter().enumerate() {
        files.push((
            format!("xl/worksheets/sheet{}.xml", index + 1),
            sheet_xml(sheet, &formats),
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

/// A picture shape ready to be written into one slide.
struct PptxImage {
    rel_id: String,
    name: String,
    alt: String,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
}

fn validate_pptx_slides(slides: &[Slide]) -> OfficeResult<()> {
    for (index, slide) in slides.iter().enumerate() {
        let number = index + 1;
        let bodies = usize::from(!slide.bullets.is_empty())
            + usize::from(slide.image.is_some())
            + usize::from(slide.table.is_some());
        if bodies > 1 {
            return Err(OfficeError::new(
                CODE_OFFICE_SPEC,
                format!(
                    "slide {number}: a slide body is bullets, an image or a table, not more than one"
                ),
            ));
        }
        if let Some(image) = &slide.image {
            if image.path.trim().is_empty() {
                return Err(OfficeError::new(
                    CODE_OFFICE_SPEC,
                    format!("slide {number}: image.path must not be empty"),
                ));
            }
        }
        if let Some(table) = &slide.table {
            validate_slide_table(table, number)?;
        }
    }
    Ok(())
}

fn validate_slide_table(table: &SlideTable, number: usize) -> OfficeResult<()> {
    if table.rows.is_empty() {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            format!("slide {number}: table needs at least one row"),
        ));
    }
    if table.rows.len() > MAX_PPTX_TABLE_ROWS {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            format!(
                "slide {number}: table has {} rows, above the {MAX_PPTX_TABLE_ROWS} row limit",
                table.rows.len()
            ),
        ));
    }
    let cols = table.rows[0].len();
    if cols == 0 {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            format!("slide {number}: table needs at least one cell per row"),
        ));
    }
    if cols > MAX_PPTX_TABLE_COLS {
        return Err(OfficeError::new(
            CODE_OFFICE_SPEC,
            format!(
                "slide {number}: table has {cols} columns, above the {MAX_PPTX_TABLE_COLS} column limit"
            ),
        ));
    }
    for (row_index, row) in table.rows.iter().enumerate() {
        if row.len() != cols {
            return Err(OfficeError::new(
                CODE_OFFICE_SPEC,
                format!(
                    "slide {number}: table row {} has {} cells, expected {cols}",
                    row_index + 1,
                    row.len()
                ),
            ));
        }
    }
    Ok(())
}

/// The body box under the title (or the whole slide when there is no title),
/// in EMU: `(x, y, width, height)`.
fn pptx_content_box(has_title: bool) -> (i64, i64, i64, i64) {
    if has_title {
        (PPTX_CONTENT_X, 1_600_200, PPTX_CONTENT_WIDTH, 4_525_963)
    } else {
        (PPTX_CONTENT_X, 685_800, PPTX_CONTENT_WIDTH, 5_486_400)
    }
}

/// Scale the image to its native 96 dpi size (or `width_cm`), shrink it to fit
/// the body box without distorting the aspect ratio, and centre it there.
fn pptx_image_placement(
    px_w: u32,
    px_h: u32,
    has_title: bool,
    width_cm: Option<f64>,
) -> (i64, i64, i64, i64) {
    let (bx, by, bw, bh) = pptx_content_box(has_title);
    let mut cx = match width_cm {
        Some(cm) if cm.is_finite() && cm > 0.0 => cm * EMU_PER_CM,
        _ => px_w as f64 * EMU_PER_PIXEL,
    };
    let mut cy = cx * px_h as f64 / px_w as f64;
    let scale = (bw as f64 / cx).min(bh as f64 / cy).min(1.0);
    cx = (cx * scale).max(1.0).round();
    cy = (cy * scale).max(1.0).round();
    let x = bx + ((bw as f64 - cx) / 2.0).round() as i64;
    let y = by + ((bh as f64 - cy) / 2.0).round() as i64;
    (x, y, cx as i64, cy as i64)
}

fn write_pptx(path: &Path, spec: &WriteSpec) -> OfficeResult<OfficeSummary> {
    if spec.slides.is_empty() {
        return Err(OfficeError::new(
            CODE_OFFICE_FORMAT,
            "a PPTX write needs at least one slide",
        ));
    }
    validate_pptx_slides(&spec.slides)?;
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let count = spec.slides.len();
    let note_counts: Vec<usize> = spec.slides.iter().map(|slide| slide.notes.len()).collect();
    let notes: usize = note_counts.iter().filter(|entries| **entries > 0).count();
    let has_notes = notes > 0;
    let mut slide_files: Vec<(String, String)> = Vec::new();
    let mut media: Vec<(String, Vec<u8>)> = Vec::new();
    let mut image_count = 0usize;
    let mut has_png = false;
    let mut has_jpeg = false;
    for (index, slide) in spec.slides.iter().enumerate() {
        let number = index + 1;
        let has_slide_notes = !slide.notes.is_empty();
        let mut picture: Option<PptxImage> = None;
        let mut image_rel: Option<(String, String)> = None;
        if let Some(image) = &slide.image {
            let image_path = if Path::new(&image.path).is_absolute() {
                PathBuf::from(&image.path)
            } else {
                base.join(&image.path)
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
            let rel_id = if has_slide_notes {
                "rId3".to_string()
            } else {
                "rId2".to_string()
            };
            let (x, y, cx, cy) =
                pptx_image_placement(px_w, px_h, slide.title.is_some(), image.width_cm);
            picture = Some(PptxImage {
                rel_id: rel_id.clone(),
                name: media_name.clone(),
                alt: image.alt.clone().unwrap_or_default(),
                x,
                y,
                cx,
                cy,
            });
            image_rel = Some((rel_id, format!("../media/{media_name}")));
            media.push((format!("ppt/media/{media_name}"), bytes));
        }
        slide_files.push((
            format!("ppt/slides/slide{number}.xml"),
            pptx_slide_xml(slide, picture.as_ref()),
        ));
        slide_files.push((
            format!("ppt/slides/_rels/slide{number}.xml.rels"),
            pptx_slide_rels(number, has_slide_notes, image_rel.as_ref()),
        ));
        if has_slide_notes {
            slide_files.push((
                format!("ppt/notesSlides/notesSlide{number}.xml"),
                pptx_notes_slide_xml(&slide.notes),
            ));
            slide_files.push((
                format!("ppt/notesSlides/_rels/notesSlide{number}.xml.rels"),
                pptx_notes_slide_rels(number),
            ));
        }
    }
    let mut files: Vec<(String, Vec<u8>)> = vec![
        (
            "[Content_Types].xml".to_string(),
            content_types_pptx(count, &note_counts, has_png, has_jpeg).into_bytes(),
        ),
        (
            "_rels/.rels".to_string(),
            root_rels_pptx().as_bytes().to_vec(),
        ),
        (
            "ppt/presentation.xml".to_string(),
            pptx_presentation_xml(count, has_notes).into_bytes(),
        ),
        (
            "ppt/_rels/presentation.xml.rels".to_string(),
            pptx_presentation_rels(count, has_notes).into_bytes(),
        ),
        (
            "ppt/presProps.xml".to_string(),
            pptx_pres_props().as_bytes().to_vec(),
        ),
        (
            "ppt/viewProps.xml".to_string(),
            pptx_view_props().as_bytes().to_vec(),
        ),
        (
            "ppt/tableStyles.xml".to_string(),
            pptx_table_styles().as_bytes().to_vec(),
        ),
        (
            "ppt/theme/theme1.xml".to_string(),
            pptx_theme().as_bytes().to_vec(),
        ),
        (
            "ppt/slideMasters/slideMaster1.xml".to_string(),
            pptx_slide_master().as_bytes().to_vec(),
        ),
        (
            "ppt/slideMasters/_rels/slideMaster1.xml.rels".to_string(),
            pptx_slide_master_rels().as_bytes().to_vec(),
        ),
        (
            "ppt/slideLayouts/slideLayout1.xml".to_string(),
            pptx_slide_layout().as_bytes().to_vec(),
        ),
        (
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels".to_string(),
            pptx_slide_layout_rels().as_bytes().to_vec(),
        ),
        (
            "docProps/core.xml".to_string(),
            core_props().as_bytes().to_vec(),
        ),
        (
            "docProps/app.xml".to_string(),
            pptx_app_props(count, notes).into_bytes(),
        ),
    ];
    if has_notes {
        files.push((
            "ppt/notesMasters/notesMaster1.xml".to_string(),
            pptx_notes_master().as_bytes().to_vec(),
        ));
        files.push((
            "ppt/notesMasters/_rels/notesMaster1.xml.rels".to_string(),
            pptx_notes_master_rels().as_bytes().to_vec(),
        ));
    }
    files.extend(
        slide_files
            .into_iter()
            .map(|(name, body)| (name, body.into_bytes())),
    );
    files.extend(media);
    write_zip_bytes(path, files)?;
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

fn pptx_slide_xml(slide: &Slide, picture: Option<&PptxImage>) -> String {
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
    if let Some(table) = &slide.table {
        out.push_str(&pptx_table_xml(table, slide.title.is_some()));
    }
    if let Some(picture) = picture {
        out.push_str(&pptx_picture_xml(picture));
    }
    out.push_str("</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>");
    out
}

fn pptx_picture_xml(picture: &PptxImage) -> String {
    let name = escape_xml(&picture.name);
    let alt = escape_xml(&picture.alt);
    let rel_id = &picture.rel_id;
    format!(
        r#"<p:pic><p:nvPicPr><p:cNvPr id="4" name="{name}" descr="{alt}"/><p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr/></p:nvPicPr><p:blipFill><a:blip r:embed="{rel_id}"/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>"#,
        x = picture.x,
        y = picture.y,
        cx = picture.cx,
        cy = picture.cy,
    )
}

fn pptx_table_xml(table: &SlideTable, has_title: bool) -> String {
    let (bx, by, bw, bh) = pptx_content_box(has_title);
    let rows = table.rows.len();
    let cols = table.rows[0].len();
    let col_w = bw / cols as i64;
    let row_h = (bh / rows as i64).clamp(360_000, 650_000);
    let total_h = row_h * rows as i64;
    let font = if rows <= 6 {
        1_400
    } else if rows <= 9 {
        1_200
    } else {
        1_000
    };
    let mut out = format!(
        r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="4" name="Table 4"/><p:cNvGraphicFramePr><a:graphicFrameLocks noGrp="1"/></p:cNvGraphicFramePr><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="{bx}" y="{by}"/><a:ext cx="{bw}" cy="{total_h}"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr firstRow="1" bandRow="1"><a:tableStyleId>{{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}}</a:tableStyleId></a:tblPr><a:tblGrid>"#
    );
    for column in 0..cols {
        let width = if column + 1 == cols {
            bw - col_w * (cols as i64 - 1)
        } else {
            col_w
        };
        out.push_str(&format!(r#"<a:gridCol w="{width}"/>"#));
    }
    out.push_str("</a:tblGrid>");
    for (row_index, row) in table.rows.iter().enumerate() {
        out.push_str(&format!(r#"<a:tr h="{row_h}">"#));
        let header = row_index == 0;
        for cell in row {
            out.push_str(
                r#"<a:tc><a:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US""#,
            );
            let _ = write!(out, r#" sz="{font}""#);
            if header {
                out.push_str(r#" b="1""#);
            }
            let _ = write!(
                out,
                r#"/><a:t>{}</a:t></a:r></a:p></a:txBody><a:tcPr anchor="ctr"/></a:tc>"#,
                escape_xml(cell)
            );
        }
        out.push_str("</a:tr>");
    }
    out.push_str("</a:tbl></a:graphicData></a:graphic></p:graphicFrame>");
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

fn pptx_slide_rels(number: usize, has_notes: bool, image: Option<&(String, String)>) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>"#,
    );
    if has_notes {
        out.push_str(&format!(
            r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide{number}.xml"/>"#
        ));
    }
    if let Some((rel_id, target)) = image {
        out.push_str(&format!(
            r#"<Relationship Id="{rel_id}" Type="{REL_IMAGE}" Target="{target}"/>"#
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

fn content_types_pptx(
    slides: usize,
    note_counts: &[usize],
    has_png: bool,
    has_jpeg: bool,
) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>"#,
    );
    if has_png {
        out.push_str(r#"<Default Extension="png" ContentType="image/png"/>"#);
    }
    if has_jpeg {
        out.push_str(r#"<Default Extension="jpeg" ContentType="image/jpeg"/>"#);
    }
    out.push_str(
        r#"<Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/><Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/><Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/><Override PartName="/ppt/presProps.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presProps+xml"/><Override PartName="/ppt/viewProps.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.viewProps+xml"/><Override PartName="/ppt/tableStyles.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.tableStyles+xml"/>"#,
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

fn sheet_xml(sheet: &Sheet, formats: &[String]) -> String {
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
        let header_style = (sheet.header && row_index == 0).then_some(1u8);
        for (col_index, value) in row.iter().enumerate() {
            let reference = format!("{}{}", column_name(col_index), row_index + 1);
            let style = header_style
                .or_else(|| column_number_style(&sheet.number_formats, col_index, value, formats));
            out.push_str(&cell_xml(&reference, value, style));
        }
        out.push_str("</row>");
    }
    out.push_str("</sheetData></worksheet>");
    out
}

/// Style index carrying a column's number format, when the column names one
/// and the cell holds a number or a formula. Text, booleans and blanks stay on
/// the default style: a number format would not change how they display.
fn column_number_style(
    codes: &[String],
    column: usize,
    value: &Value,
    formats: &[String],
) -> Option<u8> {
    let code = codes.get(column)?.trim();
    if code.is_empty() {
        return None;
    }
    let numeric = matches!(value, Value::Number(_))
        || matches!(value, Value::String(text) if text.starts_with('='));
    if !numeric {
        return None;
    }
    let position = formats.iter().position(|format| format == code)?;
    u8::try_from(2 + position).ok()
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

fn content_types_docx(
    has_png: bool,
    has_jpeg: bool,
    has_header: bool,
    has_footer: bool,
    has_comments: bool,
) -> String {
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
    out.push_str(r#"<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>"#);
    if has_header {
        out.push_str(r#"<Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>"#);
    }
    if has_footer {
        out.push_str(r#"<Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>"#);
    }
    if has_comments {
        out.push_str(r#"<Override PartName="/word/comments.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml"/>"#);
    }
    out.push_str(r#"<Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/></Types>"#);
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

/// Most distinct custom number formats one workbook may declare. Custom
/// formats start at `numFmtId` 164; this cap keeps the generated style index
/// inside one byte (2 built-in styles + 200 = 202 < 255).
const MAX_XLSX_NUMBER_FORMATS: usize = 200;
/// Longest number format code accepted in a write spec.
const MAX_NUMBER_FORMAT_CHARS: usize = 64;

/// Collect and validate the distinct number format codes a workbook uses, in
/// first-appearance order. An empty or blank entry means General.
fn xlsx_number_formats(sheets: &[Sheet]) -> OfficeResult<Vec<String>> {
    let mut formats: Vec<String> = Vec::new();
    for sheet in sheets {
        for raw in &sheet.number_formats {
            let code = raw.trim();
            if code.is_empty() {
                continue;
            }
            if code.chars().count() > MAX_NUMBER_FORMAT_CHARS
                || !code.chars().all(|ch| (' '..='~').contains(&ch))
            {
                return Err(OfficeError::new(
                    CODE_OFFICE_SPEC,
                    format!(
                        "sheet {:?}: numberFormats entry must be 1-{MAX_NUMBER_FORMAT_CHARS} printable ASCII characters, got {raw:?}",
                        sheet.name
                    ),
                ));
            }
            if formats.iter().any(|existing| existing == code) {
                continue;
            }
            if formats.len() >= MAX_XLSX_NUMBER_FORMATS {
                return Err(OfficeError::new(
                    CODE_OFFICE_SPEC,
                    format!(
                        "a workbook may declare at most {MAX_XLSX_NUMBER_FORMATS} custom number formats"
                    ),
                ));
            }
            formats.push(code.to_string());
        }
    }
    Ok(formats)
}

/// Build `xl/styles.xml`. Cell styles: 0 = default, 1 = bold header, then one
/// style per custom number format (indices 2..), each pointing at its
/// `numFmtId` 164.. so `column_number_style` can pick it by position.
fn xlsx_styles(formats: &[String]) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
    );
    if !formats.is_empty() {
        out.push_str(&format!(r#"<numFmts count="{}">"#, formats.len()));
        for (index, code) in formats.iter().enumerate() {
            out.push_str(&format!(
                r#"<numFmt numFmtId="{}" formatCode="{}"/>"#,
                164 + index,
                escape_xml(code)
            ));
        }
        out.push_str("</numFmts>");
    }
    out.push_str(
        r#"<fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>"#,
    );
    out.push_str(&format!(r#"<cellXfs count="{}">"#, 2 + formats.len()));
    out.push_str(
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/>"#,
    );
    for index in 0..formats.len() {
        out.push_str(&format!(
            r#"<xf numFmtId="{}" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>"#,
            164 + index
        ));
    }
    out.push_str(
        r#"</cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#,
    );
    out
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
#[path = "fmt/tests.rs"]
mod tests;
