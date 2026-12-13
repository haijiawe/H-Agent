//! `self evolve`: apply an accepted brief to a fresh worktree, one round at a time.

use super::*;

pub(super) fn evolve(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        let _ = stdout.write_all(EVOLVE_USAGE.as_bytes());
        return EXIT_OK;
    }
    let options = match parse_evolve(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };
    let mut prep = match prepare_evolve(options, stderr) {
        Ok(prep) => prep,
        Err(code) => return code,
    };
    if prep.options.dry_run {
        let report = prep.report("dry-run");
        return render_evolve(prep.options.json, &report, stdout, stderr);
    }
    if let Err(err) = fs::create_dir_all(&prep.run_root) {
        let _ = writeln!(
            stderr,
            "agent-evolution self: cannot create {}: {err}",
            prep.run_root.display()
        );
        return EXIT_FAILURE;
    }
    match prep.ensure_baseline(stderr) {
        Ok(()) => {}
        Err(BaselineFailure::Exit(code)) => return code,
        Err(BaselineFailure::Report(report)) => {
            return render_evolve(prep.options.json, &report, stdout, stderr);
        }
    }
    let mut report = prep.report("rounds-exhausted");
    let run = EvolveRun {
        options: &prep.options,
        ledger_entries: &prep.ledger_entries,
        repo: &prep.repo,
        repo_key: &prep.repo_key,
        baseline: &prep.baseline,
        baseline_key: &prep.baseline_key,
        model: &prep.model,
        target: &prep.target,
    };
    for round in 1..=prep.options.rounds {
        if !run.run_round(&mut report, round) {
            break;
        }
    }
    prep.record_ledger(&mut report, stderr);
    render_evolve(prep.options.json, &report, stdout, stderr)
}

struct EvolvePrep {
    options: EvolveOptions,
    model: String,
    run_root: PathBuf,
    repo: PathBuf,
    baseline: PathBuf,
    baseline_key: String,
    repo_key: String,
    commit: String,
    ledger: Option<PathBuf>,
    ledger_entries: Vec<EvolveLedgerEntry>,
    target: PathBuf,
    baseline_recorded: bool,
    baseline_log: Option<String>,
}

struct EvolveRun<'a> {
    options: &'a EvolveOptions,
    ledger_entries: &'a [EvolveLedgerEntry],
    repo: &'a Path,
    repo_key: &'a str,
    baseline: &'a Path,
    baseline_key: &'a str,
    model: &'a str,
    target: &'a Path,
}

struct RoundState {
    row: EvolveRound,
    brief: Option<PathBuf>,
    restore_target: Option<usize>,
    worktree: Option<PathBuf>,
    branch: Option<String>,
    base: Option<String>,
}

enum BaselineFailure {
    Exit(i32),
    Report(Box<EvolveReport>),
}

fn prepare_evolve(options: EvolveOptions, stderr: &mut dyn Write) -> Result<EvolvePrep, i32> {
    let model = if options.model.trim().is_empty() {
        configured_model().unwrap_or_default()
    } else {
        options.model.trim().to_string()
    };
    let run_root = options.out.clone().unwrap_or_else(|| {
        std::env::temp_dir()
            .join("agent-evolution-evolve")
            .join(run_id())
    });
    let repo = match primary_repo_root() {
        Ok(path) => path,
        Err(message) => {
            let _ = writeln!(stderr, "agent-evolution self: repository: {message}");
            return Err(EXIT_FAILURE);
        }
    };
    if let Err(message) = require_clean(&repo) {
        let _ = writeln!(stderr, "agent-evolution self: {message}");
        return Err(EXIT_FAILURE);
    }
    let baseline = match resolve_baseline(&options, &repo) {
        Ok(path) => path,
        Err(message) => {
            let _ = writeln!(stderr, "agent-evolution self: baseline: {message}");
            return Err(EXIT_FAILURE);
        }
    };
    let commit = git_text(&repo, &["rev-parse", "HEAD"]).unwrap_or_default();
    let target = repair_eval_target(&repo);
    let ledger = resolve_ledger(&options, stderr)?;
    let ledger_entries = match &ledger {
        Some(path) => match read_ledger(path) {
            Ok(entries) => entries,
            Err(message) => {
                let _ = writeln!(stderr, "agent-evolution self: ledger: {message}");
                return Err(EXIT_FAILURE);
            }
        },
        None => Vec::new(),
    };
    Ok(EvolvePrep {
        model,
        run_root: absolute(run_root),
        repo_key: repo.display().to_string(),
        baseline_key: baseline.display().to_string(),
        repo,
        baseline,
        commit,
        ledger,
        ledger_entries,
        target,
        baseline_recorded: false,
        baseline_log: None,
        options,
    })
}

