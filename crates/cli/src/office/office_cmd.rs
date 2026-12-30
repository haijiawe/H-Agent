//! `h-agent office`: native DOCX/XLSX/PPTX read and write.
//!
//! The command is deliberately JSON-in/JSON-out so the `office` skill can
//! generate one spec, run one command, and read one report. It does not need
//! Python, LibreOffice, or an Office installation for native formats.

use std::fs;
use std::io::{Read, Write};
use std::path::Path;

use h_agent_tool::builtin::office::{fmt as officefmt, OfficeError, OfficeSummary, WriteSpec};

pub(crate) const USAGE: &str = "\
usage: h-agent office <command> [flags]

commands:
  read <path> [--sheet <name>]  summarize a .docx, .xlsx or .pptx
  write <path> --spec <file>  write a .docx, .xlsx or .pptx from a JSON spec
  edit <path> --find <text> --replace <text>
                              replace text in place inside an existing package
  merge <out.docx|out.xlsx|out.pptx> <in> <in>...
                              append DOCX blocks, XLSX sheets or PPTX slides
                              (rename/remap collisions; rich parts refused)
  split <path> --into <dir> [--by heading|blocks] [--level N] [--blocks N]
                              split DOCX (heading/blocks), PPTX (slides) or XLSX
                              (sheets) with one unit per part by default
  convert <path>... --to <pdf|png|docx|odt|xlsx|ods|pptx|odp> --into <dir>
                              batch convert documents through local LibreOffice

flags:
  --json                      machine-readable output
  --spec <file|->             JSON write specification; - reads stdin
  --sheet <name>              read only the named XLSX sheet
  --find <text>               `edit`: exact text to look for
  --replace <text>            `edit`: replacement text (may be empty)
  --overwrite                 merge/split/convert: replace existing output files
  --into <dir>                split/convert: destination directory
  --to <format>               convert: target format
  --by <heading|blocks>       split: boundary mode (default heading; PPTX/XLSX use one slide/sheet)
  --level <1-6>               split --by heading (DOCX only): heading level (default 1)
  --blocks <N>                split --by blocks: DOCX blocks or PPTX slides / XLSX sheets per part
";

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(command) = args.first().map(String::as_str) else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return 2;
    };
    if matches!(command, "-h" | "-help" | "--help") {
        let _ = stdout.write_all(USAGE.as_bytes());
        return 0;
    }
    match command {
        "read" => read(&args[1..], stdout, stderr),
        "write" => write(&args[1..], stdout, stderr),
        "edit" => edit(&args[1..], stdout, stderr),
        "merge" => merge(&args[1..], stdout, stderr),
        "split" => split(&args[1..], stdout, stderr),
        "convert" => crate::officeconvert::run(&args[1..], stdout, stderr),
        other => {
            let _ = writeln!(stderr, "h-agent office: unknown command {other:?}\n");
            let _ = stderr.write_all(USAGE.as_bytes());
            2
        }
    }
}

fn read(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let mut path = None;
    let mut json = false;
    let mut sheet = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--json" => json = true,
            "--sheet" => {
                let Some(value) = args.get(index + 1) else {
                    return usage_error(stderr, "--sheet needs a sheet name");
                };
                if value.starts_with('-') {
                    return usage_error(stderr, "--sheet needs a sheet name");
                }
                sheet = Some(value.clone());
                index += 1;
            }
            "-h" | "-help" | "--help" => {
                let _ = stdout.write_all(USAGE.as_bytes());
                return 0;
            }
            value if value.starts_with('-') => {
                return usage_error(stderr, &format!("unknown flag {value:?}"));
            }
            value => {
                if path.is_some() {
                    return usage_error(stderr, "read takes exactly one path");
                }
                path = Some(value);
            }
        }
        index += 1;
    }
    let Some(path) = path else {
        return usage_error(stderr, "read needs a .docx, .xlsx or .pptx path");
    };
    match officefmt::read(Path::new(path)) {
        Ok(mut summary) => {
            if let Some(name) = sheet {
                if summary.sheets.is_empty() {
                    return usage_error(stderr, &format!("{path} has no sheets to select"));
                }
                let available = summary
                    .sheets
                    .iter()
                    .map(|candidate| candidate.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                summary.sheets.retain(|candidate| candidate.name == name);
                if summary.sheets.is_empty() {
                    return usage_error(
                        stderr,
                        &format!("no sheet named {name:?} in {path}; available: {available}"),
                    );
                }
            }
            if json {
                print_json(stdout, stderr, &summary)
            } else {
                print_human(stdout, &summary);
                0
            }
        }
        Err(error) => report_error(stderr, &error),
    }
}

