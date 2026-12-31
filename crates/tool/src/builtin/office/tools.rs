//! Built-in `office_read` / `office_write` / `office_edit` / `office_merge` /
//! `office_split` tools over the native OOXML layer.
//!
//! These are the model-facing counterparts of `h-agent office read|write`: the
//! same `officefmt` parser and writer, exposed as first-class tools so the
//! model does not need a shell round trip (or a JSON temp file) to inspect,
//! create or edit DOCX/XLSX/PPTX documents. They keep the CLI's boundary:
//! native formats only, no LibreOffice conversion. `office_write` can embed
//! PNG/JPEG images, add DOCX running headers/footers and comments and fill a
//! DOCX `{{key}}` template, bold/freeze/width XLSX header rows and write PPTX
//! speaker notes; `office_edit` replaces text in place while keeping every
//! other package part byte for byte; `office_merge` and `office_split` append
//! plain DOCX files and cut one DOCX into heading or fixed-block parts.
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
use super::fmt::{OfficeError, SplitMode, WriteSpec};
use crate::contract::{
    decode_args, Call, Result as ToolResult, CODE_IO_ERROR, CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE,
};
use crate::receipt::{self, Lookup, Receipts};
use crate::Tool;

pub const READ_NAME: &str = "office_read";
pub const WRITE_NAME: &str = "office_write";
pub const EDIT_NAME: &str = "office_edit";
pub const MERGE_NAME: &str = "office_merge";
pub const SPLIT_NAME: &str = "office_split";

const CODE_OFFICE_EXISTS: &str = "office_exists";

pub struct OfficeReadTool;

pub struct OfficeWriteTool {
    receipts: Option<Receipts>,
}

pub struct OfficeEditTool {
    receipts: Option<Receipts>,
}

pub struct OfficeMergeTool {
    receipts: Option<Receipts>,
}

pub struct OfficeSplitTool {
    receipts: Option<Receipts>,
}

impl OfficeWriteTool {
    pub fn new() -> Self {
        Self { receipts: None }
    }

    /// Record keyed writes so a crash retry replays instead of writing twice.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }
}

impl Default for OfficeWriteTool {
    fn default() -> Self {
        Self::new()
    }
}

impl OfficeEditTool {
    pub fn new() -> Self {
        Self { receipts: None }
    }

    /// Record keyed edits so a crash retry replays instead of editing twice.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }
}

impl Default for OfficeEditTool {
    fn default() -> Self {
        Self::new()
    }
}

impl OfficeMergeTool {
    pub fn new() -> Self {
        Self { receipts: None }
    }

    /// Record keyed merges so a crash retry replays instead of merging twice.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }
}

impl Default for OfficeMergeTool {
    fn default() -> Self {
        Self::new()
    }
}

impl OfficeSplitTool {
    pub fn new() -> Self {
        Self { receipts: None }
    }

    /// Record keyed splits so a crash retry replays instead of splitting twice.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }
}

impl Default for OfficeSplitTool {
    fn default() -> Self {
        Self::new()
    }
}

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
    #[serde(default, rename = "idempotencyKey")]
    idempotency_key: String,
}

#[derive(Deserialize)]
struct EditArgs {
    path: String,
    find: String,
    replace: String,
    #[serde(default, rename = "idempotencyKey")]
    idempotency_key: String,
}

#[derive(Deserialize)]
struct MergeArgs {
    output: String,
    inputs: Vec<String>,
    #[serde(default)]
    overwrite: bool,
    #[serde(default, rename = "idempotencyKey")]
    idempotency_key: String,
}

