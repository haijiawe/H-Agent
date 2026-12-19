//! The live runner: real model, real tools, per-card budgets.

use super::*;

/// Run the same cards through a real provider and the real tool executor.
///
/// Offline mode is the cheap gate: a live run against a broken card would
/// measure the card, not the model. The caller still has to ask for `--live`
/// explicitly; no default path spends tokens.
pub struct LiveOptions<'a> {
    pub suite: &'a Suite,
    pub json: bool,
    pub list: bool,
    pub task: Option<&'a str>,
    pub keep: bool,
    pub model_override: &'a str,
    pub repeat: usize,
    pub baseline: Option<&'a Path>,
    pub history: Option<&'a Path>,
    pub brief: Option<&'a Path>,
    pub gate: bool,
}

pub fn run_live(options: LiveOptions<'_>, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let LiveOptions {
        suite,
        json,
        list,
        task,
        keep,
        model_override,
        repeat,
        baseline,
        history,
        brief,
        gate,
    } = options;
    if gate {
        let Some(path) = baseline else {
            let _ = writeln!(stderr, "h-agent eval: --gate requires --baseline <file>");
            return EXIT_USAGE;
        };
        if !path.exists() {
            let _ = writeln!(
                stderr,
                "h-agent eval: --gate requires an existing baseline; record one first with --baseline"
            );
            return EXIT_USAGE;
        }
    }
    let cards = match cards_for(suite) {
        Ok(cards) => cards,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent eval: {} cards: {message}", suite.name);
            return EXIT_FAILURE;
        }
    };
    if list {
        if task.is_some() {
            let _ = writeln!(
                stderr,
                "h-agent eval: --{} --list cannot be combined with --task",
                suite.flag
            );
            return EXIT_USAGE;
        }
        return render_list(&cards, suite, json, stdout, stderr);
    }
    let selected = match select(cards, task, suite, stderr) {
        Ok(selected) => selected,
        Err(code) => return code,
    };
    let path = match h_agent_config::default_path() {
        Ok(path) => path,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent eval: config: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    let cfg = match h_agent_config::Config::load(&path) {
        Ok(cfg) => cfg,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent eval: config: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    let model = if model_override.trim().is_empty() {
        cfg.model.trim().to_string()
    } else {
        model_override.trim().to_string()
    };
    if model.is_empty() {
        let _ = writeln!(
            stderr,
            "h-agent eval: no model configured; pass --model or set config.json model"
        );
        return EXIT_USAGE;
    }
    let (provider, _label) = match crate::build_provider(&cfg) {
        Ok(provider) => provider,
        Err(err) => {
            let _ = writeln!(stderr, "h-agent eval: provider: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    let mut reports = Vec::with_capacity(selected.len() * repeat);
    for attempt in 1..=repeat {
        for card in &selected {
            let mut report = run_live_card(suite, card, &model, Arc::clone(&provider), keep);
            report.attempt = attempt;
            reports.push(report);
        }
    }
    let passed = reports.iter().filter(|report| report.passed).count();
    let total = reports.len();
    let metrics = (suite.name == "kernel").then(|| kernel_metrics(&reports));
    let baseline = match baseline {
        Some(path) => match baseline_report(path, &reports, repeat, &model, suite) {
            Ok(report) => Some(report),
            Err(message) => {
                // The cards did run. If a baseline refuses this run (for
                // example it would have to record a failing run), keep the
                // history archive and improvement brief instead of losing the
                // evidence with the error path.
                if history.is_some() || brief.is_some() {
                    let doc = LiveRunReport {
                        mode: suite.live_mode,
                        agent_ran: true,
                        model: &model,
                        recorded_at: Some(h_agent_market::store::now_rfc3339()),
                        repeat,
                        passed,
                        total,
                        tasks: &reports,
                        metrics: metrics.clone(),
                        stats: pass_stats(&reports),
                        baseline: None,
                        gate: None,
                    };
                    if let Some(dir) = history {
                        if let Err(history_message) = write_history(dir, &doc) {
                            let _ = writeln!(stderr, "h-agent eval: history: {history_message}");
                            return EXIT_FAILURE;
                        }
                    }
                    if let Some(brief_dir) = brief {
                        if let Err(brief_message) = write_briefs(brief_dir, &doc) {
                            let _ = writeln!(stderr, "h-agent eval: brief: {brief_message}");
                            return EXIT_FAILURE;
                        }
                    }
                }
                let _ = writeln!(stderr, "h-agent eval: baseline: {message}");
                return EXIT_USAGE;
            }
        },
        None => None,
    };
    let gate_report = if gate {
        Some(gate_report(baseline.as_ref()))
    } else {
        None
    };
    let doc = LiveRunReport {
        mode: suite.live_mode,
        agent_ran: true,
        model: &model,
        recorded_at: Some(h_agent_market::store::now_rfc3339()),
        repeat,
        passed,
        total,
        tasks: &reports,
        metrics,
        stats: pass_stats(&reports),
        baseline,
        gate: gate_report,
    };
    if let Some(dir) = history {
        if let Err(message) = write_history(dir, &doc) {
            let _ = writeln!(stderr, "h-agent eval: history: {message}");
            return EXIT_FAILURE;
        }
    }
    if let Some(record) = &doc.baseline {
        if record.recorded {
            if let Err(message) = write_baseline(&record.path, &doc) {
                let _ = writeln!(stderr, "h-agent eval: baseline: {message}");
                return EXIT_FAILURE;
            }
        }
    }
    if let Some(dir) = brief {
        if let Err(message) = write_briefs(dir, &doc) {
            let _ = writeln!(stderr, "h-agent eval: brief: {message}");
            return EXIT_FAILURE;
        }
    }
    if json {
        let code = crate::write_json(stdout, stderr, "eval", &doc);
        if code != EXIT_OK {
            return code;
        }
    } else {
        render_live_human(stdout, &doc);
    }
    let gate_failed = doc.gate.as_ref().is_some_and(|gate| gate.failed);
    if passed == total && !gate_failed {
        EXIT_OK
    } else {
        EXIT_FAILURE
    }
}

pub(super) fn run_live_card(
    suite: &Suite,
    card: &TaskCard,
    model: &str,
    provider: Arc<dyn Provider>,
    keep: bool,
) -> LiveTaskReport {
    let started = Instant::now();
    let base = unique_base();
    let mut report = match run_live_card_inner(suite, card, model, provider, &base) {
        Ok(report) => report,
        Err(message) => LiveTaskReport {
            id: card.id.clone(),
            title: card.title.clone(),
            attempt: 0,
            passed: false,
            checks: 0,
            steps: 0,
            model_calls: 0,
            tool_calls: 0,
            tool_errors: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cache_read_calls: 0,
            uncached_input_tokens: 0,
            first_token_ms: 0,
            total_first_token_ms: 0,
            first_token_calls: 0,
            human_interventions: 0,
            model_ms: 0,
            tool_ms: 0,
            other_ms: 0,
            elapsed_ms: 0,
            final_text: String::new(),
            error: Some(message.clone()),
            failures: vec![message],
            kept_dir: None,
        },
    };
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    report.other_ms = (report.elapsed_ms as i64 - report.model_ms - report.tool_ms).max(0);
    if keep {
        report.kept_dir = Some(base.to_string_lossy().into_owned());
    } else {
        let _ = fs::remove_dir_all(&base);
    }
    report
}

pub(super) fn run_live_card_inner(
    suite: &Suite,
    card: &TaskCard,
    model: &str,
    provider: Arc<dyn Provider>,
    base: &Path,
) -> Result<LiveTaskReport, String> {
    let workspace = base.join("workspace");
    let data_dir = base.join("data");
    fs::create_dir_all(&workspace).map_err(|err| format!("create live workspace: {err}"))?;
    fs::create_dir_all(&data_dir).map_err(|err| format!("create live data dir: {err}"))?;
    for (path, text) in &card.seeds {
        write_relative(&workspace, path, text)?;
    }
    if card.allowed_tools.iter().any(|tool| tool == "shell") {
        install_agent_shim(&workspace)?;
    }

    let inner = crate::evalcmd::ToolFactory::plain().build(&workspace, &data_dir);
    verify_allowed_tools(inner.as_ref(), &card.allowed_tools)?;
    let tools = Arc::new(CardTools::new(
        inner,
        &card.allowed_tools,
        card.budget.tool_calls,
    ));

    let log_path = data_dir
        .join("sessions")
        .join(format!("s_{}.jsonl", card.id.to_ascii_lowercase()));
    if let Some(sessions) = log_path.parent() {
        fs::create_dir_all(sessions).map_err(|err| format!("create live sessions: {err}"))?;
    }
    let store = Arc::new(
        Store::open(
            &log_path,
            StoreOptions {
                no_fsync: true,
                ..StoreOptions::default()
            },
        )
        .map_err(|err| format!("open live log: {}", err.message()))?,
    );

    let prompts: Vec<String> = if card.prompts.is_empty() {
        card.prompt.iter().cloned().collect()
    } else {
        card.prompts.clone()
    };
    let session = format!("s_{}_{}", suite.name, card.id.to_ascii_lowercase());
    let mut steps = 0;
    let mut final_text = String::new();
    let mut error = None;
    for prompt in &prompts {
        let mut options = AgentOptions::new(
            Arc::clone(&provider),
            Arc::clone(&store) as Arc<dyn EventLog>,
            model,
            session.clone(),
            workspace.to_string_lossy().into_owned(),
        );
        options.system = live_system(suite, card, &workspace);
        options.tools = Some(Arc::clone(&tools) as Arc<dyn ToolRunner>);
        options.max_steps = card.budget.steps;
        options.dispatch = crate::telemetry::dispatch(&session, model, suite.eval_label);
        let agent = match Agent::new(options) {
            Ok(agent) => agent,
            Err(err) => {
                error = Some(format!("build agent: {}", err.message()));
                break;
            }
        };
        let (result, turn_error) = agent.run(prompt);
        steps += result.steps;
        if let Some(err) = turn_error {
            error = Some(format!("agent error: {}", err.message()));
            break;
        }
        if result.reason != "completed" {
            error = Some(format!("turn reason is {}", result.reason));
            break;
        }
        final_text = result
            .final_answer
            .clone()
            .unwrap_or_else(|| result.last_text.clone());
    }

    let stats = crate::evalcmd::read_log(&store)?;
    let (checks, _, check_failures) = run_checks(&workspace, &card.checks, false);
    let mut failures = Vec::new();
    if let Some(message) = &error {
        failures.push(message.clone());
    }
    failures.extend(tools.violations());
    failures.extend(check_failures);
    Ok(LiveTaskReport {
        id: card.id.clone(),
        title: card.title.clone(),
        attempt: 0,
        passed: failures.is_empty(),
        checks,
        steps,
        model_calls: stats.requests,
        tool_calls: stats.tool_calls,
        tool_errors: stats.tool_errors,
        input_tokens: stats.input_tokens,
        output_tokens: stats.output_tokens,
        cache_read_tokens: stats.cache_read_tokens,
        cache_write_tokens: stats.cache_write_tokens,
        cache_read_calls: stats.cache_read_calls,
        uncached_input_tokens: stats.uncached_input_tokens,
        first_token_ms: stats.first_token_ms,
        total_first_token_ms: stats.total_first_token_ms,
        first_token_calls: stats.first_token_calls,
        human_interventions: stats.approvals,
        model_ms: stats.model_ms,
        tool_ms: stats.tool_ms,
        other_ms: 0,
        elapsed_ms: 0,
        final_text,
        error,
        failures,
        kept_dir: None,
    })
}

pub(super) fn live_system(suite: &Suite, card: &TaskCard, workspace: &Path) -> String {
    let exe = std::env::current_exe()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "h-agent".to_string());
    format!(
        "You are running the {} acceptance card {} ({}). Work only inside the \
         workspace {}. Use the tools you are offered. This card allows at most {} steps \
         and {} tool calls; a call outside `allowedTools` or beyond the budget is refused \
         and fails the card. Do not claim work you did not do: the files are the evidence. \
         The agent executable is at {}.",
        suite.name,
        card.id,
        card.title,
        workspace.display(),
        card.budget.steps,
        card.budget.tool_calls,
        exe
    )
}

pub(super) fn verify_allowed_tools(
    inner: &dyn ToolRunner,
    allowed: &[String],
) -> Result<(), String> {
    let available: BTreeSet<String> = inner.specs().into_iter().map(|spec| spec.name).collect();
    let missing: Vec<&str> = allowed
        .iter()
        .map(String::as_str)
        .filter(|name| !available.contains(*name))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "card allows tools the registry does not offer: {}; available: {}",
        missing.join(", "),
        available.into_iter().collect::<Vec<_>>().join(", ")
    ))
}

pub(super) fn install_agent_shim(workspace: &Path) -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|err| format!("resolve current executable for the H-Agent shim: {err}"))?;
    let exe = exe.to_string_lossy();
    #[cfg(windows)]
    let (name, body) = ("h-agent.cmd", format!("@echo off\r\n\"{exe}\" %*\r\n"));
    #[cfg(not(windows))]
    let (name, body) = ("h-agent", format!("#!/bin/sh\nexec \"{exe}\" \"$@\"\n"));
    let path = workspace.join(name);
    fs::write(&path, body).map_err(|err| format!("write {}: {err}", path.display()))?;
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&path)
            .map_err(|err| format!("stat {}: {err}", path.display()))?
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions)
            .map_err(|err| format!("chmod {}: {err}", path.display()))?;
    }
    Ok(())
}

