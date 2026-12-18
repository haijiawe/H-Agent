//! Built-in `office_read` / `office_write` tools over the native OOXML layer.
//!
//! These are the model-facing counterparts of `h-agent office read|write`: the
//! same `officefmt` parser and writer, exposed as first-class tools so the
//! model does not need a shell round trip (or a JSON temp file) to inspect or
//! create DOCX/XLSX/PPTX documents. They keep the CLI's boundary: native
//! formats only, no LibreOffice conversion, no images or notes in PPTX.
//!
//! Both tools resolve paths through the shared workspace path resolver, so a
//! relative path stays inside the session workspace unless an escalation was
//! approved. `office_write` never silently replaces an existing file: an
//! overwrite needs `overwrite: true`, which makes an accidental clobber a
//! refused call instead of a lost document.

use std::fs;
use std::path::PathBuf;

use h_agent_llm::ToolSpec;
use h_agent_tool::contract::{
    decode_args, Call, Result as ToolResult, CODE_IO_ERROR, CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE,
};
use h_agent_tool::Tool;
use serde::Deserialize;
use serde_json::json;

use crate::officefmt::{self, OfficeError, WriteSpec};

pub const READ_NAME: &str = "office_read";
pub const WRITE_NAME: &str = "office_write";

const CODE_OFFICE_EXISTS: &str = "office_exists";

pub struct OfficeReadTool;

pub struct OfficeWriteTool;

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

fn resolve_path(call: &Call, raw: &str) -> std::result::Result<PathBuf, ToolResult> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(ToolResult::error(
            h_agent_tool::ERR_BAD_ARGS,
            format!("{}: path must not be empty", call.name),
        ));
    }
    let resolved = if call.approved_escalation || call.requests_escalation() {
        h_agent_tool::path::resolve_unconfined(&call.workspace, raw)
    } else {
        h_agent_tool::path::resolve(&call.workspace, raw)
    };
    match resolved {
        Ok(path) => Ok(path),
        Err(error) if h_agent_tool::path::is_outside(&error) => Err(ToolResult::error(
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
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: READ_NAME.into(),
            description: "Read a DOCX, XLSX or PPTX file with the native OOXML reader and return a JSON summary: DOCX paragraphs and tables; XLSX sheets with cell values (formulas stay as strings beginning with '=' and are not recalculated, optional `sheet` selects one worksheet); PPTX slides in presentation order with their text. Read-only; does not convert PDF/ODT or legacy binary formats and does not render pages. Use it instead of shelling out to `h-agent office read` when inspecting an Office document.\n\nExample: {\"path\":\"reports/q3.xlsx\",\"sheet\":\"Summary\"}".into(),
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
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: WRITE_NAME.into(),
            description: "Create a DOCX, XLSX or PPTX file from a JSON write specification using the native OOXML writer, returning a JSON summary of the written file. DOCX spec: {\"format\":\"docx\",\"blocks\":[{\"type\":\"heading\",\"text\":\"...\",\"level\":1},{\"type\":\"paragraph\",\"text\":\"...\"},{\"type\":\"table\",\"rows\":[[\"a\",\"b\"]]}]}. XLSX spec: {\"format\":\"xlsx\",\"sheets\":[{\"name\":\"Sheet1\",\"rows\":[[\"Item\",\"Cost\"],[\"Hosting\",120]]}]} (cells may be strings, numbers, booleans, null, or formulas as strings starting with '='; formulas are not recalculated). PPTX spec: {\"format\":\"pptx\",\"slides\":[{\"title\":\"...\",\"bullets\":[\"...\"]}]} (title-and-bullet text slides on a blank 16:9 layout; no images, tables, notes or themes). The format must match the path extension. Refuses to replace an existing file unless overwrite is true. Does not convert to PDF/ODT and writes nothing when the spec is invalid.\n\nExample: {\"path\":\"out/report.docx\",\"spec\":{\"format\":\"docx\",\"blocks\":[{\"type\":\"paragraph\",\"text\":\"Hello\"}]}}".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Destination .docx, .xlsx or .pptx path, relative to the workspace unless absolute."},
                    "spec": {
                        "type": "object",
                        "description": "Write specification; its shape depends on the destination format (docx blocks, xlsx sheets, or pptx slides).",
                        "properties": {
                            "format": {"type": "string", "enum": ["docx", "xlsx", "pptx"]},
                            "blocks": {"type": "array", "items": {"type": "object"}},
                            "sheets": {"type": "array", "items": {"type": "object"}},
                            "slides": {"type": "array", "items": {"type": "object"}}
                        },
                        "additionalProperties": false
                    },
                    "overwrite": {"type": "boolean", "description": "Set true to replace an existing file at path. Defaults to false."}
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
        let spec: WriteSpec = match serde_json::from_value(args.spec) {
            Ok(spec) => spec,
            Err(error) => {
                return ToolResult::error(
                    officefmt::CODE_OFFICE_SPEC,
                    format!("{WRITE_NAME}: invalid spec: {error}"),
                )
            }
        };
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
}
