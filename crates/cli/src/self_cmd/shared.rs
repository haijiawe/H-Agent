//! Helpers shared by the `self` subcommands: eval runs, ledger I/O and briefs.

use super::*;

/// Resolve a path against the current directory, leaving absolute paths as-is.
pub(super) fn absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    }
}

/// Resolve the ledger path shared by `evolve`, `grow`, `skill` and `habit`:
/// `--no-ledger` wins, an explicit `--ledger` is made absolute, and otherwise
/// the default ledger under the configured data directory is used.
pub(super) fn resolve_ledger(
    no_ledger: bool,
    ledger: Option<&PathBuf>,
    label: &str,
    stderr: &mut dyn Write,
) -> Result<Option<PathBuf>, i32> {
    if no_ledger {
        return Ok(None);
    }
    let path = match ledger {
        Some(path) => path.clone(),
        None => match crate::default_data_dir() {
            Ok(dir) => dir.join("evolve").join("ledger.jsonl"),
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "{label}: cannot resolve the default ledger: {}; pass --ledger or --no-ledger",
                    err.message()
                );
                return Err(EXIT_FAILURE);
            }
        },
    };
    Ok(Some(absolute(path)))
}

pub(super) fn cycle_repair_args(
    brief: &Path,
    task: &str,
    model: &str,
    verify: Option<&str>,
    no_verify: bool,
    apply: bool,
) -> Vec<String> {
    // `cycle` calls the `repair` function directly, not the CLI dispatcher, so
    // the vector must start with the brief rather than the `repair` command.
    let mut args: Vec<String> = vec![
        brief.display().to_string(),
        "--task".to_string(),
        task.to_string(),
        "--json".to_string(),
    ];
    if !model.is_empty() {
        args.push("--model".to_string());
        args.push(model.to_string());
    }
    if no_verify {
        args.push("--no-verify".to_string());
    } else if let Some(verify) = verify {
        args.push("--verify".to_string());
        args.push(verify.to_string());
    }
    if apply {
        args.push("--apply".to_string());
    }
    args
}

pub(super) fn run_full_eval(
    repo: &Path,
    round_root: &Path,
    baseline: &Path,
    model: &str,
    target: &Path,
) -> EvalRun {
    run_eval(repo, round_root, baseline, model, target, true, true)
}

pub(super) fn run_baseline_eval(
    repo: &Path,
    root: &Path,
    baseline: &Path,
    model: &str,
    target: &Path,
) -> EvalRun {
    run_eval(repo, root, baseline, model, target, false, false)
}

