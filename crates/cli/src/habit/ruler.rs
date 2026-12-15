//! Versioned rulers for `haijiawe self habit`.
//!
//! A ruler is data first: version, window, inclusion rule, and thresholds. The
//! evaluator applies it to a `collect::Analysis` and returns frictions. Keeping
//! the old versions here is what makes a dual run possible; changing a rule
//! means adding a version, never editing a version that already has a baseline.

use serde::Serialize;

use super::collect::Analysis;
use super::rate;

/// A frozen definition of what the habit report counts.
#[derive(Debug, Clone, Copy)]
pub(super) struct RulerSpec {
    pub(super) version: u32,
    /// v1 counted every long turn, including `s_self_*` repair sessions.
    pub(super) h1_counts_self: bool,
    pub(super) long_turn_ms: u64,
    pub(super) min_tool_calls: u64,
    pub(super) min_tool_errors: u64,
    pub(super) min_error_rate: f64,
    pub(super) min_repeat_calls: u64,
    pub(super) min_repeat_errors: u64,
    pub(super) min_refusals: u64,
    pub(super) min_refusal_rate: f64,
    pub(super) min_compactions: usize,
    pub(super) min_approval_denials: usize,
    pub(super) min_unclassified_errors: usize,
    /// How many frictions the ruler publishes after ranking. The report keeps
    /// exactly this many, so a rule change that adds candidates cannot silently
    /// widen the shortlist.
    pub(super) max_frictions: usize,
}

pub(super) const V1: RulerSpec = RulerSpec {
    version: 1,
    h1_counts_self: true,
    long_turn_ms: 120_000,
    min_tool_calls: 3,
    min_tool_errors: 2,
    min_error_rate: 0.05,
    min_repeat_calls: 3,
    min_repeat_errors: 2,
    min_refusals: 3,
    min_refusal_rate: 0.05,
    min_compactions: 2,
    min_approval_denials: 1,
    min_unclassified_errors: 1,
    max_frictions: 5,
};

pub(super) const V2: RulerSpec = RulerSpec {
    version: 2,
    h1_counts_self: false,
    long_turn_ms: 120_000,
    min_tool_calls: 3,
    min_tool_errors: 2,
    min_error_rate: 0.05,
    min_repeat_calls: 3,
    min_repeat_errors: 2,
    min_refusals: 3,
    min_refusal_rate: 0.05,
    min_compactions: 2,
    min_approval_denials: 1,
    min_unclassified_errors: 1,
    max_frictions: 5,
};

pub(super) const CURRENT: RulerSpec = V2;
pub(super) const CURRENT_VERSION: u32 = CURRENT.version;

const SPECS: [RulerSpec; 2] = [V1, V2];

pub(super) fn spec(version: u32) -> Option<&'static RulerSpec> {
    SPECS.iter().find(|spec| spec.version == version)
}

