use super::repair::*;
use super::review::habit_count;
use super::*;

#[derive(Debug)]
pub(super) struct HabitEvolveOptions {
    pub(super) sessions: Option<PathBuf>,
    pub(super) days: Option<u64>,
    pub(super) limit: Option<usize>,
    pub(super) out: Option<PathBuf>,
    pub(super) friction: Option<String>,
    pub(super) model: String,
    pub(super) verify: Option<String>,
    pub(super) no_verify: bool,
    pub(super) apply: bool,
    pub(super) recheck: bool,
    pub(super) dry_run: bool,
    pub(super) json: bool,
    pub(super) ledger: Option<PathBuf>,
    pub(super) no_ledger: bool,
    pub(super) tag: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HabitEvolveReport {
    ok: bool,
    result: String,
    applied: bool,
    metric_version: u32,
    dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    gate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    friction: Option<Value>,
    habit_report: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    brief: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ledger: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pre_metric: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    post_metric: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    post_report: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    post_error: Option<String>,
}

pub(super) fn parse_habit_evolve(
    args: &[String],
    stderr: &mut dyn Write,
) -> Result<HabitEvolveOptions, i32> {
    let mut options = HabitEvolveOptions {
        sessions: None,
        days: None,
        limit: None,
        out: None,
        friction: None,
        model: String::new(),
        verify: None,
        no_verify: false,
        apply: false,
        recheck: false,
        dry_run: false,
        json: false,
        ledger: None,
        no_ledger: false,
        tag: true,
    };
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        match arg.as_str() {
            "--evolve" => {}
            "--sessions" => {
                let Some(value) = args.get(index) else {
                    return habit_evolve_usage(stderr, "--sessions needs a directory");
                };
                options.sessions = Some(PathBuf::from(value));
                index += 1;
            }
            "--days" => {
                let Some(value) = args.get(index) else {
                    return habit_evolve_usage(stderr, "--days needs a number");
                };
                options.days = Some(value.parse().map_err(|_| {
                    let _ = writeln!(
                        stderr,
                        "haijiawe self habit --evolve: --days needs a non-negative integer"
                    );
                    EXIT_USAGE
                })?);
                index += 1;
            }
            "--limit" => {
                let Some(value) = args.get(index) else {
                    return habit_evolve_usage(stderr, "--limit needs a number");
                };
                let limit: usize = value.parse().map_err(|_| {
                    let _ = writeln!(
                        stderr,
                        "haijiawe self habit --evolve: --limit needs a positive integer"
                    );
                    EXIT_USAGE
                })?;
                if limit == 0 {
                    return habit_evolve_usage(stderr, "--limit must be at least 1");
                }
                options.limit = Some(limit);
                index += 1;
            }
            "--out" => {
                let Some(value) = args.get(index) else {
                    return habit_evolve_usage(stderr, "--out needs a directory");
                };
                options.out = Some(PathBuf::from(value));
                index += 1;
            }
            "--friction" => {
                let Some(value) = args.get(index) else {
                    return habit_evolve_usage(stderr, "--friction needs an id such as H1");
                };
                if value.trim().is_empty() {
                    return habit_evolve_usage(stderr, "--friction needs an id such as H1");
                }
                options.friction = Some(value.trim().to_ascii_uppercase());
                index += 1;
            }
            "--model" => {
                let Some(value) = args.get(index) else {
                    return habit_evolve_usage(stderr, "--model needs an id");
                };
                options.model = value.clone();
                index += 1;
            }
            "--verify" => {
                let Some(value) = args.get(index) else {
                    return habit_evolve_usage(stderr, "--verify needs a command");
                };
                if value.trim().is_empty() {
                    return habit_evolve_usage(stderr, "--verify needs a command");
                }
                options.verify = Some(value.clone());
                index += 1;
            }
            "--no-verify" => options.no_verify = true,
            "--apply" => options.apply = true,
            "--recheck" => options.recheck = true,
            "--dry-run" => options.dry_run = true,
            "--json" => options.json = true,
            "--ledger" => {
                let Some(value) = args.get(index) else {
                    return habit_evolve_usage(stderr, "--ledger needs a file");
                };
                options.ledger = Some(PathBuf::from(value));
                index += 1;
            }
            "--no-ledger" => options.no_ledger = true,
            "--no-tag" => options.tag = false,
            "-h" | "-help" | "--help" => {
                let _ = stderr.write_all(HABIT_EVOLVE_USAGE.as_bytes());
                return Err(EXIT_OK);
            }
            other if other.starts_with('-') => {
                return habit_evolve_usage(stderr, &format!("unknown flag {other:?}"));
            }
            other => {
                return habit_evolve_usage(
                    stderr,
                    &format!("unexpected argument {:?}", one_line(other)),
                );
            }
        }
    }
    if options.apply && options.no_verify {
        return habit_evolve_usage(
            stderr,
            "--apply needs a gate; --no-verify cannot be combined with it",
        );
    }
    Ok(options)
}