pub(super) fn run_eval(
    repo: &Path,
    round_root: &Path,
    baseline: &Path,
    model: &str,
    target: &Path,
    gate: bool,
    brief: bool,
) -> EvalRun {
    let log_path = round_root.join("eval.log");
    let json_path = round_root.join("eval.json");
    let mut command = Command::new("cargo");
    command.current_dir(repo);
    let shown = if repo.join("crates").join("cli").join("Cargo.toml").is_file() {
        command
            .arg("run")
            .arg("--target-dir")
            .arg(target)
            .args(["-q", "-p", "h-agent-cli", "--"]);
        format!(
            "cargo run --target-dir {} -q -p h-agent-cli -- ",
            target.display()
        )
    } else {
        let Ok(exe) = std::env::current_exe() else {
            let message = "cannot locate current executable\n";
            let _ = fs::write(&log_path, message);
            return EvalRun {
                exit: EXIT_FAILURE,
                log: log_path.display().to_string(),
            };
        };
        command = Command::new(&exe);
        command.current_dir(repo);
        format!("{} ", exe.display())
    };
    command
        .arg("eval")
        .arg("--general")
        .arg("--live")
        .arg("--baseline")
        .arg(baseline)
        .arg("--history")
        .arg(round_root.join("history"));
    if gate {
        command.arg("--gate");
    }
    if brief {
        command.arg("--brief").arg(round_root).arg("--keep");
    }
    command.arg("--json");
    if !model.is_empty() {
        command.arg("--model").arg(model);
    }
    let displayed = format!(
        "{shown}eval --general --live --baseline {}{} --history {}{} --json{}",
        baseline.display(),
        if gate { " --gate" } else { "" },
        round_root.join("history").display(),
        if brief {
            format!(" --brief {} --keep", round_root.display())
        } else {
            String::new()
        },
        if model.is_empty() {
            String::new()
        } else {
            format!(" --model {model}")
        }
    );
    let output = command.output();
    match output {
        Ok(output) => {
            let _ = fs::write(&json_path, &output.stdout);
            let log = format!(
                "$ {displayed}\nexit: {}\n\n--- stdout ---\n{}\n--- stderr ---\n{}",
                output.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let _ = fs::write(&log_path, log);
            EvalRun {
                exit: output.status.code().unwrap_or(EXIT_FAILURE),
                log: log_path.display().to_string(),
            }
        }
        Err(err) => {
            let message = format!("cannot run {shown}: {err}\n");
            let _ = fs::write(&log_path, &message);
            EvalRun {
                exit: EXIT_FAILURE,
                log: log_path.display().to_string(),
            }
        }
    }
}

pub(super) fn eval_summary(path: &Path) -> (String, Option<String>) {
    let Ok(body) = fs::read_to_string(path) else {
        return ("?".to_string(), None);
    };
    let Ok(doc) = serde_json::from_str::<Value>(&body) else {
        return ("?".to_string(), None);
    };
    let passed = doc.get("passed").and_then(Value::as_u64).unwrap_or(0);
    let total = doc.get("total").and_then(Value::as_u64).unwrap_or(0);
    let failed = doc
        .get("tasks")
        .and_then(Value::as_array)
        .and_then(|tasks| {
            tasks.iter().find(|task| {
                task.get("passed")
                    .and_then(Value::as_bool)
                    .map(|passed| !passed)
                    .unwrap_or(false)
            })
        })
        .and_then(|task| task.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string);
    (format!("{passed}/{total}"), failed)
}

pub(super) fn strictly_stronger(before: &str, after: &str) -> bool {
    improved_passed(before, after).is_some()
}

pub(super) fn restore_reaches(before: &str, after: &str, best: usize) -> bool {
    improved_passed(before, after).is_some_and(|passed| passed >= best)
}

fn improved_passed(before: &str, after: &str) -> Option<usize> {
    let (before_passed, before_total) = parse_score(before)?;
    let (after_passed, after_total) = parse_score(after)?;
    (after_total == before_total && after_passed > before_passed).then_some(after_passed)
}

pub(super) fn parse_score(score: &str) -> Option<(usize, usize)> {
    let (passed, total) = score.split_once('/')?;
    Some((passed.parse().ok()?, total.parse().ok()?))
}

pub(super) fn best_applied_score(
    entries: &[EvolveLedgerEntry],
    repo: &str,
    baseline: &str,
    model: &str,
    total: usize,
) -> Option<usize> {
    entries
        .iter()
        .filter(|entry| {
            entry.applied
                && entry.repo == repo
                && entry.baseline == baseline
                && entry.model == model
        })
        .filter_map(|entry| entry.post_score.as_deref().and_then(parse_score))
        .filter(|(_, entry_total)| *entry_total == total)
        .map(|(passed, _)| passed)
        .max()
}

pub(super) fn ledger_entries_for_rounds(
    rounds: &[EvolveRound],
    repo: &str,
    baseline: &str,
    model: &str,
    base_commit: &str,
    run_root: &str,
) -> Vec<EvolveLedgerEntry> {
    let mut entries = Vec::new();
    let mut applied_seen = false;
    for row in rounds {
        if row.applied {
            applied_seen = true;
        } else if applied_seen && row.eval_passed {
            continue;
        }
        let post_score = row
            .post_score
            .clone()
            .or_else(|| row.eval_passed.then(|| row.score.clone()));
        entries.push(EvolveLedgerEntry {
            recorded_at: h_agent_market::store::now_rfc3339(),
            repo: repo.to_string(),
            baseline: baseline.to_string(),
            model: model.to_string(),
            commit: row
                .commit
                .clone()
                .unwrap_or_else(|| base_commit.to_string()),
            pre_score: row.score.clone(),
            post_score,
            result: row.result.clone(),
            applied: row.applied,
            failed_task: row.failed_task.clone(),
            friction: None,
            generation: row.generation,
            tag: row.tag.clone(),
            run_root: run_root.to_string(),
        });
    }
    entries
}

pub(super) fn read_ledger(path: &Path) -> Result<Vec<EvolveLedgerEntry>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let body =
        fs::read_to_string(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    let mut entries = Vec::new();
    for (index, line) in body.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let entry: EvolveLedgerEntry = serde_json::from_str(line).map_err(|err| {
            format!(
                "{} line {} is not a ledger entry: {err}",
                path.display(),
                index + 1
            )
        })?;
        entries.push(entry);
    }
    Ok(entries)
}

