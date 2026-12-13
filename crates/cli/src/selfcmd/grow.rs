//! `self grow`: turn a brief into new eval cards, optionally verifying them.

use super::*;

pub(super) fn grow(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        let _ = stdout.write_all(GROW_USAGE.as_bytes());
        return EXIT_OK;
    }
    let options = match parse_grow(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };
    let mut ctx = match GrowCtx::prepare(options, stderr) {
        Ok(ctx) => ctx,
        Err(code) => return code,
    };
    let mut report = ctx.report();
    if ctx.options.dry_run {
        report.ok = true;
        return render_grow(ctx.options.json, &report, stdout, stderr);
    }
    if ctx.model.trim().is_empty() {
        report.result = "no-model".to_string();
        let _ = writeln!(
            stderr,
            "agent-evolution self: grow needs a model; pass --model"
        );
        return render_grow(ctx.options.json, &report, stdout, stderr);
    }
    if let Err(()) = ctx.run(&mut report, stderr) {
        return render_grow(ctx.options.json, &report, stdout, stderr);
    }
    ctx.record_ledger(&mut report, stderr);
    render_grow(ctx.options.json, &report, stdout, stderr)
}

struct GrowCtx {
    options: GrowOptions,
    model: String,
    repo: PathBuf,
    base: String,
    run_root: PathBuf,
    worktree: PathBuf,
    branch: String,
    session: String,
    ledger: Option<PathBuf>,
    ledger_entries: Vec<EvolveLedgerEntry>,
}

struct GrowCard {
    id: String,
    old_total: usize,
    name: String,
}

impl GrowCtx {
    fn prepare(options: GrowOptions, stderr: &mut dyn Write) -> Result<Self, i32> {
        let model = if options.model.trim().is_empty() {
            configured_model().unwrap_or_default()
        } else {
            options.model.trim().to_string()
        };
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
        let base = match git_text(&repo, &["rev-parse", "HEAD"]) {
            Ok(sha) => sha,
            Err(message) => {
                let _ = writeln!(stderr, "agent-evolution self: HEAD: {message}");
                return Err(EXIT_FAILURE);
            }
        };
        let run_id = run_id();
        let run_root = options.out.clone().unwrap_or_else(|| {
            std::env::temp_dir()
                .join("agent-evolution-grow")
                .join(&run_id)
        });
        let worktree = run_root.join("worktree");
        let branch = format!("agent-evolution-grow-{run_id}");
        let session = format!("s_grow_{}", run_id.replace([':', '+'], "-"));
        let ledger = resolve_grow_ledger(&options, stderr)?;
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
        Ok(Self {
            options,
            model,
            repo,
            base,
            run_root,
            worktree,
            branch,
            session,
            ledger,
            ledger_entries,
        })
    }

    fn report(&self) -> GrowReport {
        GrowReport {
            ok: false,
            dry_run: self.options.dry_run,
            from_card: self.options.from.clone(),
            new_card: "?".to_string(),
            model: self.model.clone(),
            repo: self.repo.display().to_string(),
            worktree: self.worktree.display().to_string(),
            branch: self.branch.clone(),
            base: self.base.clone(),
            session: self.session.clone(),
            agent_exit: 0,
            agent_reason: "not-run".to_string(),
            steps: 0,
            card_path: None,
            card_commit: None,
            offline: Check::skipped("", "not-run"),
            live: Check::skipped("", "not-run"),
            pre_full: None,
            pre_score: None,
            repair_exit: None,
            repair_error: None,
            repair: None,
            post_full: None,
            post_score: None,
            result: "dry-run".to_string(),
            applied: false,
            generation: None,
            tag: None,
            ledger: self.ledger.as_ref().map(|path| path.display().to_string()),
            run_root: self.run_root.display().to_string(),
        }
    }

    fn run(&mut self, report: &mut GrowReport, stderr: &mut dyn Write) -> Result<(), ()> {
        self.create_workspace(report, stderr)?;
        let card = self.author_card(report, stderr)?;
        self.verify_card(&card, report, stderr)?;
        self.commit_and_check_before(&card, report, stderr)?;
        self.repair(&card, report, stderr)?;
        self.check_after(report, stderr)?;
        self.finish(report, stderr)?;
        Ok(())
    }

