//! Built-in `office_render` and `office_recalculate` tools backed by a local
//! LibreOffice (`soffice`) when one is installed.
//!
//! Both tools keep the native writer's safety rule: the input document is
//! never modified. Rendering writes PDF/PNG into a fresh directory under the
//! workspace (or an explicitly requested directory inside it), and
//! recalculation first copies the workbook into a scratch directory, forces
//! LibreOffice to recalculate formulas on load, and writes the recalculated
//! copy next to the render output. Input and output hashes are compared so a
//! converter that violates the rule is reported instead of trusted.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h_agent_llm::ToolSpec;
use h_agent_tool::contract::{
    decode_args, Call, Result as ToolResult, CODE_IO_ERROR, CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE,
};
use h_agent_tool::Tool;
use serde::Deserialize;
use serde_json::json;

use crate::office::find_soffice;

pub const RENDER_NAME: &str = "office_render";
pub const RECALCULATE_NAME: &str = "office_recalculate";
pub const CODE_CONVERTER_MISSING: &str = "office_converter_missing";
pub const CODE_CONVERTER_FAILED: &str = "office_converter_failed";

const CONVERT_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_CONVERTER_OUTPUT: usize = 1 << 20;
static NEXT_RUN: AtomicU64 = AtomicU64::new(1);

pub struct OfficeRenderTool;
pub struct OfficeRecalculateTool;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenderArgs {
    path: String,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    out_dir: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecalculateArgs {
    path: String,
    #[serde(default)]
    out_dir: Option<String>,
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

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
}

pub(crate) fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        format!(
            "{}…",
            text.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

fn ensure_converter(name: &str) -> std::result::Result<PathBuf, ToolResult> {
    find_soffice().ok_or_else(|| {
        ToolResult::error(
            CODE_CONVERTER_MISSING,
            format!(
                "{name}: LibreOffice (soffice) is not installed or did not answer --version. Native office_read/office_write still work; install LibreOffice to render pages or recalculate formulas."
            ),
        )
    })
}

fn default_out_dir(call: &Call, tag: &str) -> PathBuf {
    let workspace = if call.workspace.trim().is_empty() {
        "."
    } else {
        call.workspace.as_str()
    };
    Path::new(workspace)
        .join(".h-agent")
        .join("office")
        .join(format!(
            "{tag}-{}-{}",
            now_ms(),
            NEXT_RUN.fetch_add(1, Ordering::Relaxed)
        ))
}

fn resolve_out_dir(
    call: &Call,
    tool: &str,
    requested: Option<&str>,
    tag: &str,
) -> std::result::Result<PathBuf, ToolResult> {
    match requested.map(str::trim).filter(|value| !value.is_empty()) {
        Some(raw) => {
            let path = resolve_path(call, raw)?;
            if path.exists() && !path.is_dir() {
                return Err(ToolResult::error(
                    CODE_IO_ERROR,
                    format!(
                        "{tool}: outDir {} exists and is not a directory",
                        path.display()
                    ),
                ));
            }
            Ok(path)
        }
        None => Ok(default_out_dir(call, tag)),
    }
}

pub(crate) fn run_soffice(
    program: &Path,
    profile: &Path,
    extra: &[String],
    out_dir: &Path,
) -> std::result::Result<h_agent_exec::Result, String> {
    let mut args = vec![
        "--headless".to_string(),
        "--norestore".to_string(),
        "--nolockcheck".to_string(),
        "--nodefault".to_string(),
        "--nofirststartwizard".to_string(),
        format!("-env:UserInstallation={}", file_url(profile)),
    ];
    args.extend(extra.iter().cloned());
    args.push("--outdir".to_string());
    args.push(out_dir.to_string_lossy().into_owned());
    let command = h_agent_exec::Command::new(program.to_string_lossy().into_owned())
        .args(args)
        .timeout(CONVERT_TIMEOUT)
        .max_output_bytes(MAX_CONVERTER_OUTPUT);
    h_agent_exec::Pipe
        .run(command)
        .map_err(|error| error.message().to_string())
}

pub(crate) fn output_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_file())
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

pub(crate) fn converter_text(result: &h_agent_exec::Result) -> String {
    let mut text = String::from_utf8_lossy(&result.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&result.stderr));
    text
}

/// Lines from the converter's diagnostics that mention missing or substituted
/// fonts. LibreOffice is not consistent about where it reports them, so both
/// streams are scanned and the matching lines are returned for the operator.
pub(crate) fn missing_font_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let mentions_font = lower.contains("font");
        let missing = lower.contains("missing")
            || lower.contains("not found")
            || lower.contains("not installed")
            || lower.contains("substitut")
            || lower.contains("cannot find");
        if mentions_font && missing {
            let clipped = clip(trimmed, 200);
            if !lines.contains(&clipped) {
                lines.push(clipped);
            }
            if lines.len() >= 8 {
                break;
            }
        }
    }
    lines
}

