//! `haijiawe self habit` — read the agent's own work logs and name the friction.
//!
//! This is not another benchmark. It replays the session logs the agent
//! actually wrote, counts what it used and where those calls failed, and turns
//! the repeated patterns into a small, ranked list of feature proposals for the
//! owner. The command never calls a model: the evidence is the log, and the
//! report is useful even when no provider is configured.
//!
//! The module is deliberately split into three parts:
//! `collect` turns logs into facts, `ruler` applies one frozen counting rule,
//! and `report` only renders what those two produced. `selfcmd` orchestrates
//! them; it does not know the thresholds.

mod collect;
mod report;
mod ruler;

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use collect::analyze_dir_filtered;
use report::{
    category_counts, error_codes, render_brief, render_human, tool_summaries, HabitReport,
};
use ruler::build_frictions;

use crate::{EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

pub const USAGE: &str = "usage: haijiawe self habit [flags]

Reads this agent's own session logs as a workday, not as a scorecard. It counts
the tools it actually used, the calls that failed, the turns that ran long, and
the repeated actions that cost the most time, then writes a ranked feature
proposal for the owner.

flags:
  --sessions <dir>     session log directory (default: <data-dir>/sessions)
  --days <n>           only sessions modified in the last n days (default: 14;
                       0 means every session)
  --limit <n>          inspect at most n session files (default: 200)
  --out <dir>          evidence root (default: <data-dir>/habit)
  --brief              also write brief.md for `haijiawe self repair`
  --friction <id>      with --brief, select H1…H5 instead of the first one
  --ruler <n>          replay one frozen ruler version (default: 2)
  --exclude-self       drop every `s_self_*` repair session from the report
  --exclude-session <id>
                       drop one session by file stem (repeatable); the
                       `--recheck` path uses this for the repair it just ran
  --json               print one JSON object instead of the human report
  -h, --help           print this message

The ruler is versioned. `metricVersion` in the report is 2: H1 counts long
turns in user sessions only, so a repair that runs past two minutes does not
raise the friction it is trying to fix. `--ruler 1` replays the old v1 rule
that counted every session, including `s_self_*`; it exists to compare the two
rulers on the same logs, not to make an old number look better. A change to what
the ruler counts must add a version; never edit a version that has a baseline.

A log line that cannot be read is counted, not silently trusted. An unsupported
event version is counted as a skipped version. The report always says how many
files and events it could not use.

exit: 0 the report was written, 1 there was no readable session data, 2 usage
error
";

const DEFAULT_DAYS: u64 = 14;
const DEFAULT_LIMIT: usize = 200;
/// The version `selfcmd` writes into a new ledger entry. Picking an older ruler
/// with `--ruler` does not change this; it is a reproduction, not a new rule.
pub const METRIC_VERSION: u32 = ruler::CURRENT_VERSION;

#[derive(Debug, Default)]
struct Options {
    sessions: Option<PathBuf>,
    days: u64,
    limit: usize,
    out: Option<PathBuf>,
    brief: bool,
    friction: Option<String>,
    ruler: u32,
    exclude_self: bool,
    exclude_sessions: Vec<String>,
    json: bool,
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "-h" | "-help" | "--help"))
    {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let options = match parse(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };
    let spec = match ruler::spec(options.ruler) {
        Some(spec) => spec,
        None => {
            let _ = writeln!(
                stderr,
                "self habit: unknown ruler v{}; choose one of {}",
                options.ruler,
                ruler::versions()
            );
            return EXIT_USAGE;
        }
    };
    let sessions_dir = match options.sessions.clone() {
        Some(path) => path,
        None => match crate::default_data_dir() {
            Ok(dir) => dir.join("sessions"),
            Err(err) => {
                let _ = writeln!(stderr, "self habit: {}", err.message());
                return EXIT_FAILURE;
            }
        },
    };
    let analysis = match analyze_dir_filtered(
        &sessions_dir,
        options.days,
        options.limit,
        &options.exclude_sessions,
        options.exclude_self,
        spec.long_turn_ms,
    ) {
        Ok(analysis) => analysis,
        Err(err) => {
            let _ = writeln!(stderr, "self habit: {err}");
            return EXIT_FAILURE;
        }
    };
    if analysis.sessions == 0 {
        if analysis.excluded_sessions > 0 {
            let _ = writeln!(
                stderr,
                "self habit: all {} candidate session(s) were excluded in {}",
                analysis.excluded_sessions,
                sessions_dir.display()
            );
        } else {
            let _ = writeln!(
                stderr,
                "self habit: no readable session logs in {}",
                sessions_dir.display()
            );
        }
        return EXIT_FAILURE;
    }

    let out_root = match options.out.clone() {
        Some(path) => path,
        None => match crate::default_data_dir() {
            Ok(dir) => dir.join("habit"),
            Err(err) => {
                let _ = writeln!(stderr, "self habit: {}", err.message());
                return EXIT_FAILURE;
            }
        },
    };
    let run_root = out_root.join(format!("habit-{}", run_id()));
    let report_path = run_root.join("report.json");
    let human_path = run_root.join("report.md");
    let brief_path = options.brief.then(|| run_root.join("brief.md"));

    let frictions = build_frictions(&analysis, spec);
    if let Some(id) = &options.friction {
        if !frictions.iter().any(|friction| &friction.id == id) {
            let available = frictions
                .iter()
                .map(|friction| friction.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                stderr,
                "self habit: no friction {id:?} in this report; available: {}",
                if available.is_empty() {
                    "none"
                } else {
                    &available
                }
            );
            return EXIT_USAGE;
        }
    }
    let report = HabitReport {
        ok: true,
        metric_version: spec.version,
        generated_at_unix_ms: now_ms(),
        sessions_dir: sessions_dir.display().to_string(),
        window_days: options.days,
        sessions: analysis.sessions,
        excluded_sessions: analysis.excluded_sessions,
        exclude_self: options.exclude_self,
        turns: analysis.turns,
        tool_calls: analysis.tool_calls,
        tool_errors: analysis.tool_errors,
        outcome_failures: analysis.outcome_failures,
        tool_refusals: analysis.tool_refusals,
        error_rate: rate(analysis.tool_errors, analysis.tool_calls),
        input_tokens: analysis.input_tokens,
        output_tokens: analysis.output_tokens,
        long_turns: analysis.long_turns,
        user_long_turns: analysis.user_long_turns,
        compactions: analysis.compactions,
        approvals: analysis.approvals,
        approval_denials: analysis.approval_denials,
        error_events: analysis.error_events,
        unclassified_errors: analysis.unclassified_errors,
        unreadable_files: analysis.unreadable_files,
        unreadable_events: analysis.unreadable_events,
        skipped_versions: analysis.skipped_versions,
        tools: tool_summaries(&analysis),
        frictions,
        error_codes: error_codes(&analysis),
        error_categories: category_counts(&analysis),
        run_root: run_root.display().to_string(),
        report: report_path.display().to_string(),
        brief: brief_path.as_ref().map(|path| path.display().to_string()),
    };

    if let Err(err) = fs::create_dir_all(&run_root) {
        let _ = writeln!(stderr, "self habit: create {}: {err}", run_root.display());
        return EXIT_FAILURE;
    }
    let human = render_human(&report);
    if let Err(err) = fs::write(&human_path, human.as_bytes()) {
        let _ = writeln!(stderr, "self habit: write {}: {err}", human_path.display());
        return EXIT_FAILURE;
    }
    if let Some(path) = &brief_path {
        let brief = render_brief(&report, options.friction.as_deref());
        if let Err(err) = fs::write(path, brief.as_bytes()) {
            let _ = writeln!(stderr, "self habit: write {}: {err}", path.display());
            return EXIT_FAILURE;
        }
    }
    let json = match serde_json::to_string_pretty(&report) {
        Ok(json) => json,
        Err(err) => {
            let _ = writeln!(stderr, "self habit: encode report: {err}");
            return EXIT_FAILURE;
        }
    };
    if let Err(err) = fs::write(&report_path, json.as_bytes()) {
        let _ = writeln!(stderr, "self habit: write {}: {err}", report_path.display());
        return EXIT_FAILURE;
    }

    if options.json {
        let _ = writeln!(stdout, "{json}");
    } else {
        let _ = stdout.write_all(human.as_bytes());
    }
    EXIT_OK
}