fn write(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let mut path = None;
    let mut spec = None;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--json" => json = true,
            "--spec" => {
                let Some(value) = args.get(index + 1) else {
                    return usage_error(stderr, "--spec needs a file path or -");
                };
                if value != "-" && value.starts_with('-') {
                    return usage_error(stderr, "--spec needs a file path or -");
                }
                spec = Some(value.clone());
                index += 1;
            }
            "-h" | "-help" | "--help" => {
                let _ = stdout.write_all(USAGE.as_bytes());
                return 0;
            }
            value if value.starts_with('-') => {
                return usage_error(stderr, &format!("unknown flag {value:?}"));
            }
            value => {
                if path.is_some() {
                    return usage_error(stderr, "write takes exactly one path");
                }
                path = Some(value);
            }
        }
        index += 1;
    }
    let (Some(path), Some(spec)) = (path, spec) else {
        return usage_error(stderr, "write needs a path and --spec <file|->");
    };
    let text = match read_spec(&spec) {
        Ok(text) => text,
        Err(error) => return report_error(stderr, &error),
    };
    let spec: WriteSpec = match serde_json::from_str(&text) {
        Ok(spec) => spec,
        Err(error) => {
            let _ = writeln!(stderr, "h-agent office: invalid spec: {error}");
            return 1;
        }
    };
    match officefmt::write(Path::new(&path), &spec) {
        Ok(summary) => {
            if json {
                print_json(stdout, stderr, &summary)
            } else {
                let _ = writeln!(
                    stdout,
                    "wrote {} ({} bytes, {})",
                    summary.path, summary.bytes, summary.format
                );
                0
            }
        }
        Err(error) => report_error(stderr, &error),
    }
}

/// Replace exact text in place inside an existing DOCX, XLSX or PPTX package.
///
/// Text runs are edited, all other package parts are copied byte for byte, and
/// the file is rewritten only when at least one replacement happened. `--find`
/// must be non-empty; `--replace` may be empty (a deletion).
fn edit(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let mut path = None;
    let mut find = None;
    let mut replace = None;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "--json" => json = true,
            "--find" | "--replace" => {
                let Some(value) = args.get(index + 1) else {
                    return usage_error(stderr, &format!("{flag} needs a value"));
                };
                if flag == "--find" {
                    find = Some(value.clone());
                } else {
                    replace = Some(value.clone());
                }
                index += 1;
            }
            "-h" | "-help" | "--help" => {
                let _ = stdout.write_all(USAGE.as_bytes());
                return 0;
            }
            value if value.starts_with('-') => {
                return usage_error(stderr, &format!("unknown flag {value:?}"));
            }
            value => {
                if path.is_some() {
                    return usage_error(stderr, "edit takes exactly one path");
                }
                path = Some(value);
            }
        }
        index += 1;
    }
    let (Some(path), Some(find), Some(replace)) = (path, find, replace) else {
        return usage_error(
            stderr,
            "edit needs a path, --find <text> and --replace <text>",
        );
    };
    if find.is_empty() {
        return usage_error(stderr, "--find must not be empty");
    }
    match officefmt::edit_replace(Path::new(&path), &find, &replace) {
        Ok(summary) => {
            if json {
                match serde_json::to_value(&summary) {
                    Ok(value) => crate::write_json(stdout, stderr, "office", &value),
                    Err(error) => {
                        let _ = writeln!(stderr, "h-agent office: encode report: {error}");
                        1
                    }
                }
            } else {
                let _ = writeln!(
                    stdout,
                    "edited {}: {} replacement(s) in {} part(s), {} bytes",
                    summary.path, summary.replacements, summary.parts_changed, summary.bytes
                );
                0
            }
        }
        Err(error) => report_error(stderr, &error),
    }
}

fn merge(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let mut paths: Vec<String> = Vec::new();
    let mut overwrite = false;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--json" => json = true,
            "--overwrite" => overwrite = true,
            "-h" | "-help" | "--help" => {
                let _ = stdout.write_all(USAGE.as_bytes());
                return 0;
            }
            value if value.starts_with('-') => {
                return usage_error(stderr, &format!("unknown flag {value:?}"));
            }
            value => paths.push(value.to_string()),
        }
        index += 1;
    }
    if paths.len() < 3 {
        return usage_error(
            stderr,
            "merge needs an output path and at least two .docx, .xlsx or .pptx inputs",
        );
    }
    let output = Path::new(&paths[0]);
    let inputs: Vec<std::path::PathBuf> = paths[1..].iter().map(std::path::PathBuf::from).collect();
    if output.exists() && !overwrite {
        let error = OfficeError::new(
            officefmt::CODE_OFFICE_EXISTS,
            format!(
                "{} already exists; pass --overwrite to replace it",
                output.display()
            ),
        );
        return report_error(stderr, &error);
    }
    let ext = output
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if ext != "docx" && ext != "xlsx" && ext != "pptx" {
        return usage_error(stderr, "merge output must be .docx, .xlsx or .pptx");
    }
    let result = match ext.as_str() {
        "xlsx" => officefmt::merge_xlsx(output, &inputs),
        "pptx" => officefmt::merge_pptx(output, &inputs),
        _ => officefmt::merge_docx(output, &inputs),
    };
    match result {
        Ok(summary) => {
            if json {
                print_any_json(stdout, stderr, &summary)
            } else if summary.format == "xlsx" {
                let _ = writeln!(
                    stdout,
                    "merged {} input(s) into {}: {} sheet(s), {} bytes",
                    summary.inputs,
                    summary.path,
                    summary.sheets.unwrap_or(0),
                    summary.bytes
                );
                0
            } else if summary.format == "pptx" {
                let _ = writeln!(
                    stdout,
                    "merged {} input(s) into {}: {} slide(s), {} bytes",
                    summary.inputs,
                    summary.path,
                    summary.slides.unwrap_or(0),
                    summary.bytes
                );
                0
            } else {
                let _ = writeln!(
                    stdout,
                    "merged {} input(s) into {}: {} paragraph(s), {} table(s), {} bytes",
                    summary.inputs, summary.path, summary.paragraphs, summary.tables, summary.bytes
                );
                0
            }
        }
        Err(error) => report_error(stderr, &error),
    }
}