pub(super) fn versions() -> String {
    SPECS
        .iter()
        .map(|spec| spec.version.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn describe(version: u32) -> &'static str {
    match spec(version) {
        Some(spec) if spec.h1_counts_self => {
            "H1 counts every long turn (v1); s_self_* repair turns are included"
        }
        Some(_) => "H1 counts user turns; s_self_* repair turns are excluded",
        None => "unknown ruler version",
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Friction {
    pub(super) id: String,
    pub(super) category: String,
    pub(super) title: String,
    /// The raw count behind this friction. `H1` is long turns, `H3` is
    /// denials, and so on; it is what a later review compares, not a score.
    pub(super) count: u64,
    pub(super) evidence: String,
    pub(super) feature: String,
    pub(super) impact: String,
    pub(super) confidence: String,
}

pub(super) fn build_frictions(analysis: &Analysis, spec: &RulerSpec) -> Vec<Friction> {
    let mut candidates: Vec<(u64, Friction)> = Vec::new();

    for (name, stat) in &analysis.tools {
        if stat.calls >= spec.min_tool_calls
            && stat.errors >= spec.min_tool_errors
            && rate(stat.errors, stat.calls) >= spec.min_error_rate
        {
            let rate = rate(stat.errors, stat.calls);
            candidates.push((
                stat.errors * 100 + (rate * 100.0) as u64,
                Friction {
                    id: String::new(),
                    category: "tool-errors".to_string(),
                    title: format!("{name} fails often enough to derail a turn"),
                    count: stat.errors,
                    evidence: format!(
                        "The logs show {name} used {} times; {} calls failed ({:.0}%).",
                        stat.calls,
                        stat.errors,
                        rate * 100.0
                    ),
                    feature: format!(
                        "Add a {name} preflight/error-hint path: validate the common inputs before the call and return the failing argument plus one concrete retry, so the next step does not repeat the same raw error."
                    ),
                    impact: "fewer wasted turns and fewer repeated tool calls".to_string(),
                    confidence: if stat.errors >= 5 { "high" } else { "medium" }.to_string(),
                },
            ));
        }
    }

    for repeat in analysis.repeats.values() {
        if repeat.max_calls >= spec.min_repeat_calls && repeat.max_errors >= spec.min_repeat_errors
        {
            candidates.push((
                200 + repeat.max_errors * 100,
                Friction {
                    id: String::new(),
                    category: "repeat-failure".to_string(),
                    title: "The same failed action is retried inside one turn".to_string(),
                    count: repeat.max_errors,
                    evidence: format!(
                        "In one turn, one exact tool signature ran {} times and failed {} times ({} turn(s) had this pattern): {}",
                        repeat.max_calls, repeat.max_errors, repeat.occurrences, repeat.sample
                    ),
                    feature: "Detect an identical tool signature that already failed in this turn and stop the second attempt with a `same_args_failed` hint; offer the last error and one alternative instead of re-running it.".to_string(),
                    impact: "cuts repeated failures and token spend".to_string(),
                    confidence: if repeat.max_errors >= 4 { "high" } else { "medium" }.to_string(),
                },
            ));
        }
    }

    for (name, stat) in &analysis.tools {
        if stat.refusals >= spec.min_refusals
            && rate(stat.refusals, stat.calls) >= spec.min_refusal_rate
        {
            candidates.push((
                60 + stat.refusals * 20,
                Friction {
                    id: String::new(),
                    category: "approval-friction".to_string(),
                    title: format!("{name} keeps hitting a policy refusal, not a tool bug"),
                    count: stat.refusals,
                    evidence: format!(
                        "The logs show {name} used {} times with {} policy refusal(s) out of {} calls.",
                        stat.calls, stat.refusals, stat.calls
                    ),
                    feature: "The resolver now treats /C:/... as C:/... on Windows, and a genuinely outside path returns the workspace-relative/escalate hint instead of a bare `no rule matched`. Verify the next fs_edit against the exact path in its result; if refusals continue, the path itself is the evidence.".to_string(),
                    impact: "fewer interrupted turns and fewer repeated requests".to_string(),
                    confidence: "medium".to_string(),
                },
            ));
        }
    }

    if spec.h1_counts_self {
        if analysis.long_turns > 0 {
            candidates.push((
                50 + analysis.long_turns as u64 * 20,
                Friction {
                    id: String::new(),
                    category: "long-turns".to_string(),
                    title: "Turns still run past two minutes".to_string(),
                    count: analysis.long_turns as u64,
                    evidence: format!(
                        "{} long turn(s) took at least {} seconds from turn/start to turn/end; this v1 ruler counts every session, including s_self_* repair turns.",
                        analysis.long_turns,
                        spec.long_turn_ms / 1000
                    ),
                    feature: "The CLI now prints a one-shot LANDING notice when a turn reaches the 120s threshold the habit review counts, and the turn summary repeats `landing=yes|no`. Verify it is seen in an interactive turn; if long turns continue, split the work at the checkpoint or raise the step budget deliberately rather than waiting unbounded.".to_string(),
                    impact: "earlier intervention and less lost work".to_string(),
                    confidence: "medium".to_string(),
                },
            ));
        }
    } else if analysis.user_long_turns > 0 {
        candidates.push((
            50 + analysis.user_long_turns as u64 * 20,
            Friction {
                id: String::new(),
                category: "long-turns".to_string(),
                title: "Turns still run past two minutes".to_string(),
                count: analysis.user_long_turns as u64,
                evidence: format!(
                    "{} user turn(s) took at least {} seconds from turn/start to turn/end; {} long turn(s) total, and s_self_* repair turns are not counted by H1. The CLI prints elapsed/step/tool every 15s, a 60s checkpoint, and a one-shot {}s landing notice when the turn reaches that threshold.",
                    analysis.user_long_turns,
                    spec.long_turn_ms / 1000,
                    analysis.long_turns,
                    spec.long_turn_ms / 1000
                ),
                feature: "The CLI now prints a one-shot LANDING notice when a turn reaches the 120s threshold the habit review counts, and the turn summary repeats `landing=yes|no`. Verify it is seen in an interactive turn; if long turns continue, split the work at the checkpoint or raise the step budget deliberately rather than waiting unbounded.".to_string(),
                impact: "earlier intervention and less lost work".to_string(),
                confidence: "medium".to_string(),
            },
        ));
    }

    if analysis.compactions >= spec.min_compactions {
        candidates.push((
            40 + analysis.compactions as u64,
            Friction {
                id: String::new(),
                category: "context-pressure".to_string(),
                title: "Context compaction is happening repeatedly".to_string(),
                count: analysis.compactions as u64,
                evidence: format!(
                    "{} compaction events were recorded across the inspected sessions.",
                    analysis.compactions
                ),
                feature: "Expose a context-budget warning before compaction and let the agent summarize or checkpoint at a chosen threshold instead of discovering the limit mid-turn.".to_string(),
                impact: "fewer lost details and more stable long sessions".to_string(),
                confidence: "medium".to_string(),
            },
        ));
    }

    if analysis.approval_denials >= spec.min_approval_denials {
        candidates.push((
            30 + analysis.approval_denials as u64 * 10,
            Friction {
                id: String::new(),
                category: "approval-friction".to_string(),
                title: "Approvals are being denied after a request".to_string(),
                count: analysis.approval_denials as u64,
                evidence: format!(
                    "{} approval request(s) and {} denial(s) were recorded.",
                    analysis.approvals, analysis.approval_denials
                ),
                feature: "The prompt now names the tool, target, workspace, and reason, accepts [a] to remember that exact target for the session, and a denial prints a concrete substitute. Verify the next request shows the target, not just the tool.".to_string(),
                impact: "fewer interrupted turns".to_string(),
                confidence: "medium".to_string(),
            },
        ));
    }

    if analysis.unclassified_errors >= spec.min_unclassified_errors {
        candidates.push((
            20 + analysis.unclassified_errors as u64,
            Friction {
                id: String::new(),
                category: "runtime-errors".to_string(),
                title: "Old runtime errors are still unclassified".to_string(),
                count: analysis.unclassified_errors as u64,
                evidence: format!(
                    "{} of {} error event(s) carry no category; old logs predate the field, and this command falls back to the code for the count.",
                    analysis.unclassified_errors, analysis.error_events
                ),
                feature: "Every new error event now records retryable/configuration/terminal and a next action; for old logs, read the fallback category instead of assuming the error is still unlabelled.".to_string(),
                impact: "faster recovery from provider and environment failures".to_string(),
                confidence: "medium".to_string(),
            },
        ));
    }

    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.0));
    candidates
        .into_iter()
        .take(spec.max_frictions)
        .enumerate()
        .map(|(index, (_, mut friction))| {
            friction.id = format!("H{}", index + 1);
            friction
        })
        .collect()
}