pub(crate) fn sha256_file(path: &Path) -> std::result::Result<String, String> {
    let bytes = fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    Ok(h_agent_core::sha256_hex(&bytes))
}

pub(crate) fn scratch_profile(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "h-agent-office-{tag}-{}-{}",
        std::process::id(),
        NEXT_RUN.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    dir
}

/// Pre-seed a LibreOffice profile so Calc recalculates formulas on load instead
/// of trusting cached results written by another program.
fn write_recalc_profile(profile: &Path) -> std::result::Result<(), String> {
    let user = profile.join("user");
    fs::create_dir_all(&user).map_err(|error| format!("create {}: {error}", user.display()))?;
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<item oor:path="/org.openoffice.Office.Calc/Formula/Load"><prop oor:name="OOXMLRecalcMode" oor:op="fuse"><value>0</value></prop></item>
<item oor:path="/org.openoffice.Office.Calc/Formula/Load"><prop oor:name="ODFRecalcMode" oor:op="fuse"><value>0</value></prop></item>
</oor:items>
"#;
    fs::write(user.join("registrymodifications.xcu"), xml)
        .map_err(|error| format!("write recalc profile: {error}"))
}

impl Tool for OfficeRenderTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: RENDER_NAME.into(),
            description: "Render a DOCX, XLSX or PPTX file to PDF or PNG through a local LibreOffice (soffice) in headless mode, writing into a fresh output directory under the workspace (or outDir) and never modifying the input. Returns JSON with the input path, output files, converter diagnostics and any missing-font lines LibreOffice reported. If LibreOffice is not installed the call fails with office_converter_missing; native office_read still works. The rendered file is for preview/inspection; use office_read for structured cell and text data.\n\nExample: {\"path\":\"reports/q3.xlsx\",\"format\":\"pdf\"}".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Path to the .docx, .xlsx or .pptx file, relative to the workspace unless absolute."},
                    "format": {"type": "string", "enum": ["pdf", "png"], "description": "Output format. Default pdf."},
                    "outDir": {"type": "string", "description": "Directory (inside the workspace) to receive the rendered files. Default: <workspace>/.h-agent/office/render-<id>/."}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: RenderArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let input = match resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        if !input.is_file() {
            return ToolResult::error(
                CODE_NOT_FOUND,
                format!("{RENDER_NAME}: no such file: {}", input.display()),
            );
        }
        let extension = input
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(extension.as_str(), "docx" | "xlsx" | "pptx") {
            return ToolResult::error(
                h_agent_tool::ERR_BAD_ARGS,
                format!("{RENDER_NAME}: expected a .docx, .xlsx or .pptx file, got .{extension}"),
            );
        }
        let format = args
            .format
            .as_deref()
            .unwrap_or("pdf")
            .trim()
            .to_ascii_lowercase();
        if !matches!(format.as_str(), "pdf" | "png") {
            return ToolResult::error(
                h_agent_tool::ERR_BAD_ARGS,
                format!("{RENDER_NAME}: format {format:?} is not supported; use pdf or png"),
            );
        }
        let out_dir = match resolve_out_dir(&call, RENDER_NAME, args.out_dir.as_deref(), "render") {
            Ok(path) => path,
            Err(result) => return result,
        };
        if let Err(error) = fs::create_dir_all(&out_dir) {
            return ToolResult::error(
                CODE_IO_ERROR,
                format!(
                    "{RENDER_NAME}: cannot create {}: {error}",
                    out_dir.display()
                ),
            );
        }
        let program = match ensure_converter(RENDER_NAME) {
            Ok(program) => program,
            Err(result) => return result,
        };
        let before = match sha256_file(&input) {
            Ok(hash) => hash,
            Err(error) => {
                return ToolResult::error(CODE_IO_ERROR, format!("{RENDER_NAME}: {error}"))
            }
        };
        let profile = scratch_profile("render");
        let result = run_soffice(
            &program,
            &profile,
            &[
                "--convert-to".to_string(),
                format.clone(),
                input.to_string_lossy().into_owned(),
            ],
            &out_dir,
        );
        let _ = fs::remove_dir_all(&profile);
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                return ToolResult::error(
                    CODE_CONVERTER_FAILED,
                    format!("{RENDER_NAME}: LibreOffice could not run: {error}"),
                )
            }
        };
        let diagnostics = converter_text(&result);
        let outputs = output_files(&out_dir);
        let after = sha256_file(&input).unwrap_or_default();
        if after != before {
            return ToolResult::error(
                CODE_CONVERTER_FAILED,
                format!(
                    "{RENDER_NAME}: LibreOffice modified the input file {}; treat its output with suspicion",
                    input.display()
                ),
            );
        }
        if result.exit_code != 0 || outputs.is_empty() {
            return ToolResult::error(
                CODE_CONVERTER_FAILED,
                format!(
                    "{RENDER_NAME}: LibreOffice exited with {} and produced {} output file(s): {}",
                    result.exit_code,
                    outputs.len(),
                    clip(diagnostics.trim(), 800)
                ),
            );
        }
        let missing = missing_font_lines(&diagnostics);
        let summary = json!({
            "input": input.to_string_lossy(),
            "format": format,
            "outDir": out_dir.to_string_lossy(),
            "outputs": outputs.iter().map(|path| path.to_string_lossy().into_owned()).collect::<Vec<_>>(),
            "converter": "LibreOffice",
            "inputModified": false,
            "missingFonts": missing,
            "diagnostics": clip(diagnostics.trim(), 1200),
        });
        let mut out = match serde_json::to_string(&summary) {
            Ok(text) => ToolResult::ok(text),
            Err(error) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!("{RENDER_NAME}: could not encode summary: {error}"),
                )
            }
        };
        out.meta
            .insert("outDir".into(), json!(out_dir.to_string_lossy()));
        out.meta.insert(
            "outputs".into(),
            json!(outputs
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect::<Vec<_>>()),
        );
        out.meta.insert("format".into(), json!(format));
        out.meta.insert("missingFonts".into(), json!(missing));
        out
    }
}