fn split(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let mut path = None;
    let mut into = None;
    let mut by = "heading".to_string();
    let mut level = None;
    let mut blocks = None;
    let mut overwrite = false;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "--json" => json = true,
            "--overwrite" => overwrite = true,
            "--into" | "--by" | "--level" | "--blocks" => {
                let Some(value) = args.get(index + 1) else {
                    return usage_error(stderr, &format!("{flag} needs a value"));
                };
                if value.starts_with('-') {
                    return usage_error(stderr, &format!("{flag} needs a value"));
                }
                match flag {
                    "--into" => into = Some(value.clone()),
                    "--by" => by = value.clone(),
                    "--level" => match value.parse::<usize>() {
                        Ok(number) => level = Some(number),
                        Err(_) => {
                            return usage_error(stderr, "--level needs a positive integer");
                        }
                    },
                    _ => match value.parse::<usize>() {
                        Ok(number) => blocks = Some(number),
                        Err(_) => {
                            return usage_error(stderr, "--blocks needs a positive integer");
                        }
                    },
                }
                index += 1;
            }
            "-h" | "-help" | "--help" => {
                let _ = stdout.write_all(USAGE.as_bytes());
                return 0;
            }
            value if value.starts_with('-') => {
                return usage_error(stderr, &format!("unknown flag {value:?}"));
            }
            value => {
                if path.is_some() {
                    return usage_error(stderr, "split takes exactly one path");
                }
                path = Some(value.to_string());
            }
        }
        index += 1;
    }
    let (Some(path), Some(into)) = (path, into) else {
        return usage_error(stderr, "split needs a path and --into <dir>");
    };
    let input = Path::new(&path);
    let extension = input
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    let is_pptx = extension.as_deref() == Some("pptx");
    let is_xlsx = extension.as_deref() == Some("xlsx");
    if is_pptx || is_xlsx {
        if level.is_some() {
            return usage_error(stderr, "--level only applies to DOCX heading splits");
        }
        let per_part = match by.as_str() {
            "heading" => {
                if blocks.is_some() {
                    return usage_error(stderr, "--blocks only applies to --by blocks");
                }
                1
            }
            "blocks" => {
                let Some(size) = blocks else {
                    return usage_error(stderr, "--by blocks needs --blocks N");
                };
                size
            }
            other => {
                return usage_error(
                    stderr,
                    &format!("--by must be heading or blocks, got {other:?}"),
                );
            }
        };
        let result = if is_pptx {
            officefmt::split_pptx(input, Path::new(&into), per_part, overwrite)
        } else {
            officefmt::split_xlsx(input, Path::new(&into), per_part, overwrite)
        };
        return report_split(result, json, stdout, stderr);
    }
    let mode = match by.as_str() {
        "heading" => {
            if blocks.is_some() {
                return usage_error(stderr, "--blocks only applies to --by blocks");
            }
            officefmt::SplitMode::Heading(level.unwrap_or(1))
        }
        "blocks" => {
            if level.is_some() {
                return usage_error(stderr, "--level only applies to --by heading");
            }
            let Some(size) = blocks else {
                return usage_error(stderr, "--by blocks needs --blocks N");
            };
            officefmt::SplitMode::Blocks(size)
        }
        other => {
            return usage_error(
                stderr,
                &format!("--by must be heading or blocks, got {other:?}"),
            );
        }
    };
    report_split(
        officefmt::split_docx(input, Path::new(&into), mode, overwrite),
        json,
        stdout,
        stderr,
    )
}

fn report_split(
    result: officefmt::OfficeResult<officefmt::SplitSummary>,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    match result {
        Ok(summary) => {
            if json {
                print_any_json(stdout, stderr, &summary)
            } else {
                let _ = writeln!(
                    stdout,
                    "split {} into {} part(s):",
                    summary.path,
                    summary.parts.len()
                );
                for part in &summary.parts {
                    if summary.format == "pptx" {
                        let _ = writeln!(
                            stdout,
                            "  {} ({} bytes, {} slide(s))",
                            part.path, part.bytes, part.slides
                        );
                    } else if summary.format == "xlsx" {
                        let _ = writeln!(
                            stdout,
                            "  {} ({} bytes, {} sheet(s))",
                            part.path, part.bytes, part.sheets
                        );
                    } else {
                        let _ = writeln!(
                            stdout,
                            "  {} ({} bytes, {} paragraph(s), {} table(s))",
                            part.path, part.bytes, part.paragraphs, part.tables
                        );
                    }
                }
                0
            }
        }
        Err(error) => report_error(stderr, &error),
    }
}