fn resolve_baseline(options: &EvolveOptions, repo: &Path) -> Result<PathBuf, String> {
    match &options.baseline {
        Some(path) if path.is_absolute() => Ok(path.clone()),
        Some(path) => Ok(std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.clone())),
        None => default_baseline_path(repo),
    }
}

fn resolve_ledger(options: &EvolveOptions, stderr: &mut dyn Write) -> Result<Option<PathBuf>, i32> {
    if options.no_ledger {
        return Ok(None);
    }
    let path = match &options.ledger {
        Some(path) => path.clone(),
        None => match crate::default_data_dir() {
            Ok(dir) => dir.join("evolve").join("ledger.jsonl"),
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "agent-evolution self: cannot resolve the default ledger: {}; pass --ledger or --no-ledger",
                    err.message()
                );
                return Err(EXIT_FAILURE);
            }
        },
    };
    Ok(Some(absolute(path)))
}

fn absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    }
}

impl EvolvePrep {
    fn report(&self, result: &str) -> EvolveReport {
        EvolveReport {
            ok: result == "dry-run",
            dry_run: self.options.dry_run,
            baseline: self.baseline_key.clone(),
            baseline_recorded: self.baseline_recorded,
            baseline_log: self.baseline_log.clone(),
            model: self.model.clone(),
            max_rounds: self.options.rounds,
            result: result.to_string(),
            applied: false,
            run_root: self.run_root.display().to_string(),
            ledger: self.ledger.as_ref().map(|path| path.display().to_string()),
            best_before: None,
            generation: None,
            tag: None,
            rounds: Vec::new(),
        }
    }

    fn ensure_baseline(&mut self, stderr: &mut dyn Write) -> Result<(), BaselineFailure> {
        if self.baseline.is_file() {
            return Ok(());
        }
        if let Some(parent) = self.baseline.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                let _ = writeln!(
                    stderr,
                    "agent-evolution self: cannot create {}: {err}",
                    parent.display()
                );
                return Err(BaselineFailure::Exit(EXIT_FAILURE));
            }
        }
        let baseline_root = self.run_root.join("baseline");
        if let Err(err) = fs::create_dir_all(&baseline_root) {
            let _ = writeln!(
                stderr,
                "agent-evolution self: cannot create {}: {err}",
                baseline_root.display()
            );
            return Err(BaselineFailure::Exit(EXIT_FAILURE));
        }
        let run = run_baseline_eval(
            &self.repo,
            &baseline_root,
            &self.baseline,
            &self.model,
            &self.target,
        );
        self.baseline_log = Some(run.log);
        if !self.baseline.is_file() {
            return Err(BaselineFailure::Report(Box::new(
                self.report("baseline-failed"),
            )));
        }
        self.baseline_recorded = true;
        Ok(())
    }

    fn record_ledger(&self, report: &mut EvolveReport, stderr: &mut dyn Write) {
        let Some(path) = &self.ledger else {
            return;
        };
        // One run can merge more than one generation. Record every round that
        // ended in a merge, not only the last one, so `history` and the score
        // floor see each generation. A trailing green round after an apply is
        // the run's stopping condition, not another generation, so it is
        // omitted when an earlier round already applied.
        for entry in ledger_entries_for_rounds(
            &report.rounds,
            &self.repo_key,
            &self.baseline_key,
            &self.model,
            &self.commit,
            &report.run_root,
        ) {
            if let Err(message) = append_ledger(path, &entry) {
                let _ = writeln!(stderr, "agent-evolution self: ledger: {message}");
                report.ok = false;
                report.result = "ledger-failed".to_string();
                break;
            }
        }
    }
}

