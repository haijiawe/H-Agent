//! Human and JSON reports, history, baselines and gates.

use super::*;

pub(super) fn kernel_metrics(reports: &[LiveTaskReport]) -> KernelMetrics {
    let total = reports.len();
    let passed = reports.iter().filter(|report| report.passed).count();
    let mut latencies: Vec<u64> = reports.iter().map(|report| report.elapsed_ms).collect();
    latencies.sort_unstable();
    KernelMetrics {
        passed,
        total,
        success_rate: if total == 0 {
            0.0
        } else {
            passed as f64 / total as f64
        },
        metrics: RunMetrics {
            steps: reports.iter().map(|report| report.steps).sum(),
            model_calls: reports.iter().map(|report| report.model_calls).sum(),
            tool_calls: reports.iter().map(|report| report.tool_calls).sum(),
            tool_errors: reports.iter().map(|report| report.tool_errors).sum(),
            input_tokens: reports.iter().map(|report| report.input_tokens).sum(),
            output_tokens: reports.iter().map(|report| report.output_tokens).sum(),
            cache_read_tokens: reports.iter().map(|report| report.cache_read_tokens).sum(),
            cache_write_tokens: reports.iter().map(|report| report.cache_write_tokens).sum(),
            cache_read_calls: reports.iter().map(|report| report.cache_read_calls).sum(),
            uncached_input_tokens: reports
                .iter()
                .map(|report| report.uncached_input_tokens)
                .sum(),
            first_token_ms: reports.iter().map(|report| report.first_token_ms).sum(),
            total_first_token_ms: reports
                .iter()
                .map(|report| report.total_first_token_ms)
                .sum(),
            first_token_calls: reports.iter().map(|report| report.first_token_calls).sum(),
            human_interventions: reports
                .iter()
                .map(|report| report.human_interventions)
                .sum(),
            model_ms: reports.iter().map(|report| report.model_ms).sum(),
            tool_ms: reports.iter().map(|report| report.tool_ms).sum(),
            other_ms: reports.iter().map(|report| report.other_ms).sum(),
        },
        latency_p50_ms: percentile(&latencies, 50),
        latency_p95_ms: percentile(&latencies, 95),
    }
}

/// Nearest-rank percentile over an already sorted slice. With eight cards this
/// is a fact about this run, not a statistically stable latency estimate.
fn percentile(sorted: &[u64], percent: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (sorted.len() * percent).div_ceil(100);
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[index]
}

pub(super) fn current_card_counts(reports: &[LiveTaskReport]) -> Vec<CardCount> {
    let mut order = Vec::new();
    let mut counts: BTreeMap<String, CardCount> = BTreeMap::new();
    for report in reports {
        let entry = counts.entry(report.id.clone()).or_insert_with(|| {
            order.push(report.id.clone());
            CardCount {
                id: report.id.clone(),
                passed: 0,
                total: 0,
            }
        });
        entry.total += 1;
        if report.passed {
            entry.passed += 1;
        }
    }
    order
        .into_iter()
        .filter_map(|id| counts.remove(&id))
        .collect()
}

/// Did this card's pass rate drop below the saved baseline?
fn rate_dropped(card: &BaselineCard) -> bool {
    let saved_rate = card.passed as u64 * card.current_total as u64;
    let current_rate = card.current_passed as u64 * card.total as u64;
    current_rate < saved_rate
}

/// A drop that is still jitter: the card passed some, but not all, of its
/// attempts and at least half of them. With `--repeat 1` this is never true
/// (an attempt is either all or none), so single-run semantics are unchanged.
fn is_jitter(card: &BaselineCard) -> bool {
    CardStability::of(card.current_passed, card.current_total) == CardStability::Flaky
}

/// The gate fires on a hard regression: the pass rate dropped and the card is
/// failing (fewer than half of its attempts passed, including zero). A card
/// that passed most attempts but not all is jitter: it is listed separately
/// and does not fail the gate, because one flaky attempt is not a regression.
pub(super) fn is_regression(card: &BaselineCard) -> bool {
    rate_dropped(card) && !is_jitter(card)
}