fn print_any_json<T: serde::Serialize>(
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    value: &T,
) -> i32 {
    match serde_json::to_value(value) {
        Ok(value) => crate::write_json(stdout, stderr, "office", &value),
        Err(error) => {
            let _ = writeln!(stderr, "h-agent office: encode report: {error}");
            1
        }
    }
}

fn read_spec(spec: &str) -> Result<String, OfficeError> {
    if spec == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|err| OfficeError::new(officefmt::CODE_OFFICE_IO, format!("stdin: {err}")))?;
        Ok(text)
    } else {
        fs::read_to_string(spec).map_err(|err| {
            OfficeError::new(officefmt::CODE_OFFICE_IO, format!("read {spec}: {err}"))
        })
    }
}

fn print_json(stdout: &mut dyn Write, stderr: &mut dyn Write, summary: &OfficeSummary) -> i32 {
    match serde_json::to_value(summary) {
        Ok(value) => crate::write_json(stdout, stderr, "office", &value),
        Err(error) => {
            let _ = writeln!(stderr, "h-agent office: encode report: {error}");
            1
        }
    }
}

fn print_human(stdout: &mut dyn Write, summary: &OfficeSummary) {
    let _ = writeln!(
        stdout,
        "{}: {} bytes, {}",
        summary.path, summary.bytes, summary.format
    );
    if !summary.paragraphs.is_empty() {
        let _ = writeln!(stdout, "paragraphs: {}", summary.paragraphs.len());
        for paragraph in &summary.paragraphs {
            let _ = writeln!(stdout, "  {paragraph}");
        }
    }
    if !summary.tables.is_empty() {
        let _ = writeln!(stdout, "tables: {}", summary.tables.len());
        for table in &summary.tables {
            let _ = writeln!(stdout, "  rows: {}", table.len());
        }
    }
    for sheet in &summary.sheets {
        let _ = writeln!(stdout, "sheet {}: {} rows", sheet.name, sheet.rows.len());
        for row in &sheet.rows {
            let _ = writeln!(stdout, "  {}", row.join("\t"));
        }
    }
    for slide in &summary.slides {
        let _ = writeln!(stdout, "slide {}: {}", slide.index, slide.text.join(" | "));
    }
}

pub(crate) fn usage_error(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(stderr, "h-agent office: {message}\n");
    let _ = stderr.write_all(USAGE.as_bytes());
    2
}