    fn create_workspace(
        &mut self,
        report: &mut GrowReport,
        stderr: &mut dyn Write,
    ) -> Result<(), ()> {
        if let Err(err) = fs::create_dir_all(&self.run_root) {
            let _ = writeln!(
                stderr,
                "agent-evolution self: cannot create {}: {err}",
                self.run_root.display()
            );
            return Err(());
        }
        self.run_root = absolute(self.run_root.clone());
        report.run_root = self.run_root.display().to_string();
        if let Err(message) = create_worktree(&self.repo, &self.worktree, &self.branch, &self.base)
        {
            let _ = writeln!(stderr, "agent-evolution self: worktree: {message}");
            return Err(());
        }
        if let Err(message) = exclude_agent_scratch(&self.worktree) {
            let _ = writeln!(stderr, "agent-evolution self: worktree exclude: {message}");
            return Err(());
        }
        Ok(())
    }

    fn author_card(&self, report: &mut GrowReport, stderr: &mut dyn Write) -> Result<GrowCard, ()> {
        match &self.options.card {
            Some(card_file) => self.replay_card(card_file, report, stderr),
            None => self.author_turn(report, stderr),
        }
    }

    fn replay_card(
        &self,
        card_file: &Path,
        report: &mut GrowReport,
        stderr: &mut dyn Write,
    ) -> Result<GrowCard, ()> {
        let text = match fs::read_to_string(card_file) {
            Ok(text) => text,
            Err(err) => {
                report.result = "card-error".to_string();
                let _ = writeln!(
                    stderr,
                    "agent-evolution self: read replay card {}: {err}",
                    card_file.display()
                );
                return Err(());
            }
        };
        let value: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(err) => {
                report.result = "invalid-card".to_string();
                let _ = writeln!(
                    stderr,
                    "agent-evolution self: replay card is not JSON: {err}"
                );
                return Err(());
            }
        };
        let Some(id) = value.get("id").and_then(Value::as_str) else {
            report.result = "invalid-card".to_string();
            let _ = writeln!(stderr, "agent-evolution self: replay card has no id");
            return Err(());
        };
        if id.trim().is_empty() {
            report.result = "invalid-card".to_string();
            let _ = writeln!(stderr, "agent-evolution self: replay card has an empty id");
            return Err(());
        }
        let (_, old_total) = match next_card_id(&self.worktree) {
            Ok(value) => value,
            Err(message) => {
                report.result = "card-error".to_string();
                let _ = writeln!(stderr, "agent-evolution self: card id: {message}");
                return Err(());
            }
        };
        let name = format!("{}-harder.json", id.to_ascii_lowercase());
        let path = self.worktree.join(format!("tests/golden/general/{name}"));
        if let Some(parent) = path.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                report.result = "card-error".to_string();
                let _ = writeln!(
                    stderr,
                    "agent-evolution self: create {}: {err}",
                    parent.display()
                );
                return Err(());
            }
        }
        if let Err(err) = fs::write(&path, &text) {
            report.result = "card-error".to_string();
            let _ = writeln!(
                stderr,
                "agent-evolution self: write {}: {err}",
                path.display()
            );
            return Err(());
        }
        report.agent_reason = "replay".to_string();
        report.new_card = id.to_string();
        Ok(GrowCard {
            id: id.to_string(),
            old_total,
            name,
        })
    }

    fn author_turn(&self, report: &mut GrowReport, stderr: &mut dyn Write) -> Result<GrowCard, ()> {
        let (new_id, old_total) = match next_card_id(&self.worktree) {
            Ok(value) => value,
            Err(message) => {
                report.result = "card-error".to_string();
                let _ = writeln!(stderr, "agent-evolution self: card id: {message}");
                return Err(());
            }
        };
        let card_name = format!("{}-harder.json", new_id.to_ascii_lowercase());
        let prompt = grow_prompt(&self.worktree, &self.options.from, &new_id, &card_name);
        let child = match run_repair_turn(&self.worktree, &self.session, &self.model, &prompt) {
            Ok(report) => report,
            Err(message) => {
                report.result = "author-failed".to_string();
                let _ = writeln!(stderr, "agent-evolution self: grow turn: {message}");
                let _ = writeln!(
                    stderr,
                    "agent-evolution self: worktree kept at {}",
                    self.worktree.display()
                );
                return Err(());
            }
        };
        report.agent_exit = child.exit;
        report.agent_reason = child.reason;
        report.steps = child.steps;
        let card_relative = format!("tests/golden/general/{card_name}");
        let status = git_text(&self.worktree, &["status", "--porcelain"]).unwrap_or_default();
        let only_card = status.lines().all(|line| {
            let line = line.trim();
            line.is_empty()
                || line == format!("?? {card_relative}")
                || line == format!("?? {card_relative}/")
        });
        if !self.worktree.join(&card_relative).is_file() || !only_card {
            report.result = "scope-violation".to_string();
            let _ = writeln!(
                stderr,
                "agent-evolution self: the author turn did not leave exactly one new card at {card_relative}"
            );
            let _ = writeln!(stderr, "agent-evolution self: status:\n{status}");
            return Err(());
        }
        report.new_card = new_id.clone();
        Ok(GrowCard {
            id: new_id,
            old_total,
            name: card_name,
        })
    }

    fn verify_card(
        &self,
        card: &GrowCard,
        report: &mut GrowReport,
        stderr: &mut dyn Write,
    ) -> Result<(), ()> {
        let card_relative = format!("tests/golden/general/{}", card.name);
        let card_path = self.worktree.join(&card_relative);
        let card_text = match fs::read_to_string(&card_path) {
            Ok(text) => text,
            Err(err) => {
                report.result = "card-error".to_string();
                let _ = writeln!(stderr, "agent-evolution self: read card: {err}");
                return Err(());
            }
        };
        let card_json: Value = match serde_json::from_str(&card_text) {
            Ok(value) => value,
            Err(err) => {
                report.result = "invalid-card".to_string();
                let _ = writeln!(stderr, "agent-evolution self: card is not JSON: {err}");
                return Err(());
            }
        };
        if card_json.get("id").and_then(Value::as_str) != Some(card.id.as_str()) {
            report.result = "invalid-card".to_string();
            let _ = writeln!(stderr, "agent-evolution self: card id is not {}", card.id);
            return Err(());
        }
        report.card_path = Some(card_path.display().to_string());
        Ok(())
    }

    fn commit_and_check_before(
        &self,
        card: &GrowCard,
        report: &mut GrowReport,
        stderr: &mut dyn Write,
    ) -> Result<(), ()> {
        let target = repair_eval_target(&self.repo);
        let offline = run_offline_card(
            &self.worktree,
            &target,
            &card.id,
            &self.run_root.join("offline.log"),
        );
        report.offline = offline;
        if !report.offline.passed {
            report.result = "invalid-card".to_string();
            return Err(());
        }
        let live_root = self.run_root.join("live");
        if let Err(err) = fs::create_dir_all(&live_root) {
            report.result = "eval-error".to_string();
            let _ = writeln!(
                stderr,
                "agent-evolution self: cannot create {}: {err}",
                live_root.display()
            );
            return Err(());
        }
        let live = run_eval_card_with_brief(
            &self.worktree,
            &target,
            &card.id,
            &self.model,
            &live_root,
            &live_root.join("eval.log"),
        );
        report.live = live;
        if report.live.passed {
            report.ok = true;
            report.result = "already-capable".to_string();
            let _ = writeln!(
                stderr,
                "agent-evolution self: the new card passed unchanged; it is not harder, so it was not merged"
            );
            return Err(());
        }
        let card_relative = format!("tests/golden/general/{}", card.name);
        if let Err(message) = git_text(&self.worktree, &["add", &card_relative]) {
            report.result = "commit-failed".to_string();
            let _ = writeln!(stderr, "agent-evolution self: git add: {message}");
            return Err(());
        }
        if let Err(message) = git_text(
            &self.worktree,
            &[
                "commit",
                "-m",
                &format!("grow: 新增更难的评测卡 {}", card.id),
            ],
        ) {
            report.result = "commit-failed".to_string();
            let _ = writeln!(stderr, "agent-evolution self: git commit: {message}");
            return Err(());
        }
        report.card_commit = git_text(&self.worktree, &["rev-parse", "HEAD"]).ok();
        let pre_root = self.run_root.join("pre");
        if let Err(err) = fs::create_dir_all(&pre_root) {
            report.result = "eval-error".to_string();
            let _ = writeln!(
                stderr,
                "agent-evolution self: cannot create {}: {err}",
                pre_root.display()
            );
            return Err(());
        }
        let pre = run_all_eval(&self.worktree, &pre_root, &self.model, &target);
        let (pre_score, pre_failed) = eval_summary(&pre_root.join("eval.json"));
        report.pre_full = Some(Check {
            command: "agent-evolution eval --general --live (all cards)".to_string(),
            ran: true,
            passed: pre.exit == EXIT_OK,
            exit_code: Some(pre.exit),
            tail: format!("score {pre_score}"),
            log: Some(pre.log),
        });
        report.pre_score = Some(pre_score.clone());
        let expected_pre = format!("{}/{}", card.old_total, card.old_total + 1);
        if pre_score != expected_pre || pre_failed.as_deref() != Some(card.id.as_str()) {
            report.result = "pre-regressed".to_string();
            let _ = writeln!(
                stderr,
                "agent-evolution self: before repair the old set is not intact: {pre_score} (expected {expected_pre}, first failure {pre_failed:?})"
            );
            return Err(());
        }
        Ok(())
    }

    fn repair(
        &self,
        card: &GrowCard,
        report: &mut GrowReport,
        stderr: &mut dyn Write,
    ) -> Result<(), ()> {
        let live_root = self.run_root.join("live");
        let Some(brief) = latest_brief(&live_root) else {
            report.result = "eval-failed".to_string();
            let _ = writeln!(stderr, "agent-evolution self: no failure brief was written");
            return Err(());
        };
        let mut repair_args = vec![
            "repair".to_string(),
            brief.display().to_string(),
            "--task".to_string(),
            card.id.clone(),
            "--json".to_string(),
            "--apply".to_string(),
        ];
        if !self.model.is_empty() {
            repair_args.push("--model".to_string());
            repair_args.push(self.model.clone());
        }
        if self.options.no_verify {
            repair_args.push("--no-verify".to_string());
        } else {
            repair_args.push("--verify".to_string());
            repair_args.push(
                self.options
                    .verify
                    .clone()
                    .unwrap_or_else(|| "cargo test --offline -p agent-evolution-cli".to_string()),
            );
        }
        match run_self_repair_child(&self.worktree, &repair_args) {
            Ok((exit, value, err)) => {
                report.repair_exit = Some(exit);
                report.repair = Some(value.clone());
                if exit != EXIT_OK || value.get("ok").and_then(Value::as_bool) != Some(true) {
                    report.result = "repair-failed".to_string();
                    if !err.trim().is_empty() {
                        report.repair_error = Some(tail_chars(err.trim(), 600));
                    }
                    return Err(());
                }
                Ok(())
            }
            Err(message) => {
                report.result = "repair-failed".to_string();
                report.repair_error = Some(message);
                Err(())
            }
        }
    }

    fn check_after(&self, report: &mut GrowReport, stderr: &mut dyn Write) -> Result<(), ()> {
        let target = repair_eval_target(&self.repo);
        let post_root = self.run_root.join("post");
        if let Err(err) = fs::create_dir_all(&post_root) {
            report.result = "eval-error".to_string();
            let _ = writeln!(
                stderr,
                "agent-evolution self: cannot create {}: {err}",
                post_root.display()
            );
            return Err(());
        }
        let post = run_all_eval(&self.worktree, &post_root, &self.model, &target);
        let (post_score, post_failed) = eval_summary(&post_root.join("eval.json"));
        report.post_full = Some(Check {
            command: "agent-evolution eval --general --live (all cards)".to_string(),
            ran: true,
            passed: post.exit == EXIT_OK,
            exit_code: Some(post.exit),
            tail: format!("score {post_score}"),
            log: Some(post.log),
        });
        report.post_score = Some(post_score.clone());
        let expected_post = format!("{}/{}", self.total_cards(report), self.total_cards(report));
        if post.exit != EXIT_OK || post_score != expected_post || post_failed.is_some() {
            report.result = "regressed".to_string();
            return Err(());
        }
        Ok(())
    }

    fn total_cards(&self, report: &GrowReport) -> usize {
        report
            .pre_score
            .as_deref()
            .and_then(|score| score.split('/').next())
            .and_then(|value| value.parse::<usize>().ok())
            .map(|passed| passed + 1)
            .unwrap_or_default()
    }

    fn finish(&self, report: &mut GrowReport, stderr: &mut dyn Write) -> Result<(), ()> {
        if self.options.apply {
            if let Err(message) = apply_repair(&self.repo, &self.worktree, &self.branch, &self.base)
            {
                report.result = "apply-failed".to_string();
                let _ = writeln!(stderr, "agent-evolution self: apply: {message}");
                return Err(());
            }
            report.applied = true;
            let generation =
                next_generation(&self.ledger_entries, &self.repo.display().to_string());
            report.generation = Some(generation);
            if self.options.tag {
                match create_generation_tag(&self.repo, generation) {
                    Ok(tag) => report.tag = Some(tag),
                    Err(message) => {
                        report.result = "tag-failed".to_string();
                        let _ = writeln!(stderr, "agent-evolution self: tag: {message}");
                        return Err(());
                    }
                }
            }
            report.result = "grown".to_string();
            report.ok = true;
        } else {
            report.result = "proposal".to_string();
            report.ok = true;
        }
        Ok(())
    }

    fn record_ledger(&self, report: &mut GrowReport, stderr: &mut dyn Write) {
        let Some(path) = &self.ledger else {
            return;
        };
        let commit = if report.applied {
            git_text(&self.repo, &["rev-parse", "HEAD"]).unwrap_or_else(|_| self.base.clone())
        } else {
            report
                .card_commit
                .clone()
                .unwrap_or_else(|| self.base.clone())
        };
        let entry = EvolveLedgerEntry {
            recorded_at: agent_evolution_market::store::now_rfc3339(),
            repo: self.repo.display().to_string(),
            baseline: "grow".to_string(),
            model: self.model.clone(),
            commit,
            pre_score: report.pre_score.clone().unwrap_or_default(),
            post_score: report.post_score.clone(),
            result: report.result.clone(),
            applied: report.applied,
            failed_task: Some(report.new_card.clone()),
            friction: None,
            generation: report.generation,
            tag: report.tag.clone(),
            run_root: report.run_root.clone(),
        };
        if let Err(message) = append_ledger(path, &entry) {
            let _ = writeln!(stderr, "agent-evolution self: ledger: {message}");
            report.ok = false;
            report.result = "ledger-failed".to_string();
        }
    }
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