impl EvolveRun<'_> {
    fn run_round(&self, report: &mut EvolveReport, round: usize) -> bool {
        let round_root = Path::new(&report.run_root).join(format!("round-{round:02}"));
        if let Err(err) = fs::create_dir_all(&round_root) {
            let _ = writeln!(
                std::io::stderr(),
                "agent-evolution self: cannot create {}: {err}",
                round_root.display()
            );
            report.result = "eval-error".to_string();
            report.ok = false;
            return false;
        }
        let eval = run_full_eval(
            self.repo,
            &round_root,
            self.baseline,
            self.model,
            self.target,
        );
        let passed = eval.exit == EXIT_OK;
        let (score, failed_task) = eval_summary(&round_root.join("eval.json"));
        let brief = if passed {
            None
        } else {
            latest_brief(&round_root)
        };
        let row = EvolveRound {
            round,
            eval_exit: eval.exit,
            eval_passed: passed,
            score: score.clone(),
            failed_task,
            brief: brief.as_ref().map(|path| path.display().to_string()),
            eval_log: Some(eval.log),
            repair_exit: None,
            repair_error: None,
            repair: None,
            post_eval_exit: None,
            post_eval_passed: None,
            post_score: None,
            post_eval_log: None,
            generation: None,
            tag: None,
            result: "running".to_string(),
            commit: None,
            applied: false,
        };
        let mut state = RoundState {
            row,
            brief,
            restore_target: None,
            worktree: None,
            branch: None,
            base: None,
        };
        if let Some(stop) = self.check_pre_eval(report, &mut state) {
            return !stop;
        }
        if !self.repair_round(report, &mut state) {
            return false;
        }
        self.verify_round(report, &mut state, &round_root)
    }

    fn check_pre_eval(&self, report: &mut EvolveReport, state: &mut RoundState) -> Option<bool> {
        if let Some((pre_passed, total)) = parse_score(&state.row.score) {
            if let Some(best) = best_applied_score(
                self.ledger_entries,
                self.repo_key,
                self.baseline_key,
                self.model,
                total,
            ) {
                report.best_before = Some(format!("{best}/{total}"));
                if pre_passed < best {
                    if !self.options.restore {
                        fail_round(report, "ledger-regressed", std::mem::take(&mut state.row));
                        return Some(true);
                    }
                    state.restore_target = Some(best);
                }
            }
        }
        if state.row.eval_passed {
            let result = if report.applied { "evolved" } else { "passed" };
            succeed_round(report, result, std::mem::take(&mut state.row));
            return Some(true);
        }
        if state.row.eval_exit == EXIT_USAGE {
            fail_round(report, "eval-error", std::mem::take(&mut state.row));
            return Some(true);
        }
        if state.row.failed_task.is_none() || state.brief.is_none() {
            fail_round(report, "eval-failed", std::mem::take(&mut state.row));
            return Some(true);
        }
        None
    }

    fn repair_round(&self, report: &mut EvolveReport, state: &mut RoundState) -> bool {
        let (Some(brief), Some(failed_task)) =
            (state.brief.as_ref(), state.row.failed_task.as_ref())
        else {
            fail_round(report, "eval-failed", std::mem::take(&mut state.row));
            return false;
        };
        let repair_args = cycle_repair_args(
            brief,
            failed_task,
            self.model,
            self.options.verify.as_deref(),
            self.options.no_verify,
            false,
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
        state.row.repair_exit = Some(repair_exit);
        state.row.repair = repair_json.clone();
        if !repair_ok {
            let text = String::from_utf8_lossy(&repair_err);
            let text = text.trim();
            if !text.is_empty() {
                state.row.repair_error = Some(tail_chars(text, 600));
            }
            fail_round(report, "repair-failed", std::mem::take(&mut state.row));
            return false;
        }
        let Some(repair) = repair_json.as_ref() else {
            fail_round(report, "repair-failed", std::mem::take(&mut state.row));
            return false;
        };
        let (Some(worktree), Some(branch), Some(base)) = (
            repair.get("worktree").and_then(Value::as_str),
            repair.get("branch").and_then(Value::as_str),
            repair.get("base").and_then(Value::as_str),
        ) else {
            fail_round(report, "repair-failed", std::mem::take(&mut state.row));
            return false;
        };
        state.worktree = Some(PathBuf::from(worktree));
        state.branch = Some(branch.to_string());
        state.base = Some(base.to_string());
        true
    }

    fn verify_round(
        &self,
        report: &mut EvolveReport,
        state: &mut RoundState,
        round_root: &Path,
    ) -> bool {
        let post_root = round_root.join("post");
        if let Err(err) = fs::create_dir_all(&post_root) {
            let _ = writeln!(
                std::io::stderr(),
                "agent-evolution self: cannot create {}: {err}",
                post_root.display()
            );
            fail_round(report, "eval-error", std::mem::take(&mut state.row));
            return false;
        }
        let Some(worktree) = state.worktree.as_ref() else {
            fail_round(report, "repair-failed", std::mem::take(&mut state.row));
            return false;
        };
        let post = run_full_eval(worktree, &post_root, self.baseline, self.model, self.target);
        let post_score = eval_summary(&post_root.join("eval.json")).0;
        state.row.post_eval_exit = Some(post.exit);
        state.row.post_eval_passed = Some(post.exit == EXIT_OK);
        state.row.post_score = Some(post_score.clone());
        state.row.post_eval_log = Some(post.log);
        if post.exit != EXIT_OK {
            fail_round(report, "regressed", std::mem::take(&mut state.row));
            return false;
        }
        if !strictly_stronger(&state.row.score, &post_score) {
            fail_round(report, "not-stronger", std::mem::take(&mut state.row));
            return false;
        }
        if state.restore_target.is_some()
            && state
                .restore_target
                .map(|best| restore_reaches(&state.row.score, &post_score, best))
                != Some(true)
        {
            fail_round(report, "not-stronger", std::mem::take(&mut state.row));
            return false;
        }
        if state.restore_target.is_none() {
            if let Some((best_passed, best_total)) =
                report.best_before.as_deref().and_then(parse_score)
            {
                if let Some((post_passed, total)) = parse_score(&post_score) {
                    if total == best_total && post_passed <= best_passed {
                        fail_round(report, "not-stronger", std::mem::take(&mut state.row));
                        return false;
                    }
                }
            }
        }
        if !self.options.apply {
            succeed_round(report, "proposal", std::mem::take(&mut state.row));
            return false;
        }
        self.apply_round(report, state, &post_score)
    }

    fn apply_round(
        &self,
        report: &mut EvolveReport,
        state: &mut RoundState,
        post_score: &str,
    ) -> bool {
        let (Some(worktree), Some(branch), Some(base)) = (
            state.worktree.as_ref(),
            state.branch.as_deref(),
            state.base.as_deref(),
        ) else {
            fail_round(report, "repair-failed", std::mem::take(&mut state.row));
            return false;
        };
        match apply_repair(self.repo, worktree, branch, base) {
            Ok(()) => {
                state.row.applied = true;
                report.applied = true;
                let generation = next_generation(self.ledger_entries, self.repo_key)
                    + report.rounds.iter().filter(|round| round.applied).count();
                state.row.generation = Some(generation);
                report.generation = Some(generation);
                if self.options.tag {
                    match create_generation_tag(self.repo, generation) {
                        Ok(tag) => {
                            state.row.tag = Some(tag.clone());
                            report.tag = Some(tag);
                        }
                        Err(message) => {
                            state.row.result = "tag-failed".to_string();
                            state.row.commit = git_text(self.repo, &["rev-parse", "HEAD"]).ok();
                            let _ =
                                writeln!(std::io::stderr(), "agent-evolution self: tag: {message}");
                            fail_round(report, "tag-failed", std::mem::take(&mut state.row));
                            return false;
                        }
                    }
                }
                let restored = state
                    .restore_target
                    .map(|best| {
                        parse_score(post_score)
                            .map(|(passed, _)| passed == best)
                            .unwrap_or(false)
                    })
                    .unwrap_or(false);
                let result = if restored { "restored" } else { "evolved" };
                state.row.result = result.to_string();
                state.row.commit = git_text(self.repo, &["rev-parse", "HEAD"]).ok();
                succeed_round(report, result, std::mem::take(&mut state.row));
                report.ok
            }
            Err(message) => {
                let _ = writeln!(std::io::stderr(), "agent-evolution self: apply: {message}");
                fail_round(report, "apply-failed", std::mem::take(&mut state.row));
                false
            }
        }
    }
}