pub(crate) fn report_error(stderr: &mut dyn Write, error: &OfficeError) -> i32 {
    let _ = writeln!(stderr, "h-agent office: {}: {error}", error.code());
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_xlsx() -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("agent-office-cmd-{stamp}.xlsx"))
    }

    const SPEC: &str = r#"{"format":"xlsx","sheets":[
      {"name":"Budget","rows":[["Item","Cost"],["Hosting",120],["Domain",15],["Total","=SUM(B2:B3)"]]},
      {"name":"Notes","rows":[["Owner","Ada"]]}
    ]}"#;

    fn write_fixture(path: &str, spec_path: &str) {
        fs::write(spec_path, SPEC).expect("write spec");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "write".into(),
                path.into(),
                "--spec".into(),
                spec_path.into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "write failed: {}", String::from_utf8_lossy(&err));
    }

    #[test]
    fn read_sheet_selects_only_the_named_sheet_as_json() {
        let xlsx = temp_xlsx();
        let spec = xlsx.with_extension("json");
        let path = xlsx.to_string_lossy().into_owned();
        let spec_path = spec.to_string_lossy().into_owned();
        write_fixture(&path, &spec_path);

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "read".into(),
                path.clone(),
                "--sheet".into(),
                "Budget".into(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "read failed: {}", String::from_utf8_lossy(&err));
        let text = String::from_utf8_lossy(&out);
        let report: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        let sheets = report["sheets"].as_array().expect("sheets array");
        assert_eq!(sheets.len(), 1, "only one sheet should be selected");
        assert_eq!(sheets[0]["name"], "Budget");
        assert_eq!(sheets[0]["rows"].as_array().map(Vec::len), Some(4));

        let _ = fs::remove_file(&xlsx);
        let _ = fs::remove_file(&spec);
    }

    #[test]
    fn read_sheet_rejects_an_unknown_name_as_a_usage_error() {
        let xlsx = temp_xlsx();
        let spec = xlsx.with_extension("json");
        let path = xlsx.to_string_lossy().into_owned();
        let spec_path = spec.to_string_lossy().into_owned();
        write_fixture(&path, &spec_path);

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "read".into(),
                path,
                "--sheet".into(),
                "Missing".into(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 2);
        let message = String::from_utf8_lossy(&err);
        assert!(message.contains("no sheet named"), "{message}");

        let _ = fs::remove_file(&xlsx);
        let _ = fs::remove_file(&spec);
    }

    #[test]
    fn edit_replaces_text_in_place_and_reads_back() {
        let xlsx = temp_xlsx();
        let spec = xlsx.with_extension("json");
        let path = xlsx.to_string_lossy().into_owned();
        let spec_path = spec.to_string_lossy().into_owned();
        write_fixture(&path, &spec_path);

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "edit".into(),
                path.clone(),
                "--find".into(),
                "Hosting".into(),
                "--replace".into(),
                "Cloud".into(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "edit failed: {}", String::from_utf8_lossy(&err));
        let report: serde_json::Value = serde_json::from_slice(&out).expect("valid edit report");
        assert_eq!(report["replacements"], 1);
        assert_eq!(report["partsChanged"], 1);

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "read".into(),
                path.clone(),
                "--sheet".into(),
                "Budget".into(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "read failed: {}", String::from_utf8_lossy(&err));
        let report: serde_json::Value = serde_json::from_slice(&out).expect("valid read report");
        assert_eq!(report["sheets"][0]["rows"][1][0], "Cloud");

        let _ = fs::remove_file(&xlsx);
        let _ = fs::remove_file(&spec);
    }

    #[test]
    fn write_accepts_number_formats_and_refuses_a_bad_code_without_writing() {
        let xlsx = temp_xlsx();
        let spec = xlsx.with_extension("json");
        let path = xlsx.to_string_lossy().into_owned();
        let spec_path = spec.to_string_lossy().into_owned();

        fs::write(
            &spec,
            r##"{"format":"xlsx","sheets":[{"name":"S","rows":[["x"],[1250]],"header":true,"numberFormats":["#,##0.00"]}]}"##,
        )
        .expect("write good spec");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "write".into(),
                path.clone(),
                "--spec".into(),
                spec_path.clone(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "write failed: {}", String::from_utf8_lossy(&err));

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "read".into(),
                path.clone(),
                "--sheet".into(),
                "S".into(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "read failed: {}", String::from_utf8_lossy(&err));
        let report: serde_json::Value = serde_json::from_slice(&out).expect("valid read report");
        assert_eq!(report["sheets"][0]["rows"][1][0], "1250");

        let bad = xlsx.with_extension("bad.xlsx");
        let bad_path = bad.to_string_lossy().into_owned();
        fs::write(
            &spec,
            r#"{"format":"xlsx","sheets":[{"name":"S","rows":[[1]],"numberFormats":["0.00\u0007"]}]}"#,
        )
        .expect("write bad spec");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &["write".into(), bad_path.clone(), "--spec".into(), spec_path],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 1);
        let message = String::from_utf8_lossy(&err);
        assert!(message.contains("office_spec"), "{message}");
        assert!(message.contains("numberFormats"), "{message}");
        assert!(!bad.exists(), "a refused spec writes no file");

        let _ = fs::remove_file(&xlsx);
        let _ = fs::remove_file(&spec);
    }

    #[test]
    fn write_pptx_accepts_image_and_table_and_refuses_a_mixed_body() {
        let dir = temp_xlsx().with_extension("pptx-dir");
        fs::create_dir_all(&dir).expect("create temp dir");
        let png = dir.join("pic.png");
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&2u32.to_be_bytes());
        bytes.extend_from_slice(&1u32.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        fs::write(&png, bytes).expect("write png");
        let spec = dir.join("deck.json");
        fs::write(
            &spec,
            r#"{"format":"pptx","slides":[
                {"title":"Logo","image":{"path":"pic.png","widthCm":4,"alt":"mark"}},
                {"title":"Grid","table":{"rows":[["A","B"],["1","2"]]}}
            ]}"#,
        )
        .expect("write spec");
        let deck = dir.join("deck.pptx");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "write".into(),
                deck.to_string_lossy().into_owned(),
                "--spec".into(),
                spec.to_string_lossy().into_owned(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "write failed: {}", String::from_utf8_lossy(&err));
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "read".into(),
                deck.to_string_lossy().into_owned(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "read failed: {}", String::from_utf8_lossy(&err));
        let report: serde_json::Value = serde_json::from_slice(&out).expect("valid read report");
        assert_eq!(
            report["slides"][1]["text"],
            serde_json::json!(["Grid", "A", "B", "1", "2"])
        );

        let bad = dir.join("mixed.pptx");
        fs::write(
            &spec,
            r#"{"format":"pptx","slides":[{"title":"T","bullets":["a"],"table":{"rows":[["x"]]}}]}"#,
        )
        .expect("write bad spec");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "write".into(),
                bad.to_string_lossy().into_owned(),
                "--spec".into(),
                spec.to_string_lossy().into_owned(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 1);
        let message = String::from_utf8_lossy(&err);
        assert!(message.contains("office_spec"), "{message}");
        assert!(message.contains("not more than one"), "{message}");
        assert!(!bad.exists(), "a refused spec writes no file");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_docx_accepts_header_and_footer_and_refuses_them_on_xlsx() {
        let docx = temp_xlsx().with_extension("docx");
        let spec = docx.with_extension("json");
        let docx_path = docx.to_string_lossy().into_owned();
        let spec_path = spec.to_string_lossy().into_owned();
        fs::write(
            &spec,
            r#"{"format":"docx","blocks":[{"type":"paragraph","text":"Body"}],
                "header":"Report header","footer":"Page footer"}"#,
        )
        .expect("write docx spec");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "write".into(),
                docx_path.clone(),
                "--spec".into(),
                spec_path.clone(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "write failed: {}", String::from_utf8_lossy(&err));

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &["read".into(), docx_path, "--json".into()],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "read failed: {}", String::from_utf8_lossy(&err));
        let report: serde_json::Value = serde_json::from_slice(&out).expect("valid read report");
        assert_eq!(report["header"], "Report header");
        assert_eq!(report["footer"], "Page footer");

        let bad = temp_xlsx();
        let bad_path = bad.to_string_lossy().into_owned();
        fs::write(
            &spec,
            r#"{"format":"xlsx","sheets":[{"name":"S","rows":[["x"]]}],"header":"nope"}"#,
        )
        .expect("write bad spec");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &["write".into(), bad_path, "--spec".into(), spec_path],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 1);
        let message = String::from_utf8_lossy(&err);
        assert!(message.contains("office_spec"), "{message}");
        assert!(message.contains("docx only"), "{message}");
        assert!(!bad.exists(), "a refused spec writes no file");

        let _ = fs::remove_file(&docx);
        let _ = fs::remove_file(&spec);
    }

    #[test]
    fn write_docx_accepts_comments_and_refuses_them_without_targets() {
        let docx = temp_xlsx().with_extension("docx");
        let spec = docx.with_extension("json");
        let docx_path = docx.to_string_lossy().into_owned();
        let spec_path = spec.to_string_lossy().into_owned();
        fs::write(
            &spec,
            r#"{"format":"docx","blocks":[{"type":"heading","text":"Title","level":1},{"type":"paragraph","text":"Body"}],
                "comments":[{"text":"Check this","paragraph":1,"author":"Ada","initials":"A"}]}"#,
        )
        .expect("write docx comment spec");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "write".into(),
                docx_path.clone(),
                "--spec".into(),
                spec_path.clone(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "write failed: {}", String::from_utf8_lossy(&err));

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &["read".into(), docx_path.clone(), "--json".into()],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "read failed: {}", String::from_utf8_lossy(&err));
        let report: serde_json::Value = serde_json::from_slice(&out).expect("valid read report");
        assert_eq!(report["comments"][0]["id"], "0");
        assert_eq!(report["comments"][0]["text"], "Check this");
        assert_eq!(report["comments"][0]["author"], "Ada");
        assert_eq!(report["comments"][0]["initials"], "A");

        let bad = temp_xlsx().with_extension("docx");
        let bad_path = bad.to_string_lossy().into_owned();
        fs::write(
            &spec,
            r#"{"format":"docx","blocks":[{"type":"paragraph","text":"Only"}],"comments":[{"text":"note","paragraph":1}]}"#,
        )
        .expect("write bad comment spec");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &["write".into(), bad_path, "--spec".into(), spec_path],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 1);
        let message = String::from_utf8_lossy(&err);
        assert!(message.contains("office_spec"), "{message}");
        assert!(message.contains("targets paragraph"), "{message}");
        assert!(!bad.exists(), "a refused spec writes no file");

        let _ = fs::remove_file(&docx);
        let _ = fs::remove_file(&bad);
        let _ = fs::remove_file(&spec);
    }

    #[test]
    fn merge_and_split_cli_handle_json_and_existing_outputs() {
        let base = temp_xlsx().with_extension("docx");
        let second = temp_xlsx().with_extension("docx");
        let merged = temp_xlsx().with_extension("docx");
        let spec = temp_xlsx().with_extension("json");
        let spec_path = spec.to_string_lossy().into_owned();
        for (path, json) in [
            (
                &base,
                r#"{"format":"docx","blocks":[{"type":"heading","text":"A","level":1},{"type":"paragraph","text":"Alpha"},{"type":"heading","text":"B","level":1},{"type":"paragraph","text":"Beta"}]}"#,
            ),
            (
                &second,
                r#"{"format":"docx","blocks":[{"type":"heading","text":"C","level":1},{"type":"paragraph","text":"Gamma"}]}"#,
            ),
        ] {
            fs::write(&spec, json).expect("write docx spec");
            let mut out = Vec::new();
            let mut err = Vec::new();
            let code = run(
                &[
                    "write".into(),
                    path.to_string_lossy().into_owned(),
                    "--spec".into(),
                    spec_path.clone(),
                    "--json".into(),
                ],
                &mut out,
                &mut err,
            );
            assert_eq!(code, 0, "write failed: {}", String::from_utf8_lossy(&err));
        }

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "merge".into(),
                merged.to_string_lossy().into_owned(),
                base.to_string_lossy().into_owned(),
                second.to_string_lossy().into_owned(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "merge failed: {}", String::from_utf8_lossy(&err));
        let report: serde_json::Value = serde_json::from_slice(&out).expect("merge json");
        assert_eq!(report["inputs"], 2);
        assert_eq!(report["paragraphs"], 6);

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "merge".into(),
                merged.to_string_lossy().into_owned(),
                base.to_string_lossy().into_owned(),
                second.to_string_lossy().into_owned(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 1);
        assert!(String::from_utf8_lossy(&err).contains("office_exists"));

        let into = temp_xlsx().with_extension("parts");
        let into_string = into.to_string_lossy().into_owned();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "split".into(),
                merged.to_string_lossy().into_owned(),
                "--into".into(),
                into_string.clone(),
                "--by".into(),
                "heading".into(),
                "--level".into(),
                "1".into(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "split failed: {}", String::from_utf8_lossy(&err));
        let report: serde_json::Value = serde_json::from_slice(&out).expect("split json");
        assert_eq!(report["by"], "heading");
        assert_eq!(report["parts"].as_array().map(Vec::len), Some(3));
        let stem = merged.file_stem().unwrap().to_string_lossy().into_owned();
        assert!(into.join(format!("{stem}-01.docx")).exists());
        assert!(into.join(format!("{stem}-03.docx")).exists());

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "split".into(),
                merged.to_string_lossy().into_owned(),
                "--into".into(),
                into_string,
                "--by".into(),
                "heading".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 1);
        assert!(String::from_utf8_lossy(&err).contains("office_exists"));

        let _ = fs::remove_dir_all(&into);
        let _ = fs::remove_file(&merged);
        let _ = fs::remove_file(&base);
        let _ = fs::remove_file(&second);
        let _ = fs::remove_file(&spec);
    }

    fn temp_pptx() -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("agent-office-cmd-{stamp}.pptx"))
    }

    #[test]
    fn merge_cli_appends_pptx_slides_and_reports_slide_count() {
        let base = temp_pptx();
        let second = temp_pptx();
        let merged = temp_pptx();
        let spec = temp_pptx().with_extension("json");
        let spec_path = spec.to_string_lossy().into_owned();
        for (path, json) in [
            (&base, r#"{"format":"pptx","slides":[{"title":"Base"}]}"#),
            (
                &second,
                r#"{"format":"pptx","slides":[{"title":"One"},{"title":"Two"}]}"#,
            ),
        ] {
            fs::write(&spec, json).expect("write pptx spec");
            let mut out = Vec::new();
            let mut err = Vec::new();
            let code = run(
                &[
                    "write".into(),
                    path.to_string_lossy().into_owned(),
                    "--spec".into(),
                    spec_path.clone(),
                ],
                &mut out,
                &mut err,
            );
            assert_eq!(code, 0, "write failed: {}", String::from_utf8_lossy(&err));
        }
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "merge".into(),
                merged.to_string_lossy().into_owned(),
                base.to_string_lossy().into_owned(),
                second.to_string_lossy().into_owned(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "merge failed: {}", String::from_utf8_lossy(&err));
        let report: serde_json::Value = serde_json::from_slice(&out).expect("merge json");
        assert_eq!(report["format"], "pptx");
        assert_eq!(report["inputs"], 2);
        assert_eq!(report["slides"], 3);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "read".into(),
                merged.to_string_lossy().into_owned(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "read failed: {}", String::from_utf8_lossy(&err));
        let read: serde_json::Value = serde_json::from_slice(&out).expect("read json");
        let titles: Vec<&str> = read["slides"]
            .as_array()
            .expect("slides")
            .iter()
            .map(|slide| slide["text"][0].as_str().unwrap_or(""))
            .collect();
        assert_eq!(titles, vec!["Base", "One", "Two"]);
        let _ = fs::remove_file(&merged);
        let _ = fs::remove_file(&base);
        let _ = fs::remove_file(&second);
        let _ = fs::remove_file(&spec);
    }

    #[test]
    fn merge_cli_appends_xlsx_sheets_and_reports_sheet_count() {
        let base = temp_xlsx();
        let second = temp_xlsx();
        let merged = temp_xlsx();
        let spec = temp_xlsx().with_extension("json");
        let spec_path = spec.to_string_lossy().into_owned();
        for (path, json) in [
            (
                &base,
                r#"{"format":"xlsx","sheets":[{"name":"Data","rows":[["A"]]}]}"#,
            ),
            (
                &second,
                r#"{"format":"xlsx","sheets":[{"name":"Data","rows":[["B"]]},{"name":"Notes","rows":[["C"]]}]}"#,
            ),
        ] {
            fs::write(&spec, json).expect("write xlsx spec");
            let mut out = Vec::new();
            let mut err = Vec::new();
            let code = run(
                &[
                    "write".into(),
                    path.to_string_lossy().into_owned(),
                    "--spec".into(),
                    spec_path.clone(),
                ],
                &mut out,
                &mut err,
            );
            assert_eq!(code, 0, "write failed: {}", String::from_utf8_lossy(&err));
        }
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "merge".into(),
                merged.to_string_lossy().into_owned(),
                base.to_string_lossy().into_owned(),
                second.to_string_lossy().into_owned(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "merge failed: {}", String::from_utf8_lossy(&err));
        let report: serde_json::Value = serde_json::from_slice(&out).expect("merge json");
        assert_eq!(report["format"], "xlsx");
        assert_eq!(report["inputs"], 2);
        assert_eq!(report["sheets"], 3);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "read".into(),
                merged.to_string_lossy().into_owned(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "read failed: {}", String::from_utf8_lossy(&err));
        let report: serde_json::Value = serde_json::from_slice(&out).expect("read json");
        assert_eq!(report["sheets"][1]["name"], "Data (2)");
        assert_eq!(report["sheets"][1]["rows"][0][0], "B");
        let _ = fs::remove_file(&merged);
        let _ = fs::remove_file(&base);
        let _ = fs::remove_file(&second);
        let _ = fs::remove_file(&spec);
    }

    #[test]
    fn merge_and_split_cli_reject_bad_flag_combinations() {
        let docx = temp_xlsx().with_extension("docx");
        let spec = docx.with_extension("json");
        let docx_path = docx.to_string_lossy().into_owned();
        fs::write(
            &spec,
            r#"{"format":"docx","blocks":[{"type":"paragraph","text":"Only"}]}"#,
        )
        .expect("write docx spec");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "write".into(),
                docx_path.clone(),
                "--spec".into(),
                spec.to_string_lossy().into_owned(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0);
        let into = temp_xlsx().with_extension("parts");
        let into_string = into.to_string_lossy().into_owned();
        let cases: Vec<Vec<String>> = vec![
            vec!["merge".into(), docx_path.clone()],
            vec![
                "split".into(),
                docx_path.clone(),
                "--into".into(),
                into_string.clone(),
                "--by".into(),
                "heading".into(),
                "--blocks".into(),
                "2".into(),
            ],
            vec![
                "split".into(),
                docx_path.clone(),
                "--into".into(),
                into_string.clone(),
                "--by".into(),
                "blocks".into(),
            ],
            vec![
                "split".into(),
                docx_path,
                "--into".into(),
                into_string,
                "--by".into(),
                "blocks".into(),
                "--level".into(),
                "2".into(),
            ],
        ];
        for args in cases {
            let mut out = Vec::new();
            let mut err = Vec::new();
            let code = run(&args, &mut out, &mut err);
            assert_eq!(code, 2, "args {args:?}: {}", String::from_utf8_lossy(&err));
        }
        assert!(!into.exists());
        let _ = fs::remove_file(&docx);
        let _ = fs::remove_file(&spec);
    }

    #[test]
    fn split_pptx_defaults_to_one_slide_per_part_and_json_counts() {
        let deck = temp_xlsx().with_extension("pptx");
        let spec = deck.with_extension("json");
        let into = deck.with_extension("parts");
        let _ = fs::remove_dir_all(&into);
        fs::write(
            &spec,
            r#"{"format":"pptx","slides":[{"title":"One"},{"title":"Two"},{"title":"Three"}]}"#,
        )
        .expect("write pptx spec");
        let deck_text = deck.to_string_lossy().into_owned();
        let spec_text = spec.to_string_lossy().into_owned();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "write".into(),
                deck_text.clone(),
                "--spec".into(),
                spec_text.clone(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "write pptx: {}", String::from_utf8_lossy(&err));
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "split".into(),
                deck_text.clone(),
                "--into".into(),
                into.to_string_lossy().into_owned(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "split pptx: {}", String::from_utf8_lossy(&err));
        let report: serde_json::Value = serde_json::from_slice(&out).expect("split json");
        assert_eq!(report["format"], "pptx");
        assert_eq!(report["by"], "slides");
        assert_eq!(report["parts"].as_array().map(Vec::len), Some(3));
        assert_eq!(report["parts"][0]["slides"], 1);

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "split".into(),
                deck_text.clone(),
                "--into".into(),
                into.to_string_lossy().into_owned(),
                "--level".into(),
                "1".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 2, "level on pptx should be usage error");
        let _ = fs::remove_dir_all(&into);
        let _ = fs::remove_file(&deck);
        let _ = fs::remove_file(&spec);
    }

    #[test]
    fn split_xlsx_defaults_to_one_sheet_per_part_and_json_counts() {
        let book = temp_xlsx();
        let spec = book.with_extension("json");
        let into = book.with_extension("parts");
        let _ = fs::remove_dir_all(&into);
        fs::write(
            &spec,
            r#"{"format":"xlsx","sheets":[{"name":"Budget","rows":[["x"]]},{"name":"Notes","rows":[["y"]]},{"name":"Extra","rows":[["z"]]}]}"#,
        )
        .expect("write xlsx spec");
        let book_text = book.to_string_lossy().into_owned();
        let spec_text = spec.to_string_lossy().into_owned();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "write".into(),
                book_text.clone(),
                "--spec".into(),
                spec_text,
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "write xlsx: {}", String::from_utf8_lossy(&err));
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "split".into(),
                book_text.clone(),
                "--into".into(),
                into.to_string_lossy().into_owned(),
                "--json".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "split xlsx: {}", String::from_utf8_lossy(&err));
        let report: serde_json::Value = serde_json::from_slice(&out).expect("split json");
        assert_eq!(report["format"], "xlsx");
        assert_eq!(report["by"], "sheets");
        assert_eq!(report["parts"].as_array().map(Vec::len), Some(3));
        assert_eq!(report["parts"][0]["sheets"], 1);

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "split".into(),
                book_text,
                "--into".into(),
                into.to_string_lossy().into_owned(),
                "--level".into(),
                "1".into(),
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 2, "level on xlsx should be usage error");
        let _ = fs::remove_dir_all(&into);
        let _ = fs::remove_file(&book);
        let _ = fs::remove_file(&spec);
    }
}
