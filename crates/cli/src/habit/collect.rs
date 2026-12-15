//! Session-log collection for `haijiawe self habit`.
//!
//! This module only turns log lines into facts. It does not decide what counts
//! as friction; that belongs to `ruler`, and presentation belongs to `report`.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use serde_json::Value;

use super::now_ms;

#[derive(Debug, Default)]
pub(super) struct Analysis {
    pub(super) sessions: usize,
    pub(super) excluded_sessions: usize,
    pub(super) turns: usize,
    pub(super) tool_calls: u64,
    pub(super) tool_errors: u64,
    pub(super) outcome_failures: u64,
    pub(super) tool_refusals: u64,
    pub(super) input_tokens: u64,
    pub(super) output_tokens: u64,
    pub(super) long_turns: usize,
    pub(super) user_long_turns: usize,
    pub(super) compactions: usize,
    pub(super) approvals: usize,
    pub(super) approval_denials: usize,
    pub(super) error_events: usize,
    pub(super) error_categories: BTreeMap<String, u64>,
    pub(super) unclassified_errors: usize,
    pub(super) unreadable_files: usize,
    pub(super) unreadable_events: usize,
    pub(super) skipped_versions: usize,
    pub(super) tools: BTreeMap<String, ToolStat>,
    pub(super) repeats: BTreeMap<String, RepeatStat>,
    pub(super) error_codes: BTreeMap<String, u64>,
}

#[derive(Debug, Default, Clone)]
pub(super) struct ToolStat {
    pub(super) calls: u64,
    pub(super) errors: u64,
    pub(super) outcomes: u64,
    pub(super) refusals: u64,
    pub(super) total_ms: u64,
    pub(super) timed_calls: u64,
}

#[derive(Debug, Default, Clone)]
pub(super) struct RepeatStat {
    pub(super) max_calls: u64,
    pub(super) max_errors: u64,
    pub(super) occurrences: u64,
    pub(super) sample: String,
}

#[derive(Debug, Default, Clone)]
struct TurnRepeat {
    calls: u64,
    errors: u64,
}

#[derive(Debug, Default)]
struct FileAnalysis {
    turns: usize,
    tool_calls: u64,
    tool_errors: u64,
    outcome_failures: u64,
    tool_refusals: u64,
    input_tokens: u64,
    output_tokens: u64,
    long_turns: usize,
    compactions: usize,
    approvals: usize,
    approval_denials: usize,
    error_events: usize,
    error_categories: BTreeMap<String, u64>,
    unclassified_errors: usize,
    unreadable_events: usize,
    skipped_versions: usize,
    tools: BTreeMap<String, ToolStat>,
    repeats: BTreeMap<String, RepeatStat>,
    error_codes: BTreeMap<String, u64>,
}

#[derive(Debug)]
struct PendingCall {
    tool: String,
    signature: String,
}

#[cfg(test)]
pub(super) fn analyze_dir(dir: &Path, days: u64, limit: usize) -> Result<Analysis, String> {
    analyze_dir_filtered(
        dir,
        days,
        limit,
        &[],
        false,
        super::ruler::CURRENT.long_turn_ms,
    )
}

