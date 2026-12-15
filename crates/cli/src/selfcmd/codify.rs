//! `self skill`: codify a grown card into an installable skill.

use super::*;

pub(super) fn codify(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        let _ = stdout.write_all(CODIFY_USAGE.as_bytes());
        return EXIT_OK;
    }
    let options = match parse_codify(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };
    let model = if options.model.trim().is_empty() {
        configured_model().unwrap_or_default()
    } else {
        options.model.trim().to_string()
    };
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
    let base = match git_text(&repo, &["rev-parse", "HEAD"]) {
        Ok(sha) => sha,
        Err(message) => {
            let _ = writeln!(stderr, "haijiawe self: HEAD: {message}");
            return EXIT_FAILURE;
        }
    };
    let run_id = run_id();
    let run_root = options
        .out
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join("haijiawe-codify").join(&run_id));
    let worktree = run_root.join("worktree");
    let branch = format!("haijiawe-codify-{run_id}");
    let session = format!("s_skill_{}", run_id.replace([':', '+'], "-"));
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
                        "haijiawe self: cannot resolve the default ledger: {}; pass --ledger or --no-ledger",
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
                let _ = writeln!(stderr, "haijiawe self: ledger: {message}");
                return EXIT_FAILURE;
            }
        },
        None => Vec::new(),
    };
    let mut report = CodifyReport {
        ok: false,
        dry_run: options.dry_run,
        from_card: options.from.clone(),
        name: options.name.clone(),
        model: model.clone(),
        repo: repo.display().to_string(),
        worktree: worktree.display().to_string(),
        branch: branch.clone(),
        base: base.clone(),
        session: session.clone(),
        agent_exit: 0,
        agent_reason: "not-run".to_string(),
        steps: 0,
        skill_path: None,
        skill_commit: None,
        install: Check::skipped("", "not-run"),
        verify: Check::skipped("", "not-run"),
        smoke: None,
        result: "dry-run".to_string(),
        applied: false,
        generation: None,
        tag: None,
        ledger: ledger.as_ref().map(|path| path.display().to_string()),
        run_root: run_root.display().to_string(),
    };
    if options.dry_run {
        report.ok = true;
        return render_codify(options.json, &report, stdout, stderr);
    }
    if model.trim().is_empty() {
        report.result = "no-model".to_string();
        let _ = writeln!(stderr, "haijiawe self: skill needs a model; pass --model");
        return render_codify(options.json, &report, stdout, stderr);
    }
    if let Err(err) = fs::create_dir_all(&run_root) {
        let _ = writeln!(
            stderr,
            "haijiawe self: cannot create {}: {err}",
            run_root.display()
        );
        return EXIT_FAILURE;
    }
    let run_root = if run_root.is_absolute() {
        run_root
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&run_root))
            .unwrap_or(run_root)
    };
    report.run_root = run_root.display().to_string();
    if let Err(message) = create_worktree(&repo, &worktree, &branch, &base) {
        let _ = writeln!(stderr, "haijiawe self: worktree: {message}");
        return EXIT_FAILURE;
    }
    if let Err(message) = exclude_agent_scratch(&worktree) {
        let _ = writeln!(stderr, "haijiawe self: worktree exclude: {message}");
        return EXIT_FAILURE;
    }
    let prompt = codify_prompt(&worktree, &options.from, &options.name);
    let child = match run_repair_turn(&worktree, &session, &model, &prompt) {
        Ok(report) => report,
        Err(message) => {
            report.result = "author-failed".to_string();
            let _ = writeln!(stderr, "haijiawe self: skill turn: {message}");
            let _ = writeln!(
                stderr,
                "haijiawe self: worktree kept at {}",
                worktree.display()
            );
            return render_codify(options.json, &report, stdout, stderr);
        }
    };
    report.agent_exit = child.exit;
    report.agent_reason = child.reason;
    report.steps = child.steps;

    let skill_relative = format!("skills/{}", options.name);
    let skill_dir = worktree.join(&skill_relative);
    let skill_file = skill_dir.join("SKILL.md");
    let status = git_text(&worktree, &["status", "--porcelain"]).unwrap_or_default();
    let only_skill = status.lines().all(|line| {
        let line = line.trim();
        line.is_empty()
            || line == format!("?? {skill_relative}/")
            || line == format!("?? {skill_relative}")
            || line == format!("?? {skill_relative}/SKILL.md")
    });
    if !skill_file.is_file() || !only_skill {
        report.result = "scope-violation".to_string();
        let _ = writeln!(
            stderr,
            "haijiawe self: the skill turn did not leave exactly one skill at {skill_relative}/SKILL.md"
        );
        let _ = writeln!(stderr, "haijiawe self: status:\n{status}");
        return render_codify(options.json, &report, stdout, stderr);
    }
    let body = match fs::read_to_string(&skill_file) {
        Ok(body) => body,
        Err(err) => {
            report.result = "skill-error".to_string();
            let _ = writeln!(stderr, "haijiawe self: read skill: {err}");
            return render_codify(options.json, &report, stdout, stderr);
        }
    };
    let missing: Vec<&str> = [
        "## When to use",
        "## Procedure",
        "## Verification",
        "## Pitfalls",
    ]
    .into_iter()
    .filter(|heading| !body.contains(heading))
    .collect();
    if !missing.is_empty() {
        report.result = "invalid-skill".to_string();
        let _ = writeln!(
            stderr,
            "haijiawe self: skill is missing required sections: {}",
            missing.join(", ")
        );
        return render_codify(options.json, &report, stdout, stderr);
    }
    report.skill_path = Some(skill_file.display().to_string());

    let install_root = run_root.join("installed");
    let install = run_skill_install(&worktree, &skill_dir, &install_root);
    report.install = install;
    if !report.install.passed {
        report.result = "invalid-skill".to_string();
        return render_codify(options.json, &report, stdout, stderr);
    }

    let verify_command = options
        .verify
        .clone()
        .unwrap_or_else(|| "cargo test --offline -p haijiawe-cli".to_string());
    let verify = if options.no_verify {
        Check::skipped(verify_command, "not-run (--no-verify)")
    } else {
        run_check(&worktree, &verify_command, &run_root.join("verify.log"))
    };
    report.verify = verify;
    if !report.verify.passed {
        report.result = "verify-failed".to_string();
        return render_codify(options.json, &report, stdout, stderr);
    }

    if let Some(card) = &options.smoke_card {
        let home = match prepare_skill_home(&run_root.join("home"), &skill_dir, &options.name) {
            Ok(home) => home,
            Err(message) => {
                report.result = "smoke-failed".to_string();
                report.smoke = Some(Check::skipped("", &message));
                return render_codify(options.json, &report, stdout, stderr);
            }
        };
        let target = repair_eval_target(&repo);
        let smoke = run_eval_card_with_home(
            &worktree,
            &target,
            card,
            &model,
            &home,
            &run_root.join("smoke.log"),
        );
        report.smoke = Some(smoke);
        if report.smoke.as_ref().map(|check| check.passed) != Some(true) {
            report.result = "smoke-failed".to_string();
            return render_codify(options.json, &report, stdout, stderr);
        }
    }

    if options.apply {
        if let Err(message) = git_text(&worktree, &["add", &skill_relative]) {
            report.result = "commit-failed".to_string();
            let _ = writeln!(stderr, "haijiawe self: git add: {message}");
            return render_codify(options.json, &report, stdout, stderr);
        }
        if let Err(message) = git_text(
            &worktree,
            &["commit", "-m", &format!("skill: 固化 {}", options.name)],
        ) {
            report.result = "commit-failed".to_string();
            let _ = writeln!(stderr, "haijiawe self: git commit: {message}");
            return render_codify(options.json, &report, stdout, stderr);
        }
        report.skill_commit = git_text(&worktree, &["rev-parse", "HEAD"]).ok();
        if let Err(message) = apply_repair(&repo, &worktree, &branch, &base) {
            report.result = "apply-failed".to_string();
            let _ = writeln!(stderr, "haijiawe self: apply: {message}");
            return render_codify(options.json, &report, stdout, stderr);
        }
        report.applied = true;
        let generation = next_generation(&ledger_entries, &repo.display().to_string());
        report.generation = Some(generation);
        if options.tag {
            match create_generation_tag(&repo, generation) {
                Ok(tag) => report.tag = Some(tag),
                Err(message) => {
                    report.result = "tag-failed".to_string();
                    let _ = writeln!(stderr, "haijiawe self: tag: {message}");
                    return render_codify(options.json, &report, stdout, stderr);
                }
            }
        }
        report.result = "codified".to_string();
        report.ok = true;
    } else {
        report.result = "proposal".to_string();
        report.ok = true;
    }

    if let Some(path) = &ledger {
        let commit = if report.applied {
            git_text(&repo, &["rev-parse", "HEAD"]).unwrap_or_else(|_| base.clone())
        } else {
            report.skill_commit.clone().unwrap_or_else(|| base.clone())
        };
        let entry = EvolveLedgerEntry {
            recorded_at: haijiawe_market::store::now_rfc3339(),
            repo: repo.display().to_string(),
            baseline: "skill".to_string(),
            model: model.clone(),
            commit,
            pre_score: "-".to_string(),
            post_score: None,
            result: report.result.clone(),
            applied: report.applied,
            failed_task: None,
            friction: None,
            generation: report.generation,
            tag: report.tag.clone(),
            run_root: report.run_root.clone(),
        };
        if let Err(message) = append_ledger(path, &entry) {
            let _ = writeln!(stderr, "haijiawe self: ledger: {message}");
            report.ok = false;
            report.result = "ledger-failed".to_string();
        }
    }
    render_codify(options.json, &report, stdout, stderr)
}