impl Tool for OfficeRecalculateTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: RECALCULATE_NAME.into(),
            description: "Recalculate every formula in an XLSX workbook with LibreOffice Calc in headless mode, writing a recalculated copy to a fresh directory under the workspace (or outDir) and never modifying the input. The input is copied to a scratch directory first and LibreOffice is configured to recalculate on load, so cached formula results from other writers are not trusted. Returns JSON with the output workbook path and a readable summary. Read the output with office_read to see computed values. Fails with office_converter_missing when LibreOffice is not installed.\n\nExample: {\"path\":\"models/budget.xlsx\"}".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Path to the .xlsx workbook, relative to the workspace unless absolute."},
                    "outDir": {"type": "string", "description": "Directory (inside the workspace) for the recalculated copy. Default: <workspace>/.h-agent/office/recalc-<id>/."}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let args: RecalculateArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let input = match resolve_path(&call, &args.path) {
            Ok(path) => path,
            Err(result) => return result,
        };
        if !input.is_file() {
            return ToolResult::error(
                CODE_NOT_FOUND,
                format!("{RECALCULATE_NAME}: no such file: {}", input.display()),
            );
        }
        let extension = input
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if extension != "xlsx" {
            return ToolResult::error(
                h_agent_tool::ERR_BAD_ARGS,
                format!("{RECALCULATE_NAME}: expected an .xlsx workbook, got .{extension}"),
            );
        }
        let out_dir =
            match resolve_out_dir(&call, RECALCULATE_NAME, args.out_dir.as_deref(), "recalc") {
                Ok(path) => path,
                Err(result) => return result,
            };
        let program = match ensure_converter(RECALCULATE_NAME) {
            Ok(program) => program,
            Err(result) => return result,
        };
        let before = match sha256_file(&input) {
            Ok(hash) => hash,
            Err(error) => {
                return ToolResult::error(CODE_IO_ERROR, format!("{RECALCULATE_NAME}: {error}"))
            }
        };
        // Work on a copy in a scratch directory so the converter never has a
        // path to the original document.
        let scratch = scratch_profile("recalc");
        let staged_dir = scratch.join("in");
        let out_scratch = scratch.join("out");
        let profile = scratch.join("profile");
        for dir in [&staged_dir, &out_scratch] {
            if let Err(error) = fs::create_dir_all(dir) {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!(
                        "{RECALCULATE_NAME}: cannot create {}: {error}",
                        dir.display()
                    ),
                );
            }
        }
        if let Err(error) = write_recalc_profile(&profile) {
            let _ = fs::remove_dir_all(&scratch);
            return ToolResult::error(CODE_IO_ERROR, format!("{RECALCULATE_NAME}: {error}"));
        }
        let file_name = input
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_else(|| "workbook.xlsx".into());
        let staged = staged_dir.join(&file_name);
        if let Err(error) = fs::copy(&input, &staged) {
            let _ = fs::remove_dir_all(&scratch);
            return ToolResult::error(
                CODE_IO_ERROR,
                format!("{RECALCULATE_NAME}: copy input: {error}"),
            );
        }
        let result = run_soffice(
            &program,
            &profile,
            &[
                "--convert-to".to_string(),
                "xlsx:Calc MS Excel 2007 XML".to_string(),
                staged.to_string_lossy().into_owned(),
            ],
            &out_scratch,
        );
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                let _ = fs::remove_dir_all(&scratch);
                return ToolResult::error(
                    CODE_CONVERTER_FAILED,
                    format!("{RECALCULATE_NAME}: LibreOffice could not run: {error}"),
                );
            }
        };
        let diagnostics = converter_text(&result);
        let produced = output_files(&out_scratch);
        let Some(converted) = produced.iter().find(|path| {
            path.extension()
                .and_then(|value| value.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx"))
        }) else {
            let _ = fs::remove_dir_all(&scratch);
            return ToolResult::error(
                CODE_CONVERTER_FAILED,
                format!(
                    "{RECALCULATE_NAME}: LibreOffice exited with {} without producing an xlsx file: {}",
                    result.exit_code,
                    clip(diagnostics.trim(), 800)
                ),
            );
        };
        if let Err(error) = fs::create_dir_all(&out_dir) {
            let _ = fs::remove_dir_all(&scratch);
            return ToolResult::error(
                CODE_IO_ERROR,
                format!(
                    "{RECALCULATE_NAME}: cannot create {}: {error}",
                    out_dir.display()
                ),
            );
        }
        let destination = out_dir.join(
            converted
                .file_name()
                .map(|name| name.to_os_string())
                .unwrap_or_else(|| "recalculated.xlsx".into()),
        );
        if let Err(error) = fs::copy(converted, &destination) {
            let _ = fs::remove_dir_all(&scratch);
            return ToolResult::error(
                CODE_IO_ERROR,
                format!("{RECALCULATE_NAME}: copy output: {error}"),
            );
        }
        let _ = fs::remove_dir_all(&scratch);
        let after = sha256_file(&input).unwrap_or_default();
        if after != before {
            return ToolResult::error(
                CODE_CONVERTER_FAILED,
                format!(
                    "{RECALCULATE_NAME}: input {} changed during recalculation; the result is not trusted",
                    input.display()
                ),
            );
        }
        let readable = h_agent_tool::builtin::office::fmt::read(&destination).is_ok();
        let missing = missing_font_lines(&diagnostics);
        let summary = json!({
            "input": input.to_string_lossy(),
            "output": destination.to_string_lossy(),
            "outDir": out_dir.to_string_lossy(),
            "converter": "LibreOffice",
            "recalculated": true,
            "inputModified": false,
            "readable": readable,
            "missingFonts": missing,
            "diagnostics": clip(diagnostics.trim(), 1200),
        });
        let mut out = match serde_json::to_string(&summary) {
            Ok(text) => ToolResult::ok(text),
            Err(error) => {
                return ToolResult::error(
                    CODE_IO_ERROR,
                    format!("{RECALCULATE_NAME}: could not encode summary: {error}"),
                )
            }
        };
        out.meta
            .insert("output".into(), json!(destination.to_string_lossy()));
        out.meta
            .insert("outDir".into(), json!(out_dir.to_string_lossy()));
        out.meta.insert("recalculated".into(), json!(true));
        out.meta.insert("missingFonts".into(), json!(missing));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_font_diagnostics_are_extracted_without_noise() {
        let text = "convert /tmp/a.docx\nWarning: The following fonts are missing: Foo Sans\nWrote output\nfontconfig: font NotoSans not found\n";
        let lines = missing_font_lines(text);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("Foo Sans"));
        assert!(lines[1].contains("NotoSans"));
    }

    #[test]
    fn file_urls_have_the_shape_libreoffice_accepts() {
        let url = file_url(Path::new(r"C:\Temp\profile dir"));
        assert!(url.starts_with("file:///"), "{url}");
        assert!(!url.contains('\\'), "{url}");
        assert!(url.contains("profile dir"), "{url}");
    }

    #[test]
    fn render_refuses_missing_files_and_wrong_extensions_before_libreoffice() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-office-external-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let tool = OfficeRenderTool;
        let missing = tool.call(Call::new(
            "c1",
            RENDER_NAME,
            json!({"path": "missing.docx"}),
            dir.to_string_lossy().to_string(),
        ));
        assert_eq!(missing.code, CODE_NOT_FOUND);
        fs::write(dir.join("notes.txt"), "x").expect("fixture");
        let wrong = tool.call(Call::new(
            "c2",
            RENDER_NAME,
            json!({"path": "notes.txt"}),
            dir.to_string_lossy().to_string(),
        ));
        assert_eq!(wrong.code, h_agent_tool::ERR_BAD_ARGS);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recalculate_accepts_only_xlsx() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-office-recalc-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        fs::write(dir.join("a.docx"), "x").expect("fixture");
        let tool = OfficeRecalculateTool;
        let wrong = tool.call(Call::new(
            "c1",
            RECALCULATE_NAME,
            json!({"path": "a.docx"}),
            dir.to_string_lossy().to_string(),
        ));
        assert_eq!(wrong.code, h_agent_tool::ERR_BAD_ARGS);
        let _ = fs::remove_dir_all(&dir);
    }
}
