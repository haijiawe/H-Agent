//! `h-agent office convert`: batch conversion through a local LibreOffice.
//!
//! Native reading/writing never needs LibreOffice; conversion is the one
//! explicit external path. Inputs may be files or directories (scanned
//! recursively), outputs mirror directory structure under `--into`, and every
//! destination is checked before the first converter run so a collision or an
//! existing file cannot leave a half-converted tree.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use h_agent_tool::builtin::office::fmt as officefmt;
use h_agent_tool::builtin::office::OfficeError;
use serde::Serialize;

use crate::officeexternal::{
    clip, converter_text, missing_font_lines, output_files, run_soffice, scratch_profile,
    sha256_file,
};

const CODE_CONVERTER_MISSING: &str = "office_converter_missing";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetFormat {
    Pdf,
    Png,
    Docx,
    Odt,
    Xlsx,
    Ods,
    Pptx,
    Odp,
}

impl TargetFormat {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pdf" => Some(Self::Pdf),
            "png" => Some(Self::Png),
            "docx" => Some(Self::Docx),
            "odt" => Some(Self::Odt),
            "xlsx" => Some(Self::Xlsx),
            "ods" => Some(Self::Ods),
            "pptx" => Some(Self::Pptx),
            "odp" => Some(Self::Odp),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Png => "png",
            Self::Docx => "docx",
            Self::Odt => "odt",
            Self::Xlsx => "xlsx",
            Self::Ods => "ods",
            Self::Pptx => "pptx",
            Self::Odp => "odp",
        }
    }

    fn extension(self) -> &'static str {
        self.name()
    }

    /// LibreOffice's `--convert-to` argument. Plain names pick the default
    /// filter; Office formats name the explicit OOXML/ODF filter so a machine
    /// with several filters does not guess.
    fn filter(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Png => "png",
            Self::Docx => "docx:MS Word 2007 XML",
            Self::Odt => "odt:writer8",
            Self::Xlsx => "xlsx:Calc MS Excel 2007 XML",
            Self::Ods => "ods:calc8",
            Self::Pptx => "pptx:Impress MS PowerPoint 2007 XML",
            Self::Odp => "odp:impress8",
        }
    }

    fn accepts(self, family: Family) -> bool {
        match self {
            Self::Pdf | Self::Png => true,
            Self::Docx | Self::Odt => family == Family::Writer,
            Self::Xlsx | Self::Ods => family == Family::Calc,
            Self::Pptx | Self::Odp => family == Family::Impress,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Writer,
    Calc,
    Impress,
}

fn input_family(ext: &str) -> Option<Family> {
    match ext {
        "docx" | "odt" | "rtf" | "doc" | "txt" => Some(Family::Writer),
        "xlsx" | "ods" | "csv" | "xls" => Some(Family::Calc),
        "pptx" | "odp" | "ppt" => Some(Family::Impress),
        _ => None,
    }
}

/// Documents picked up while scanning a directory. Plain text and CSV are
/// accepted only when named explicitly, so pointing `convert` at a project
/// directory does not sweep up every README and data dump.
fn scanned_document(ext: &str) -> bool {
    matches!(
        ext,
        "docx" | "odt" | "rtf" | "doc" | "xlsx" | "ods" | "xls" | "pptx" | "odp" | "ppt"
    )
}

fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn unsupported(message: String) -> OfficeError {
    OfficeError::new(officefmt::CODE_OFFICE_UNSUPPORTED, message)
}

fn io_error(message: String) -> OfficeError {
    OfficeError::new(officefmt::CODE_OFFICE_IO, message)
}

fn exists_error(message: String) -> OfficeError {
    OfficeError::new(officefmt::CODE_OFFICE_EXISTS, message)
}

fn normalize_key(path: &Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let text = normalized.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PlanJob {
    input: PathBuf,
    output: PathBuf,
}

fn add_job(
    input: &Path,
    output: PathBuf,
    target: TargetFormat,
    jobs: &mut Vec<PlanJob>,
    seen_inputs: &mut Vec<PathBuf>,
) -> Result<(), OfficeError> {
    let ext = extension_of(input);
    let Some(family) = input_family(&ext) else {
        return Err(unsupported(format!(
            "convert: unsupported input {} (.{ext}); expected docx, odt, rtf, doc, txt, xlsx, ods, csv, xls, pptx, odp or ppt",
            input.display()
        )));
    };
    if !target.accepts(family) {
        return Err(unsupported(format!(
            "convert: cannot convert {} (.{ext}) to {}; target {} needs a {} document",
            input.display(),
            target.name(),
            target.name(),
            match target {
                TargetFormat::Docx | TargetFormat::Odt => "Writer",
                TargetFormat::Xlsx | TargetFormat::Ods => "Calc",
                _ => "Impress",
            }
        )));
    }
    let canonical = input.canonicalize().unwrap_or_else(|_| input.to_path_buf());
    if seen_inputs.contains(&canonical) {
        return Ok(());
    }
    seen_inputs.push(canonical);
    jobs.push(PlanJob {
        input: input.to_path_buf(),
        output,
    });
    Ok(())
}

fn collect_directory(
    dir: &Path,
    relative: &Path,
    into: &Path,
    target: TargetFormat,
    into_canonical: Option<&Path>,
    jobs: &mut Vec<PlanJob>,
    seen_inputs: &mut Vec<PathBuf>,
) -> Result<(), OfficeError> {
    let mut entries = fs::read_dir(dir)
        .map_err(|error| io_error(format!("read directory {}: {error}", dir.display())))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| io_error(format!("read directory {}: {error}", dir.display())))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| io_error(format!("stat {}: {error}", path.display())))?;
        if file_type.is_symlink() {
            continue;
        }
        if let Some(out_root) = into_canonical {
            if path
                .canonicalize()
                .is_ok_and(|candidate| candidate.starts_with(out_root))
            {
                continue;
            }
        }
        let name = entry.file_name();
        if file_type.is_dir() {
            collect_directory(
                &path,
                &relative.join(&name),
                into,
                target,
                into_canonical,
                jobs,
                seen_inputs,
            )?;
        } else if file_type.is_file() && scanned_document(&extension_of(&path)) {
            let output = into
                .join(relative)
                .join(&name)
                .with_extension(target.extension());
            add_job(&path, output, target, jobs, seen_inputs)?;
        }
    }
    Ok(())
}