pub(super) fn analyze_dir_filtered(
    dir: &Path,
    days: u64,
    limit: usize,
    exclude_sessions: &[String],
    exclude_self: bool,
    long_turn_ms: u64,
) -> Result<Analysis, String> {
    let entries = fs::read_dir(dir).map_err(|err| format!("read {}: {err}", dir.display()))?;
    let cutoff = if days == 0 {
        0
    } else {
        now_ms().saturating_sub(days.saturating_mul(86_400_000))
    };
    let mut files = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
        .filter(|path| {
            fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_millis() as u64 >= cutoff)
                .unwrap_or(true)
        })
        .collect::<Vec<_>>();
    files.sort();
    if files.len() > limit {
        files.truncate(limit);
    }

    let mut analysis = Analysis::default();
    for path in files {
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_string();
        if (exclude_self && stem.starts_with("s_self_"))
            || exclude_sessions.iter().any(|id| id == &stem)
        {
            analysis.excluded_sessions += 1;
            continue;
        }
        let is_self = stem.starts_with("s_self_");
        match analyze_file(&path, long_turn_ms) {
            Ok(part) => {
                analysis.sessions += 1;
                analysis.turns += part.turns;
                analysis.tool_calls += part.tool_calls;
                analysis.tool_errors += part.tool_errors;
                analysis.outcome_failures += part.outcome_failures;
                analysis.tool_refusals += part.tool_refusals;
                analysis.input_tokens += part.input_tokens;
                analysis.output_tokens += part.output_tokens;
                analysis.long_turns += part.long_turns;
                if !is_self {
                    analysis.user_long_turns += part.long_turns;
                }
                analysis.compactions += part.compactions;
                analysis.approvals += part.approvals;
                analysis.approval_denials += part.approval_denials;
                analysis.error_events += part.error_events;
                analysis.unclassified_errors += part.unclassified_errors;
                for (category, count) in part.error_categories {
                    *analysis.error_categories.entry(category).or_default() += count;
                }
                analysis.unreadable_events += part.unreadable_events;
                analysis.skipped_versions += part.skipped_versions;
                merge_tools(&mut analysis.tools, part.tools);
                merge_repeats(&mut analysis.repeats, part.repeats);
                for (code, count) in part.error_codes {
                    *analysis.error_codes.entry(code).or_default() += count;
                }
            }
            Err(_) => analysis.unreadable_files += 1,
        }
    }
    Ok(analysis)
}

fn analyze_file(path: &Path, long_turn_ms: u64) -> Result<FileAnalysis, String> {
    let text = fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    let mut out = FileAnalysis::default();
    let mut pending: HashMap<String, PendingCall> = HashMap::new();
    let mut turn_starts: HashMap<u64, u64> = HashMap::new();
    let mut turn_repeats: HashMap<String, TurnRepeat> = HashMap::new();

    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) => {
                out.unreadable_events += 1;
                continue;
            }
        };
        if value.get("v").and_then(Value::as_u64) != Some(1) {
            out.skipped_versions += 1;
            continue;
        }
        let typ = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let ts = value.get("ts").and_then(Value::as_u64).unwrap_or_default();
        let turn = value
            .get("turn")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let payload = value.get("payload").cloned().unwrap_or(Value::Null);
        match typ {
            "turn/start" => {
                out.turns += 1;
                turn_starts.insert(turn, ts);
                flush_repeats(&mut out.repeats, &mut turn_repeats);
            }
            "turn/end" => {
                if let Some(start) = turn_starts.get(&turn) {
                    if ts.saturating_sub(*start) >= long_turn_ms {
                        out.long_turns += 1;
                    }
                }
                flush_repeats(&mut out.repeats, &mut turn_repeats);
            }
            "tool/call" => {
                let tool = payload
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                let call_id = payload
                    .get("callId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let args = payload.get("args").cloned().unwrap_or(Value::Null);
                let signature = signature(&tool, &args);
                out.tool_calls += 1;
                out.tools.entry(tool.clone()).or_default().calls += 1;
                turn_repeats.entry(signature.clone()).or_default().calls += 1;
                pending.insert(call_id, PendingCall { tool, signature });
            }
            "tool/result" => {
                let call_id = payload
                    .get("callId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let ok = payload.get("ok").and_then(Value::as_bool).unwrap_or(true);
                let code = payload
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("<none>")
                    .to_string();
                let tool = payload
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let duration = payload
                    .get("meta")
                    .and_then(|meta| meta.get("durationMs"))
                    .and_then(Value::as_u64);
                if let Some(call) = pending.remove(&call_id) {
                    let stat = out.tools.entry(call.tool.clone()).or_default();
                    if let Some(duration) = duration {
                        stat.total_ms = stat.total_ms.saturating_add(duration);
                        stat.timed_calls += 1;
                    }
                    if !ok {
                        record_failure(
                            &mut out,
                            &mut turn_repeats,
                            &call.tool,
                            &call.signature,
                            &code,
                        );
                    }
                } else if !ok {
                    record_failure(&mut out, &mut turn_repeats, &tool, "", &code);
                }
            }
            "assistant/message" => {
                if let Some(usage) = payload.get("usage") {
                    out.input_tokens += usage
                        .get("inputTokens")
                        .and_then(Value::as_u64)
                        .unwrap_or_default();
                    out.output_tokens += usage
                        .get("outputTokens")
                        .and_then(Value::as_u64)
                        .unwrap_or_default();
                }
            }
            "compaction/start" | "compaction/end" | "compaction/summary" => {
                out.compactions += 1;
            }
            "approval/request" => out.approvals += 1,
            "approval/decision" => {
                if payload
                    .get("decision")
                    .and_then(Value::as_str)
                    .map(|decision| decision != "allow")
                    .unwrap_or(false)
                {
                    out.approval_denials += 1;
                }
            }
            "error" => {
                out.error_events += 1;
                let code = payload
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let retryable = payload
                    .get("retryable")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let (fallback, _) = haijiawe_agent::error_class(code, retryable);
                let category = payload
                    .get("category")
                    .and_then(Value::as_str)
                    .unwrap_or(fallback);
                if payload.get("category").is_none() {
                    // Old logs predate the field. Counting them separately keeps
                    // "not classified" a fact instead of hiding it in the total.
                    out.unclassified_errors += 1;
                }
                *out.error_categories
                    .entry(category.to_string())
                    .or_default() += 1;
            }
            _ => {}
        }
    }
    flush_repeats(&mut out.repeats, &mut turn_repeats);
    Ok(out)
}