fn fail_round(report: &mut EvolveReport, result: &str, mut row: EvolveRound) {
    report.result = result.to_string();
    report.ok = false;
    row.result = result.to_string();
    report.rounds.push(row);
}

fn succeed_round(report: &mut EvolveReport, result: &str, mut row: EvolveRound) {
    report.result = result.to_string();
    report.ok = true;
    row.result = result.to_string();
    report.rounds.push(row);
}

fn render_evolve(
    json: bool,
    report: &EvolveReport,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    if json {
        match serde_json::to_string_pretty(report) {
            Ok(text) => {
                let _ = writeln!(stdout, "{text}");
            }
            Err(err) => {
                let _ = writeln!(stderr, "agent-evolution self: json: {err}");
                return EXIT_FAILURE;
            }
        }
    } else {
        render_evolve_text(report, stdout);
    }
    if report.ok {
        EXIT_OK
    } else {
        EXIT_FAILURE
    }
}

fn render_evolve_text(report: &EvolveReport, stdout: &mut dyn Write) {
    let _ = writeln!(
        stdout,
        "self evolve: {}",
        if report.ok { "ok" } else { "FAILED" }
    );
    let _ = writeln!(stdout, "  baseline: {}", report.baseline);
    if report.baseline_recorded {
        let _ = writeln!(stdout, "  recorded: yes");
    }
    if let Some(log) = &report.baseline_log {
        let _ = writeln!(stdout, "  baseline log: {log}");
    }
    let _ = writeln!(
        stdout,
        "  model:    {}",
        if report.model.is_empty() {
            "(configured)"
        } else {
            &report.model
        }
    );
    let _ = writeln!(
        stdout,
        "  rounds:   {} of at most {}",
        report.rounds.len(),
        report.max_rounds
    );
    let _ = writeln!(stdout, "  result:   {}", report.result);
    let _ = writeln!(stdout, "  run:      {}", report.run_root);
    if let Some(ledger) = &report.ledger {
        let _ = writeln!(stdout, "  ledger:   {ledger}");
    }
    if let Some(best) = &report.best_before {
        let _ = writeln!(stdout, "  best:     {best}");
    }
    if let Some(generation) = report.generation {
        let _ = writeln!(stdout, "  gen:      {generation}");
    }
    if let Some(tag) = &report.tag {
        let _ = writeln!(stdout, "  tag:      {tag}");
        let _ = writeln!(stdout, "  review:   agent-evolution self review --to {tag}");
    }
    for row in &report.rounds {
        render_evolve_round(row, stdout);
    }
}