pub(super) fn habit_evolve_usage(
    stderr: &mut dyn Write,
    message: &str,
) -> Result<HabitEvolveOptions, i32> {
    let _ = writeln!(stderr, "haijiawe self habit --evolve: {message}\n");
    let _ = stderr.write_all(HABIT_EVOLVE_USAGE.as_bytes());
    Err(EXIT_USAGE)
}

pub(super) fn habit_evolve(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        let _ = stdout.write_all(HABIT_EVOLVE_USAGE.as_bytes());
        return EXIT_OK;
    }
    let options = match parse_habit_evolve(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };

    let mut habit_args: Vec<String> = Vec::new();
    if let Some(sessions) = &options.sessions {
        habit_args.push("--sessions".to_string());
        habit_args.push(sessions.display().to_string());
    }
    if let Some(days) = options.days {
        habit_args.push("--days".to_string());
        habit_args.push(days.to_string());
    }
    if let Some(limit) = options.limit {
        habit_args.push("--limit".to_string());
        habit_args.push(limit.to_string());
    }
    if let Some(out) = &options.out {
        habit_args.push("--out".to_string());
        habit_args.push(out.display().to_string());
    }
    if let Some(friction) = &options.friction {
        habit_args.push("--friction".to_string());
        habit_args.push(friction.clone());
    }
    habit_args.push("--brief".to_string());
    habit_args.push("--json".to_string());

    let mut habit_stdout = Vec::new();
    let habit_exit = crate::habit::run(&habit_args, &mut habit_stdout, stderr);
    if habit_exit != EXIT_OK {
        return habit_exit;
    }
    let habit_json: Value = match serde_json::from_slice(&habit_stdout) {
        Ok(value) => value,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "haijiawe self habit --evolve: habit JSON is not usable: {err}"
            );
            return EXIT_FAILURE;
        }
    };
    let habit_report = habit_json["report"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let brief = habit_json["brief"]
        .as_str()
        .filter(|path| !path.is_empty())
        .map(str::to_string);
    let frictions = habit_json["frictions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let selected = match &options.friction {
        Some(id) => frictions
            .iter()
            .find(|friction| friction["id"].as_str() == Some(id.as_str())),
        None => frictions.first(),
    };
    let Some(friction) = selected.cloned() else {
        let report = HabitEvolveReport {
            ok: true,
            result: "no-friction".to_string(),
            applied: false,
            metric_version: crate::habit::METRIC_VERSION,
            dry_run: options.dry_run,
            gate: None,
            friction: None,
            habit_report,
            brief,
            repair: None,
            generation: None,
            tag: None,
            ledger: None,
            pre_metric: None,
            post_metric: None,
            post_report: None,
            post_error: None,
        };
        return render_habit_evolve(options.json, &report, stdout, stderr);
    };
    let friction_id = friction["id"].as_str().unwrap_or_default().to_string();
    let pre_metric = Some(friction_metric(&friction));

    if options.dry_run {
        let report = HabitEvolveReport {
            ok: true,
            result: "dry-run".to_string(),
            applied: false,
            metric_version: crate::habit::METRIC_VERSION,
            dry_run: true,
            gate: None,
            friction: Some(friction),
            habit_report,
            brief,
            repair: None,
            generation: None,
            tag: None,
            ledger: None,
            pre_metric,
            post_metric: None,
            post_report: None,
            post_error: None,
        };
        return render_habit_evolve(options.json, &report, stdout, stderr);
    }

    let Some(brief_path) = brief.as_deref() else {
        let _ = writeln!(
            stderr,
            "haijiawe self habit --evolve: the habit run wrote no brief; refusing to repair nothing"
        );
        return EXIT_FAILURE;
    };
    let repo = match primary_repo_root() {
        Ok(path) => path,
        Err(message) => {
            let _ = writeln!(
                stderr,
                "haijiawe self habit --evolve: not inside a git repository: {message}"
            );
            return EXIT_FAILURE;
        }
    };
    let repo_key = repo.display().to_string();
    let baseline_key = format!("habit/v{}:{friction_id}", crate::habit::METRIC_VERSION);
    let ledger = if options.no_ledger {
        None
    } else {
        let path = match &options.ledger {
            Some(path) => path.clone(),
            None => match crate::default_data_dir() {
                Ok(dir) => dir.join("evolve").join("ledger.jsonl"),
                Err(err) => {
                    let _ = writeln!(
                        stderr,
                        "haijiawe self habit --evolve: cannot resolve the default ledger: {}; pass --ledger or --no-ledger",
                        err.message()
                    );
                    return EXIT_FAILURE;
                }
            },
        };
        Some(if path.is_absolute() {
            path
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(&path))
                .unwrap_or(path)
        })
    };
    let ledger_entries = match &ledger {
        Some(path) => match read_ledger(path) {
            Ok(entries) => entries,
            Err(message) => {
                let _ = writeln!(stderr, "haijiawe self habit --evolve: ledger: {message}");
                return EXIT_FAILURE;
            }
        },
        None => Vec::new(),
    };

    let mut repair_args = vec![
        brief_path.to_string(),
        "--from-habit".to_string(),
        "--json".to_string(),
    ];
    if !options.model.trim().is_empty() {
        repair_args.push("--model".to_string());
        repair_args.push(options.model.clone());
    }
    if let Some(verify) = &options.verify {
        repair_args.push("--verify".to_string());
        repair_args.push(verify.clone());
    }
    if options.no_verify {
        repair_args.push("--no-verify".to_string());
    }
    // Never let the child merge. The recheck gate below has to see the
    // proposal before this command decides whether the generation is allowed
    // to become a tag.
    let mut repair_stdout = Vec::new();
    let repair_exit = repair(&repair_args, &mut repair_stdout, stderr);
    let mut repair_json: Value = serde_json::from_slice(&repair_stdout).unwrap_or_else(|_| {
        json!({
            "ok": false,
            "result": if repair_exit == EXIT_OK { "unreadable" } else { "failed" },
            "applied": false,
            "stderr": "repair did not emit parseable JSON",
        })
    });
    let repair_ok = repair_exit == EXIT_OK && repair_json["ok"].as_bool() == Some(true);
    let model = if options.model.trim().is_empty() {
        configured_model().unwrap_or_else(|_| "configured".to_string())
    } else {
        options.model.clone()
    };
    let mut applied = false;
    let mut gate: Option<String> = None;

    let mut report = HabitEvolveReport {
        ok: repair_ok,
        result: if repair_ok {
            if options.apply {
                "apply-pending"
            } else {
                "proposal"
            }
        } else {
            "repair-failed"
        }
        .to_string(),
        applied: false,
        metric_version: crate::habit::METRIC_VERSION,
        dry_run: false,
        gate: None,
        friction: Some(friction),
        habit_report,
        brief: brief.clone(),
        repair: Some(repair_json.clone()),
        generation: None,
        tag: None,
        ledger: ledger.as_ref().map(|path| path.display().to_string()),
        pre_metric,
        post_metric: None,
        post_report: None,
        post_error: None,
    };

    if !repair_ok {
        return render_habit_evolve(options.json, &report, stdout, stderr);
    }

    if options.apply {
        if options.recheck {
            let (post_metric, post_report, post_error) =
                habit_recheck(&options, &repair_json, &friction_id, stderr);
            report.post_metric = post_metric;
            report.post_report = post_report;
            report.post_error = post_error;
            gate = Some(
                habit_gate(
                    report.pre_metric.as_deref().unwrap_or(""),
                    report.post_metric.as_deref().unwrap_or(""),
                )
                .to_string(),
            );
            report.gate = gate.clone();
            // A worse or unreadable recheck is a refused generation, not a
            // merge that later gets an apologetic review entry. Leave the
            // worktree intact so the operator can inspect the rejected patch.
            if gate.as_deref() != Some("better") && gate.as_deref() != Some("flat") {
                report.ok = false;
                report.result = if gate.as_deref() == Some("worse") {
                    "rejected".to_string()
                } else {
                    "recheck-unknown".to_string()
                };
                if let Some(path) = &ledger {
                    let commit = repair_json["base"].as_str().unwrap_or_default();
                    if let Err(message) = write_habit_ledger(
                        path,
                        &repo_key,
                        &baseline_key,
                        &model,
                        commit,
                        &report,
                        &friction_id,
                    ) {
                        let _ = writeln!(stderr, "haijiawe self habit --evolve: ledger: {message}");
                        report.result = "ledger-failed".to_string();
                    }
                }
                return render_habit_evolve(options.json, &report, stdout, stderr);
            }
        }

        let Some(worktree) = repair_json["worktree"].as_str() else {
            report.ok = false;
            report.result = "apply-failed".to_string();
            let _ = writeln!(
                stderr,
                "haijiawe self habit --evolve: repair reported no worktree"
            );
            return render_habit_evolve(options.json, &report, stdout, stderr);
        };
        let Some(branch) = repair_json["branch"].as_str() else {
            report.ok = false;
            report.result = "apply-failed".to_string();
            let _ = writeln!(
                stderr,
                "haijiawe self habit --evolve: repair reported no branch"
            );
            return render_habit_evolve(options.json, &report, stdout, stderr);
        };
        let Some(base) = repair_json["base"].as_str() else {
            report.ok = false;
            report.result = "apply-failed".to_string();
            let _ = writeln!(
                stderr,
                "haijiawe self habit --evolve: repair reported no base"
            );
            return render_habit_evolve(options.json, &report, stdout, stderr);
        };
        match apply_repair(&repo, Path::new(worktree), branch, base) {
            Ok(()) => {
                applied = true;
                report.applied = true;
                repair_json["applied"] = json!(true);
                repair_json["result"] = json!("applied");
                report.repair = Some(repair_json.clone());
                report.result = match gate.as_deref() {
                    Some("better") => "evolved",
                    Some("flat") => "evolved-flat",
                    _ => "applied-unverified",
                }
                .to_string();
                report.ok = true;
            }
            Err(message) => {
                report.ok = false;
                report.result = "apply-failed".to_string();
                report.repair = Some(repair_json.clone());
                let _ = writeln!(stderr, "haijiawe self: apply: {message}");
                return render_habit_evolve(options.json, &report, stdout, stderr);
            }
        }
    }

    if applied {
        if ledger.is_some() {
            let generation = next_generation(&ledger_entries, &repo_key);
            report.generation = Some(generation);
            if options.tag {
                match create_generation_tag(&repo, generation) {
                    Ok(tag) => report.tag = Some(tag),
                    Err(message) => {
                        report.ok = false;
                        report.result = "tag-failed".to_string();
                        let _ = writeln!(stderr, "haijiawe self: tag: {message}");
                    }
                }
            }
        }
        if let Some(path) = &ledger {
            let commit = git_text(&repo, &["rev-parse", "HEAD"]).unwrap_or_default();
            if let Err(message) = write_habit_ledger(
                path,
                &repo_key,
                &baseline_key,
                &model,
                &commit,
                &report,
                &friction_id,
            ) {
                let _ = writeln!(stderr, "haijiawe self habit --evolve: ledger: {message}");
                report.ok = false;
                report.result = "ledger-failed".to_string();
            }
        }
    }

    render_habit_evolve(options.json, &report, stdout, stderr)
}

