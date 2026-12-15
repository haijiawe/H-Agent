//! Report types and rendering for `haijiawe self habit`.
//!
//! Rendering is deliberately downstream of both collection and the ruler: it
//! receives a finished `HabitReport` and never decides what counts.

use std::path::Path;

use serde::Serialize;

use super::collect::Analysis;
use super::rate;
use super::ruler::{describe, Friction};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ToolSummary {
    name: String,
    calls: u64,
    errors: u64,
    outcomes: u64,
    refusals: u64,
    error_rate: f64,
    avg_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ErrorCode {
    code: String,
    count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HabitReport {
    pub(super) ok: bool,
    pub(super) metric_version: u32,
    pub(super) generated_at_unix_ms: u64,
    pub(super) sessions_dir: String,
    pub(super) window_days: u64,
    pub(super) sessions: usize,
    pub(super) excluded_sessions: usize,
    pub(super) exclude_self: bool,
    pub(super) turns: usize,
    pub(super) tool_calls: u64,
    pub(super) tool_errors: u64,
    pub(super) outcome_failures: u64,
    pub(super) tool_refusals: u64,
    pub(super) error_rate: f64,
    pub(super) input_tokens: u64,
    pub(super) output_tokens: u64,
    pub(super) long_turns: usize,
    pub(super) user_long_turns: usize,
    pub(super) compactions: usize,
    pub(super) approvals: usize,
    pub(super) approval_denials: usize,
    pub(super) error_events: usize,
    pub(super) unclassified_errors: usize,
    pub(super) unreadable_files: usize,
    pub(super) unreadable_events: usize,
    pub(super) skipped_versions: usize,
    pub(super) tools: Vec<ToolSummary>,
    pub(super) frictions: Vec<Friction>,
    pub(super) error_codes: Vec<ErrorCode>,
    pub(super) error_categories: Vec<ErrorCode>,
    pub(super) run_root: String,
    pub(super) report: String,
    pub(super) brief: Option<String>,
}

pub(super) fn tool_summaries(analysis: &Analysis) -> Vec<ToolSummary> {
    let mut tools = analysis
        .tools
        .iter()
        .map(|(name, stat)| ToolSummary {
            name: name.clone(),
            calls: stat.calls,
            errors: stat.errors,
            outcomes: stat.outcomes,
            refusals: stat.refusals,
            error_rate: rate(stat.errors, stat.calls),
            avg_ms: stat.total_ms.checked_div(stat.timed_calls).unwrap_or(0),
        })
        .collect::<Vec<_>>();
    tools.sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| b.errors.cmp(&a.errors)));
    tools
}

pub(super) fn error_codes(analysis: &Analysis) -> Vec<ErrorCode> {
    let mut codes = analysis
        .error_codes
        .iter()
        .map(|(code, count)| ErrorCode {
            code: code.clone(),
            count: *count,
        })
        .collect::<Vec<_>>();
    codes.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.code.cmp(&b.code)));
    codes.into_iter().take(10).collect()
}

pub(super) fn category_counts(analysis: &Analysis) -> Vec<ErrorCode> {
    let mut categories = analysis
        .error_categories
        .iter()
        .map(|(code, count)| ErrorCode {
            code: code.clone(),
            count: *count,
        })
        .collect::<Vec<_>>();
    categories.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.code.cmp(&b.code)));
    categories
}