fn parse(args: &[String], stderr: &mut dyn Write) -> Result<Options, i32> {
    let mut options = Options {
        days: DEFAULT_DAYS,
        limit: DEFAULT_LIMIT,
        ruler: METRIC_VERSION,
        ..Options::default()
    };
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--sessions" => {
                let Some(value) = args.get(index + 1) else {
                    return usage(stderr, "--sessions needs a directory");
                };
                options.sessions = Some(PathBuf::from(value));
                index += 1;
            }
            "--days" => {
                let Some(value) = args.get(index + 1) else {
                    return usage(stderr, "--days needs a number");
                };
                options.days = value.parse().map_err(|_| {
                    let _ = writeln!(stderr, "self habit: --days needs a non-negative integer");
                    EXIT_USAGE
                })?;
                index += 1;
            }
            "--limit" => {
                let Some(value) = args.get(index + 1) else {
                    return usage(stderr, "--limit needs a number");
                };
                options.limit = value.parse().map_err(|_| {
                    let _ = writeln!(stderr, "self habit: --limit needs a positive integer");
                    EXIT_USAGE
                })?;
                if options.limit == 0 {
                    return usage(stderr, "--limit must be at least 1");
                }
                index += 1;
            }
            "--out" => {
                let Some(value) = args.get(index + 1) else {
                    return usage(stderr, "--out needs a directory");
                };
                options.out = Some(PathBuf::from(value));
                index += 1;
            }
            "--ruler" => {
                let Some(value) = args.get(index + 1) else {
                    return usage(stderr, "--ruler needs a version");
                };
                let version = value.parse().map_err(|_| {
                    let _ = writeln!(
                        stderr,
                        "self habit: --ruler needs one of {}",
                        ruler::versions()
                    );
                    EXIT_USAGE
                })?;
                if ruler::spec(version).is_none() {
                    let message = format!("--ruler needs one of {}", ruler::versions());
                    return usage(stderr, &message);
                }
                options.ruler = version;
                index += 1;
            }
            "--brief" => options.brief = true,
            "--friction" => {
                let Some(value) = args.get(index + 1) else {
                    return usage(stderr, "--friction needs an id such as H1");
                };
                if value.trim().is_empty() {
                    return usage(stderr, "--friction needs an id such as H1");
                }
                options.friction = Some(value.trim().to_ascii_uppercase());
                index += 1;
            }
            "--exclude-self" => options.exclude_self = true,
            "--exclude-session" => {
                let Some(value) = args.get(index + 1) else {
                    return usage(stderr, "--exclude-session needs a session id");
                };
                let value = value.trim();
                if value.is_empty() {
                    return usage(stderr, "--exclude-session needs a session id");
                }
                options.exclude_sessions.push(value.to_string());
                index += 1;
            }
            "--json" => options.json = true,
            "-h" | "-help" | "--help" => {
                let _ = stderr.write_all(USAGE.as_bytes());
                return Err(EXIT_OK);
            }
            other => {
                let _ = writeln!(stderr, "self habit: unknown flag {other:?}");
                let _ = stderr.write_all(USAGE.as_bytes());
                return Err(EXIT_USAGE);
            }
        }
        index += 1;
    }
    if options.friction.is_some() && !options.brief {
        return usage(
            stderr,
            "--friction needs --brief: it selects the brief, not the report",
        );
    }
    Ok(options)
}

