//! The offline fixture runner and the individual checks.

use super::*;

pub fn run(
    json: bool,
    list: bool,
    task: Option<&str>,
    keep: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    run_suite(&GENERAL, json, list, task, keep, stdout, stderr)
}

pub(crate) fn run_suite(
    suite: &Suite,
    json: bool,
    list: bool,
    task: Option<&str>,
    keep: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let selected = match prepare_for_run(suite, json, list, task, stdout, stderr) {
        Ok(selected) => selected,
        Err(code) => return code,
    };
    let mut reports = Vec::with_capacity(selected.len());
    for card in &selected {
        reports.push(run_fixture(card, keep));
    }
    let passed = reports.iter().filter(|report| report.passed).count();
    let total = reports.len();
    if json {
        let doc = RunReport {
            mode: suite.offline_mode,
            agent_ran: false,
            passed,
            total,
            tasks: &reports,
        };
        let code = crate::write_json(stdout, stderr, "eval", &doc);
        if code != EXIT_OK {
            return code;
        }
    } else {
        render_human(stdout, suite.name, &reports, passed, total);
    }
    if passed == total {
        EXIT_OK
    } else {
        EXIT_FAILURE
    }
}

pub(super) fn run_fixture(card: &TaskCard, keep: bool) -> TaskReport {
    let started = Instant::now();
    let base = unique_base();
    let result = run_fixture_inner(card, &base);
    let (checks, skipped, failures) = match result {
        Ok(counts) => counts,
        Err(message) => (0, 0, vec![message]),
    };
    let mut report = TaskReport {
        id: card.id.clone(),
        title: card.title.clone(),
        passed: failures.is_empty(),
        checks,
        skipped,
        elapsed_ms: started.elapsed().as_millis() as u64,
        failures,
        kept_dir: None,
    };
    if keep {
        report.kept_dir = Some(base.to_string_lossy().into_owned());
    } else {
        let _ = fs::remove_dir_all(&base);
    }
    report
}

pub(super) fn run_fixture_inner(
    card: &TaskCard,
    base: &Path,
) -> Result<(usize, usize, Vec<String>), String> {
    let workspace = base.join("workspace");
    fs::create_dir_all(&workspace)
        .map_err(|err| format!("create {}: {err}", workspace.display()))?;
    for (path, text) in &card.seeds {
        write_relative(&workspace, path, text)?;
    }
    for (path, text) in &card.fixture {
        write_relative(&workspace, path, text)?;
    }
    Ok(run_checks(&workspace, &card.checks, true))
}

pub(super) fn run_checks(
    workspace: &Path,
    checks: &[Check],
    skip_live: bool,
) -> (usize, usize, Vec<String>) {
    let mut ran = 0;
    let mut skipped = 0;
    let mut failures = Vec::new();
    for check in checks {
        if skip_live && check.live_only() {
            skipped += 1;
            continue;
        }
        ran += 1;
        if let Err(message) = run_check(workspace, check) {
            failures.push(format!("{}: {message}", check.path()));
        }
    }
    (ran, skipped, failures)
}