/// A drop that is reported as jitter rather than treated as a regression.
pub(super) fn is_gate_jitter(card: &BaselineCard) -> bool {
    rate_dropped(card) && is_jitter(card)
}

pub(super) fn gate_report(baseline: Option<&BaselineReport>) -> GateReport {
    let to_regression = |card: &BaselineCard| GateRegression {
        id: card.id.clone(),
        baseline_passed: card.passed,
        baseline_total: card.total,
        current_passed: card.current_passed,
        current_total: card.current_total,
    };
    let cards: &[BaselineCard] = baseline
        .map(|baseline| baseline.tasks.as_slice())
        .unwrap_or(&[]);
    let regressions: Vec<GateRegression> = cards
        .iter()
        .filter(|card| is_regression(card))
        .map(to_regression)
        .collect();
    let jitter: Vec<GateRegression> = cards
        .iter()
        .filter(|card| is_gate_jitter(card))
        .map(to_regression)
        .collect();
    GateReport {
        failed: !regressions.is_empty(),
        regressions,
        jitter,
    }
}

pub(super) fn write_history(dir: &Path, doc: &LiveRunReport<'_>) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|err| format!("create {}: {err}", dir.display()))?;
    let stamp = doc
        .recorded_at
        .as_deref()
        .unwrap_or("unknown")
        .replace(':', "-");
    let model = sanitize_component(doc.model);
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!(
        "{stamp}-{}-{sequence:03}-{model}.json",
        std::process::id()
    ));
    let body = serde_json::to_string_pretty(doc)
        .map_err(|err| format!("encode {}: {err}", path.display()))?;
    fs::write(&path, body).map_err(|err| format!("write {}: {err}", path.display()))?;
    Ok(path)
}

