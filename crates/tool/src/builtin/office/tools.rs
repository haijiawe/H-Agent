//! Built-in `office_read` / `office_write` / `office_edit` tools over the
//! native OOXML layer.
//!
//! These are the model-facing counterparts of `h-agent office read|write`: the
//! same `officefmt` parser and writer, exposed as first-class tools so the
//! model does not need a shell round trip (or a JSON temp file) to inspect,
//! create or edit DOCX/XLSX/PPTX documents. They keep the CLI's boundary:
//! native formats only, no LibreOffice conversion. `office_write` can embed
//! PNG/JPEG images, add DOCX running headers/footers and comments and fill a
//! DOCX `{{key}}` template, bold/freeze/width XLSX header rows and write PPTX
//! speaker notes; `office_edit` replaces text in place while keeping every
//! other package part byte for byte.
//!
//! All tools resolve paths through the shared workspace path resolver, so a
//! relative path stays inside the session workspace unless an escalation was
//! approved. `office_write` never silently replaces an existing file: an
//! overwrite needs `overwrite: true`, which makes an accidental clobber a
//! refused call instead of a lost document.

use std::fs;
use std::path::{Path, PathBuf};

use h_agent_llm::ToolSpec;
use serde::Deserialize;
use serde_json::json;

use super::fmt as officefmt;
use super::fmt::{OfficeError, WriteSpec};
use crate::contract::{
    decode_args, Call, Result as ToolResult, CODE_IO_ERROR, CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE,
};
use crate::Tool;

pub const READ_NAME: &str = "office_read";
pub const WRITE_NAME: &str = "office_write";
pub const EDIT_NAME: &str = "office_edit";

const CODE_OFFICE_EXISTS: &str = "office_exists";

pub struct OfficeReadTool;

pub struct OfficeWriteTool;

pub struct OfficeEditTool;

#[derive(Deserialize)]
struct ReadArgs {
    path: String,
    #[serde(default)]
    sheet: Option<String>,
}

#[derive(Deserialize)]
struct WriteArgs {
    path: String,
    spec: serde_json::Value,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize)]
struct EditArgs {
    path: String,
    find: String,
    replace: String,
}

fn resolve_path(call: &Call, raw: &str) -> std::result::Result<PathBuf, ToolResult> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(ToolResult::error(
            crate::ERR_BAD_ARGS,
            format!("{}: path must not be empty", call.name),
        ));
    }
    let resolved = if call.approved_escalation || call.requests_escalation() {
        crate::path::resolve_unconfined(&call.workspace, raw)
    } else {
        crate::path::resolve(&call.workspace, raw)
    };
    match resolved {
        Ok(path) => Ok(path),
        Err(error) if crate::path::is_outside(&error) => Err(ToolResult::error(
            CODE_OUTSIDE_WORKSPACE,
            format!(
                "{}: path {raw:?} is outside the workspace {}; use a path relative to the workspace root",
                call.name, call.workspace
            ),
        )),
        Err(error) => Err(ToolResult::error(
            CODE_IO_ERROR,
            format!("{}: path {raw:?}: {error}", call.name),
        )),
    }
}

fn office_failure(name: &str, error: OfficeError) -> ToolResult {
    ToolResult::error(error.code(), format!("{name}: {error}"))
}