pub(super) fn habit_recheck(
    options: &HabitEvolveOptions,
    repair_json: &Value,
    friction_id: &str,
    stderr: &mut dyn Write,
) -> (Option<String>, Option<String>, Option<String>) {
    let mut recheck_args: Vec<String> = Vec::new();
    if let Some(sessions) = &options.sessions {
        recheck_args.push("--sessions".to_string());
        recheck_args.push(sessions.display().to_string());
    }
    if let Some(days) = options.days {
        recheck_args.push("--days".to_string());
        recheck_args.push(days.to_string());
    }
    if let Some(limit) = options.limit {
        recheck_args.push("--limit".to_string());
        recheck_args.push(limit.to_string());
    }
    if let Some(out) = &options.out {
        recheck_args.push("--out".to_string());
        recheck_args.push(out.display().to_string());
    }
    if let Some(session) = repair_json["session"].as_str().filter(|id| !id.is_empty()) {
        recheck_args.push("--exclude-session".to_string());
        recheck_args.push(session.to_string());
    }
    recheck_args.push("--json".to_string());
    let mut recheck_stdout = Vec::new();
    let recheck_exit = crate::habit::run(&recheck_args, &mut recheck_stdout, stderr);
    if recheck_exit != EXIT_OK {
        return (
            None,
            None,
            Some("the recheck run failed or wrote no JSON".to_string()),
        );
    }
    let recheck: Value = match serde_json::from_slice(&recheck_stdout) {
        Ok(value) => value,
        Err(_) => {
            return (
                None,
                None,
                Some("the recheck run failed or wrote no JSON".to_string()),
            );
        }
    };
    let post_report = recheck["report"]
        .as_str()
        .filter(|path| !path.is_empty())
        .map(str::to_string);
    match recheck["frictions"].as_array().and_then(|items| {
        items
            .iter()
            .find(|item| item["id"].as_str() == Some(friction_id))
    }) {
        Some(item) => (Some(friction_metric(item)), post_report, None),
        None => (
            None,
            post_report,
            Some(format!("{friction_id} is absent from the recheck report")),
        ),
    }
}