#[derive(Deserialize)]
struct SplitArgs {
    path: String,
    into: String,
    #[serde(default)]
    by: Option<String>,
    #[serde(default)]
    level: Option<usize>,
    #[serde(default)]
    blocks: Option<usize>,
    #[serde(default)]
    overwrite: bool,
    #[serde(default, rename = "idempotencyKey")]
    idempotency_key: String,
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

/// Advertise `idempotencyKey` only on tools that have a receipt store.
fn with_idempotency_key(mut schema: serde_json::Value, receipts: bool) -> serde_json::Value {
    if receipts {
        if let Some(properties) = schema
            .get_mut("properties")
            .and_then(|value| value.as_object_mut())
        {
            properties.insert(
                "idempotencyKey".into(),
                json!({
                    "type": "string",
                    "description": "Optional call key: an identical retry replays the recorded result instead of running twice; reuse with a different request is refused."
                }),
            );
        }
    }
    schema
}

/// Run one mutating office call under an optional durable receipt key. Without
/// a key this is just `run()`; with one, a crash left `started` claims are
/// refused as ambiguous and `done` results are replayed without touching disk.
fn run_keyed(
    tool: &str,
    receipts: Option<&Receipts>,
    call: &Call,
    key: &str,
    raw_path: &str,
    command: &str,
    run: impl FnOnce() -> ToolResult,
) -> ToolResult {
    if key.is_empty() {
        return run();
    }
    let Some(receipts) = receipts else {
        return ToolResult::error(
            receipt::CODE_UNAVAILABLE,
            format!(
                "{tool}: idempotencyKey is not available in this turn: no receipt store is configured. Run without a key, or use a turn that has a data directory."
            ),
        );
    };
    if !receipt::valid_key(key) {
        return ToolResult::error(
            crate::ERR_BAD_ARGS,
            format!(
                "{tool}: idempotencyKey must be 1-128 characters from letters, digits, '.', '_', ':' or '-'."
            ),
        );
    }
    if raw_path.trim().is_empty() {
        return ToolResult::error(
            crate::ERR_BAD_ARGS,
            format!("{tool}: path must not be empty"),
        );
    }
    let workspace = if call.workspace.is_empty() {
        "."
    } else {
        call.workspace.as_str()
    };
    let scope = format!("{tool}:local:{}", call.approved_escalation);
    match receipts.begin(workspace, key, &scope, command) {
        Ok(Lookup::Fresh(claim)) => receipt::Claim::finish_tool(
            claim,
            run(),
            &format!("{tool} finished"),
            "Inspect the target and use a new key only if you intend to repeat the call.",
        ),
        Ok(Lookup::Finished(mut result)) => {
            result
                .meta
                .insert("idempotentReplay".into(), json!(true));
            result
        }
        Ok(Lookup::Ambiguous) => ToolResult::error(
            receipt::CODE_AMBIGUOUS,
            format!(
                "{tool}: this idempotencyKey was claimed but no result was recorded; the side effect may have happened. Inspect the target before doing anything else. Nothing ran now. Use a new key only if you intend to repeat the call."
            ),
        ),
        Ok(Lookup::Conflict) => ToolResult::error(
            receipt::CODE_CONFLICT,
            format!(
                "{tool}: this idempotencyKey was already used for a different request. Nothing ran now. Use a different key for this operation."
            ),
        ),
        Ok(Lookup::Unreadable(reason)) => ToolResult::error(
            receipt::CODE_AMBIGUOUS,
            format!(
                "{tool}: the receipt for this idempotencyKey cannot be read ({reason}); the previous outcome is unknown and nothing ran now. Inspect the target instead of guessing."
            ),
        ),
        Err(err) => ToolResult::error(
            receipt::CODE_AMBIGUOUS,
            format!(
                "{tool}: could not claim idempotencyKey: {err}. Nothing ran now."
            ),
        ),
    }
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
            schema: with_idempotency_key(json!({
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
            }), self.receipts.is_some()),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: WriteArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let key = args.idempotency_key.trim().to_string();
        let raw_path = args.path.clone();
        let command = json!({
            "path": &args.path,
            "spec": &args.spec,
            "overwrite": args.overwrite,
        })
        .to_string();
        run_keyed(
            WRITE_NAME,
            self.receipts.as_ref(),
            &call,
            &key,
            &raw_path,
            &command,
            || self.write(&call, args),
        )
    }
}

impl OfficeWriteTool {
    fn write(&self, call: &Call, args: WriteArgs) -> ToolResult {
        let path = match resolve_path(call, &args.path) {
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
        if let Err(result) = resolve_spec_paths(call, &mut spec) {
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
            schema: with_idempotency_key(json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Path to an existing .docx, .xlsx or .pptx file, relative to the workspace unless absolute."},
                    "find": {"type": "string", "description": "Exact plain text to find inside one text element; must not be empty."},
                    "replace": {"type": "string", "description": "Plain text to substitute; use \"\" to delete every occurrence of find."}
                },
                "required": ["path", "find", "replace"],
                "additionalProperties": false
            }), self.receipts.is_some()),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: EditArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let key = args.idempotency_key.trim().to_string();
        let raw_path = args.path.clone();
        let command = json!({
            "path": &args.path,
            "find": &args.find,
            "replace": &args.replace,
        })
        .to_string();
        run_keyed(
            EDIT_NAME,
            self.receipts.as_ref(),
            &call,
            &key,
            &raw_path,
            &command,
            || self.edit(&call, args),
        )
    }
}