pub(super) fn append_ledger(path: &Path, entry: &EvolveLedgerEntry) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
        }
    }
    let line =
        serde_json::to_string(entry).map_err(|err| format!("cannot encode ledger entry: {err}"))?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|err| format!("cannot open {}: {err}", path.display()))?;
    writeln!(file, "{line}").map_err(|err| format!("cannot append {}: {err}", path.display()))?;
    file.sync_all()
        .map_err(|err| format!("cannot sync {}: {err}", path.display()))
}

pub(super) fn run_cycle_eval(round_root: &Path, task: &str, model: &str, repo: &Path) -> EvalRun {
    let log_path = round_root.join("eval.log");
    let json_path = round_root.join("eval.json");
    // In the H checkout, run the source rather than whatever binary is
    // currently installed: after --apply, the next round must compile the
    // merged code, not reuse the pre-repair executable. A dedicated target
    // directory also avoids trying to replace the running h-agent.exe on
    // Windows.
    let mut command = Command::new("cargo");
    command.current_dir(repo);
    let shown = if repo.join("crates").join("cli").join("Cargo.toml").is_file() {
        let target = round_root
            .parent()
            .map(|path| path.join("eval-target"))
            .unwrap_or_else(|| round_root.join("eval-target"));
        command
            .arg("run")
            .arg("--target-dir")
            .arg(&target)
            .args(["-q", "-p", "h-agent-cli", "--"]);
        format!(
            "cargo run --target-dir {} -q -p h-agent-cli -- ",
            target.display()
        )
    } else {
        let Ok(exe) = std::env::current_exe() else {
            let message = "cannot locate current executable\n";
            let _ = fs::write(&log_path, message);
            return EvalRun {
                exit: EXIT_FAILURE,
                log: log_path.display().to_string(),
            };
        };
        command = Command::new(&exe);
        command.current_dir(repo);
        format!("{} ", exe.display())
    };
    command
        .arg("eval")
        .arg("--general")
        .arg("--live")
        .arg("--task")
        .arg(task)
        .arg("--brief")
        .arg(round_root)
        .arg("--keep")
        .arg("--json");
    if !model.is_empty() {
        command.arg("--model").arg(model);
    }
    let output = command.output();
    match output {
        Ok(output) => {
            let _ = fs::write(&json_path, &output.stdout);
            let log = format!(
                "$ {shown}eval --general --live --task {} --brief {} --keep --json{}\n\
                 exit: {}\n\n--- stdout ---\n{}\n--- stderr ---\n{}",
                task,
                round_root.display(),
                if model.is_empty() {
                    String::new()
                } else {
                    format!(" --model {model}")
                },
                output.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let _ = fs::write(&log_path, log);
            EvalRun {
                exit: output.status.code().unwrap_or(EXIT_FAILURE),
                log: log_path.display().to_string(),
            }
        }
        Err(err) => {
            let message = format!("cannot run {shown}: {err}\n");
            let _ = fs::write(&log_path, &message);
            EvalRun {
                exit: EXIT_FAILURE,
                log: log_path.display().to_string(),
            }
        }
    }
}

pub(super) fn latest_brief(root: &Path) -> Option<PathBuf> {
    if root.join("index.md").is_file() {
        return Some(root.to_path_buf());
    }
    let mut best: Option<(String, PathBuf)> = None;
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !path.join("index.md").is_file() {
            continue;
        }
        let Some(name) = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
        else {
            continue;
        };
        if best.as_ref().map(|(old, _)| name > *old).unwrap_or(true) {
            best = Some((name, path));
        }
    }
    best.map(|(_, path)| path)
}