/// Turn one live run into a self-contained improvement brief.
///
/// A failed check is otherwise a line in a terminal that scrolls away. The
/// brief keeps the failure, the model's final answer, the repro command and
/// the evidence path together, so a later turn can act on it without the
/// original terminal. It deliberately does not edit code or the task card:
/// the brief is evidence, not a verdict.
pub(super) fn write_briefs(dir: &Path, doc: &LiveRunReport<'_>) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|err| format!("create {}: {err}", dir.display()))?;
    let stamp = doc
        .recorded_at
        .as_deref()
        .unwrap_or("unknown")
        .replace(':', "-");
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    let run_dir = dir.join(format!("{stamp}-{}-{sequence:03}", std::process::id()));
    fs::create_dir_all(&run_dir).map_err(|err| format!("create {}: {err}", run_dir.display()))?;

    let failed: Vec<&LiveTaskReport> = doc.tasks.iter().filter(|task| !task.passed).collect();
    let mut index = String::new();
    index.push_str("# H improvement brief\n\n");
    index.push_str(&format!("- Run: `{}`\n", doc.mode));
    index.push_str(&format!("- Model: `{}`\n", doc.model));
    index.push_str(&format!(
        "- Recorded: `{}`\n",
        doc.recorded_at.as_deref().unwrap_or("unknown")
    ));
    index.push_str(&format!("- Repeat: {}\n", doc.repeat));
    index.push_str(&format!("- Result: {}/{}\n", doc.passed, doc.total));
    index.push_str(&format!(
        "- Pass rate: {}/{} ({:.1}%), Wilson 95% CI [{:.1}%, {:.1}%]\n",
        doc.stats.passed,
        doc.stats.total,
        doc.stats.rate * 100.0,
        doc.stats.wilson95_low * 100.0,
        doc.stats.wilson95_high * 100.0
    ));
    if !doc.stats.flaky_cards.is_empty() {
        let flaky = doc
            .stats
            .flaky_cards
            .iter()
            .map(|card| format!("{} {}/{}", card.id, card.passed, card.total))
            .collect::<Vec<_>>()
            .join(", ");
        index.push_str(&format!("- Flaky cards: {flaky}\n"));
    }
    let gate_state = match &doc.gate {
        Some(gate) if gate.failed => "failed",
        Some(_) => "passed",
        None => "not requested",
    };
    index.push_str(&format!("- Gate: {gate_state}\n\n"));

    if failed.is_empty() {
        index.push_str("No failed tasks. Nothing to improve from this run.\n");
    } else {
        index.push_str("## Failed tasks\n\n");
        for (position, task) in failed.iter().enumerate() {
            let name = format!(
                "{:02}-{}-a{}.md",
                position + 1,
                sanitize_component(&task.id),
                task.attempt
            );
            index.push_str(&format!(
                "- [{} attempt {}]({}) — {} failure(s)\n",
                task.id,
                task.attempt,
                name,
                task.failures.len()
            ));
            write_task_brief(&run_dir.join(&name), doc, task)?;
        }
    }

    if let Some(gate) = &doc.gate {
        if !gate.regressions.is_empty() {
            index.push_str("\n## Gate regressions\n\n");
            for card in &gate.regressions {
                index.push_str(&format!(
                    "- {}: {}/{} -> {}/{}\n",
                    card.id,
                    card.baseline_passed,
                    card.baseline_total,
                    card.current_passed,
                    card.current_total
                ));
            }
            index.push_str(
                "\nA gate regression with no failed card is a signal to check for flakiness \
                 or a reporting bug before changing the task.\n",
            );
        }
        if !gate.jitter.is_empty() {
            index.push_str("\n## Gate jitter (reported, not gated)\n\n");
            for card in &gate.jitter {
                index.push_str(&format!(
                    "- {}: {}/{} -> {}/{}\n",
                    card.id,
                    card.baseline_passed,
                    card.baseline_total,
                    card.current_passed,
                    card.current_total
                ));
            }
            index.push_str(
                "\nThese cards passed at least half of their attempts; rerun them with \
                 `--repeat` before treating the drop as a regression.\n",
            );
        }
    }

    let index_path = run_dir.join("index.md");
    fs::write(&index_path, index)
        .map_err(|err| format!("write {}: {err}", index_path.display()))?;
    Ok(run_dir)
}