impl OfficeEditTool {
    fn edit(&self, call: &Call, args: EditArgs) -> ToolResult {
        let path = match resolve_path(call, &args.path) {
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

impl Tool for OfficeMergeTool {
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: MERGE_NAME.into(),
            description: "Merge DOCX, XLSX or PPTX into one new file; first input is the base. DOCX appends paragraphs/tables and re-binds images, links, comments, notes, fields, headers/footers, styles (`MergedN_<styleId>`), numbering, bookmarks, sections, tracked changes, text boxes/VML, OLE and picture bullets. XLSX appends sheets (renamed collisions, shared-string remap; styled/rich sheets refused). PPTX appends slides, reusing same-name base layouts and importing foreign layouts with their master/theme, copying images/notes; charts/media/OLE refused. Refuse existing unless overwrite:true. Returns JSON {path, format, bytes, inputs, paragraphs, tables, sheets?, slides?}. Native OOXML; no PDF/ODT.".into(),
            schema: with_idempotency_key(json!({
                "type": "object",
                "properties": {
                    "output": {"type": "string", "description": "Destination .docx, .xlsx or .pptx path, relative to the workspace unless absolute."},
                    "inputs": {"type": "array", "items": {"type": "string"}, "minItems": 2, "description": "Two or more .docx, .xlsx or .pptx paths, in appended order."},
                    "overwrite": {"type": "boolean", "description": "Replace an existing output file. Default false."}
                },
                "required": ["output", "inputs"],
                "additionalProperties": false
            }), self.receipts.is_some()),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: MergeArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let key = args.idempotency_key.trim().to_string();
        let output = args.output.clone();
        let command = json!({
            "output": &args.output,
            "inputs": &args.inputs,
            "overwrite": args.overwrite,
        })
        .to_string();
        run_keyed(
            MERGE_NAME,
            self.receipts.as_ref(),
            &call,
            &key,
            &output,
            &command,
            || self.merge(&call, args),
        )
    }
}

impl OfficeMergeTool {
    fn merge(&self, call: &Call, args: MergeArgs) -> ToolResult {
        if args.inputs.len() < 2 {
            return ToolResult::error(
                crate::ERR_BAD_ARGS,
                format!("{MERGE_NAME}: inputs must name at least two .docx, .xlsx or .pptx files"),
            );
        }
        let output = match resolve_path(call, &args.output) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let mut inputs = Vec::with_capacity(args.inputs.len());
        for raw in &args.inputs {
            let path = match resolve_path(call, raw) {
                Ok(path) => path,
                Err(result) => return result,
            };
            if !path.is_file() {
                return ToolResult::error(
                    CODE_NOT_FOUND,
                    format!("{MERGE_NAME}: no such file: {}", path.display()),
                );
            }
            inputs.push(path);
        }
        if output.exists() {
            if !args.overwrite {
                return ToolResult::error(
                    CODE_OFFICE_EXISTS,
                    format!(
                        "{MERGE_NAME}: {} already exists; pass overwrite: true if replacing it is intended",
                        output.display()
                    ),
                );
            }
            if !output.is_file() {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!(
                        "{MERGE_NAME}: {} exists and is not a regular file",
                        output.display()
                    ),
                );
            }
        }
        if let Some(parent) = output.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(error) = fs::create_dir_all(parent) {
                    return ToolResult::error(
                        CODE_IO_ERROR,
                        format!("{MERGE_NAME}: cannot create {}: {error}", parent.display()),
                    );
                }
            }
        }
        let ext = output
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let merged = match ext.as_str() {
            "xlsx" => officefmt::merge_xlsx(&output, &inputs),
            "pptx" => officefmt::merge_pptx(&output, &inputs),
            _ => officefmt::merge_docx(&output, &inputs),
        };
        match merged {
            Ok(summary) => match serde_json::to_string(&summary) {
                Ok(text) => ToolResult::ok(text),
                Err(error) => ToolResult::error(
                    CODE_IO_ERROR,
                    format!("{MERGE_NAME}: could not encode the summary: {error}"),
                ),
            },
            Err(error) => office_failure(MERGE_NAME, error),
        }
    }
}