pub(super) fn tail_chars(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_string();
    }
    text.chars().skip(count - limit).collect()
}

pub(super) fn check_state(value: &Value) -> &'static str {
    if !value.get("ran").and_then(Value::as_bool).unwrap_or(false) {
        "SKIP"
    } else if value
        .get("passed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "PASS"
    } else {
        "FAIL"
    }
}

pub(super) fn next_card_id(worktree: &Path) -> Result<(String, usize), String> {
    let dir = worktree.join("tests").join("golden").join("general");
    let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
        .map_err(|err| format!("read {}: {err}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| name != "baseline.json")
                .unwrap_or(false)
        })
        .collect();
    entries.sort();
    let mut ids = BTreeSet::new();
    let mut max = 0usize;
    for path in &entries {
        let text =
            fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|err| format!("parse {}: {err}", path.display()))?;
        let Some(id) = value.get("id").and_then(Value::as_str) else {
            return Err(format!("{} has no id", path.display()));
        };
        ids.insert(id.to_string());
        if let Some(number) = id
            .strip_prefix('G')
            .and_then(|rest| rest.parse::<usize>().ok())
        {
            max = max.max(number);
        }
    }
    let mut next = max + 1;
    loop {
        let candidate = format!("G{next}");
        if !ids.contains(&candidate) {
            return Ok((candidate, entries.len()));
        }
        next += 1;
    }
}

pub(super) fn grow_prompt(worktree: &Path, from: &str, new_id: &str, card_name: &str) -> String {
    let wanted = from.trim().to_ascii_uppercase();
    let dir = worktree.join("tests").join("golden").join("general");
    let mut source_path = None;
    let mut source_text = String::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                if let Ok(value) = serde_json::from_str::<Value>(&text) {
                    if value.get("id").and_then(Value::as_str) == Some(wanted.as_str()) {
                        source_path = Some(path);
                        source_text = text;
                        break;
                    }
                }
            }
        }
    }
    let source_path = source_path
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| format!("tests/golden/general/<{wanted}>"));
    let target = format!("tests/golden/general/{card_name}");
    format!(
        "You are adding exactly one evaluation card to the H repository at {}.\n\
         \n\
         Read the source card at {source_path}. Its full JSON is included below so you do not need to guess the schema.\n\
         \n\
         Create exactly one new file: {target}\n\
         \n\
         Requirements:\n\
         - id must be exactly \"{new_id}\"; copy title/kind/summary style from the source.\n\
         - The new card must be HARDER than the source: keep the same capability family and add one concrete edge case the source does not test (an extra row, a second sheet, a missing file, a conflicting value, a longer chain, etc.). Do not merely rename it.\n\
         - prompt must be self-contained and exact about file names, values, commands, and the final answer.\n\
         - allowedTools must be a subset of the source's tools and only real registered tools.\n\
         - budget.steps and budget.toolCalls must be no larger than the source plus 50 percent.\n\
         - requires must stay the same as the source.\n\
         - seeds may stay empty unless the task needs an input file.\n\
         - fixture must be a correct answer that passes every non-liveOnly check. Never put a liveOnly assertion in fixture.\n\
         - checks must contain at least three checks, use only check kinds that appear in the source card, and keep a liveOnly structural check when the source has one. Change its expected values to match the new task.\n\
         - Write valid UTF-8 JSON with no comments and no trailing commas.\n\
         - Do not edit any existing card, any Rust source, Cargo files, docs, baseline, or any other file. Do not run the evaluator; the parent process will do that.\n\
         \n\
         When the file is written, reply with one short sentence and stop.\n\
         \n\
         Source card:\n\
         {source_text}\n",
        worktree.display()
    )
}