impl Tool for OfficeReadTool {
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: READ_NAME.into(),
            description: "Read a DOCX, XLSX or PPTX file with the native OOXML reader and return a JSON summary: DOCX paragraphs, tables and optional header/footer and comments; XLSX sheets with cell values (formulas stay as strings beginning with '=' and are not recalculated, optional `sheet` selects one worksheet); PPTX slides in presentation order with their text and speaker notes (`notes` is omitted when the slide has none). Read-only; does not convert PDF/ODT or legacy binary formats and does not render pages. Use it instead of shelling out to `h-agent office read` when inspecting an Office document.\n\nExample: {\"path\":\"reports/q3.xlsx\",\"sheet\":\"Summary\"}".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Path to the .docx, .xlsx or .pptx file, relative to the workspace unless absolute."},
                    "sheet": {"type": "string", "description": "XLSX only: return just the sheet with this name. Ignored/refused when the workbook has no sheets or no such sheet."}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: ReadArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let path = match resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        if !path.is_file() {
            return ToolResult::error(
                CODE_NOT_FOUND,
                format!("{READ_NAME}: no such file: {}", path.display()),
            );
        }
        let mut summary = match officefmt::read(&path) {
            Ok(summary) => summary,
            Err(error) => return office_failure(READ_NAME, error),
        };
        if let Some(sheet) = args
            .sheet
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            if summary.sheets.is_empty() {
                return ToolResult::error(
                    "office_sheet",
                    format!(
                        "{READ_NAME}: {} has no sheets to select with `sheet`",
                        path.display()
                    ),
                );
            }
            let available = summary
                .sheets
                .iter()
                .map(|candidate| candidate.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            summary.sheets.retain(|candidate| candidate.name == sheet);
            if summary.sheets.is_empty() {
                return ToolResult::error(
                    "office_sheet",
                    format!(
                        "{READ_NAME}: no sheet named {sheet:?} in {}; available: {available}",
                        path.display()
                    ),
                );
            }
        }
        match serde_json::to_string(&summary) {
            Ok(text) => ToolResult::ok(text),
            Err(error) => ToolResult::error(
                CODE_IO_ERROR,
                format!("{READ_NAME}: could not encode the summary: {error}"),
            ),
        }
    }
}

impl Tool for OfficeWriteTool {
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: WRITE_NAME.into(),
            description: "Create DOCX/XLSX/PPTX natively from JSON. DOCX: {\"format\":\"docx\",\"blocks\":[...]} plus optional header/footer strings and comments. Blocks: heading {type,text,level?}, paragraph {type,text}, table {type,rows}, image {type,path,widthCm?,alt?} (PNG/JPEG, workspace path). Comments: [{text,paragraph,author?,initials?}]; paragraph is a 0-based non-empty paragraph/heading block index; DOCX only, max 100. Or template+values ({\"template\":\"tpl.docx\",\"values\":{\"name\":\"Ada\"}}) fills {{key}} in a copy.\n\nXLSX: {\"format\":\"xlsx\",\"sheets\":[{\"name\":\"Sheet1\",\"rows\":[[\"Item\",\"Cost\"],[\"Hosting\",120]],\"widths\":[24,12],\"header\":true,\"freezeHeader\":true,\"numberFormats\":[\"\",\"#,##0.00\"]}]}; cells string/number/boolean/null/'=' formula (not recalculated), numberFormats below header.\n\nPPTX: {\"format\":\"pptx\",\"slides\":[{\"title\":\"...\",\"bullets\":[\"...\"],\"notes\":[\"...\"]}]}; one body: bullets, image {path,widthCm?,alt?} or table {rows}; 16:9, bold first row, PNG/JPEG, no themes.\n\nFormat must match extension; overwrite needs overwrite:true. No PDF/ODT; bad specs write nothing.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Output .docx/.xlsx/.pptx path; relative to workspace unless absolute."},
                    "spec": {
                        "type": "object",
                        "description": "Format-specific write spec.",
                        "properties": {
                            "format": {"type": "string", "enum": ["docx", "xlsx", "pptx"]},
                            "blocks": {"type": "array", "items": {"type": "object"}},
                            "sheets": {"type": "array", "items": {"type": "object"}},
                            "slides": {"type": "array", "items": {"type": "object"}},
                            "header": {"type": "string", "description": "DOCX: header text, one paragraph per line."},
                            "footer": {"type": "string", "description": "DOCX: footer text, one paragraph per line."},
                            "comments": {"type": "array", "items": {"type": "object"}, "description": "DOCX: [{text, paragraph, author?, initials?}]; paragraph indexes non-empty paragraph/heading blocks from 0."},
                            "template": {"type": "string", "description": "DOCX: .docx path whose {{key}} placeholders are filled from values; read-only."},
                            "values": {"type": "object", "additionalProperties": {"type": "string"}, "description": "DOCX template fill: key (no braces) to plain text."}
                        },
                        "additionalProperties": false
                    },
                    "overwrite": {"type": "boolean", "description": "Replace an existing file. Default false."}
                },
                "required": ["path", "spec"],
                "additionalProperties": false
            }),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: WriteArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let path = match resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let mut spec: WriteSpec = match serde_json::from_value(args.spec) {
            Ok(spec) => spec,
            Err(error) => {
                return ToolResult::error(
                    officefmt::CODE_OFFICE_SPEC,
                    format!("{WRITE_NAME}: invalid spec: {error}"),
                )
            }
        };
        if let Err(result) = resolve_spec_paths(&call, &mut spec) {
            return result;
        }
        if path.exists() {
            if !args.overwrite {
                return ToolResult::error(
                    CODE_OFFICE_EXISTS,
                    format!(
                        "{WRITE_NAME}: {} already exists; read it first and pass overwrite: true if replacing it is intended",
                        path.display()
                    ),
                );
            }
            if !path.is_file() {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!(
                        "{WRITE_NAME}: {} exists and is not a regular file",
                        path.display()
                    ),
                );
            }
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(error) = fs::create_dir_all(parent) {
                    return ToolResult::error(
                        CODE_IO_ERROR,
                        format!("{WRITE_NAME}: cannot create {}: {error}", parent.display()),
                    );
                }
            }
        }
        match officefmt::write(&path, &spec) {
            Ok(summary) => match serde_json::to_string(&summary) {
                Ok(text) => ToolResult::ok(text),
                Err(error) => ToolResult::error(
                    CODE_IO_ERROR,
                    format!("{WRITE_NAME}: could not encode the summary: {error}"),
                ),
            },
            Err(error) => office_failure(WRITE_NAME, error),
        }
    }
}