fn plan_jobs(
    inputs: &[String],
    into: &Path,
    target: TargetFormat,
    overwrite: bool,
) -> Result<Vec<PlanJob>, OfficeError> {
    let into_canonical = into.canonicalize().ok();
    let mut jobs: Vec<PlanJob> = Vec::new();
    let mut seen_inputs: Vec<PathBuf> = Vec::new();
    for raw in inputs {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(io_error(
                "convert: input path must not be empty".to_string(),
            ));
        }
        let path = PathBuf::from(raw);
        let metadata = fs::metadata(&path).map_err(|error| {
            io_error(format!("convert: cannot read {}: {error}", path.display()))
        })?;
        if metadata.is_dir() {
            let base = path
                .file_name()
                .map(PathBuf::from)
                .unwrap_or_else(PathBuf::new);
            collect_directory(
                &path,
                &base,
                into,
                target,
                into_canonical.as_deref(),
                &mut jobs,
                &mut seen_inputs,
            )?;
        } else if metadata.is_file() {
            let Some(name) = path.file_name() else {
                return Err(unsupported(format!(
                    "convert: input {} has no file name",
                    path.display()
                )));
            };
            let output = into.join(name).with_extension(target.extension());
            add_job(&path, output, target, &mut jobs, &mut seen_inputs)?;
        } else {
            return Err(unsupported(format!(
                "convert: input {} is neither a file nor a directory",
                path.display()
            )));
        }
    }
    if jobs.is_empty() {
        return Err(unsupported(
            "convert: no convertible documents were found in the given inputs".to_string(),
        ));
    }
    let mut seen_outputs: Vec<PathBuf> = Vec::new();
    for job in &jobs {
        let output_key = normalize_key(&job.output);
        if seen_outputs
            .iter()
            .any(|existing| normalize_key(existing) == output_key)
        {
            return Err(exists_error(format!(
                "convert: more than one input maps to {}; rename inputs or convert them separately",
                job.output.display()
            )));
        }
        seen_outputs.push(job.output.clone());
        if job.output.exists() {
            if let (Ok(input), Ok(output)) = (job.input.canonicalize(), job.output.canonicalize()) {
                if input == output {
                    return Err(unsupported(format!(
                        "convert: input and output are the same file {}; choose a different --into directory or target",
                        job.input.display()
                    )));
                }
            }
            if !overwrite {
                return Err(exists_error(format!(
                    "{} already exists; pass --overwrite to replace it",
                    job.output.display()
                )));
            }
        }
    }
    Ok(jobs)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ConvertedJob {
    input: String,
    output: String,
    bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct FailedJob {
    input: String,
    error: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ConvertReport {
    to: String,
    into: String,
    converter: &'static str,
    total: usize,
    converted: Vec<ConvertedJob>,
    failed: Vec<FailedJob>,
    missing_fonts: Vec<String>,
}

fn convert_one_inner<F>(
    scratch: &Path,
    job: &PlanJob,
    target: TargetFormat,
    run: &F,
) -> std::result::Result<(u64, Vec<String>), String>
where
    F: Fn(&Path, &str, &Path, &Path) -> std::result::Result<h_agent_exec::Result, String>,
{
    let out_scratch = scratch.join("out");
    let profile = scratch.join("profile");
    fs::create_dir_all(&out_scratch)
        .map_err(|error| format!("create {}: {error}", out_scratch.display()))?;
    let before = sha256_file(&job.input)?;
    let outcome = run(&profile, target.filter(), &job.input, &out_scratch)?;
    let diagnostics = converter_text(&outcome);
    let missing = missing_font_lines(&diagnostics);
    let after = sha256_file(&job.input).unwrap_or_default();
    if after != before {
        return Err(format!(
            "input file {} changed during conversion; output is not trusted",
            job.input.display()
        ));
    }
    let produced_files = output_files(&out_scratch);
    let produced = produced_files
        .iter()
        .find(|path| extension_of(path) == target.extension())
        .cloned();
    let Some(produced) = produced else {
        return Err(format!(
            "LibreOffice exited with {} and produced {} output file(s), none named .{}: {}",
            outcome.exit_code,
            produced_files.len(),
            target.extension(),
            clip(diagnostics.trim(), 600)
        ));
    };
    if outcome.exit_code != 0 {
        return Err(format!(
            "LibreOffice exited with {}: {}",
            outcome.exit_code,
            clip(diagnostics.trim(), 600)
        ));
    }
    if let Some(parent) = job.output.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("create {}: {error}", parent.display()))?;
        }
    }
    fs::copy(&produced, &job.output).map_err(|error| {
        format!(
            "copy {} to {}: {error}",
            produced.display(),
            job.output.display()
        )
    })?;
    let bytes = fs::metadata(&job.output)
        .map(|meta| meta.len())
        .unwrap_or(0);
    Ok((bytes, missing))
}