pub(super) fn run_offline_card(worktree: &Path, target: &Path, task: &str, log: &Path) -> Check {
    let command = format!(
        "cargo run --target-dir {} -q -p h-agent-cli -- eval --general --task {task}",
        target.display()
    );
    let mut process = Command::new("cargo");
    process.args(["run", "--target-dir"]);
    process.arg(target);
    process.args([
        "-q",
        "-p",
        "h-agent-cli",
        "--",
        "eval",
        "--general",
        "--task",
        task,
    ]);
    process
        .current_dir(worktree)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match process.output() {
        Ok(output) => {
            let tail = tail_text(&output.stdout, &output.stderr);
            let _ = fs::write(log, combined_output(&output.stdout, &output.stderr));
            Check {
                command,
                ran: true,
                passed: output.status.success(),
                exit_code: output.status.code(),
                tail,
                log: Some(log.display().to_string()),
            }
        }
        Err(err) => Check {
            command,
            ran: true,
            passed: false,
            exit_code: None,
            tail: format!("spawn failed: {err}"),
            log: None,
        },
    }
}

/// Run one self-eval cargo process and turn its output into the `Check`
/// record every caller reports. `json_out` is where a `--json` run's stdout
/// is also saved (the brief directory's `eval.json`).
pub(super) fn finish_eval_process(
    worktree: &Path,
    mut process: Command,
    command: String,
    log: &Path,
    json_out: Option<&Path>,
) -> Check {
    process
        .current_dir(worktree)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match process.output() {
        Ok(output) => {
            if let Some(path) = json_out {
                let _ = fs::write(path, &output.stdout);
            }
            let tail = tail_text(&output.stdout, &output.stderr);
            let _ = fs::write(log, combined_output(&output.stdout, &output.stderr));
            Check {
                command,
                ran: true,
                passed: output.status.success(),
                exit_code: output.status.code(),
                tail,
                log: Some(log.display().to_string()),
            }
        }
        Err(err) => Check {
            command,
            ran: true,
            passed: false,
            exit_code: None,
            tail: format!("spawn failed: {err}"),
            log: None,
        },
    }
}

pub(super) fn run_eval_card_with_brief(
    worktree: &Path,
    target: &Path,
    task: &str,
    model: &str,
    brief_dir: &Path,
    log: &Path,
) -> Check {
    let command = format!(
        "cargo run --target-dir {} -q -p h-agent-cli -- eval --general --live --task {task} --model {model} --brief {} --keep --json",
        target.display(),
        brief_dir.display()
    );
    let mut process = Command::new("cargo");
    process.args(["run", "--target-dir"]);
    process.arg(target);
    process.args([
        "-q",
        "-p",
        "h-agent-cli",
        "--",
        "eval",
        "--general",
        "--live",
        "--task",
        task,
        "--model",
        model,
        "--brief",
    ]);
    process.arg(brief_dir);
    process.args(["--keep", "--json"]);
    finish_eval_process(
        worktree,
        process,
        command,
        log,
        Some(&brief_dir.join("eval.json")),
    )
}