/// Image blocks and `template` may be given relative to the workspace or to
/// the destination file's directory; the workspace root wins, and the same
/// boundary check applies so a spec cannot read outside the workspace.
fn resolve_spec_paths(call: &Call, spec: &mut WriteSpec) -> std::result::Result<(), ToolResult> {
    for block in &mut spec.blocks {
        if let officefmt::Block::Image { path, .. } = block {
            if !Path::new(path.as_str()).is_absolute() {
                let resolved = resolve_path(call, path)?;
                *path = resolved.to_string_lossy().into_owned();
            }
        }
    }
    if let Some(template) = spec.template.as_mut() {
        let trimmed = template.trim();
        if !trimmed.is_empty() && !Path::new(trimmed).is_absolute() {
            let resolved = resolve_path(call, trimmed)?;
            *template = resolved.to_string_lossy().into_owned();
        }
    }
    for slide in &mut spec.slides {
        if let Some(image) = slide.image.as_mut() {
            if !Path::new(image.path.as_str()).is_absolute() {
                let resolved = resolve_path(call, &image.path)?;
                image.path = resolved.to_string_lossy().into_owned();
            }
        }
    }
    Ok(())
}

impl Tool for OfficeEditTool {
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: EDIT_NAME.into(),
            description: "Edit an existing DOCX, XLSX or PPTX in place by replacing plain text `find` with `replace` inside its text elements: DOCX paragraphs/tables/headers/footers (w:t), XLSX shared strings and worksheet inline strings (t), PPTX slide and notes text (a:t). Within one paragraph or rich-text group, wording split across several runs is stitched together before matching, so a phrase another editor broke into separate runs is still found; the replacement goes into the first covered run and untouched wording and run formatting survive. Every other package part (styles, images, themes, notes) is kept byte for byte. Read the file first (office_read) and check the returned replacement count. Returns JSON {path, format, bytes, replacements, partsChanged}. Not for creating files (office_write) or for formulas, layout or adding content.\n\nExample: {\"path\":\"out/report.docx\",\"find\":\"Draft\",\"replace\":\"Final\"}".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Path to an existing .docx, .xlsx or .pptx file, relative to the workspace unless absolute."},
                    "find": {"type": "string", "description": "Exact plain text to find inside one text element; must not be empty."},
                    "replace": {"type": "string", "description": "Plain text to substitute; use \"\" to delete every occurrence of find."}
                },
                "required": ["path", "find", "replace"],
                "additionalProperties": false
            }),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: EditArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let path = match resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        if !path.exists() {
            return ToolResult::error(
                CODE_NOT_FOUND,
                format!("{EDIT_NAME}: no such file: {}", path.display()),
            );
        }
        if !path.is_file() {
            return ToolResult::error(
                CODE_IO_ERROR,
                format!("{EDIT_NAME}: {} is not a regular file", path.display()),
            );
        }
        if args.find.is_empty() {
            return ToolResult::error(
                officefmt::CODE_OFFICE_SPEC,
                format!("{EDIT_NAME}: find must not be empty"),
            );
        }
        match officefmt::edit_replace(&path, &args.find, &args.replace) {
            Ok(summary) => match serde_json::to_string(&summary) {
                Ok(text) => ToolResult::ok(text),
                Err(error) => ToolResult::error(
                    CODE_IO_ERROR,
                    format!("{EDIT_NAME}: could not encode the summary: {error}"),
                ),
            },
            Err(error) => office_failure(EDIT_NAME, error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn workspace(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-office-tools-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("workspace");
        dir
    }

    #[test]
    fn writes_and_reads_docx_and_xlsx_and_guards_overwrites() {
        let ws = workspace("roundtrip");
        let dir = ws.to_string_lossy().into_owned();

        let docx = OfficeWriteTool.call(Call::new(
            "c1",
            WRITE_NAME,
            json!({
                "path": "out/report.docx",
                "spec": {
                    "format": "docx",
                    "blocks": [
                        {"type": "heading", "text": "Quarterly report", "level": 1},
                        {"type": "paragraph", "text": "First line."},
                        {"type": "table", "rows": [["region", "total"], ["north", "1250"]]}
                    ]
                }
            }),
            dir.clone(),
        ));
        assert!(!docx.is_error, "{}", docx.output);
        let written: serde_json::Value = serde_json::from_str(&docx.output).expect("json");
        assert_eq!(written["format"], json!("docx"));
        assert!(ws.join("out/report.docx").is_file());

        let read = OfficeReadTool.call(Call::new(
            "c2",
            READ_NAME,
            json!({"path": "out/report.docx"}),
            dir.clone(),
        ));
        assert!(!read.is_error, "{}", read.output);
        let summary: serde_json::Value = serde_json::from_str(&read.output).expect("json");
        assert_eq!(summary["paragraphs"][0], json!("Quarterly report"));
        assert_eq!(summary["tables"][0][1][1], json!("1250"));

        // Replacing without overwrite is refused and leaves the file intact.
        let refused = OfficeWriteTool.call(Call::new(
            "c3",
            WRITE_NAME,
            json!({
                "path": "out/report.docx",
                "spec": {"format": "docx", "blocks": [{"type": "paragraph", "text": "replaced"}]}
            }),
            dir.clone(),
        ));
        assert!(refused.is_error);
        assert_eq!(refused.code, CODE_OFFICE_EXISTS);
        assert!(ws.join("out/report.docx").is_file());

        let xlsx = OfficeWriteTool.call(Call::new(
            "c4",
            WRITE_NAME,
            json!({
                "path": "book.xlsx",
                "spec": {
                    "format": "xlsx",
                    "sheets": [
                        {"name": "Budget", "rows": [["Item", "Cost"], ["Hosting", 120], ["Total", "=SUM(B2:B2)"]]},
                        {"name": "Notes", "rows": [["Owner", "Ada"]]}
                    ]
                }
            }),
            dir.clone(),
        ));
        assert!(!xlsx.is_error, "{}", xlsx.output);
        let one = OfficeReadTool.call(Call::new(
            "c5",
            READ_NAME,
            json!({"path": "book.xlsx", "sheet": "Budget"}),
            dir.clone(),
        ));
        assert!(!one.is_error, "{}", one.output);
        let one: serde_json::Value = serde_json::from_str(&one.output).expect("json");
        assert_eq!(one["sheets"].as_array().map(Vec::len), Some(1));
        assert_eq!(one["sheets"][0]["name"], json!("Budget"));
        assert_eq!(one["sheets"][0]["rows"][2][1], json!("=SUM(B2:B2)"));

        let missing_sheet = OfficeReadTool.call(Call::new(
            "c6",
            READ_NAME,
            json!({"path": "book.xlsx", "sheet": "Nope"}),
            dir.clone(),
        ));
        assert!(missing_sheet.is_error);
        assert!(missing_sheet.output.contains("available: Budget, Notes"));

        let missing = OfficeReadTool.call(Call::new(
            "c7",
            READ_NAME,
            json!({"path": "nope.pptx"}),
            dir,
        ));
        assert!(missing.is_error);
        assert_eq!(missing.code, CODE_NOT_FOUND);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn refuses_workspace_escape_and_invalid_spec() {
        let ws = workspace("escape");
        let dir = ws.to_string_lossy().into_owned();
        let outside = OfficeReadTool.call(Call::new(
            "c1",
            READ_NAME,
            json!({"path": "../outside.docx"}),
            dir.clone(),
        ));
        assert!(outside.is_error);
        assert_eq!(outside.code, CODE_OUTSIDE_WORKSPACE);

        let bad = OfficeWriteTool.call(Call::new(
            "c2",
            WRITE_NAME,
            json!({"path": "bad.docx", "spec": {"format": "docx", "blocks": [{"type": "paragraph"}]}}),
            dir.clone(),
        ));
        assert!(bad.is_error);
        assert_eq!(bad.code, officefmt::CODE_OFFICE_SPEC);
        assert!(!ws.join("bad.docx").exists());

        let mismatch = OfficeWriteTool.call(Call::new(
            "c3",
            WRITE_NAME,
            json!({"path": "out.xlsx", "spec": {"format": "docx", "blocks": [{"type": "paragraph", "text": "x"}]}}),
            dir,
        ));
        assert!(mismatch.is_error);
        assert_eq!(mismatch.code, officefmt::CODE_OFFICE_FORMAT);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn embeds_images_and_edits_text_in_place() {
        let ws = workspace("edit");
        let dir = ws.to_string_lossy().into_owned();
        fs::create_dir_all(ws.join("assets")).unwrap();
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&2u32.to_be_bytes());
        png.extend_from_slice(&1u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        fs::write(ws.join("assets/logo.png"), &png).unwrap();

        let docx = OfficeWriteTool.call(Call::new(
            "c1",
            WRITE_NAME,
            json!({
                "path": "out/pic.docx",
                "spec": {
                    "format": "docx",
                    "blocks": [
                        {"type": "paragraph", "text": "Draft report"},
                        {"type": "image", "path": "assets/logo.png", "widthCm": 5}
                    ],
                    "comments": [{"text": "Resolve draft", "paragraph": 0}]
                }
            }),
            dir.clone(),
        ));
        assert!(!docx.is_error, "{}", docx.output);
        {
            let file = fs::File::open(ws.join("out/pic.docx")).unwrap();
            let mut archive = zip::ZipArchive::new(file).unwrap();
            assert!(archive.by_name("word/media/image1.png").is_ok());
        }

        let edited = OfficeEditTool.call(Call::new(
            "c2",
            EDIT_NAME,
            json!({"path": "out/pic.docx", "find": "Draft", "replace": "Final"}),
            dir.clone(),
        ));
        assert!(!edited.is_error, "{}", edited.output);
        let summary: serde_json::Value = serde_json::from_str(&edited.output).expect("json");
        assert_eq!(summary["replacements"], json!(1));
        let read = OfficeReadTool.call(Call::new(
            "c3",
            READ_NAME,
            json!({"path": "out/pic.docx"}),
            dir.clone(),
        ));
        assert!(!read.is_error, "{}", read.output);
        let read: serde_json::Value = serde_json::from_str(&read.output).expect("json");
        assert_eq!(read["paragraphs"][0], json!("Final report"));
        assert_eq!(read["comments"][0]["text"], json!("Resolve draft"));
        {
            let file = fs::File::open(ws.join("out/pic.docx")).unwrap();
            let mut archive = zip::ZipArchive::new(file).unwrap();
            assert!(
                archive.by_name("word/media/image1.png").is_ok(),
                "the edit must keep embedded media"
            );
        }

        // A PPTX slide body can be an image resolved against the workspace, or a
        // table whose cells read back as slide text.
        let pptx = OfficeWriteTool.call(Call::new(
            "c4-pptx",
            WRITE_NAME,
            json!({
                "path": "out/deck.pptx",
                "spec": {
                    "format": "pptx",
                    "slides": [
                        {"title": "Logo", "image": {"path": "assets/logo.png", "alt": "Logo"}},
                        {"title": "Grid", "table": {"rows": [["Name", "Count"], ["Ada", "2"]]}}
                    ]
                }
            }),
            dir.clone(),
        ));
        assert!(!pptx.is_error, "{}", pptx.output);
        {
            let file = fs::File::open(ws.join("out/deck.pptx")).unwrap();
            let mut archive = zip::ZipArchive::new(file).unwrap();
            assert!(archive.by_name("ppt/media/image1.png").is_ok());
        }
        let deck = OfficeReadTool.call(Call::new(
            "c4-deck",
            READ_NAME,
            json!({"path": "out/deck.pptx"}),
            dir.clone(),
        ));
        assert!(!deck.is_error, "{}", deck.output);
        let deck: serde_json::Value = serde_json::from_str(&deck.output).expect("json");
        assert_eq!(
            deck["slides"][1]["text"],
            json!(["Grid", "Name", "Count", "Ada", "2"])
        );
        let slide_escape = OfficeWriteTool.call(Call::new(
            "c4-slide-escape",
            WRITE_NAME,
            json!({
                "path": "out/slide-escape.pptx",
                "spec": {
                    "format": "pptx",
                    "slides": [{"title": "Bad", "image": {"path": "../escape.png"}}]
                }
            }),
            dir.clone(),
        ));
        assert!(slide_escape.is_error);
        assert_eq!(slide_escape.code, CODE_OUTSIDE_WORKSPACE);
        assert!(!ws.join("out/slide-escape.pptx").exists());

        // An image outside the workspace is refused rather than embedded.
        let outside = OfficeWriteTool.call(Call::new(
            "c4",
            WRITE_NAME,
            json!({
                "path": "out/escape.docx",
                "spec": {"format": "docx", "blocks": [{"type": "image", "path": "../escape.png"}]}
            }),
            dir.clone(),
        ));
        assert!(outside.is_error);
        assert_eq!(outside.code, CODE_OUTSIDE_WORKSPACE);
        assert!(!ws.join("out/escape.docx").exists());

        let missing = OfficeEditTool.call(Call::new(
            "c5",
            EDIT_NAME,
            json!({"path": "nope.docx", "find": "a", "replace": "b"}),
            dir,
        ));
        assert!(missing.is_error);
        assert_eq!(missing.code, CODE_NOT_FOUND);
        let _ = fs::remove_dir_all(&ws);
    }
}