fn usage(stderr: &mut dyn Write, message: &str) -> Result<Options, i32> {
    let _ = writeln!(stderr, "self habit: {message}\n");
    let _ = stderr.write_all(USAGE.as_bytes());
    Err(EXIT_USAGE)
}

pub(super) fn rate(errors: u64, calls: u64) -> f64 {
    if calls == 0 {
        0.0
    } else {
        errors as f64 / calls as f64
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn run_id() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let sequence = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{}-{:03}", now_ms(), std::process::id(), sequence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn temp_dir() -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let stamp = now_ms();
        let sequence = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "haijiawe-habit-{}-{stamp}-{sequence}",
            std::process::id()
        ))
    }

    fn write_session(dir: &Path, name: &str, lines: &[&str]) {
        fs::create_dir_all(dir).expect("dir");
        fs::write(dir.join(name), lines.join("\n") + "\n").expect("session");
    }

    fn current_spec() -> &'static ruler::RulerSpec {
        ruler::spec(METRIC_VERSION).expect("current ruler")
    }

    fn build_current(analysis: &collect::Analysis) -> Vec<ruler::Friction> {
        build_frictions(analysis, current_spec())
    }

    #[test]
    fn a_repeated_failed_shell_call_becomes_the_first_friction() {
        let dir = temp_dir();
        write_session(
            &dir,
            "one.jsonl",
            &[
                r#"{"v":1,"type":"turn/start","ts":1000,"turn":1,"payload":{}}"#,
                r#"{"v":1,"type":"tool/call","ts":1100,"turn":1,"payload":{"tool":"shell","callId":"c1","args":{"command":"cargo test"}}}"#,
                r#"{"v":1,"type":"tool/result","ts":1200,"turn":1,"payload":{"tool":"shell","callId":"c1","ok":false,"output":"exit 1","meta":{"durationMs":100}}}"#,
                r#"{"v":1,"type":"tool/call","ts":1300,"turn":1,"payload":{"tool":"shell","callId":"c2","args":{"command":"cargo test"}}}"#,
                r#"{"v":1,"type":"tool/result","ts":1400,"turn":1,"payload":{"tool":"shell","callId":"c2","ok":false,"output":"exit 1","meta":{"durationMs":100}}}"#,
                r#"{"v":1,"type":"tool/call","ts":1500,"turn":1,"payload":{"tool":"shell","callId":"c3","args":{"command":"cargo test"}}}"#,
                r#"{"v":1,"type":"tool/result","ts":1600,"turn":1,"payload":{"tool":"shell","callId":"c3","ok":false,"output":"exit 1","meta":{"durationMs":100}}}"#,
                r#"{"v":1,"type":"turn/end","ts":130000,"turn":1,"payload":{"reason":"completed"}}"#,
            ],
        );
        let analysis = collect::analyze_dir(&dir, 0, 10).expect("analysis");
        assert_eq!(analysis.sessions, 1);
        assert_eq!(analysis.turns, 1);
        assert_eq!(analysis.tool_calls, 3);
        assert_eq!(analysis.tool_errors, 3);
        assert_eq!(analysis.long_turns, 1);
        let frictions = build_current(&analysis);
        assert!(!frictions.is_empty());
        assert_eq!(frictions[0].category, "repeat-failure");
        assert_eq!(frictions[0].count, 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validation_outcomes_and_policy_refusals_are_not_tool_errors() {
        let dir = temp_dir();
        write_session(
            &dir,
            "one.jsonl",
            &[
                r#"{"v":1,"type":"turn/start","ts":1000,"turn":1,"payload":{}}"#,
                r#"{"v":1,"type":"tool/call","ts":1100,"turn":1,"payload":{"tool":"verify","callId":"v1","args":{"require":["test"]}}}"#,
                r#"{"v":1,"type":"tool/result","ts":1200,"turn":1,"payload":{"tool":"verify","callId":"v1","ok":false,"code":"verify_failed","meta":{"durationMs":50}}}"#,
                r#"{"v":1,"type":"tool/call","ts":1300,"turn":1,"payload":{"tool":"fs_write","callId":"w1","args":{"path":"a"}}}"#,
                r#"{"v":1,"type":"tool/result","ts":1400,"turn":1,"payload":{"tool":"fs_write","callId":"w1","ok":false,"code":"no_approver","meta":{"durationMs":1}}}"#,
                r#"{"v":1,"type":"turn/end","ts":2000,"turn":1,"payload":{"reason":"completed"}}"#,
            ],
        );
        let analysis = collect::analyze_dir(&dir, 0, 10).expect("analysis");
        assert_eq!(analysis.tool_calls, 2);
        assert_eq!(analysis.tool_errors, 0);
        assert_eq!(analysis.outcome_failures, 1);
        assert_eq!(analysis.tool_refusals, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_error_categories_are_counted_and_old_logs_stay_unclassified() {
        let dir = temp_dir();
        write_session(
            &dir,
            "one.jsonl",
            &[
                r#"{"v":1,"type":"turn/start","ts":1000,"turn":1,"payload":{}}"#,
                r#"{"v":1,"type":"error","ts":1100,"turn":1,"payload":{"message":"old","code":"max_steps","retryable":false}}"#,
                r#"{"v":1,"type":"error","ts":1200,"turn":1,"payload":{"message":"new","code":"max_steps","retryable":false,"category":"terminal"}}"#,
                r#"{"v":1,"type":"turn/end","ts":2000,"turn":1,"payload":{"reason":"error"}}"#,
            ],
        );
        let analysis = collect::analyze_dir(&dir, 0, 10).expect("analysis");
        assert_eq!(analysis.error_events, 2);
        assert_eq!(analysis.unclassified_errors, 1);
        assert_eq!(analysis.error_categories.get("terminal"), Some(&2));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn h1_counts_user_turns_and_ignores_self_repair_turns() {
        let dir = temp_dir();
        let long_turn = [
            r#"{"v":1,"type":"turn/start","ts":1000,"turn":1,"payload":{}}"#,
            r#"{"v":1,"type":"turn/end","ts":130000,"turn":1,"payload":{"reason":"completed"}}"#,
        ];
        write_session(&dir, "user.jsonl", &long_turn);
        write_session(
            &dir,
            "s_self_2026-12-05T15-31-23Z-10760-000.jsonl",
            &long_turn,
        );

        let analysis = collect::analyze_dir(&dir, 0, 10).expect("analysis");
        assert_eq!(analysis.long_turns, 2);
        assert_eq!(
            analysis.user_long_turns, 1,
            "self repair turns are not user friction"
        );
        let frictions = build_current(&analysis);
        let h1 = frictions
            .iter()
            .find(|friction| friction.category == "long-turns")
            .expect("H1");
        assert_eq!(h1.count, 1);
        assert!(h1.evidence.contains("1 user turn"), "{}", h1.evidence);
        assert!(
            h1.evidence.contains("2 long turn(s) total"),
            "{}",
            h1.evidence
        );
        assert_eq!(METRIC_VERSION, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_exclusions_are_counted_not_silently_ignored() {
        let dir = temp_dir();
        let long_turn = [
            r#"{"v":1,"type":"turn/start","ts":1000,"turn":1,"payload":{}}"#,
            r#"{"v":1,"type":"turn/end","ts":130000,"turn":1,"payload":{"reason":"completed"}}"#,
        ];
        write_session(&dir, "user.jsonl", &long_turn);
        write_session(&dir, "s_self_one.jsonl", &long_turn);

        let no_self = analyze_dir_filtered(&dir, 0, 10, &[], true, 120_000).expect("analysis");
        assert_eq!(no_self.sessions, 1);
        assert_eq!(no_self.excluded_sessions, 1);
        assert_eq!(no_self.user_long_turns, 1);

        let no_user = analyze_dir_filtered(&dir, 0, 10, &["user".to_string()], false, 120_000)
            .expect("analysis");
        assert_eq!(no_user.sessions, 1);
        assert_eq!(no_user.excluded_sessions, 1);
        assert_eq!(no_user.user_long_turns, 0);

        let mut stderr = Vec::new();
        let options = parse(
            &[
                "--exclude-self".to_string(),
                "--exclude-session".to_string(),
                "s_self_one".to_string(),
            ],
            &mut stderr,
        )
        .expect("options");
        assert!(options.exclude_self);
        assert_eq!(options.exclude_sessions, vec!["s_self_one".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_same_signature_in_two_turns_is_not_one_long_repeat() {
        let dir = temp_dir();
        write_session(
            &dir,
            "one.jsonl",
            &[
                r#"{"v":1,"type":"turn/start","ts":1000,"turn":1,"payload":{}}"#,
                r#"{"v":1,"type":"tool/call","ts":1100,"turn":1,"payload":{"tool":"fs_read","callId":"a","args":{"path":"a"}}}"#,
                r#"{"v":1,"type":"tool/result","ts":1200,"turn":1,"payload":{"tool":"fs_read","callId":"a","ok":false,"code":"not_found","meta":{"durationMs":1}}}"#,
                r#"{"v":1,"type":"turn/end","ts":1300,"turn":1,"payload":{"reason":"completed"}}"#,
                r#"{"v":1,"type":"turn/start","ts":2000,"turn":2,"payload":{}}"#,
                r#"{"v":1,"type":"tool/call","ts":2100,"turn":2,"payload":{"tool":"fs_read","callId":"b","args":{"path":"a"}}}"#,
                r#"{"v":1,"type":"tool/result","ts":2200,"turn":2,"payload":{"tool":"fs_read","callId":"b","ok":false,"code":"not_found","meta":{"durationMs":1}}}"#,
                r#"{"v":1,"type":"turn/end","ts":2300,"turn":2,"payload":{"reason":"completed"}}"#,
            ],
        );
        let analysis = collect::analyze_dir(&dir, 0, 10).expect("analysis");
        let repeat = analysis
            .repeats
            .values()
            .find(|stat| stat.sample.contains("fs_read"))
            .expect("repeat");
        assert_eq!(repeat.max_calls, 1);
        assert_eq!(repeat.occurrences, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_malformed_line_is_counted_not_trusted() {
        let dir = temp_dir();
        write_session(
            &dir,
            "one.jsonl",
            &[
                r#"{"v":1,"type":"turn/start","ts":1000,"turn":1,"payload":{}}"#,
                r#"not json"#,
                r#"{"v":1,"type":"turn/end","ts":2000,"turn":1,"payload":{"reason":"completed"}}"#,
            ],
        );
        let analysis = collect::analyze_dir(&dir, 0, 10).expect("analysis");
        assert_eq!(analysis.sessions, 1);
        assert_eq!(analysis.unreadable_events, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_directory_is_reported_as_no_data() {
        let dir = temp_dir();
        fs::create_dir_all(&dir).expect("dir");
        let analysis = collect::analyze_dir(&dir, 0, 10).expect("analysis");
        assert_eq!(analysis.sessions, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_habit_flags() {
        let args = vec![
            "--days".to_string(),
            "7".to_string(),
            "--brief".to_string(),
            "--json".to_string(),
        ];
        let mut err = Vec::new();
        let options = parse(&args, &mut err).expect("parse");
        assert_eq!(options.days, 7);
        assert!(options.brief);
        assert!(options.json);
        assert_eq!(options.ruler, METRIC_VERSION);
    }

    #[test]
    fn friction_is_uppercased_and_requires_a_brief() {
        let mut err = Vec::new();
        let options = parse(
            &[
                "--brief".to_string(),
                "--friction".to_string(),
                "h2".to_string(),
            ],
            &mut err,
        )
        .expect("parse");
        assert_eq!(options.friction.as_deref(), Some("H2"));

        let mut err = Vec::new();
        let code = parse(&["--friction".to_string(), "H2".to_string()], &mut err)
            .expect_err("friction without a brief has nothing to select");
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("--friction needs --brief"));
    }

    #[test]
    fn an_old_ruler_can_be_replayed_but_an_unknown_version_is_refused() {
        let mut err = Vec::new();
        let options = parse(&["--ruler".to_string(), "1".to_string()], &mut err).expect("parse");
        assert_eq!(options.ruler, 1);
        assert!(ruler::spec(1).is_some_and(|spec| spec.h1_counts_self));

        let mut err = Vec::new();
        let code =
            parse(&["--ruler".to_string(), "9".to_string()], &mut err).expect_err("unknown ruler");
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("--ruler needs one of 1, 2"));
    }

    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct GoldenFriction {
        id: String,
        category: String,
        count: u64,
    }

    #[derive(serde::Deserialize, Debug)]
    struct Golden {
        version: u32,
        frictions: Vec<GoldenFriction>,
    }

    #[test]
    fn frozen_corpus_keeps_every_ruler_output_apart() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ruler");
        for case in ["h1", "frictions"] {
            let sessions = root.join(case).join("sessions");
            for version in [1_u32, 2] {
                let spec = ruler::spec(version).expect("frozen ruler");
                let analysis =
                    analyze_dir_filtered(&sessions, 0, 100, &[], false, spec.long_turn_ms)
                        .expect("fixture analysis");
                let actual = build_frictions(&analysis, spec)
                    .into_iter()
                    .map(|friction| GoldenFriction {
                        id: friction.id,
                        category: friction.category,
                        count: friction.count,
                    })
                    .collect::<Vec<_>>();
                let expected_path = root.join(case).join(format!("v{version}.json"));
                let expected: Golden =
                    serde_json::from_str(&fs::read_to_string(&expected_path).expect("golden file"))
                        .expect("golden json");
                assert_eq!(expected.version, version);
                assert_eq!(
                    actual,
                    expected.frictions,
                    "ruler v{version} drifted in case {case} from {}",
                    expected_path.display()
                );
            }
        }
    }
}