pub(super) fn run_all_eval(repo: &Path, root: &Path, model: &str, target: &Path) -> EvalRun {
    let json_path = root.join("eval.json");
    let log_path = root.join("eval.log");
    let mut process = Command::new("cargo");
    process.args(["run", "--target-dir"]);
    process.arg(target);
    process.args([
        "-q",
        "-p",
        "h-agent-cli",
        "--",
        "eval",
        "--general",
        "--live",
        "--history",
    ]);
    process.arg(root.join("history"));
    process.args(["--brief"]);
    process.arg(root);
    process.args(["--keep", "--json", "--model", model]);
    process
        .current_dir(repo)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match process.output() {
        Ok(output) => {
            let _ = fs::write(&json_path, &output.stdout);
            let log = format!(
                "$ h-agent eval --general --live (all cards)\nexit: {}\n\n--- stdout ---\n{}\n--- stderr ---\n{}",
                output.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let _ = fs::write(&log_path, log);
            EvalRun {
                exit: output.status.code().unwrap_or(EXIT_FAILURE),
                log: log_path.display().to_string(),
            }
        }
        Err(err) => {
            let message = format!("cannot run cargo eval: {err}\n");
            let _ = fs::write(&log_path, message);
            EvalRun {
                exit: EXIT_FAILURE,
                log: log_path.display().to_string(),
            }
        }
    }
}

pub(super) fn run_self_repair_child(
    worktree: &Path,
    args: &[String],
) -> Result<(i32, Value, String), String> {
    let exe = std::env::current_exe().map_err(|err| format!("current executable: {err}"))?;
    let output = Command::new(exe)
        .arg("self")
        .args(args)
        .current_dir(worktree)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| format!("spawn self repair: {err}"))?;
    let exit = output.status.code().unwrap_or(-1);
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if value.is_null() {
        return Err(format!(
            "self repair returned no JSON (exit {exit}): {}",
            one_line(stderr.trim())
        ));
    }
    Ok((exit, value, stderr))
}

pub(super) fn codify_prompt(worktree: &Path, from: &str, name: &str) -> String {
    let wanted = from.trim().to_ascii_uppercase();
    let dir = worktree.join("tests").join("golden").join("general");
    let mut source_path = None;
    let mut source_text = String::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                if let Ok(value) = serde_json::from_str::<Value>(&text) {
                    if value.get("id").and_then(Value::as_str) == Some(wanted.as_str()) {
                        source_path = Some(path);
                        source_text = text;
                        break;
                    }
                }
            }
        }
    }
    let source_path = source_path
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| format!("tests/golden/general/<{wanted}>"));
    format!(
        "You are turning one H evaluation card into a reusable skill at {}.\n\
         \n\
         Read the source card at {source_path}. Its full JSON is included below.\n\
         \n\
         Create exactly one file: skills/{name}/SKILL.md\n\
         \n\
         The file must start with this frontmatter shape:\n\
         ---\n\
         name: {name}\n\
         description: one sentence that says when this skill helps\n\
         ---\n\
         \n\
         Then write these four sections exactly:\n\
         ## When to use\n\
         ## Procedure\n\
         ## Verification\n\
         ## Pitfalls\n\
         \n\
         Content rules:\n\
         - The procedure must be reusable beyond this one card: name the concrete tools, commands, file names, and checks, and explain why each step exists.\n\
         - Include a short worked example drawn from the card, with the exact values.\n\
         - Verification must name the command(s) that prove the output, not just 'check the file'.\n\
         - Pitfalls must include at least two real failure modes visible in this kind of task.\n\
         - Do not invent tools, commands, flags, or capabilities. Use only what the card and H's documented CLI actually provide.\n\
         - Do not edit any other file, code, card, Cargo file, or baseline.\n\
         \n\
         When the file is written, reply with one short sentence and stop.\n\
         \n\
         Source card:\n\
         {source_text}\n",
        worktree.display()
    )
}

pub(super) fn run_skill_install(worktree: &Path, skill_dir: &Path, root: &Path) -> Check {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => return Check::skipped("", &format!("current executable: {err}")),
    };
    let command = format!(
        "{} skill install --from {} --root {} --force --json",
        exe.display(),
        skill_dir.display(),
        root.display()
    );
    let output = Command::new(exe)
        .args(["skill", "install", "--from"])
        .arg(skill_dir)
        .arg("--root")
        .arg(root)
        .args(["--force", "--json"])
        .current_dir(worktree)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    match output {
        Ok(output) => Check {
            command,
            ran: true,
            passed: output.status.success(),
            exit_code: output.status.code(),
            tail: tail_text(&output.stdout, &output.stderr),
            log: None,
        },
        Err(err) => Check {
            command,
            ran: true,
            passed: false,
            exit_code: None,
            tail: format!("spawn failed: {err}"),
            log: None,
        },
    }
}