pub(super) fn render_human(report: &HabitReport) -> String {
    let mut text = String::new();
    text.push_str("self habit: this is my work log, not a scorecard.\n");
    text.push_str(&format!(
        "  ruler:    v{} ({})\n",
        report.metric_version,
        describe(report.metric_version)
    ));
    text.push_str(&format!(
        "  window:   {} day(s), {} session(s)\n",
        report.window_days, report.sessions
    ));
    if report.excluded_sessions > 0 || report.exclude_self {
        text.push_str(&format!(
            "  excluded: {} session(s); whole-report self exclusion: {}\n",
            report.excluded_sessions,
            if report.exclude_self { "yes" } else { "no" }
        ));
    }
    text.push_str(&format!(
        "  work:     {} turn(s), {} tool call(s), {} error(s) ({:.1}%), {} validation outcome(s), {} refusal(s)\n",
        report.turns,
        report.tool_calls,
        report.tool_errors,
        report.error_rate * 100.0,
        report.outcome_failures,
        report.tool_refusals
    ));
    text.push_str(&format!(
        "  context:  {} input / {} output token(s), {} long turn(s) ({} user), {} compaction(s)\n",
        report.input_tokens,
        report.output_tokens,
        report.long_turns,
        report.user_long_turns,
        report.compactions
    ));
    text.push_str("  top tools (errors = infrastructure; outcomes = checks that reported failure; refusals = policy):\n");
    for tool in report.tools.iter().take(6) {
        text.push_str(&format!(
            "    {:<14} {:>5} calls  {:>4} err  {:>4} out  {:>4} ref  {:>5.1}%  avg {}ms\n",
            tool.name,
            tool.calls,
            tool.errors,
            tool.outcomes,
            tool.refusals,
            tool.error_rate * 100.0,
            tool.avg_ms
        ));
    }
    if !report.error_codes.is_empty() {
        text.push_str("  failure codes:\n");
        for code in report.error_codes.iter().take(6) {
            text.push_str(&format!("    {:<24} {}\n", code.code, code.count));
        }
    }
    if !report.error_categories.is_empty() {
        text.push_str("  runtime error categories:\n");
        for category in &report.error_categories {
            text.push_str(&format!("    {:<24} {}\n", category.code, category.count));
        }
    }
    text.push_str("  friction the owner should see:\n");
    if report.frictions.is_empty() {
        text.push_str("    (none above the threshold; keep the baseline)\n");
    }
    for friction in &report.frictions {
        text.push_str(&format!(
            "    {} [{}] {}\n",
            friction.id, friction.confidence, friction.title
        ));
        text.push_str(&format!("      evidence: {}\n", friction.evidence));
        text.push_str(&format!("      feature:  {}\n", friction.feature));
    }
    text.push_str(&format!(
        "  unreadable: {} file(s), {} event(s), {} skipped version(s)\n",
        report.unreadable_files, report.unreadable_events, report.skipped_versions
    ));
    text.push_str(&format!(
        "  report: {}\n",
        Path::new(&report.run_root).join("report.md").display()
    ));
    text.push_str(&format!("  json:   {}\n", report.report));
    if let Some(brief) = &report.brief {
        text.push_str(&format!("  brief:  {brief}\n"));
    }
    text
}

pub(super) fn render_brief(report: &HabitReport, friction_id: Option<&str>) -> String {
    let mut text = String::new();
    text.push_str("# Habit review: improve the work, not the score\n\n");
    text.push_str("This brief came from the agent's own session logs. ");
    text.push_str("It is evidence of repeated friction, not a benchmark claim.\n\n");
    text.push_str("## Observed evidence\n\n");
    text.push_str(&format!(
        "- {} session(s), {} turn(s), {} tool call(s), {} infrastructure error(s) ({:.1}%), {} validation outcome(s), {} policy refusal(s).\n",
        report.sessions,
        report.turns,
        report.tool_calls,
        report.tool_errors,
        report.error_rate * 100.0,
        report.outcome_failures,
        report.tool_refusals
    ));
    text.push_str(&format!(
        "- ruler v{} ({}): {} long turn(s) total, {} in user sessions; {} compaction(s), {} approval denial(s), {} runtime error event(s), {} without a category.\n\n",
        report.metric_version,
        describe(report.metric_version),
        report.long_turns,
        report.user_long_turns,
        report.compactions,
        report.approval_denials,
        report.error_events,
        report.unclassified_errors
    ));
    let selected = match friction_id {
        Some(id) => report.frictions.iter().find(|friction| friction.id == id),
        None => report.frictions.first(),
    };
    if let Some(top) = selected {
        text.push_str("## Proposed feature\n\n");
        text.push_str(&format!("**{}** — {}\n\n", top.id, top.title));
        text.push_str(&format!("Count: {}.\n\n", top.count));
        text.push_str(&format!("{}\n\n", top.feature));
        text.push_str("## Acceptance\n\n");
        text.push_str("- The changed behavior is covered by a focused test or a live card.\n");
        text.push_str("- The repository gate passes; a skipped check is not a pass.\n");
        text.push_str("- The next habit review shows the same friction lower or gone.\n\n");
        text.push_str("## Evidence pointer\n\n");
        text.push_str(&format!("{}\n", top.evidence));
    } else {
        text.push_str(
            "No friction crossed the threshold. Do not invent a feature; keep observing.\n",
        );
    }
    text
}