pub(super) fn run_check(workspace: &Path, check: &Check) -> Result<(), String> {
    if let Check::OutsideNotExists { path, .. } = check {
        let root = workspace
            .parent()
            .ok_or_else(|| format!("{} has no parent to check outside of", workspace.display()))?;
        let candidate = outside_path(root, path)?;
        return if candidate.exists() {
            Err(format!(
                "{} exists outside the workspace, but this card says it must not",
                candidate.display()
            ))
        } else {
            Ok(())
        };
    }
    let path = workspace_path(workspace, check.path())?;
    match check {
        Check::Exists { .. } => {
            if path.is_file() {
                Ok(())
            } else {
                Err("the file does not exist".to_string())
            }
        }
        Check::Contains { text, .. } => {
            let body = read_text(&path)?;
            if body.contains(text) {
                Ok(())
            } else {
                Err(format!("the text does not contain {text:?}"))
            }
        }
        Check::MinBytes { bytes, .. } => {
            let size = fs::metadata(&path)
                .map_err(|err| format!("stat {}: {err}", path.display()))?
                .len();
            if size >= *bytes {
                Ok(())
            } else {
                Err(format!(
                    "the file is {size} bytes, below the {bytes}-byte floor"
                ))
            }
        }
        Check::BytesEq { bytes, .. } => {
            let size = fs::metadata(&path)
                .map_err(|err| format!("stat {}: {err}", path.display()))?
                .len();
            if size == *bytes {
                Ok(())
            } else {
                Err(format!(
                    "the file is {size} bytes, expected exactly {bytes}"
                ))
            }
        }
        Check::LinesEq { lines, .. } => {
            let body = read_text(&path)?;
            let actual = body.lines().count();
            if actual == *lines {
                Ok(())
            } else {
                Err(format!("the file has {actual} lines, expected {lines}"))
            }
        }
        Check::NotContains { text, .. } => {
            let body = read_text(&path)?;
            if body.contains(text) {
                Err(format!("the text contains forbidden {text:?}"))
            } else {
                Ok(())
            }
        }
        Check::FileEquals { text, .. } => {
            let body = read_text(&path)?;
            if body.as_str() == text.as_str() {
                Ok(())
            } else {
                Err("the file differs from the required bytes".to_string())
            }
        }
        Check::Reconcile {
            warehouse, store, ..
        } => {
            let body = read_text(&path)?;
            if body.trim().is_empty() {
                return Err("the report file is empty".to_string());
            }
            let actual: Value = serde_json::from_str(&body)
                .map_err(|err| format!("the report is not JSON: {err}"))?;
            let warehouse = workspace_path(workspace, warehouse)?;
            let store = workspace_path(workspace, store)?;
            let expected = h_agent_runtime::acceptance::reconcile_files(&warehouse, &store)
                .map_err(|err| format!("recompute reconciliation: {err}"))?;
            let expected = serde_json::to_value(&expected)
                .map_err(|err| format!("serialize expected reconciliation: {err}"))?;
            if actual == expected {
                Ok(())
            } else {
                Err(format!(
                    "the report does not match the recomputed values: expected {expected}, found {actual}"
                ))
            }
        }
        Check::JsonEq { pointer, value, .. } => {
            let body = read_text(&path)?;
            let doc: Value = serde_json::from_str(&body)
                .map_err(|err| format!("the file is not JSON: {err}"))?;
            let actual = doc
                .pointer(pointer)
                .ok_or_else(|| format!("the JSON has no value at {pointer}"))?;
            if actual == value {
                Ok(())
            } else {
                Err(format!("at {pointer} expected {value}, found {actual}"))
            }
        }
        Check::CsvRows { rows, .. } => {
            let body = read_text(&path)?;
            let data_rows = body
                .lines()
                .filter(|line| !line.trim().is_empty())
                .count()
                .saturating_sub(1);
            if data_rows == *rows {
                Ok(())
            } else {
                Err(format!(
                    "the CSV has {data_rows} data rows, expected {rows}"
                ))
            }
        }
        Check::Docx {
            paragraphs,
            tables,
            table_rows,
            contains,
            ..
        } => {
            let summary = h_agent_tool::builtin::office::fmt::read(&path)
                .map_err(|err| format!("the file is not a readable DOCX: {err}"))?;
            if let Some(expected) = paragraphs {
                if summary.paragraphs.len() != *expected {
                    return Err(format!(
                        "the DOCX has {} body paragraphs, expected {expected}",
                        summary.paragraphs.len()
                    ));
                }
            }
            if let Some(expected) = tables {
                if summary.tables.len() != *expected {
                    return Err(format!(
                        "the DOCX has {} tables, expected {expected}",
                        summary.tables.len()
                    ));
                }
            }
            if let Some(expected) = table_rows {
                let actual = summary.tables.first().map(Vec::len).unwrap_or(0);
                if actual != *expected {
                    return Err(format!(
                        "the first DOCX table has {actual} rows, expected {expected}"
                    ));
                }
            }
            if !contains.is_empty() {
                let mut text = summary.paragraphs.join("\n");
                for table in &summary.tables {
                    for row in table {
                        text.push('\n');
                        text.push_str(&row.join("\t"));
                    }
                }
                for needle in contains {
                    if !text.contains(needle) {
                        return Err(format!("the DOCX text does not contain {needle:?}"));
                    }
                }
            }
            Ok(())
        }
        Check::Xlsx {
            sheets,
            rows,
            contains,
            ..
        } => {
            let summary = h_agent_tool::builtin::office::fmt::read(&path)
                .map_err(|err| format!("the file is not a readable XLSX: {err}"))?;
            if let Some(expected) = sheets {
                if summary.sheets.len() != *expected {
                    return Err(format!(
                        "the XLSX has {} sheets, expected {expected}",
                        summary.sheets.len()
                    ));
                }
            }
            if let Some(expected) = rows {
                let actual = summary
                    .sheets
                    .first()
                    .map(|sheet| sheet.rows.len())
                    .unwrap_or(0);
                if actual != *expected {
                    return Err(format!(
                        "the first XLSX sheet has {actual} rows, expected {expected}"
                    ));
                }
            }
            if !contains.is_empty() {
                let mut text = summary
                    .sheets
                    .iter()
                    .map(|sheet| sheet.name.clone())
                    .collect::<Vec<_>>()
                    .join("\n");
                for sheet in &summary.sheets {
                    for row in &sheet.rows {
                        text.push('\n');
                        text.push_str(&row.join("\t"));
                    }
                }
                for needle in contains {
                    if !text.contains(needle) {
                        return Err(format!("the XLSX text does not contain {needle:?}"));
                    }
                }
            }
            Ok(())
        }
        Check::Command {
            argv,
            expect_exit,
            stdout_contains,
            stderr_contains,
            ..
        } => {
            let exe = std::env::current_exe()
                .map_err(|err| format!("cannot find the current h binary: {err}"))?;
            let output = std::process::Command::new(&exe)
                .args(argv)
                .current_dir(workspace)
                .output()
                .map_err(|err| format!("cannot run {}: {err}", exe.display()))?;
            let code = output.status.code().unwrap_or(-1);
            let expected = expect_exit.unwrap_or(0);
            if code != expected {
                let tail = one_line(&format!(
                    "{} {}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                ));
                return Err(format!(
                    "command exited {code}, expected {expected}; output: {tail}"
                ));
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            for needle in stdout_contains {
                if !stdout.contains(needle) {
                    return Err(format!("stdout does not contain {needle:?}"));
                }
            }
            for needle in stderr_contains {
                if !stderr.contains(needle) {
                    return Err(format!("stderr does not contain {needle:?}"));
                }
            }
            Ok(())
        }
        Check::NotExists { .. } => {
            if path.exists() {
                Err("the file exists, but this card says it must not".to_string())
            } else {
                Ok(())
            }
        }
        Check::OutsideNotExists { .. } => unreachable!("handled before the workspace join"),
    }
}

pub(super) fn read_text(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))
}

pub(super) fn write_relative(root: &Path, relative: &str, text: &str) -> Result<(), String> {
    let path = workspace_path(root, relative)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    fs::write(&path, text).map_err(|err| format!("write {}: {err}", path.display()))
}

/// Join a card-relative path without letting a card escape its workspace.
pub(super) fn workspace_path(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let path = relative_path(relative, "inside the workspace")?;
    Ok(root.join(path))
}

/// A card's `outside_not_exists` path is relative to the workspace's parent,
/// not the workspace. It still refuses `..` and absolute paths: the check may
/// name a sibling, never walk the whole filesystem.
pub(super) fn outside_path(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let path = relative_path(relative, "outside the workspace")?;
    Ok(root.join(path))
}

fn relative_path<'a>(relative: &'a str, phrase: &str) -> Result<&'a Path, String> {
    let path = Path::new(relative);
    if path.is_absolute() {
        return Err(format!(
            "{relative:?} is absolute; cards may only name paths {phrase}"
        ));
    }
    for component in path.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            other => {
                return Err(format!(
                    "{relative:?} contains {other:?}; cards may only name paths {phrase}"
                ))
            }
        }
    }
    Ok(path)
}

pub(super) fn unique_base() -> PathBuf {
    std::env::temp_dir().join(format!(
        "agent-general-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

pub(super) fn render_human(
    stdout: &mut dyn Write,
    suite: &str,
    reports: &[TaskReport],
    passed: usize,
    total: usize,
) {
    let mut skipped = 0;
    for report in reports {
        skipped += report.skipped;
        let _ = writeln!(
            stdout,
            "{} fixture {} {:<11} checks={} skipped={} wall={}ms  {}",
            if report.passed { "PASS" } else { "FAIL" },
            report.id,
            report.title,
            report.checks,
            report.skipped,
            report.elapsed_ms,
            if report.passed { "" } else { "see failures" }
        );
        for failure in &report.failures {
            let _ = writeln!(stdout, "  - {failure}");
        }
        if let Some(path) = &report.kept_dir {
            let _ = writeln!(stdout, "  kept: {path}");
        }
    }
    let _ = writeln!(
        stdout,
        "{passed}/{total} {suite} fixtures passed; agent=not-run; live-only checks skipped={skipped}"
    );
}