fn render_codify(
    json: bool,
    report: &CodifyReport,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    if json {
        return match serde_json::to_string_pretty(report) {
            Ok(text) => {
                let _ = writeln!(stdout, "{text}");
                if report.ok {
                    EXIT_OK
                } else {
                    EXIT_FAILURE
                }
            }
            Err(err) => {
                let _ = writeln!(stderr, "haijiawe self: json: {err}");
                EXIT_FAILURE
            }
        };
    }
    let _ = writeln!(
        stdout,
        "self skill: {}",
        if report.ok { "ok" } else { "FAILED" }
    );
    let _ = writeln!(stdout, "  result:   {}", report.result);
    let _ = writeln!(stdout, "  card:     {}", report.from_card);
    let _ = writeln!(stdout, "  skill:    {}", report.name);
    let _ = writeln!(stdout, "  repo:     {}", report.repo);
    let _ = writeln!(stdout, "  worktree: {}", report.worktree);
    let _ = writeln!(stdout, "  run:      {}", report.run_root);
    let _ = writeln!(
        stdout,
        "  author:   exit {} in {} steps: {}",
        report.agent_exit, report.steps, report.agent_reason
    );
    render_check(stdout, "install", &report.install);
    render_check(stdout, "verify", &report.verify);
    if let Some(check) = &report.smoke {
        render_check(stdout, "smoke", check);
    }
    if let Some(generation) = report.generation {
        let _ = writeln!(
            stdout,
            "  gen:      {generation}  {}",
            report.tag.as_deref().unwrap_or("-")
        );
    }
    if let Some(ledger) = &report.ledger {
        let _ = writeln!(stdout, "  ledger:   {ledger}");
    }
    if !report.ok {
        let _ = writeln!(stderr, "haijiawe self: skill failed: {}", report.result);
        EXIT_FAILURE
    } else {
        EXIT_OK
    }
}