pub(super) fn habit_gate(pre: &str, post: &str) -> &'static str {
    match (habit_count(pre), habit_count(post)) {
        (Some(pre), Some(post)) if post < pre => "better",
        (Some(pre), Some(post)) if post == pre => "flat",
        (Some(_), Some(_)) => "worse",
        _ => "unknown",
    }
}

pub(super) fn write_habit_ledger(
    path: &Path,
    repo_key: &str,
    baseline_key: &str,
    model: &str,
    commit: &str,
    report: &HabitEvolveReport,
    friction_id: &str,
) -> Result<(), String> {
    let run_root = report
        .repair
        .as_ref()
        .and_then(|repair| repair["runRoot"].as_str())
        .filter(|path| !path.is_empty())
        .unwrap_or(&report.habit_report);
    let entry = EvolveLedgerEntry {
        recorded_at: haijiawe_market::store::now_rfc3339(),
        repo: repo_key.to_string(),
        baseline: baseline_key.to_string(),
        model: model.to_string(),
        commit: commit.to_string(),
        pre_score: report.pre_metric.clone().unwrap_or_default(),
        post_score: report
            .post_metric
            .clone()
            .or_else(|| Some("not-rechecked".to_string())),
        result: report.result.clone(),
        applied: report.applied,
        failed_task: None,
        friction: Some(friction_id.to_string()),
        generation: report.generation,
        tag: report.tag.clone(),
        run_root: run_root.to_string(),
    };
    append_ledger(path, &entry)
}