fn record_failure(
    out: &mut FileAnalysis,
    turn_repeats: &mut HashMap<String, TurnRepeat>,
    tool: &str,
    signature: &str,
    code: &str,
) {
    *out.error_codes.entry(code.to_string()).or_default() += 1;
    let stat = out.tools.entry(tool.to_string()).or_default();
    if is_policy_code(code) {
        out.tool_refusals += 1;
        stat.refusals += 1;
    } else if is_outcome_code(code) {
        out.outcome_failures += 1;
        stat.outcomes += 1;
    } else {
        out.tool_errors += 1;
        stat.errors += 1;
        if !signature.is_empty() {
            turn_repeats
                .entry(signature.to_string())
                .or_default()
                .errors += 1;
        }
    }
}

fn is_policy_code(code: &str) -> bool {
    matches!(
        code,
        "no_approver"
            | "denied"
            | "denied_refused"
            | "approval_failed"
            | "repeat_refused"
            | "plan_read_only"
            | "cancelled"
            | "skipped"
            | "outside_workspace"
            | "browser_url_refused"
    )
}

fn is_outcome_code(code: &str) -> bool {
    matches!(
        code,
        "verify_failed"
            | "browser_check_failed"
            | "browser_session_exists"
            | "test_failed"
            | "lint_failed"
            | "build_failed"
    )
}

fn flush_repeats(
    target: &mut BTreeMap<String, RepeatStat>,
    turn_repeats: &mut HashMap<String, TurnRepeat>,
) {
    for (signature, local) in turn_repeats.drain() {
        let Some(entry) = target.get_mut(&signature) else {
            let mut stat = RepeatStat {
                occurrences: 1,
                sample: signature.clone(),
                ..RepeatStat::default()
            };
            stat.max_calls = local.calls;
            stat.max_errors = local.errors;
            target.insert(signature, stat);
            continue;
        };
        entry.occurrences += 1;
        if local.calls > entry.max_calls {
            entry.max_calls = local.calls;
            entry.max_errors = local.errors;
            entry.sample = signature;
        }
    }
}

fn signature(tool: &str, args: &Value) -> String {
    let mut text = serde_json::to_string(args).unwrap_or_else(|_| "null".to_string());
    if text.chars().count() > 240 {
        text = text.chars().take(240).collect();
        text.push('…');
    }
    format!("{tool} {text}")
}

fn merge_tools(target: &mut BTreeMap<String, ToolStat>, source: BTreeMap<String, ToolStat>) {
    for (name, stat) in source {
        let entry = target.entry(name).or_default();
        entry.calls += stat.calls;
        entry.errors += stat.errors;
        entry.outcomes += stat.outcomes;
        entry.refusals += stat.refusals;
        entry.total_ms += stat.total_ms;
        entry.timed_calls += stat.timed_calls;
    }
}

fn merge_repeats(target: &mut BTreeMap<String, RepeatStat>, source: BTreeMap<String, RepeatStat>) {
    for (signature, stat) in source {
        let entry = target.entry(signature).or_default();
        entry.occurrences += stat.occurrences;
        if stat.max_calls > entry.max_calls {
            entry.max_calls = stat.max_calls;
            entry.max_errors = stat.max_errors;
        }
        if entry.sample.is_empty() {
            entry.sample = stat.sample;
        }
    }
}