impl Tool for OfficeSplitTool {
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SPLIT_NAME.into(),
            description: "Split one DOCX, PPTX or XLSX into stem-01.<ext>, stem-02.<ext>, ... under `into` (created if missing), keeping a full package copy per part. DOCX: `by` heading (default, `level` 1-6) or `by:\"blocks\"` with `blocks` N top-level blocks. PPTX/XLSX: default one slide/sheet per part in order; `by:\"blocks\"` plus `blocks` N groups them. Refuses existing outputs unless overwrite:true, single-part splits and other formats. Returns JSON {path, format, by, parts:[{path, bytes, paragraphs, tables, slides, sheets}]}. Use instead of shelling out to `h-agent office split`.".into(),
            schema: with_idempotency_key(json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Existing .docx, .pptx or .xlsx file to split, relative to the workspace unless absolute."},
                    "into": {"type": "string", "description": "Destination directory for the part files, relative to the workspace unless absolute."},
                    "by": {"type": "string", "enum": ["heading", "blocks"], "description": "Boundary mode: heading (default) or blocks."},
                    "level": {"type": "integer", "minimum": 1, "maximum": 6, "description": "DOCX by heading: heading level 1-6 (default 1); not valid with by blocks or PPTX/XLSX."},
                    "blocks": {"type": "integer", "minimum": 1, "description": "by blocks: DOCX blocks or PPTX slides / XLSX sheets per part (required with by blocks)."},
                    "overwrite": {"type": "boolean", "description": "Replace existing part files. Default false."}
                },
                "required": ["path", "into"],
                "additionalProperties": false
            }), self.receipts.is_some()),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: SplitArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let key = args.idempotency_key.trim().to_string();
        let raw_path = args.path.clone();
        let command = json!({
            "path": &args.path,
            "into": &args.into,
            "by": &args.by,
            "level": args.level,
            "blocks": args.blocks,
            "overwrite": args.overwrite,
        })
        .to_string();
        run_keyed(
            SPLIT_NAME,
            self.receipts.as_ref(),
            &call,
            &key,
            &raw_path,
            &command,
            || self.split(&call, args),
        )
    }
}