pub(super) fn friction_metric(friction: &Value) -> String {
    let id = friction["id"].as_str().unwrap_or("H?");
    let count = friction["count"].as_u64().unwrap_or(0);
    format!("{id}={count}")
}

pub(super) fn render_habit_evolve(
    json: bool,
    report: &HabitEvolveReport,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    if json {
        match serde_json::to_string(report) {
            Ok(text) => {
                let _ = writeln!(stdout, "{text}");
            }
            Err(err) => {
                let _ = writeln!(stderr, "haijiawe self habit --evolve: encode: {err}");
                return EXIT_FAILURE;
            }
        }
    } else {
        let mut text = String::new();
        text.push_str(&format!("self habit --evolve: {}\n", report.result));
        text.push_str(&format!(
            "  applied:  {}\n",
            if report.applied { "yes" } else { "no" }
        ));
        if let Some(gate) = &report.gate {
            text.push_str(&format!("  gate:     {gate}\n"));
        }
        if let Some(friction) = &report.friction {
            text.push_str(&format!(
                "  friction: {} — {}\n",
                friction["id"].as_str().unwrap_or("H?"),
                friction["title"].as_str().unwrap_or("(untitled)")
            ));
            text.push_str(&format!(
                "  count:    {} (pre)\n",
                friction["count"].as_u64().unwrap_or(0)
            ));
        } else {
            text.push_str("  friction: none\n");
        }
        text.push_str(&format!("  ruler:    v{}\n", report.metric_version));
        text.push_str(&format!("  report:   {}\n", report.habit_report));
        if let Some(brief) = &report.brief {
            text.push_str(&format!("  brief:    {brief}\n"));
        }
        if let Some(repair) = &report.repair {
            text.push_str(&format!(
                "  repair:   ok={} applied={} result={}\n",
                repair["ok"].as_bool().unwrap_or(false),
                repair["applied"].as_bool().unwrap_or(false),
                repair["result"].as_str().unwrap_or("?")
            ));
            if let Some(check) = repair["check"].as_object() {
                text.push_str(&format!(
                    "  check:    ok={} exit={}\n",
                    check.get("ok").and_then(Value::as_bool).unwrap_or(false),
                    check.get("exit").and_then(Value::as_i64).unwrap_or(-1)
                ));
            }
            if let Some(worktree) = repair["worktree"].as_str() {
                text.push_str(&format!("  worktree: {worktree}\n"));
            }
        }
        if let Some(tag) = &report.tag {
            text.push_str(&format!("  tag:      {tag}\n"));
            text.push_str(&format!("  review:   haijiawe self review --to {tag}\n"));
        }
        if report.dry_run {
            text.push_str("  model:    not run (--dry-run)\n");
        } else if report.post_metric.is_some() {
            text.push_str(&format!(
                "  count:    {} (post, same window)\n",
                report.post_metric.as_deref().unwrap_or("?")
            ));
        } else if report.applied && report.post_metric.is_none() {
            text.push_str("  count:    not-rechecked (pass --recheck to compare)\n");
        }
        if let Some(err) = &report.post_error {
            text.push_str(&format!("  recheck:  {err}\n"));
        }
        let _ = stdout.write_all(text.as_bytes());
    }
    if report.ok {
        EXIT_OK
    } else {
        EXIT_FAILURE
    }
}