fn convert_one<F>(
    job: &PlanJob,
    target: TargetFormat,
    run: &F,
) -> std::result::Result<(u64, Vec<String>), String>
where
    F: Fn(&Path, &str, &Path, &Path) -> std::result::Result<h_agent_exec::Result, String>,
{
    let scratch = scratch_profile("convert");
    let result = convert_one_inner(&scratch, job, target, run);
    let _ = fs::remove_dir_all(&scratch);
    result
}

fn execute_jobs<F>(jobs: &[PlanJob], target: TargetFormat, into: &Path, run: &F) -> ConvertReport
where
    F: Fn(&Path, &str, &Path, &Path) -> std::result::Result<h_agent_exec::Result, String>,
{
    let mut report = ConvertReport {
        to: target.name().to_string(),
        into: into.to_string_lossy().into_owned(),
        converter: "LibreOffice",
        total: jobs.len(),
        converted: Vec::new(),
        failed: Vec::new(),
        missing_fonts: Vec::new(),
    };
    for job in jobs {
        let input = job.input.to_string_lossy().into_owned();
        match convert_one(job, target, run) {
            Ok((bytes, missing)) => {
                for line in missing {
                    if !report.missing_fonts.contains(&line) {
                        report.missing_fonts.push(line);
                    }
                }
                report.converted.push(ConvertedJob {
                    input,
                    output: job.output.to_string_lossy().into_owned(),
                    bytes,
                });
            }
            Err(error) => report.failed.push(FailedJob { input, error }),
        }
    }
    report
}

