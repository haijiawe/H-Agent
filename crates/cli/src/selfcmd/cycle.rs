//! `self cycle`: run one full repair-to-eval round in a worktree.

use super::*;

pub(super) fn cycle(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        let _ = stdout.write_all(CYCLE_USAGE.as_bytes());
        return EXIT_OK;
    }
    let options = match parse_cycle(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };
    let model = if options.model.trim().is_empty() {
        configured_model().unwrap_or_default()
    } else {
        options.model.trim().to_string()
    };
    let run_root = options
        .out
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join("haijiawe-cycle").join(run_id()));

    let repo = match primary_repo_root() {
        Ok(path) => path,
        Err(message) => {
            let _ = writeln!(stderr, "haijiawe self: repository: {message}");
            return EXIT_FAILURE;
        }
    };
    if let Err(message) = require_clean(&repo) {
        let _ = writeln!(stderr, "haijiawe self: {message}");
        return EXIT_FAILURE;
    }

    if options.dry_run {
        let report = CycleReport {
            ok: true,
            dry_run: true,
            task: options.task.clone(),
            model,
            max_rounds: options.rounds,
            result: "dry-run".to_string(),
            applied: false,
            run_root: run_root.display().to_string(),
            rounds: Vec::new(),
        };
        return render_cycle(options.json, &report, stdout, stderr);
    }

    if let Err(err) = fs::create_dir_all(&run_root) {
        let _ = writeln!(
            stderr,
            "haijiawe self: cannot create {}: {err}",
            run_root.display()
        );
        return EXIT_FAILURE;
    }
    // The eval child runs with the repository as its working directory. Make
    // the evidence root absolute before passing it down, or a relative --out
    // would be resolved against the repository instead of the caller. Do not
    // canonicalize: on Windows that adds a `\\?\` verbatim prefix to every
    // report path, which is valid but unreadable.
    let run_root = if run_root.is_absolute() {
        run_root
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&run_root))
            .unwrap_or(run_root)
    };

    let mut report = CycleReport {
        ok: false,
        dry_run: false,
        task: options.task.clone(),
        model: model.clone(),
        max_rounds: options.rounds,
        result: "rounds-exhausted".to_string(),
        applied: false,
        run_root: run_root.display().to_string(),
        rounds: Vec::new(),
    };

    for round in 1..=options.rounds {
        let round_root = run_root.join(format!("round-{round:02}"));
        if let Err(err) = fs::create_dir_all(&round_root) {
            let _ = writeln!(
                stderr,
                "haijiawe self: cannot create {}: {err}",
                round_root.display()
            );
            report.result = "eval-error".to_string();
            report.ok = false;
            break;
        }

        let eval = run_cycle_eval(&round_root, &options.task, &model, &repo);
        let passed = eval.exit == 0;
        let brief = if passed {
            None
        } else {
            latest_brief(&round_root)
        };
        let mut row = CycleRound {
            round,
            eval_exit: eval.exit,
            eval_passed: passed,
            brief: brief.as_ref().map(|path| path.display().to_string()),
            eval_log: Some(eval.log),
            repair_exit: None,
            repair_error: None,
            repair: None,
        };

        if passed {
            report.result = "passed".to_string();
            report.ok = true;
            report.rounds.push(row);
            break;
        }

        let Some(brief) = brief else {
            report.result = "eval-failed".to_string();
            report.ok = false;
            report.rounds.push(row);
            break;
        };

        let repair_args = cycle_repair_args(
            &brief,
            &options.task,
            &model,
            options.verify.as_deref(),
            options.no_verify,
            options.apply,
        );

        let mut repair_out = Vec::new();
        let mut repair_err = Vec::new();
        let repair_exit = repair(&repair_args, &mut repair_out, &mut repair_err);
        let repair_json: Option<Value> = serde_json::from_slice(&repair_out).ok();
        let repair_ok = repair_exit == EXIT_OK
            && repair_json
                .as_ref()
                .and_then(|value| value.get("ok"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let applied = repair_json
            .as_ref()
            .and_then(|value| value.get("applied"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        row.repair_exit = Some(repair_exit);
        row.repair = repair_json;
        if !repair_ok {
            let text = String::from_utf8_lossy(&repair_err);
            let text = text.trim();
            if !text.is_empty() {
                row.repair_error = Some(tail_chars(text, 600));
            }
        }
        report.rounds.push(row);

        if !repair_ok {
            report.result = "repair-failed".to_string();
            report.ok = false;
            break;
        }
        if !applied {
            if options.apply {
                report.result = "apply-failed".to_string();
                report.ok = false;
                break;
            }
            report.result = "proposal".to_string();
            report.ok = true;
            break;
        }

        report.applied = true;
        report.result = "repaired".to_string();
        report.ok = true;
    }

    render_cycle(options.json, &report, stdout, stderr)
}

fn render_cycle(
    json: bool,
    report: &CycleReport,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    if json {
        match serde_json::to_string_pretty(report) {
            Ok(text) => {
                let _ = writeln!(stdout, "{text}");
            }
            Err(err) => {
                let _ = writeln!(stderr, "haijiawe self: json: {err}");
                return EXIT_FAILURE;
            }
        }
    } else {
        let _ = writeln!(
            stdout,
            "self cycle: {}",
            if report.ok { "ok" } else { "FAILED" }
        );
        let _ = writeln!(stdout, "  task:    {}", report.task);
        let _ = writeln!(
            stdout,
            "  model:   {}",
            if report.model.is_empty() {
                "(configured)"
            } else {
                &report.model
            }
        );
        let _ = writeln!(
            stdout,
            "  rounds:  {} of at most {}",
            report.rounds.len(),
            report.max_rounds
        );
        let _ = writeln!(stdout, "  result:  {}", report.result);
        let _ = writeln!(stdout, "  run:     {}", report.run_root);
        if report.dry_run {
            let _ = writeln!(
                stdout,
                "  plan:    eval --general --live --task {} --keep, then self repair on a failure",
                report.task
            );
        }
        for row in &report.rounds {
            if row.eval_passed {
                let _ = writeln!(stdout, "  round {}: eval PASS", row.round);
                continue;
            }
            let _ = writeln!(
                stdout,
                "  round {}: eval FAIL (exit {})",
                row.round, row.eval_exit
            );
            if let Some(brief) = &row.brief {
                let _ = writeln!(stdout, "    brief:  {brief}");
            }
            if let Some(log) = &row.eval_log {
                let _ = writeln!(stdout, "    log:    {log}");
            }
            if let Some(exit) = row.repair_exit {
                if let Some(repair) = &row.repair {
                    let ok = repair.get("ok").and_then(Value::as_bool).unwrap_or(false);
                    let applied = repair
                        .get("applied")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let eval_state = repair.get("eval").map(check_state).unwrap_or("SKIP");
                    let verify_state = repair.get("verify").map(check_state).unwrap_or("SKIP");
                    let _ = writeln!(
                        stdout,
                        "    repair: exits={exit} ok={} applied={} eval={eval_state} verify={verify_state}",
                        if ok { "yes" } else { "no" },
                        if applied { "yes" } else { "no" }
                    );
                    if let Some(worktree) = repair.get("worktree").and_then(Value::as_str) {
                        let _ = writeln!(stdout, "    worktree: {worktree}");
                    }
                    if let Some(patch) = repair.get("patch").and_then(Value::as_str) {
                        let _ = writeln!(stdout, "    patch:  {patch}");
                    }
                } else {
                    let _ = writeln!(stdout, "    repair: exits={exit} (no JSON report)");
                }
            }
            if let Some(error) = &row.repair_error {
                let _ = writeln!(stdout, "    error:  {error}");
            }
        }
        if report.result == "proposal" {
            let _ = writeln!(
                stdout,
                "  note:    verified patch left unmerged; inspect the worktree before deciding whether to rerun with --apply"
            );
        } else if report.result == "eval-failed" {
            let _ = writeln!(
                stdout,
                "  note:    eval failed before writing a brief; no repair was attempted"
            );
        } else if report.result == "apply-failed" {
            let _ = writeln!(
                stdout,
                "  note:    --apply was requested but the repair was not merged"
            );
        }
    }
    if report.ok {
        EXIT_OK
    } else {
        EXIT_FAILURE
    }
}