pub(super) fn copy_dir(source: &Path, target: &Path) -> Result<(), String> {
    fs::create_dir_all(target).map_err(|err| format!("create {}: {err}", target.display()))?;
    for entry in fs::read_dir(source).map_err(|err| format!("read {}: {err}", source.display()))? {
        let entry = entry.map_err(|err| format!("read entry: {err}"))?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            fs::copy(&from, &to)
                .map_err(|err| format!("copy {} to {}: {err}", from.display(), to.display()))?;
        }
    }
    Ok(())
}

pub(super) fn prepare_skill_home(
    home: &Path,
    skill_dir: &Path,
    name: &str,
) -> Result<PathBuf, String> {
    fs::create_dir_all(home).map_err(|err| format!("create {}: {err}", home.display()))?;
    let config_path = h_agent_config::default_path().map_err(|err| err.message().to_string())?;
    let config_text = fs::read_to_string(&config_path)
        .map_err(|err| format!("read {}: {err}", config_path.display()))?;
    let mut config: Value = serde_json::from_str(&config_text)
        .map_err(|err| format!("parse {}: {err}", config_path.display()))?;
    let skills_root = home.join("skills");
    fs::create_dir_all(&skills_root)
        .map_err(|err| format!("create {}: {err}", skills_root.display()))?;
    copy_dir(skill_dir, &skills_root.join(name))?;
    let object = config
        .as_object_mut()
        .ok_or_else(|| "config is not a JSON object".to_string())?;
    let skills = object
        .entry("skills".to_string())
        .or_insert_with(|| serde_json::json!({}));
    if !skills.is_object() {
        *skills = serde_json::json!({});
    }
    skills["roots"] = serde_json::json!([skills_root.to_string_lossy()]);
    let body =
        serde_json::to_string_pretty(&config).map_err(|err| format!("encode config: {err}"))?;
    fs::write(home.join("config.json"), body).map_err(|err| format!("write config: {err}"))?;
    if let Some(source_home) = config_path.parent() {
        for file in ["token", "auth.json", "credentials.json"] {
            let from = source_home.join(file);
            if from.is_file() {
                let _ = fs::copy(&from, home.join(file));
            }
        }
    }
    Ok(home.to_path_buf())
}

pub(super) fn run_eval_card_with_home(
    worktree: &Path,
    target: &Path,
    task: &str,
    model: &str,
    home: &Path,
    log: &Path,
) -> Check {
    let command = format!(
        "H_AGENT_HOME={} cargo run --target-dir {} -q -p h-agent-cli -- eval --general --live --task {task} --model {model} --json",
        home.display(),
        target.display()
    );
    let mut process = Command::new("cargo");
    process
        .args(["run", "--target-dir"])
        .arg(target)
        .args([
            "-q",
            "-p",
            "h-agent-cli",
            "--",
            "eval",
            "--general",
            "--live",
            "--task",
            task,
            "--model",
            model,
            "--json",
        ])
        .current_dir(worktree)
        .env("H_AGENT_HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match process.output() {
        Ok(output) => {
            let tail = tail_text(&output.stdout, &output.stderr);
            let _ = fs::write(log, combined_output(&output.stdout, &output.stderr));
            Check {
                command,
                ran: true,
                passed: output.status.success(),
                exit_code: output.status.code(),
                tail,
                log: Some(log.display().to_string()),
            }
        }
        Err(err) => Check {
            command,
            ran: true,
            passed: false,
            exit_code: None,
            tail: format!("spawn failed: {err}"),
            log: None,
        },
    }
}