fn render_evolve_round(row: &EvolveRound, stdout: &mut dyn Write) {
    let _ = writeln!(
        stdout,
        "  round {}: eval {} score {}",
        row.round,
        if row.eval_passed { "PASS" } else { "FAIL" },
        row.score
    );
    if let Some(task) = &row.failed_task {
        let _ = writeln!(stdout, "    failed: {task}");
    }
    if let Some(brief) = &row.brief {
        let _ = writeln!(stdout, "    brief:  {brief}");
    }
    if let Some(code) = row.repair_exit {
        let _ = writeln!(stdout, "    repair: exit {code}");
    }
    if let Some(summary) = row
        .repair
        .as_ref()
        .and_then(|repair| repair.get("agentSummary"))
        .and_then(Value::as_str)
    {
        let _ = writeln!(stdout, "    change:");
        for line in summary.lines() {
            let _ = writeln!(stdout, "      {line}");
        }
    }
    if let Some(error) = &row.repair_error {
        let _ = writeln!(stdout, "    error:  {error}");
    }
    if let Some(post) = &row.post_score {
        let _ = writeln!(
            stdout,
            "    post:   eval {} score {}",
            if row.post_eval_passed.unwrap_or(false) {
                "PASS"
            } else {
                "FAIL"
            },
            post
        );
    }
    if row.applied {
        let _ = writeln!(stdout, "    applied: yes");
    }
}