pub(super) fn write_task_brief(
    path: &Path,
    doc: &LiveRunReport<'_>,
    task: &LiveTaskReport,
) -> Result<(), String> {
    let mut body = String::new();
    body.push_str(&format!("# {} — attempt {}\n\n", task.id, task.attempt));
    body.push_str(&format!("- Title: {}\n", task.title));
    body.push_str(&format!("- Task: `{}`\n", task.id));
    body.push_str(&format!("- Checks: {}\n", task.checks));
    body.push_str(&format!("- Steps: {}\n", task.steps));
    body.push_str(&format!("- Model calls: {}\n", task.model_calls));
    body.push_str(&format!("- Tool calls: {}\n", task.tool_calls));
    body.push_str(&format!("- Tool errors: {}\n", task.tool_errors));
    body.push_str(&format!(
        "- Tokens: {} input / {} output\n",
        task.input_tokens, task.output_tokens
    ));
    body.push_str(&format!(
        "- Cache: {} read / {} write tokens; {} calls reported a hit; {} uncached input tokens\n",
        task.cache_read_tokens,
        task.cache_write_tokens,
        task.cache_read_calls,
        task.uncached_input_tokens
    ));
    body.push_str(&format!(
        "- TTFT: first {} ms; {} ms across {} calls\n",
        task.first_token_ms, task.total_first_token_ms, task.first_token_calls
    ));
    body.push_str(&format!("- Elapsed: {} ms\n", task.elapsed_ms));
    body.push_str(&format!(
        "- Time: model {} ms, tools {} ms, other {} ms\n",
        task.model_ms, task.tool_ms, task.other_ms
    ));
    body.push_str(&format!(
        "- Kept workspace: {}\n\n",
        task.kept_dir
            .as_deref()
            .unwrap_or("not kept (`--keep` was not set)")
    ));

    body.push_str("## What failed\n\n");
    if task.failures.is_empty() {
        body.push_str("- The task did not pass, but the runner recorded no failure line.\n");
    } else {
        for failure in &task.failures {
            body.push_str(&format!("- {failure}\n"));
        }
    }
    if let Some(error) = &task.error {
        body.push_str(&format!("\nRunner error: `{error}`\n"));
    }

    body.push_str("\n## Final answer\n\n");
    body.push_str(&indent_block(&task.final_text));

    body.push_str("\n## Reproduce\n\n```\n");
    let suite = suite_for_mode(doc.mode);
    body.push_str(&format!(
        "h-agent eval --{} --live --task {} --model {} --keep\n",
        suite.flag, task.id, doc.model
    ));
    body.push_str("```\n\n");
    body.push_str(
        "If the repro passes, run it a few times with `--repeat 3` before treating this as a \
         product bug; a flaky card needs a flake fix, not a stricter check.\n",
    );

    body.push_str("\n## Next actions\n\n");
    body.push_str(
        "1. Reproduce with `--keep` and read the retained workspace under the kept path.\n\
         2. Compare the failing check with the task card and its fixture; change the smallest \
         thing that explains the failure.\n\
         3. Add or tighten a regression check for the bug you found.\n\
         4. Rerun this card, then the full live gate run for this suite.\n\
         5. Never edit an expected value just to turn a red run green; if the expectation was \
         wrong, say why and record a new baseline.\n",
    );

    fs::write(path, body).map_err(|err| format!("write {}: {err}", path.display()))
}

pub(super) fn indent_block(text: &str) -> String {
    const LIMIT: usize = 6000;
    let clipped: String = text.chars().take(LIMIT).collect();
    let truncated = clipped.len() < text.len();
    let mut out = String::new();
    if clipped.is_empty() {
        out.push_str("    (empty)\n");
    } else {
        for line in clipped.lines() {
            out.push_str("    ");
            out.push_str(line);
            out.push('\n');
        }
    }
    if truncated {
        out.push_str("\n    ... (truncated)\n");
    }
    out
}

pub(super) fn sanitize_component(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

pub fn trend(json: bool, dir: &Path, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    trend_for(&GENERAL, json, dir, stdout, stderr)
}

pub(crate) fn trend_for(
    suite: &Suite,
    json: bool,
    dir: &Path,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "h-agent eval: history: read {}: {err}",
                dir.display()
            );
            return EXIT_FAILURE;
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
            files.push(path);
        }
    }
    files.sort();

    let mut runs = Vec::new();
    let mut skipped = 0usize;
    for path in &files {
        let parsed = fs::read_to_string(path)
            .ok()
            .and_then(|body| serde_json::from_str::<Value>(&body).ok());
        let Some(value) = parsed else {
            skipped += 1;
            continue;
        };
        let total = value["total"].as_u64().unwrap_or(0) as usize;
        if total == 0 {
            skipped += 1;
            continue;
        }
        runs.push(HistoryEntry {
            file: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            recorded_at: value["recordedAt"].as_str().map(str::to_string),
            model: value["model"].as_str().unwrap_or("?").to_string(),
            repeat: value["repeat"].as_u64().unwrap_or(1) as usize,
            passed: value["passed"].as_u64().unwrap_or(0) as usize,
            total,
        });
    }
    let total = runs.len();
    if skipped > 0 {
        let _ = writeln!(
            stderr,
            "h-agent eval: history: skipped {skipped} unreadable file(s)"
        );
    }
    let shown = if total > 10 {
        runs.split_off(total - 10)
    } else {
        runs
    };
    if json {
        let view = HistoryView {
            mode: suite.history_mode,
            dir: dir.to_string_lossy().into_owned(),
            total,
            skipped,
            runs: shown,
        };
        let code = crate::write_json(stdout, stderr, "eval", &view);
        if code != EXIT_OK {
            return code;
        }
    } else {
        let _ = writeln!(stdout, "history: {} ({total} runs)", dir.display());
        for entry in &shown {
            let stamp = entry.recorded_at.as_deref().unwrap_or(&entry.file);
            let _ = writeln!(
                stdout,
                "  {stamp}  {}  repeat={}  {}/{}",
                entry.model, entry.repeat, entry.passed, entry.total
            );
        }
        if total > shown.len() {
            let _ = writeln!(stdout, "  ... {} earlier run(s)", total - shown.len());
        }
    }
    if total == 0 && !files.is_empty() {
        EXIT_FAILURE
    } else {
        EXIT_OK
    }
}