fn resolve_grow_ledger(
    options: &GrowOptions,
    stderr: &mut dyn Write,
) -> Result<Option<PathBuf>, i32> {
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

fn render_grow(
    json: bool,
    report: &GrowReport,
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
                let _ = writeln!(stderr, "agent-evolution self: json: {err}");
                EXIT_FAILURE
            }
        };
    }
    let _ = writeln!(
        stdout,
        "self grow: {}",
        if report.ok { "ok" } else { "FAILED" }
    );
    let _ = writeln!(stdout, "  result:   {}", report.result);
    let _ = writeln!(
        stdout,
        "  cards:    {} -> {}",
        report.from_card, report.new_card
    );
    let _ = writeln!(stdout, "  repo:     {}", report.repo);
    let _ = writeln!(stdout, "  worktree: {}", report.worktree);
    let _ = writeln!(stdout, "  run:      {}", report.run_root);
    let _ = writeln!(
        stdout,
        "  author:   exit {} in {} steps: {}",
        report.agent_exit, report.steps, report.agent_reason
    );
    render_check(stdout, "offline", &report.offline);
    render_check(stdout, "live-new", &report.live);
    if let Some(check) = &report.pre_full {
        render_check(stdout, "pre-full", check);
    }
    if let Some(score) = &report.pre_score {
        let _ = writeln!(stdout, "  pre:      {score}");
    }
    if let Some(repair) = &report.repair {
        let _ = writeln!(
            stdout,
            "  repair:   {} (exit {})",
            repair.get("ok").and_then(Value::as_bool).unwrap_or(false),
            report.repair_exit.unwrap_or(-1)
        );
        if let Some(patch) = repair.get("patch").and_then(Value::as_str) {
            let _ = writeln!(stdout, "  patch:    {patch}");
        }
    } else if let Some(error) = &report.repair_error {
        let _ = writeln!(stdout, "  repair:   {error}");
    }
    if let Some(check) = &report.post_full {
        render_check(stdout, "post-full", check);
    }
    if let Some(score) = &report.post_score {
        let _ = writeln!(stdout, "  post:     {score}");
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
        let _ = writeln!(
            stderr,
            "agent-evolution self: grow failed: {}",
            report.result
        );
        EXIT_FAILURE
    } else {
        EXIT_OK
    }
}