/// The real runner, narrowed to one card's `allowedTools` and tool-call budget.
///
/// Denials are tool errors, not process errors: the model sees why a call did
/// not run and can still finish. Every denial is also recorded, because a card
/// that silently tolerated an out-of-contract tool call would be measuring the
/// wrong thing.
pub(super) struct CardTools {
    inner: Arc<dyn ToolRunner>,
    allowed: BTreeSet<String>,
    budget: usize,
    calls: Mutex<usize>,
    violations: Mutex<Vec<String>>,
}

impl CardTools {
    pub(super) fn new(inner: Arc<dyn ToolRunner>, allowed: &[String], budget: usize) -> Self {
        Self {
            inner,
            allowed: allowed.iter().cloned().collect(),
            budget,
            calls: Mutex::new(0),
            violations: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn violations(&self) -> Vec<String> {
        self.violations
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    fn violate(&self, code: &'static str, message: String) -> ToolResult {
        {
            let mut violations = self
                .violations
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if !violations.iter().any(|existing| existing == &message) {
                violations.push(message.clone());
            }
        }
        ToolResult {
            output: message,
            is_error: true,
            code: code.to_string(),
            ..ToolResult::default()
        }
    }

    fn run_guarded(
        &self,
        call: LlmCall,
        workspace: Option<&str>,
    ) -> h_agent_core::Result<ToolResult> {
        let name = call.name.clone();
        {
            let mut calls = self
                .calls
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if *calls >= self.budget {
                return Ok(self.violate(
                    "tool_budget_exhausted",
                    format!(
                        "tool call refused: this card allows at most {} calls, and that budget is spent",
                        self.budget
                    ),
                ));
            }
            *calls += 1;
        }
        if !self.allowed.contains(&name) {
            return Ok(self.violate(
                "tool_not_allowed",
                format!(
                    "tool {:?} is not in this card's allowedTools; allowed: {}",
                    name,
                    self.allowed.iter().cloned().collect::<Vec<_>>().join(", ")
                ),
            ));
        }
        match workspace {
            Some(workspace) => self.inner.run_in(call, workspace),
            None => self.inner.run(call),
        }
    }
}

impl ToolRunner for CardTools {
    fn specs(&self) -> Vec<ToolSpec> {
        self.inner
            .specs()
            .into_iter()
            .filter(|spec| self.allowed.contains(&spec.name))
            .collect()
    }

    fn run(&self, call: LlmCall) -> h_agent_core::Result<ToolResult> {
        self.run_guarded(call, None)
    }

    fn run_in(&self, call: LlmCall, workspace: &str) -> h_agent_core::Result<ToolResult> {
        self.run_guarded(call, Some(workspace))
    }

    fn parallel_safe(&self, name: &str) -> bool {
        self.allowed.contains(name) && self.inner.parallel_safe(name)
    }
}

pub(super) fn render_live_human(stdout: &mut dyn Write, doc: &LiveRunReport<'_>) {
    let reports = doc.tasks;
    let repeat = doc.repeat;
    let passed = doc.passed;
    let total = doc.total;
    let model = doc.model;
    for report in reports {
        let attempt = if repeat > 1 {
            format!("#{}/{} ", report.attempt, repeat)
        } else {
            String::new()
        };
        let _ = writeln!(
            stdout,
            "{} live {}{} {:<11} checks={} steps={} calls={} tools={} errors={} tokens={}/{} cache={}/{} hits={} uncached={} ttft={}/{} calls={} model={}ms tools={}ms other={}ms wall={}ms  {}",
            if report.passed { "PASS" } else { "FAIL" },
            attempt,
            report.id,
            report.title,
            report.checks,
            report.steps,
            report.model_calls,
            report.tool_calls,
            report.tool_errors,
            report.input_tokens,
            report.output_tokens,
            report.cache_read_tokens,
            report.cache_write_tokens,
            report.cache_read_calls,
            report.uncached_input_tokens,
            report.first_token_ms,
            report.total_first_token_ms,
            report.first_token_calls,
            report.model_ms,
            report.tool_ms,
            report.other_ms,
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
    if repeat > 1 {
        let _ = writeln!(
            stdout,
            "{passed}/{total} live attempts passed (repeat={repeat}); model={model}"
        );
        let counts = current_card_counts(reports);
        let mut per_card = Vec::new();
        for card in &counts {
            per_card.push(format!("{} {}/{}", card.id, card.passed, card.total));
        }
        let _ = writeln!(stdout, "per card: {}", per_card.join(", "));
    } else {
        let _ = writeln!(stdout, "{passed}/{total} live tasks passed; model={model}");
    }
    let stats = &doc.stats;
    let _ = writeln!(
        stdout,
        "pass rate: {}/{} ({:.1}%), Wilson 95% CI [{:.1}%, {:.1}%]",
        stats.passed,
        stats.total,
        stats.rate * 100.0,
        stats.wilson95_low * 100.0,
        stats.wilson95_high * 100.0
    );
    if !stats.flaky_cards.is_empty() {
        let flaky = stats
            .flaky_cards
            .iter()
            .map(|card| format!("{} {}/{}", card.id, card.passed, card.total))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(stdout, "flaky cards: {flaky}");
    }
    if let Some(metrics) = doc.metrics.as_ref() {
        let _ = writeln!(
            stdout,
            "kernel: success={}/{} ({:.1}%) steps={} calls={} tools={} errors={} tokens={}/{} cache={}/{} hits={} uncached={} ttft={}/{} calls={} interventions={} model={}ms tools={}ms other={}ms p50={}ms p95={}ms",
            metrics.passed,
            metrics.total,
            metrics.success_rate * 100.0,
            metrics.steps,
            metrics.model_calls,
            metrics.tool_calls,
            metrics.tool_errors,
            metrics.input_tokens,
            metrics.output_tokens,
            metrics.cache_read_tokens,
            metrics.cache_write_tokens,
            metrics.cache_read_calls,
            metrics.uncached_input_tokens,
            metrics.first_token_ms,
            metrics.total_first_token_ms,
            metrics.first_token_calls,
            metrics.human_interventions,
            metrics.model_ms,
            metrics.tool_ms,
            metrics.other_ms,
            metrics.latency_p50_ms,
            metrics.latency_p95_ms
        );
    }
    if let Some(baseline) = doc.baseline.as_ref() {
        if baseline.recorded {
            let _ = writeln!(stdout, "baseline recorded: {}", baseline.path);
        } else {
            let _ = writeln!(
                stdout,
                "baseline: {} (model={}, repeat={})",
                baseline.path, baseline.model, baseline.repeat
            );
            for card in &baseline.tasks {
                let saved_rate = card.passed as u64 * card.current_total as u64;
                let current_rate = card.current_passed as u64 * card.total as u64;
                let mark = match current_rate.cmp(&saved_rate) {
                    std::cmp::Ordering::Less => " (down)",
                    std::cmp::Ordering::Greater => " (up)",
                    std::cmp::Ordering::Equal => "",
                };
                let _ = writeln!(
                    stdout,
                    "  {} {}/{} -> {}/{}{}",
                    card.id, card.passed, card.total, card.current_passed, card.current_total, mark
                );
            }
        }
    }
    if let Some(gate) = doc.gate.as_ref() {
        if gate.failed {
            let _ = writeln!(stdout, "gate: FAIL");
            for regression in &gate.regressions {
                let _ = writeln!(
                    stdout,
                    "  - {} {}/{} is below baseline {}/{}",
                    regression.id,
                    regression.current_passed,
                    regression.current_total,
                    regression.baseline_passed,
                    regression.baseline_total
                );
            }
        } else {
            let _ = writeln!(stdout, "gate: pass");
        }
        for jitter in &gate.jitter {
            let _ = writeln!(
                stdout,
                "  - jitter (not gated): {} {}/{} vs baseline {}/{}",
                jitter.id,
                jitter.current_passed,
                jitter.current_total,
                jitter.baseline_passed,
                jitter.baseline_total
            );
        }
    }
}