fn print_report_json(
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    report: &ConvertReport,
) -> i32 {
    match serde_json::to_value(report) {
        Ok(value) => crate::write_json(stdout, stderr, "office", &value),
        Err(error) => {
            let _ = writeln!(stderr, "h-agent office: convert: encode report: {error}");
            1
        }
    }
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let mut inputs: Vec<String> = Vec::new();
    let mut to: Option<String> = None;
    let mut into: Option<String> = None;
    let mut overwrite = false;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        match flag {
            "--json" => json = true,
            "--overwrite" => overwrite = true,
            "--to" | "--into" => {
                let Some(value) = args.get(index + 1) else {
                    return crate::officecmd::usage_error(stderr, &format!("{flag} needs a value"));
                };
                if value.starts_with('-') {
                    return crate::officecmd::usage_error(stderr, &format!("{flag} needs a value"));
                }
                match flag {
                    "--to" => to = Some(value.clone()),
                    _ => into = Some(value.clone()),
                }
                index += 1;
            }
            "-h" | "-help" | "--help" => {
                let _ = stdout.write_all(crate::officecmd::USAGE.as_bytes());
                return 0;
            }
            value if value.starts_with('-') => {
                return crate::officecmd::usage_error(stderr, &format!("unknown flag {value:?}"));
            }
            value => inputs.push(value.to_string()),
        }
        index += 1;
    }
    let Some(to) = to else {
        return crate::officecmd::usage_error(stderr, "convert needs --to <format>");
    };
    let Some(into) = into else {
        return crate::officecmd::usage_error(stderr, "convert needs --into <dir>");
    };
    if inputs.is_empty() {
        return crate::officecmd::usage_error(
            stderr,
            "convert needs at least one input file or directory",
        );
    }
    let Some(target) = TargetFormat::parse(&to) else {
        return crate::officecmd::usage_error(
            stderr,
            &format!("--to must be pdf, png, docx, odt, xlsx, ods, pptx or odp, got {to:?}"),
        );
    };
    let into_path = PathBuf::from(&into);
    let jobs = match plan_jobs(&inputs, &into_path, target, overwrite) {
        Ok(jobs) => jobs,
        Err(error) => return crate::officecmd::report_error(stderr, &error),
    };
    let Some(program) = crate::office::find_soffice() else {
        let error = OfficeError::new(
            CODE_CONVERTER_MISSING,
            "LibreOffice (soffice) is not installed or did not answer --version; native office_read/office_write/edit/merge/split still work, but convert needs LibreOffice",
        );
        return crate::officecmd::report_error(stderr, &error);
    };
    let run_office = |profile: &Path,
                      filter: &str,
                      input: &Path,
                      out_dir: &Path|
     -> std::result::Result<h_agent_exec::Result, String> {
        run_soffice(
            &program,
            profile,
            &[
                "--convert-to".to_string(),
                filter.to_string(),
                input.to_string_lossy().into_owned(),
            ],
            out_dir,
        )
    };
    let report = execute_jobs(&jobs, target, &into_path, &run_office);
    if json {
        return print_report_json(stdout, stderr, &report);
    }
    for item in &report.converted {
        let _ = writeln!(
            stdout,
            "converted {} -> {} ({} bytes)",
            item.input, item.output, item.bytes
        );
    }
    for item in &report.failed {
        let _ = writeln!(stderr, "failed {}: {}", item.input, item.error);
    }
    if !report.missing_fonts.is_empty() {
        let _ = writeln!(
            stderr,
            "missing fonts reported by LibreOffice: {}",
            report.missing_fonts.join("; ")
        );
    }
    let _ = writeln!(
        stdout,
        "converted {}/{} file(s) to {}",
        report.converted.len(),
        report.total,
        report.to
    );
    if report.failed.is_empty() {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    static NEXT_TEST: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "agent-office-convert-{tag}-{stamp}-{}",
            NEXT_TEST.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn exec_result(exit_code: i32, stdout: &str, stderr: &str) -> h_agent_exec::Result {
        h_agent_exec::Result {
            exit_code,
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
            duration: Duration::ZERO,
            truncated: false,
            cancelled: false,
        }
    }

    #[test]
    fn target_formats_map_to_filters_and_input_families() {
        assert_eq!(TargetFormat::parse("PDF"), Some(TargetFormat::Pdf));
        assert_eq!(
            TargetFormat::parse("odt").map(TargetFormat::filter),
            Some("odt:writer8")
        );
        assert_eq!(
            TargetFormat::parse("xlsx").map(TargetFormat::filter),
            Some("xlsx:Calc MS Excel 2007 XML")
        );
        assert_eq!(TargetFormat::parse("pages"), None);
        assert!(TargetFormat::Pdf.accepts(Family::Impress));
        assert!(TargetFormat::Png.accepts(Family::Calc));
        assert!(TargetFormat::Odt.accepts(Family::Writer));
        assert!(!TargetFormat::Odt.accepts(Family::Calc));
        assert!(TargetFormat::Ods.accepts(Family::Calc));
        assert!(TargetFormat::Pptx.accepts(Family::Impress));
        assert!(scanned_document("docx"));
        assert!(!scanned_document("txt"));
        assert!(!scanned_document("csv"));
    }

    #[test]
    fn plan_jobs_walks_directories_mirrors_relative_paths_and_skips_txt() {
        let root = temp_dir("plan");
        let docs = root.join("docs");
        let nested = docs.join("sub");
        fs::create_dir_all(&nested).expect("nested");
        fs::write(docs.join("a.docx"), "a").expect("a");
        fs::write(docs.join("README.txt"), "text").expect("readme");
        fs::write(docs.join("data.csv"), "a,b").expect("csv");
        fs::write(nested.join("b.odt"), "b").expect("b");
        fs::write(nested.join("image.png"), "png").expect("png");
        let out = root.join("out");
        let jobs = plan_jobs(
            &[docs.to_string_lossy().into_owned()],
            &out,
            TargetFormat::Pdf,
            false,
        )
        .expect("plan");
        assert_eq!(jobs.len(), 2, "{jobs:?}");
        assert_eq!(jobs[0].output, out.join("docs").join("a.pdf"));
        assert_eq!(jobs[1].output, out.join("docs").join("sub").join("b.pdf"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn plan_jobs_refuses_collisions_existing_outputs_and_incompatible_targets() {
        let root = temp_dir("plan-errors");
        let docx = root.join("a.docx");
        let odt = root.join("a.odt");
        let xlsx = root.join("sheet.xlsx");
        fs::write(&docx, "docx").expect("docx");
        fs::write(&odt, "odt").expect("odt");
        fs::write(&xlsx, "xlsx").expect("xlsx");
        let out = root.join("out");
        let collision = plan_jobs(
            &[
                docx.to_string_lossy().into_owned(),
                odt.to_string_lossy().into_owned(),
            ],
            &out,
            TargetFormat::Pdf,
            false,
        )
        .expect_err("collision");
        assert_eq!(collision.code(), officefmt::CODE_OFFICE_EXISTS);
        let incompatible = plan_jobs(
            &[xlsx.to_string_lossy().into_owned()],
            &out,
            TargetFormat::Odt,
            false,
        )
        .expect_err("incompatible");
        assert_eq!(incompatible.code(), officefmt::CODE_OFFICE_UNSUPPORTED);
        fs::create_dir_all(&out).expect("out");
        fs::write(out.join("a.pdf"), "old").expect("existing");
        let exists = plan_jobs(
            &[docx.to_string_lossy().into_owned()],
            &out,
            TargetFormat::Pdf,
            false,
        )
        .expect_err("exists");
        assert_eq!(exists.code(), officefmt::CODE_OFFICE_EXISTS);
        let jobs = plan_jobs(
            &[docx.to_string_lossy().into_owned()],
            &out,
            TargetFormat::Pdf,
            true,
        )
        .expect("overwrite allowed");
        assert_eq!(jobs.len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn plan_jobs_skips_the_output_directory_and_same_file_conversion() {
        let root = temp_dir("plan-self");
        let docs = root.join("docs");
        fs::create_dir_all(&docs).expect("docs");
        let input = docs.join("a.docx");
        fs::write(&input, "docx").expect("docx");
        let out = docs.join("out");
        fs::create_dir_all(&out).expect("out");
        fs::write(out.join("old.docx"), "old").expect("old");
        let jobs = plan_jobs(
            &[docs.to_string_lossy().into_owned()],
            &out,
            TargetFormat::Docx,
            true,
        )
        .expect("plan");
        assert_eq!(jobs.len(), 1, "{jobs:?}");
        assert_eq!(jobs[0].output, out.join("docs").join("a.docx"));
        let same = plan_jobs(
            &[input.to_string_lossy().into_owned()],
            &docs,
            TargetFormat::Docx,
            true,
        )
        .expect_err("same file");
        assert_eq!(same.code(), officefmt::CODE_OFFICE_UNSUPPORTED);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn execute_jobs_copies_fake_outputs_keeps_inputs_and_continues_after_failure() {
        let root = temp_dir("execute");
        let good = root.join("good.docx");
        let bad = root.join("bad.docx");
        fs::write(&good, "original-good").expect("good");
        fs::write(&bad, "original-bad").expect("bad");
        let out = root.join("out");
        let jobs = vec![
            PlanJob {
                input: good.clone(),
                output: out.join("good.pdf"),
            },
            PlanJob {
                input: bad.clone(),
                output: out.join("bad.pdf"),
            },
        ];
        let report = execute_jobs(
            &jobs,
            TargetFormat::Pdf,
            &out,
            &|_profile, filter, input, dir| {
                if input == bad {
                    return Ok(exec_result(1, "", "conversion failed"));
                }
                assert_eq!(filter, "pdf");
                let stem = input.file_stem().and_then(|v| v.to_str()).unwrap_or("out");
                fs::write(dir.join(format!("{stem}.pdf")), b"%PDF-fake").expect("fake output");
                Ok(exec_result(
                    0,
                    "",
                    "Warning: The following fonts are missing: Demo Sans\n",
                ))
            },
        );
        assert_eq!(report.total, 2);
        assert_eq!(report.converted.len(), 1);
        assert_eq!(report.failed.len(), 1);
        assert!(report.converted[0].output.ends_with("good.pdf"));
        assert_eq!(
            fs::read(out.join("good.pdf")).expect("copied"),
            b"%PDF-fake"
        );
        assert_eq!(fs::read(&good).expect("input"), b"original-good");
        assert_eq!(fs::read(&bad).expect("input"), b"original-bad");
        assert!(!out.join("bad.pdf").exists());
        assert!(
            report
                .missing_fonts
                .iter()
                .any(|line| line.contains("Demo Sans")),
            "{:?}",
            report.missing_fonts
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn execute_jobs_refuses_outputs_when_the_input_changed() {
        let root = temp_dir("changed");
        let input = root.join("a.docx");
        fs::write(&input, "before").expect("input");
        let out = root.join("out");
        let jobs = vec![PlanJob {
            input: input.clone(),
            output: out.join("a.pdf"),
        }];
        let report = execute_jobs(
            &jobs,
            TargetFormat::Pdf,
            &out,
            &|_profile, _filter, input, dir| {
                fs::write(input, "after").expect("mutate input");
                fs::write(dir.join("a.pdf"), b"%PDF-fake").expect("fake output");
                Ok(exec_result(0, "", ""))
            },
        );
        assert_eq!(report.converted.len(), 0);
        assert_eq!(report.failed.len(), 1);
        assert!(report.failed[0].error.contains("changed during conversion"));
        assert!(!out.join("a.pdf").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cli_rejects_bad_flags_and_bad_requests() {
        let root = temp_dir("cli");
        let docx = root.join("a.docx");
        fs::write(&docx, "docx").expect("docx");
        let docx_arg = docx.to_string_lossy().into_owned();
        let into_arg = root.join("out").to_string_lossy().into_owned();
        let cases: Vec<Vec<String>> = vec![
            vec!["convert".into()],
            vec!["convert".into(), docx_arg.clone()],
            vec![
                "convert".into(),
                docx_arg.clone(),
                "--to".into(),
                "pdf".into(),
            ],
            vec![
                "convert".into(),
                docx_arg.clone(),
                "--into".into(),
                into_arg.clone(),
            ],
            vec![
                "convert".into(),
                docx_arg.clone(),
                "--to".into(),
                "pages".into(),
                "--into".into(),
                into_arg.clone(),
            ],
            vec![
                "convert".into(),
                docx_arg.clone(),
                "--to".into(),
                "pdf".into(),
                "--into".into(),
                into_arg.clone(),
                "--unknown".into(),
            ],
        ];
        for args in cases {
            let mut out = Vec::new();
            let mut err = Vec::new();
            let code = crate::officecmd::run(&args, &mut out, &mut err);
            assert_eq!(
                code,
                2,
                "args {args:?} stderr {}",
                String::from_utf8_lossy(&err)
            );
        }
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = crate::officecmd::run(
            &[
                "convert".into(),
                root.join("missing.docx").to_string_lossy().into_owned(),
                "--to".into(),
                "pdf".into(),
                "--into".into(),
                into_arg,
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(code, 1);
        assert!(String::from_utf8_lossy(&err).contains("office_io"));
        let _ = fs::remove_dir_all(&root);
    }
}