impl OfficeSplitTool {
    fn split(&self, call: &Call, args: SplitArgs) -> ToolResult {
        let path = match resolve_path(call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        if !path.is_file() {
            return ToolResult::error(
                CODE_NOT_FOUND,
                format!("{SPLIT_NAME}: no such file: {}", path.display()),
            );
        }
        let into = match resolve_path(call, &args.into) {
            Ok(path) => path,
            Err(result) => return result,
        };
        let by = args
            .by
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("heading");
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase);
        let is_pptx = extension.as_deref() == Some("pptx");
        let is_xlsx = extension.as_deref() == Some("xlsx");
        if is_pptx || is_xlsx {
            if args.level.is_some() {
                return ToolResult::error(
                    crate::ERR_BAD_ARGS,
                    format!("{SPLIT_NAME}: level only applies to DOCX heading splits"),
                );
            }
            let per_part = match by {
                "heading" => {
                    if let Some(blocks) = args.blocks {
                        return ToolResult::error(
                            crate::ERR_BAD_ARGS,
                            format!("{SPLIT_NAME}: blocks={blocks} only applies to by: \"blocks\""),
                        );
                    }
                    1
                }
                "blocks" => {
                    let Some(size) = args.blocks else {
                        return ToolResult::error(
                            crate::ERR_BAD_ARGS,
                            format!("{SPLIT_NAME}: by: \"blocks\" needs a positive `blocks` count"),
                        );
                    };
                    size
                }
                other => {
                    return ToolResult::error(
                        crate::ERR_BAD_ARGS,
                        format!(
                            "{SPLIT_NAME}: by must be \"heading\" or \"blocks\", got {other:?}"
                        ),
                    );
                }
            };
            let result = if is_pptx {
                officefmt::split_pptx(&path, &into, per_part, args.overwrite)
            } else {
                officefmt::split_xlsx(&path, &into, per_part, args.overwrite)
            };
            return match result {
                Ok(summary) => match serde_json::to_string(&summary) {
                    Ok(text) => ToolResult::ok(text),
                    Err(error) => ToolResult::error(
                        CODE_IO_ERROR,
                        format!("{SPLIT_NAME}: could not encode the summary: {error}"),
                    ),
                },
                Err(error) => office_failure(SPLIT_NAME, error),
            };
        }
        let mode = match by {
            "heading" => {
                if let Some(blocks) = args.blocks {
                    return ToolResult::error(
                        crate::ERR_BAD_ARGS,
                        format!("{SPLIT_NAME}: blocks={blocks} only applies to by: \"blocks\""),
                    );
                }
                SplitMode::Heading(args.level.unwrap_or(1))
            }
            "blocks" => {
                if let Some(level) = args.level {
                    return ToolResult::error(
                        crate::ERR_BAD_ARGS,
                        format!("{SPLIT_NAME}: level={level} only applies to by: \"heading\""),
                    );
                }
                let Some(size) = args.blocks else {
                    return ToolResult::error(
                        crate::ERR_BAD_ARGS,
                        format!("{SPLIT_NAME}: by: \"blocks\" needs a positive `blocks` count"),
                    );
                };
                SplitMode::Blocks(size)
            }
            other => {
                return ToolResult::error(
                    crate::ERR_BAD_ARGS,
                    format!("{SPLIT_NAME}: by must be \"heading\" or \"blocks\", got {other:?}"),
                );
            }
        };
        match officefmt::split_docx(&path, &into, mode, args.overwrite) {
            Ok(summary) => match serde_json::to_string(&summary) {
                Ok(text) => ToolResult::ok(text),
                Err(error) => ToolResult::error(
                    CODE_IO_ERROR,
                    format!("{SPLIT_NAME}: could not encode the summary: {error}"),
                ),
            },
            Err(error) => office_failure(SPLIT_NAME, error),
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

        let docx = OfficeWriteTool::new().call(Call::new(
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
        let refused = OfficeWriteTool::new().call(Call::new(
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

        let xlsx = OfficeWriteTool::new().call(Call::new(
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

        let bad = OfficeWriteTool::new().call(Call::new(
            "c2",
            WRITE_NAME,
            json!({"path": "bad.docx", "spec": {"format": "docx", "blocks": [{"type": "paragraph"}]}}),
            dir.clone(),
        ));
        assert!(bad.is_error);
        assert_eq!(bad.code, officefmt::CODE_OFFICE_SPEC);
        assert!(!ws.join("bad.docx").exists());

        let mismatch = OfficeWriteTool::new().call(Call::new(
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

        let docx = OfficeWriteTool::new().call(Call::new(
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

        let edited = OfficeEditTool::new().call(Call::new(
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
        let pptx = OfficeWriteTool::new().call(Call::new(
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
        let slide_escape = OfficeWriteTool::new().call(Call::new(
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
        let outside = OfficeWriteTool::new().call(Call::new(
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

        let missing = OfficeEditTool::new().call(Call::new(
            "c5",
            EDIT_NAME,
            json!({"path": "nope.docx", "find": "a", "replace": "b"}),
            dir,
        ));
        assert!(missing.is_error);
        assert_eq!(missing.code, CODE_NOT_FOUND);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn merge_and_split_docx_tools_share_cli_guards() {
        let ws = workspace("merge-split");
        let dir = ws.to_string_lossy().into_owned();
        for (name, title, body) in [("a.docx", "Part A", "Alpha"), ("b.docx", "Part B", "Beta")] {
            let written = OfficeWriteTool::new().call(Call::new(
                name,
                WRITE_NAME,
                json!({
                    "path": name,
                    "spec": {
                        "format": "docx",
                        "blocks": [
                            {"type": "heading", "text": title, "level": 1},
                            {"type": "paragraph", "text": body}
                        ]
                    }
                }),
                dir.clone(),
            ));
            assert!(!written.is_error, "{}", written.output);
        }

        let too_few = OfficeMergeTool::new().call(Call::new(
            "m1",
            MERGE_NAME,
            json!({"output": "out/all.docx", "inputs": ["a.docx"]}),
            dir.clone(),
        ));
        assert!(too_few.is_error);
        assert_eq!(too_few.code, crate::ERR_BAD_ARGS);

        let missing = OfficeMergeTool::new().call(Call::new(
            "m2",
            MERGE_NAME,
            json!({"output": "out/all.docx", "inputs": ["a.docx", "nope.docx"]}),
            dir.clone(),
        ));
        assert!(missing.is_error);
        assert_eq!(missing.code, CODE_NOT_FOUND);

        let escape = OfficeMergeTool::new().call(Call::new(
            "m3",
            MERGE_NAME,
            json!({"output": "out/all.docx", "inputs": ["a.docx", "../outside.docx"]}),
            dir.clone(),
        ));
        assert!(escape.is_error);
        assert_eq!(escape.code, CODE_OUTSIDE_WORKSPACE);

        let merged = OfficeMergeTool::new().call(Call::new(
            "m4",
            MERGE_NAME,
            json!({"output": "out/all.docx", "inputs": ["a.docx", "b.docx"]}),
            dir.clone(),
        ));
        assert!(!merged.is_error, "{}", merged.output);
        let summary: serde_json::Value = serde_json::from_str(&merged.output).expect("json");
        assert_eq!(summary["format"], json!("docx"));
        assert_eq!(summary["inputs"], json!(2));
        let read = OfficeReadTool.call(Call::new(
            "m5",
            READ_NAME,
            json!({"path": "out/all.docx"}),
            dir.clone(),
        ));
        assert!(!read.is_error, "{}", read.output);
        let read: serde_json::Value = serde_json::from_str(&read.output).expect("json");
        assert_eq!(
            read["paragraphs"],
            json!(["Part A", "Alpha", "Part B", "Beta"])
        );

        let refused = OfficeMergeTool::new().call(Call::new(
            "m6",
            MERGE_NAME,
            json!({"output": "out/all.docx", "inputs": ["a.docx", "b.docx"]}),
            dir.clone(),
        ));
        assert!(refused.is_error);
        assert_eq!(refused.code, CODE_OFFICE_EXISTS);
        let overwritten = OfficeMergeTool::new().call(Call::new(
            "m7",
            MERGE_NAME,
            json!({"output": "out/all.docx", "inputs": ["a.docx", "b.docx"], "overwrite": true}),
            dir.clone(),
        ));
        assert!(!overwritten.is_error, "{}", overwritten.output);

        for (name, rows, sheet) in [("x1.xlsx", "A", "Data"), ("x2.xlsx", "B", "Data")] {
            let written = OfficeWriteTool::new().call(Call::new(
                name,
                WRITE_NAME,
                json!({
                    "path": name,
                    "spec": {"format": "xlsx", "sheets": [{"name": sheet, "rows": [[rows]]}]}
                }),
                dir.clone(),
            ));
            assert!(!written.is_error, "{}", written.output);
        }
        let xlsx_merged = OfficeMergeTool::new().call(Call::new(
            "mx1",
            MERGE_NAME,
            json!({"output": "out/all.xlsx", "inputs": ["x1.xlsx", "x2.xlsx"]}),
            dir.clone(),
        ));
        assert!(!xlsx_merged.is_error, "{}", xlsx_merged.output);
        let summary: serde_json::Value = serde_json::from_str(&xlsx_merged.output).expect("json");
        assert_eq!(summary["format"], json!("xlsx"));
        assert_eq!(summary["sheets"], json!(2));

        for (name, title) in [("p1.pptx", "One"), ("p2.pptx", "Two")] {
            let written = OfficeWriteTool::new().call(Call::new(
                name,
                WRITE_NAME,
                json!({
                    "path": name,
                    "spec": {"format": "pptx", "slides": [{"title": title}]}
                }),
                dir.clone(),
            ));
            assert!(!written.is_error, "{}", written.output);
        }
        let pptx_merged = OfficeMergeTool::new().call(Call::new(
            "mp1",
            MERGE_NAME,
            json!({"output": "out/all.pptx", "inputs": ["p1.pptx", "p2.pptx"]}),
            dir.clone(),
        ));
        assert!(!pptx_merged.is_error, "{}", pptx_merged.output);
        let summary: serde_json::Value = serde_json::from_str(&pptx_merged.output).expect("json");
        assert_eq!(summary["format"], json!("pptx"));
        assert_eq!(summary["slides"], json!(2));

        let split = OfficeSplitTool::new().call(Call::new(
            "s1",
            SPLIT_NAME,
            json!({"path": "out/all.docx", "into": "parts"}),
            dir.clone(),
        ));
        assert!(!split.is_error, "{}", split.output);
        let summary: serde_json::Value = serde_json::from_str(&split.output).expect("json");
        assert_eq!(summary["by"], json!("heading"));
        assert_eq!(summary["parts"].as_array().map(Vec::len), Some(2));
        assert!(ws.join("parts/all-01.docx").is_file());
        assert!(ws.join("parts/all-02.docx").is_file());

        let split_refused = OfficeSplitTool::new().call(Call::new(
            "s2",
            SPLIT_NAME,
            json!({"path": "out/all.docx", "into": "parts"}),
            dir.clone(),
        ));
        assert!(split_refused.is_error);
        assert_eq!(split_refused.code, CODE_OFFICE_EXISTS);
        let split_again = OfficeSplitTool::new().call(Call::new(
            "s3",
            SPLIT_NAME,
            json!({"path": "out/all.docx", "into": "parts", "overwrite": true}),
            dir.clone(),
        ));
        assert!(!split_again.is_error, "{}", split_again.output);

        let blocks = OfficeSplitTool::new().call(Call::new(
            "s4",
            SPLIT_NAME,
            json!({"path": "out/all.docx", "into": "by-blocks", "by": "blocks", "blocks": 2}),
            dir.clone(),
        ));
        assert!(!blocks.is_error, "{}", blocks.output);
        let summary: serde_json::Value = serde_json::from_str(&blocks.output).expect("json");
        assert_eq!(summary["by"], json!("blocks"));
        assert_eq!(summary["parts"].as_array().map(Vec::len), Some(2));

        for (id, args) in [
            (
                "bad1",
                json!({"path": "out/all.docx", "into": "bad", "blocks": 2}),
            ),
            (
                "bad2",
                json!({"path": "out/all.docx", "into": "bad", "by": "blocks"}),
            ),
            (
                "bad3",
                json!({"path": "out/all.docx", "into": "bad", "by": "blocks", "blocks": 2, "level": 1}),
            ),
            (
                "bad4",
                json!({"path": "out/all.docx", "into": "bad", "by": "pages"}),
            ),
        ] {
            let result = OfficeSplitTool::new().call(Call::new(id, SPLIT_NAME, args, dir.clone()));
            assert!(result.is_error, "{id} should be refused");
            assert_eq!(result.code, crate::ERR_BAD_ARGS, "{id}: {}", result.output);
        }
        let escape = OfficeSplitTool::new().call(Call::new(
            "s5",
            SPLIT_NAME,
            json!({"path": "out/all.docx", "into": "../escape"}),
            dir,
        ));
        assert!(escape.is_error);
        assert_eq!(escape.code, CODE_OUTSIDE_WORKSPACE);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn keyed_office_calls_replay_ambig_and_reject_a_different_request() {
        let ws = workspace("keyed");
        let dir = ws.to_string_lossy().into_owned();
        let receipts_root = workspace("keyed-receipts");
        let write = OfficeWriteTool::new().with_receipts(receipts_root.clone(), "sess");
        assert!(
            OfficeWriteTool::new().spec().schema["properties"]
                .get("idempotencyKey")
                .is_none(),
            "default surface must not advertise a receipt key"
        );
        assert_eq!(
            write.spec().schema["properties"]["idempotencyKey"]["type"],
            json!("string")
        );

        let args = json!({
            "path": "out/keyed.docx",
            "spec": {"format": "docx", "blocks": [{"type": "paragraph", "text": "once"}]},
            "idempotencyKey": "w-1"
        });
        let first = write.call(Call::new("k1", WRITE_NAME, args.clone(), dir.clone()));
        assert!(!first.is_error, "{}", first.output);
        assert_eq!(first.meta["idempotentReplay"], json!(false));
        fs::remove_file(ws.join("out/keyed.docx")).expect("remove written file");
        let replay = write.call(Call::new("k2", WRITE_NAME, args.clone(), dir.clone()));
        assert!(!replay.is_error, "{}", replay.output);
        assert_eq!(replay.meta["idempotentReplay"], json!(true));
        assert_eq!(replay.output, first.output);
        assert!(
            !ws.join("out/keyed.docx").exists(),
            "a replay must not run the write again"
        );

        let mut changed = args.clone();
        changed["spec"]["blocks"][0]["text"] = json!("different");
        let conflict = write.call(Call::new("k3", WRITE_NAME, changed, dir.clone()));
        assert!(conflict.is_error);
        assert_eq!(conflict.code, receipt::CODE_CONFLICT);

        // A crash leaves `started`; the retry is ambiguous, never a second write.
        let store = Receipts::for_session(receipts_root.clone(), "sess");
        let amb_args = json!({
            "path": "out/amb.docx",
            "spec": {"format": "docx", "blocks": []},
            "idempotencyKey": "w-amb"
        });
        let amb_command = json!({
            "path": "out/amb.docx",
            "spec": {"format": "docx", "blocks": []},
            "overwrite": false,
        })
        .to_string();
        match store.begin(
            &dir,
            "w-amb",
            &format!("{WRITE_NAME}:local:false"),
            &amb_command,
        ) {
            Ok(Lookup::Fresh(_claim)) => {}
            _ => panic!("manual claim should be fresh"),
        }
        let ambiguous = write.call(Call::new("k4", WRITE_NAME, amb_args, dir.clone()));
        assert!(ambiguous.is_error);
        assert_eq!(ambiguous.code, receipt::CODE_AMBIGUOUS);
        assert!(!ws.join("out/amb.docx").exists());

        // Office edit gets the same replay and unavailable-store rules.
        let plain = OfficeWriteTool::new().call(Call::new(
            "k5",
            WRITE_NAME,
            json!({
                "path": "out/edit.docx",
                "spec": {"format": "docx", "blocks": [{"type": "paragraph", "text": "Draft"}]}
            }),
            dir.clone(),
        ));
        assert!(!plain.is_error, "{}", plain.output);
        let no_store = OfficeEditTool::new().call(Call::new(
            "k6",
            EDIT_NAME,
            json!({"path": "out/edit.docx", "find": "Draft", "replace": "Final", "idempotencyKey": "e-0"}),
            dir.clone(),
        ));
        assert_eq!(no_store.code, receipt::CODE_UNAVAILABLE);
        let edit = OfficeEditTool::new().with_receipts(receipts_root.clone(), "sess");
        let edit_args = json!({
            "path": "out/edit.docx",
            "find": "Draft",
            "replace": "Final",
            "idempotencyKey": "e-1"
        });
        let edited = edit.call(Call::new("k7", EDIT_NAME, edit_args.clone(), dir.clone()));
        assert!(!edited.is_error, "{}", edited.output);
        fs::remove_file(ws.join("out/edit.docx")).expect("remove edited file");
        let edited_replay = edit.call(Call::new("k8", EDIT_NAME, edit_args, dir.clone()));
        assert!(!edited_replay.is_error, "{}", edited_replay.output);
        assert_eq!(edited_replay.meta["idempotentReplay"], json!(true));
        assert_eq!(edited_replay.output, edited.output);
        assert!(!ws.join("out/edit.docx").exists());

        for (name, text) in [("base.docx", "base"), ("extra.docx", "extra")] {
            let created = OfficeWriteTool::new().call(Call::new(
                "k9",
                WRITE_NAME,
                json!({
                    "path": format!("out/{name}"),
                    "spec": {"format": "docx", "blocks": [{"type": "paragraph", "text": text}]}
                }),
                dir.clone(),
            ));
            assert!(!created.is_error, "{}", created.output);
        }
        let merge = OfficeMergeTool::new().with_receipts(receipts_root.clone(), "sess");
        let merge_args = json!({
            "output": "out/merged.docx",
            "inputs": ["out/base.docx", "out/extra.docx"],
            "idempotencyKey": "m-1"
        });
        let merged = merge.call(Call::new(
            "k10",
            MERGE_NAME,
            merge_args.clone(),
            dir.clone(),
        ));
        assert!(!merged.is_error, "{}", merged.output);
        fs::remove_file(ws.join("out/merged.docx")).expect("remove merged file");
        let merged_replay = merge.call(Call::new("k11", MERGE_NAME, merge_args, dir.clone()));
        assert!(!merged_replay.is_error, "{}", merged_replay.output);
        assert_eq!(merged_replay.meta["idempotentReplay"], json!(true));
        assert_eq!(merged_replay.output, merged.output);
        assert!(!ws.join("out/merged.docx").exists());

        let multi = OfficeWriteTool::new().call(Call::new(
            "k12",
            WRITE_NAME,
            json!({
                "path": "out/split.docx",
                "spec": {"format": "docx", "blocks": [
                    {"type": "heading", "text": "One", "level": 1},
                    {"type": "paragraph", "text": "a"},
                    {"type": "heading", "text": "Two", "level": 1},
                    {"type": "paragraph", "text": "b"}
                ]}
            }),
            dir.clone(),
        ));
        assert!(!multi.is_error, "{}", multi.output);
        let split = OfficeSplitTool::new().with_receipts(receipts_root, "sess");
        let split_args = json!({
            "path": "out/split.docx",
            "into": "out/parts",
            "idempotencyKey": "s-1"
        });
        let parts = split.call(Call::new(
            "k13",
            SPLIT_NAME,
            split_args.clone(),
            dir.clone(),
        ));
        assert!(!parts.is_error, "{}", parts.output);
        fs::remove_dir_all(ws.join("out/parts")).expect("remove split parts");
        let parts_replay = split.call(Call::new("k14", SPLIT_NAME, split_args, dir.clone()));
        assert!(!parts_replay.is_error, "{}", parts_replay.output);
        assert_eq!(parts_replay.meta["idempotentReplay"], json!(true));
        assert_eq!(parts_replay.output, parts.output);
        assert!(!ws.join("out/parts").exists());
        let _ = fs::remove_dir_all(&ws);
    }
}