pub(super) fn baseline_report(
    path: &Path,
    reports: &[LiveTaskReport],
    repeat: usize,
    model: &str,
    suite: &Suite,
) -> Result<BaselineReport, String> {
    let current = current_card_counts(reports);
    let shown = path.to_string_lossy().into_owned();
    if !path.exists() {
        if reports.iter().any(|report| !report.passed) {
            return Err(format!(
                "refusing to record a baseline from a failing run; keep the JSON instead of {}",
                shown
            ));
        }
        return Ok(BaselineReport {
            path: shown,
            recorded: true,
            model: model.to_string(),
            repeat,
            tasks: current
                .into_iter()
                .map(|card| BaselineCard {
                    id: card.id,
                    passed: card.passed,
                    total: card.total,
                    current_passed: card.passed,
                    current_total: card.total,
                })
                .collect(),
        });
    }

    let body = fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    let doc: Value = serde_json::from_str(&body)
        .map_err(|err| format!("{} is not JSON: {err}", path.display()))?;
    if doc["mode"] != suite.live_mode {
        return Err(format!(
            "{} is not a {}-live report",
            path.display(),
            suite.name
        ));
    }
    let baseline_model = doc["model"]
        .as_str()
        .ok_or_else(|| format!("{} has no model", path.display()))?;
    if baseline_model != model {
        return Err(format!(
            "baseline was recorded with {baseline_model:?}, current model is {model:?}; use a separate baseline path"
        ));
    }
    let baseline_repeat = doc["repeat"].as_u64().unwrap_or(1) as usize;
    let mut saved: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for task in doc["tasks"].as_array().into_iter().flatten() {
        let Some(id) = task["id"].as_str() else {
            continue;
        };
        let entry = saved.entry(id.to_string()).or_insert((0, 0));
        entry.1 += 1;
        if task["passed"].as_bool().unwrap_or(false) {
            entry.0 += 1;
        }
    }
    if saved.is_empty() {
        return Err(format!("{} has no task results", path.display()));
    }
    for card in &current {
        if !saved.contains_key(&card.id) {
            return Err(format!(
                "{} has no result for {}; record a new baseline for this card set",
                path.display(),
                card.id
            ));
        }
    }
    Ok(BaselineReport {
        path: shown,
        recorded: false,
        model: model.to_string(),
        repeat: baseline_repeat,
        tasks: current
            .into_iter()
            .map(|card| {
                let (passed, total) = saved.get(&card.id).copied().unwrap_or((0, 0));
                BaselineCard {
                    id: card.id,
                    passed,
                    total,
                    current_passed: card.passed,
                    current_total: card.total,
                }
            })
            .collect(),
    })
}

pub(super) fn write_baseline(path: &str, doc: &LiveRunReport<'_>) -> Result<(), String> {
    let path = Path::new(path);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
    }
    let body =
        serde_json::to_string_pretty(doc).map_err(|err| format!("encode baseline: {err}"))?;
    fs::write(path, body).map_err(|err| format!("write {}: {err}", path.display()))
}
