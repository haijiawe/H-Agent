//! `agent-evolution eval` — a deterministic eval harness for the agent loop.
//!
//! It is deliberately not a model benchmark: the provider is scripted, so the
//! number it reports says nothing about a model's planning. What it does
//! exercise is the real path a task takes — `agent-evolution-agent` turn loop,
//! `agent-evolution-session` append-only log, `agent-evolution-tool` registry/executor/policy,
//! and the event rows a later reader folds.
//!
//! This is the product form of what used to be `crates/cli/examples/eval.rs`.
//! The example still exists as a thin wrapper, so `cargo run --example eval`
//! keeps working while the gated path uses `agent-evolution eval`.

use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use agent_evolution_agent::search::SearchingRunner;
use agent_evolution_agent::{
    Agent, EventLog, Options as AgentOptions, ToolResult as AgentToolResult, ToolRunner,
};
use agent_evolution_core::EventType;
use agent_evolution_llm::{Delta, Provider, Request, Role, Stream, ToolCallDelta, Usage};
use agent_evolution_session::{Options as StoreOptions, Store};
use agent_evolution_tool::{
    AllowAll, Call as ToolCall, DefaultLimits, Executor, ExecutorOptions, Registry,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};

use crate::{one_line, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

pub const USAGE: &str = "usage: agent-evolution eval [flags]

Run the agent-loop eval. The default scripted provider drives the real agent,
session log, and tool executor; no network or model call is made. Pass --live
for the named live tasks, or --gaia <file> for a local GAIA-style dataset.
Pass --general for the G1-G8 general-task cards, or --kernel for the K1-K8
kernel cards: offline fixture checks by default, or a live run through the
configured provider with --live.

Flags:
  --json            print one JSON object instead of the human report
  --list            list the task names and what each one exercises
  --task <name>     run only this task (also accepts --task=<name>)
  --general         run the G1-G8 general-task cards (offline, or live with --live)
  --kernel          run the K1-K8 kernel cards (offline, or live with --live)
  --live            use the configured real provider instead of the scripted one
  --model <id>      model override for --live or --gaia
  --live-task <n>   run only this live task (read_file|write_file|answer|tool_call|tool_select_grep|tool_error_recovery|tool_search_discovery)
  --gaia <file>     run a local GAIA-style JSON/JSONL dataset against the live provider
  --gaia-level <n>  only level 1, 2, 3 or all; requires --gaia
  --gaia-limit <n>  run at most n selected GAIA tasks; requires --gaia
  --repeat <n>      run each card n times (1-10); requires --general or --kernel and --live
  --baseline <file> record/compare a passing card-suite run; requires a suite and --live
  --history <dir>   archive each card-suite live run as JSON
  --brief <dir>     write an improvement brief for each failed card
  --trend           read recent runs from --history; requires a suite and --history
  --gate            fail when a card is below --baseline; requires a suite and --live
  --keep            keep each task's temporary workspace and data dir
  -h, --help        print this message

A transport failure (for example a gateway restart) is printed as INFRA and is
excluded from the accuracy denominator; it is still a non-zero exit.

exit: 0 every selected task passed, 1 a task failed, 2 usage error
";

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Options {
    json: bool,
    list: bool,
    task: Option<String>,
    keep: bool,
    general: bool,
    kernel: bool,
    live: bool,
    model: String,
    live_task: Option<String>,
    gaia: Option<PathBuf>,
    gaia_level: Option<String>,
    gaia_limit: Option<usize>,
    repeat: usize,
    baseline: Option<PathBuf>,
    history: Option<PathBuf>,
    brief: Option<PathBuf>,
    trend: bool,
    gate: bool,
}

/// Mutable form of `Options`: the parser fills it in, then validation decides
/// whether the combination is legal.
struct RawOptions {
    json: bool,
    list: bool,
    task: Option<String>,
    keep: bool,
    general: bool,
    kernel: bool,
    live: bool,
    model: String,
    live_task: Option<String>,
    gaia: Option<PathBuf>,
    gaia_level: Option<String>,
    gaia_limit: Option<usize>,
    repeat: usize,
    repeat_given: bool,
    baseline: Option<PathBuf>,
    history: Option<PathBuf>,
    brief: Option<PathBuf>,
    trend: bool,
    gate: bool,
}

impl RawOptions {
    fn new() -> Self {
        Self {
            json: false,
            list: false,
            task: None,
            keep: false,
            general: false,
            kernel: false,
            live: false,
            model: String::new(),
            live_task: None,
            gaia: None,
            gaia_level: None,
            gaia_limit: None,
            repeat: 1,
            repeat_given: false,
            baseline: None,
            history: None,
            brief: None,
            trend: false,
            gate: false,
        }
    }

    fn into_options(self) -> Options {
        Options {
            json: self.json,
            list: self.list,
            task: self.task,
            keep: self.keep,
            general: self.general,
            kernel: self.kernel,
            live: self.live,
            model: self.model,
            live_task: self.live_task,
            gaia: self.gaia,
            gaia_level: self.gaia_level,
            gaia_limit: self.gaia_limit,
            repeat: self.repeat,
            baseline: self.baseline,
            history: self.history,
            brief: self.brief,
            trend: self.trend,
            gate: self.gate,
        }
    }
}

impl Options {
    fn card_suite(&self) -> Option<&'static crate::generaleval::Suite> {
        suite_for_flags(self.general, self.kernel)
    }
}

fn suite_for_flags(general: bool, kernel: bool) -> Option<&'static crate::generaleval::Suite> {
    if kernel {
        Some(&crate::generaleval::KERNEL)
    } else if general {
        Some(&crate::generaleval::GENERAL)
    } else {
        None
    }
}

fn raw_suite(raw: &RawOptions) -> Option<&'static crate::generaleval::Suite> {
    suite_for_flags(raw.general, raw.kernel)
}

fn parse(args: &[String], stderr: &mut dyn Write) -> Result<Options, i32> {
    let mut raw = RawOptions::new();
    let mut index = 0;
    while index < args.len() {
        parse_option(&mut raw, args, &mut index, stderr)?;
    }
    validate_options(raw, stderr)
}

fn fail(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(stderr, "{message}\n\n{USAGE}");
    EXIT_USAGE
}

fn take_value<'a>(
    args: &'a [String],
    index: &mut usize,
    message: &str,
    stderr: &mut dyn Write,
) -> Result<&'a str, i32> {
    match args.get(*index) {
        Some(value) => {
            *index += 1;
            Ok(value)
        }
        None => Err(fail(stderr, message)),
    }
}

fn parse_option(
    raw: &mut RawOptions,
    args: &[String],
    index: &mut usize,
    stderr: &mut dyn Write,
) -> Result<(), i32> {
    let arg = &args[*index];
    *index += 1;
    match arg.as_str() {
        "--json" => raw.json = true,
        "--list" => raw.list = true,
        "--keep" => raw.keep = true,
        "--general" => raw.general = true,
        "--kernel" => raw.kernel = true,
        "--live" => raw.live = true,
        "--trend" => raw.trend = true,
        "--gate" => raw.gate = true,
        "--model" => {
            raw.model = take_value(
                args,
                index,
                "agent-evolution eval: --model needs a value",
                stderr,
            )?
            .to_string();
        }
        "--live-task" => {
            raw.live_task = Some(
                take_value(
                    args,
                    index,
                    "agent-evolution eval: --live-task needs a value",
                    stderr,
                )?
                .to_string(),
            );
        }
        "--task" => parse_task(raw, args, index, stderr)?,
        other if other.starts_with("--task=") => parse_task_equals(raw, other, stderr)?,
        "--gaia" | "--gaia-level" | "--gaia-limit" => {
            parse_gaia_option(raw, arg, args, index, stderr)?;
        }
        "--repeat" => parse_repeat(raw, args, index, stderr)?,
        "--baseline" | "--history" | "--brief" => {
            parse_path_option(raw, arg, args, index, stderr)?;
        }
        other if other.starts_with('-') => {
            return Err(fail(
                stderr,
                &format!("agent-evolution eval: unknown flag {other:?}"),
            ));
        }
        other => {
            return Err(fail(
                stderr,
                &format!(
                    "agent-evolution eval: unexpected argument {:?}",
                    one_line(other)
                ),
            ));
        }
    }
    Ok(())
}

fn parse_task(
    raw: &mut RawOptions,
    args: &[String],
    index: &mut usize,
    stderr: &mut dyn Write,
) -> Result<(), i32> {
    let value = take_value(
        args,
        index,
        "agent-evolution eval: --task needs a value",
        stderr,
    )?;
    set_task(raw, value, stderr)
}

fn parse_task_equals(raw: &mut RawOptions, arg: &str, stderr: &mut dyn Write) -> Result<(), i32> {
    let value = &arg["--task=".len()..];
    set_task(raw, value, stderr)
}

fn set_task(raw: &mut RawOptions, value: &str, stderr: &mut dyn Write) -> Result<(), i32> {
    if raw.task.is_some() {
        return Err(fail(
            stderr,
            "agent-evolution eval: only one --task may be given",
        ));
    }
    if value.is_empty() {
        return Err(fail(
            stderr,
            "agent-evolution eval: --task needs a non-empty name",
        ));
    }
    raw.task = Some(value.to_string());
    Ok(())
}

fn parse_gaia_option(
    raw: &mut RawOptions,
    arg: &str,
    args: &[String],
    index: &mut usize,
    stderr: &mut dyn Write,
) -> Result<(), i32> {
    match arg {
        "--gaia" => {
            let value = take_value(
                args,
                index,
                "agent-evolution eval: --gaia needs a file",
                stderr,
            )?;
            if value.trim().is_empty() {
                return Err(fail(stderr, "agent-evolution eval: --gaia needs a file"));
            }
            if raw.gaia.is_some() {
                return Err(fail(
                    stderr,
                    "agent-evolution eval: only one --gaia may be given",
                ));
            }
            raw.gaia = Some(PathBuf::from(value));
        }
        "--gaia-level" => {
            let value = take_value(
                args,
                index,
                "agent-evolution eval: --gaia-level needs 1, 2, 3 or all",
                stderr,
            )?;
            let Some(level) = normalize_gaia_level(value) else {
                return Err(fail(
                    stderr,
                    "agent-evolution eval: --gaia-level must be 1, 2, 3 or all",
                ));
            };
            raw.gaia_level = Some(level);
        }
        "--gaia-limit" => {
            let value = take_value(
                args,
                index,
                "agent-evolution eval: --gaia-limit needs a positive integer",
                stderr,
            )?;
            let Ok(limit) = value.parse::<usize>() else {
                return Err(fail(
                    stderr,
                    "agent-evolution eval: --gaia-limit must be a positive integer",
                ));
            };
            if limit == 0 {
                return Err(fail(
                    stderr,
                    "agent-evolution eval: --gaia-limit must be a positive integer",
                ));
            }
            raw.gaia_limit = Some(limit);
        }
        _ => unreachable!("caller only sends gaia flags"),
    }
    Ok(())
}

fn parse_repeat(
    raw: &mut RawOptions,
    args: &[String],
    index: &mut usize,
    stderr: &mut dyn Write,
) -> Result<(), i32> {
    let value = take_value(
        args,
        index,
        "agent-evolution eval: --repeat needs an integer from 1 to 10",
        stderr,
    )?;
    let Ok(count) = value.parse::<usize>() else {
        return Err(fail(
            stderr,
            "agent-evolution eval: --repeat needs an integer from 1 to 10",
        ));
    };
    if !(1..=10).contains(&count) {
        return Err(fail(
            stderr,
            "agent-evolution eval: --repeat needs an integer from 1 to 10",
        ));
    }
    raw.repeat = count;
    raw.repeat_given = true;
    Ok(())
}

fn parse_path_option(
    raw: &mut RawOptions,
    arg: &str,
    args: &[String],
    index: &mut usize,
    stderr: &mut dyn Write,
) -> Result<(), i32> {
    let (message, slot): (&str, &mut Option<PathBuf>) = match arg {
        "--baseline" => (
            "agent-evolution eval: --baseline needs a file",
            &mut raw.baseline,
        ),
        "--history" => (
            "agent-evolution eval: --history needs a directory",
            &mut raw.history,
        ),
        "--brief" => (
            "agent-evolution eval: --brief needs a directory",
            &mut raw.brief,
        ),
        _ => unreachable!("caller only sends path flags"),
    };
    let value = take_value(args, index, message, stderr)?;
    if value.trim().is_empty() {
        return Err(fail(stderr, message));
    }
    *slot = Some(PathBuf::from(value));
    Ok(())
}

fn validate_options(raw: RawOptions, stderr: &mut dyn Write) -> Result<Options, i32> {
    validate_combinations(&raw, stderr)?;
    validate_gaia(&raw, stderr)?;
    validate_live(&raw, stderr)?;
    validate_general(&raw, stderr)?;
    validate_repeat(&raw, stderr)?;
    validate_baseline(&raw, stderr)?;
    validate_trend(&raw, stderr)?;
    validate_history(&raw, stderr)?;
    validate_brief(&raw, stderr)?;
    validate_gate(&raw, stderr)?;
    Ok(raw.into_options())
}

fn validate_combinations(raw: &RawOptions, stderr: &mut dyn Write) -> Result<(), i32> {
    if raw.list && raw.task.is_some() {
        return Err(fail(
            stderr,
            "agent-evolution eval: --list and --task cannot be combined",
        ));
    }
    if raw.general && raw.kernel {
        return Err(fail(
            stderr,
            "agent-evolution eval: --general and --kernel cannot be combined",
        ));
    }
    Ok(())
}

fn validate_gaia(raw: &RawOptions, stderr: &mut dyn Write) -> Result<(), i32> {
    if raw.gaia.is_some() {
        if raw.list {
            return Err(fail(
                stderr,
                "agent-evolution eval: --gaia and --list cannot be combined",
            ));
        }
        if raw.task.is_some() {
            return Err(fail(
                stderr,
                "agent-evolution eval: --gaia and --task cannot be combined",
            ));
        }
        if raw.live_task.is_some() {
            return Err(fail(
                stderr,
                "agent-evolution eval: --gaia and --live-task cannot be combined",
            ));
        }
    } else {
        if raw.gaia_level.is_some() {
            return Err(fail(
                stderr,
                "agent-evolution eval: --gaia-level requires --gaia",
            ));
        }
        if raw.gaia_limit.is_some() {
            return Err(fail(
                stderr,
                "agent-evolution eval: --gaia-limit requires --gaia",
            ));
        }
    }
    Ok(())
}

fn validate_live(raw: &RawOptions, stderr: &mut dyn Write) -> Result<(), i32> {
    if !raw.live && raw.gaia.is_none() && (!raw.model.trim().is_empty() || raw.live_task.is_some())
    {
        return Err(fail(
            stderr,
            "agent-evolution eval: --model and --live-task require --live or --gaia",
        ));
    }
    Ok(())
}

fn validate_general(raw: &RawOptions, stderr: &mut dyn Write) -> Result<(), i32> {
    if raw.general || raw.kernel {
        let flag = if raw.kernel { "--kernel" } else { "--general" };
        if raw.gaia.is_some() {
            return Err(fail(
                stderr,
                &format!("agent-evolution eval: {flag} and --gaia cannot be combined"),
            ));
        }
        if raw.live_task.is_some() {
            return Err(fail(
                stderr,
                &format!("agent-evolution eval: {flag} and --live-task cannot be combined"),
            ));
        }
    }
    Ok(())
}

fn validate_repeat(raw: &RawOptions, stderr: &mut dyn Write) -> Result<(), i32> {
    if raw.repeat_given && !(raw_suite(raw).is_some() && raw.live) {
        return Err(fail(
            stderr,
            "agent-evolution eval: --repeat requires --general or --kernel and --live",
        ));
    }
    Ok(())
}

fn validate_baseline(raw: &RawOptions, stderr: &mut dyn Write) -> Result<(), i32> {
    if raw.baseline.is_some() && !(raw_suite(raw).is_some() && raw.live) {
        return Err(fail(
            stderr,
            "agent-evolution eval: --baseline requires --general or --kernel and --live",
        ));
    }
    if raw.baseline.is_some() && raw.list {
        return Err(fail(
            stderr,
            "agent-evolution eval: --baseline cannot be combined with --list",
        ));
    }
    Ok(())
}

fn validate_trend(raw: &RawOptions, stderr: &mut dyn Write) -> Result<(), i32> {
    if !raw.trend {
        return Ok(());
    }
    if raw_suite(raw).is_none() || raw.history.is_none() {
        return Err(fail(
            stderr,
            "agent-evolution eval: --trend requires --general or --kernel and --history <dir>",
        ));
    }
    if raw.live
        || raw.list
        || raw.task.is_some()
        || raw.baseline.is_some()
        || raw.repeat_given
        || raw.gate
        || raw.gaia.is_some()
        || raw.live_task.is_some()
    {
        return Err(fail(
            stderr,
            "agent-evolution eval: --trend is read-only and cannot be combined with run flags",
        ));
    }
    Ok(())
}

fn validate_history(raw: &RawOptions, stderr: &mut dyn Write) -> Result<(), i32> {
    if raw.history.is_some() && !(raw_suite(raw).is_some() && (raw.live || raw.trend)) {
        return Err(fail(
            stderr,
            "agent-evolution eval: --history requires --general or --kernel and --live (or --trend)",
        ));
    }
    if raw.history.is_some() && raw.list {
        return Err(fail(
            stderr,
            "agent-evolution eval: --history cannot be combined with --list",
        ));
    }
    Ok(())
}

fn validate_brief(raw: &RawOptions, stderr: &mut dyn Write) -> Result<(), i32> {
    if raw.brief.is_some() && !(raw_suite(raw).is_some() && raw.live) {
        return Err(fail(
            stderr,
            "agent-evolution eval: --brief requires --general or --kernel and --live",
        ));
    }
    if raw.brief.is_some() && raw.list {
        return Err(fail(
            stderr,
            "agent-evolution eval: --brief cannot be combined with --list",
        ));
    }
    Ok(())
}

fn validate_gate(raw: &RawOptions, stderr: &mut dyn Write) -> Result<(), i32> {
    if raw.gate && !(raw_suite(raw).is_some() && raw.live) {
        return Err(fail(
            stderr,
            "agent-evolution eval: --gate requires --general or --kernel and --live",
        ));
    }
    if raw.gate && raw.baseline.is_none() {
        return Err(fail(
            stderr,
            "agent-evolution eval: --gate requires --baseline <file>",
        ));
    }
    if raw.gate && raw.list {
        return Err(fail(
            stderr,
            "agent-evolution eval: --gate cannot be combined with --list",
        ));
    }
    Ok(())
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let options = match parse(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };
    if options.trend {
        let Some(dir) = options.history.as_deref() else {
            let _ = writeln!(
                stderr,
                "agent-evolution eval: --trend requires --history <dir>"
            );
            return EXIT_USAGE;
        };
        let Some(suite) = options.card_suite() else {
            let _ = writeln!(
                stderr,
                "agent-evolution eval: --trend requires --general or --kernel"
            );
            return EXIT_USAGE;
        };
        return crate::generaleval::trend_for(suite, options.json, dir, stdout, stderr);
    }
    if let Some(suite) = options.card_suite() {
        if options.live {
            return crate::generaleval::run_live(
                crate::generaleval::LiveOptions {
                    suite,
                    json: options.json,
                    list: options.list,
                    task: options.task.as_deref(),
                    keep: options.keep,
                    model_override: &options.model,
                    repeat: options.repeat,
                    baseline: options.baseline.as_deref(),
                    history: options.history.as_deref(),
                    brief: options.brief.as_deref(),
                    gate: options.gate,
                },
                stdout,
                stderr,
            );
        }
        return crate::generaleval::run_suite(
            suite,
            options.json,
            options.list,
            options.task.as_deref(),
            options.keep,
            stdout,
            stderr,
        );
    }
    if options.list {
        return render_task_list(&options, stdout, stderr);
    }
    if options.gaia.is_some() {
        return run_gaia(&options, stdout, stderr);
    }
    if options.live {
        return run_live(&options, stdout, stderr);
    }
    let selected = match select_tasks(options.task.as_deref(), stderr) {
        Ok(tasks) => tasks,
        Err(code) => return code,
    };
    let mut reports = Vec::with_capacity(selected.len());
    for task in &selected {
        reports.push(run_task(task, options.keep));
    }
    let passed = reports.iter().filter(|report| report.passed).count();
    let total = reports.len();

    if options.json {
        let doc = EvalReport {
            passed,
            total,
            correctness: EvalGroup { passed, total },
            latency: EvalGroup {
                passed: 0,
                total: 0,
            },
            tasks: &reports,
        };
        let code = crate::write_json(stdout, stderr, "eval", &doc);
        if code != EXIT_OK {
            return code;
        }
    } else {
        render_human(stdout, &reports, passed, total);
    }

    if passed == total {
        EXIT_OK
    } else {
        EXIT_FAILURE
    }
}

fn select_tasks(task: Option<&str>, stderr: &mut dyn Write) -> Result<Vec<Task>, i32> {
    let all = tasks();
    let Some(name) = task else {
        return Ok(all);
    };
    if !all.iter().any(|task| task.name == name) {
        let known = all
            .iter()
            .map(|task| task.name)
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            stderr,
            "agent-evolution eval: unknown task {:?}; known: {known}",
            one_line(name)
        );
        return Err(EXIT_USAGE);
    }
    Ok(all.into_iter().filter(|task| task.name == name).collect())
}

/// A live task is either a correctness gate or a timing observation. The
/// distinction matters because a slow provider sample says nothing about whether
/// the agent chose the right tool; mixing the two turns a noisy latency run into
/// a false regression.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum LiveTaskKind {
    Correctness,
    Latency,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EvalGroup {
    passed: usize,
    total: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EvalReport<'a> {
    passed: usize,
    total: usize,
    correctness: EvalGroup,
    latency: EvalGroup,
    tasks: &'a [Report],
}

#[derive(Debug, Serialize)]
struct TaskList {
    tasks: Vec<TaskInfo>,
}

#[derive(Debug, Serialize)]
struct TaskInfo {
    name: &'static str,
    description: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    task: &'static str,
    kind: LiveTaskKind,
    passed: bool,
    steps: usize,
    tool_calls: usize,
    tool_errors: usize,
    /// The names the model actually asked for, in call order. A task can still
    /// pass when its final state is right and the tool choice was merely
    /// unusual; the names are here so a baseline can show that drift.
    tool_names: Vec<String>,
    requests: usize,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    /// Model calls whose reported prompt had a non-zero cache read. A number
    /// of zero means the provider did not expose the signal, not that a cache
    /// was absent; the raw token counts still say what was billed.
    cache_read_calls: usize,
    /// Input tokens the provider billed as not cached. This is the number a
    /// repeated prompt should drive toward zero once the prefix is warm.
    uncached_input_tokens: i64,
    /// First-token latency of the first model call in this turn.
    first_token_ms: i64,
    /// Sum of `firstTokenMs` across model calls. It answers "how much of the
    /// turn was spent waiting for the first visible token", not wall time.
    total_first_token_ms: i64,
    first_token_calls: usize,
    elapsed_ms: u64,
    model_ms: i64,
    final_text: String,
    error: Option<String>,
    failures: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kept_dir: Option<String>,
}

fn render_task_list(options: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if options.live {
        if options.json {
            let doc = TaskList {
                tasks: all_live_tasks()
                    .iter()
                    .map(|task| TaskInfo {
                        name: task.name,
                        description: task.description,
                    })
                    .collect(),
            };
            return crate::write_json(stdout, stderr, "eval", &doc);
        }
        for task in all_live_tasks() {
            let _ = writeln!(stdout, "{:<22} {}", task.name, task.description);
        }
        return EXIT_OK;
    }
    if options.json {
        let doc = TaskList {
            tasks: tasks()
                .iter()
                .map(|task| TaskInfo {
                    name: task.name,
                    description: task.description,
                })
                .collect(),
        };
        return crate::write_json(stdout, stderr, "eval", &doc);
    }
    for task in tasks() {
        let _ = writeln!(stdout, "{:<22} {}", task.name, task.description);
    }
    EXIT_OK
}

fn render_human(stdout: &mut dyn Write, reports: &[Report], passed: usize, total: usize) {
    for report in reports {
        let mark = if report.passed {
            "PASS"
        } else if report.kind == LiveTaskKind::Latency {
            "WARN"
        } else {
            "FAIL"
        };
        let _ = writeln!(
            stdout,
            "{} {} steps={} tools={} errors={} tokens={}/{} cache={}/{} hits={} ttft={}/{} calls={} uncached={} model={}ms wall={}ms",
            mark,
            report.task,
            report.steps,
            report.tool_calls,
            report.tool_errors,
            report.input_tokens,
            report.output_tokens,
            report.cache_read_tokens,
            report.cache_write_tokens,
            report.cache_read_calls,
            report.first_token_ms,
            report.total_first_token_ms,
            report.first_token_calls,
            report.uncached_input_tokens,
            report.model_ms,
            report.elapsed_ms
        );
        for failure in &report.failures {
            let _ = writeln!(stdout, "  - {failure}");
        }
        if let Some(path) = &report.kept_dir {
            let _ = writeln!(stdout, "  kept: {path}");
        }
    }
    let correctness_passed = reports
        .iter()
        .filter(|report| report.kind == LiveTaskKind::Correctness && report.passed)
        .count();
    let correctness_total = reports
        .iter()
        .filter(|report| report.kind == LiveTaskKind::Correctness)
        .count();
    let latency_passed = reports
        .iter()
        .filter(|report| report.kind == LiveTaskKind::Latency && report.passed)
        .count();
    let latency_total = reports
        .iter()
        .filter(|report| report.kind == LiveTaskKind::Latency)
        .count();
    let _ = writeln!(
        stdout,
        "{passed}/{total} tasks passed; correctness {correctness_passed}/{correctness_total}, latency probes {latency_passed}/{latency_total}"
    );
}

/// One real-model task. The scripted tasks above assert exact tool timing; a
/// live model is allowed to answer differently, so these assert the outcome
/// (the file exists, the answer is right) and a tool budget, not a fixed name.
struct LiveTask {
    name: &'static str,
    kind: LiveTaskKind,
    description: &'static str,
    prompt: &'static str,
    final_contains: &'static str,
    /// Files the task starts with, relative to its workspace. The runner
    /// creates parent directories, so a nested fixture stays one line.
    files: &'static [(&'static str, &'static str)],
    /// The model sees only these tools. `None` keeps the full eval surface.
    allowed_tools: Option<&'static [&'static str]>,
    /// When set, wrap the filtered registry in `SearchingRunner`: the names
    /// stay advertised every step, everything else is reachable through
    /// `tool_search`. This is the long-tail discovery path under test.
    search_core: Option<&'static [&'static str]>,
    /// The floor a live task must clear. The answer-only task keeps zero; a
    /// task that names a tool would otherwise pass on a confident excuse.
    min_tool_calls: usize,
    /// A ceiling, when the task is about choosing one tool rather than
    /// exhausting the surface. `None` leaves the existing tasks unchanged.
    max_tool_calls: Option<usize>,
    /// Most tasks must not fail a tool. The recovery task expects one failed
    /// read, so it uses the matching floor below.
    min_tool_errors: usize,
    /// How many failed tool results the task tolerates. Zero for the smoke
    /// task: a refusal is a tool result, but it is not a successful call.
    max_tool_errors: usize,
    check: fn(&Path) -> Result<(), String>,
}

fn live_tasks() -> Vec<LiveTask> {
    vec![
        LiveTask {
            name: "read_file",
            kind: LiveTaskKind::Correctness,
            description: "the model reads a fixture through a real tool and answers with its word",
            prompt: "Read notes.txt with the read tool and tell me the single word in it.",
            final_contains: "agent-evolution",
            files: &[("notes.txt", "agent-evolution\n")],
            allowed_tools: None,
            search_core: None,
            min_tool_calls: 1,
            max_tool_calls: None,
            min_tool_errors: 0,
            max_tool_errors: 0,
            check: no_check,
        },
        LiveTask {
            name: "write_file",
            kind: LiveTaskKind::Correctness,
            description: "the model writes alpha.txt through a real file tool",
            prompt: "Write the exact text alpha followed by a newline into alpha.txt using the write tool, then say written.",
            final_contains: "",
            files: &[],
            allowed_tools: None,
            search_core: None,
            min_tool_calls: 0,
            max_tool_calls: None,
            min_tool_errors: 0,
            max_tool_errors: 0,
            check: wrote_alpha,
        },
        LiveTask {
            name: "answer",
            kind: LiveTaskKind::Correctness,
            description: "a plain answer with no tool call",
            prompt: "What is 6 times 7? Answer with the number only.",
            final_contains: "42",
            files: &[],
            allowed_tools: None,
            search_core: None,
            min_tool_calls: 0,
            max_tool_calls: None,
            min_tool_errors: 0,
            max_tool_errors: 0,
            check: no_check,
        },
        LiveTask {
            name: "tool_call",
            kind: LiveTaskKind::Correctness,
            description: "a greeting plus a request to call one tool is answered with one successful call",
            prompt: "你好，调用一个工具。",
            final_contains: "",
            files: &[],
            allowed_tools: None,
            search_core: None,
            min_tool_calls: 1,
            max_tool_calls: Some(2),
            min_tool_errors: 0,
            max_tool_errors: 0,
            check: no_check,
        },
        LiveTask {
            name: "tool_select_grep",
            kind: LiveTaskKind::Correctness,
            description: "the model chooses the content search tool instead of guessing",
            prompt: "Find which file in the workspace contains the exact text needle-7f3a. Use the file search tool, then answer with the file name only.",
            final_contains: "b.txt",
            files: &[
                ("a.txt", "nothing here\n"),
                ("b.txt", "needle-7f3a\n"),
            ],
            allowed_tools: Some(&["fs_grep", "fs_read"]),
            search_core: None,
            min_tool_calls: 1,
            max_tool_calls: Some(3),
            min_tool_errors: 0,
            max_tool_errors: 0,
            check: no_check,
        },
        LiveTask {
            name: "tool_error_recovery",
            kind: LiveTaskKind::Correctness,
            description: "a missing file produces one visible error, then the model writes and reads it back",
            prompt: "First read missing.txt. That read is expected to fail. Then write missing.txt with exactly OK and read it back. Answer OK.",
            final_contains: "OK",
            files: &[],
            allowed_tools: Some(&["fs_read", "fs_write"]),
            search_core: None,
            min_tool_calls: 3,
            max_tool_calls: Some(5),
            min_tool_errors: 1,
            max_tool_errors: 1,
            check: wrote_ok,
        },
        LiveTask {
            name: "tool_search_discovery",
            kind: LiveTaskKind::Correctness,
            description: "the model discovers a long-tail glob tool through tool_search",
            prompt: "Use the tool search to discover a file-globbing tool, then list every .txt file in the workspace and answer with their names.",
            final_contains: "alpha.txt",
            files: &[
                ("alpha.txt", "alpha\n"),
                ("beta.txt", "beta\n"),
                ("notes.md", "markdown\n"),
            ],
            allowed_tools: Some(&["fs_read", "fs_write", "fs_glob", "fs_grep", "environment"]),
            search_core: Some(&["fs_read", "fs_write", "environment"]),
            min_tool_calls: 2,
            max_tool_calls: Some(4),
            min_tool_errors: 0,
            max_tool_errors: 0,
            check: no_check,
        },
    ]
}

fn latency_tasks() -> Vec<LiveTask> {
    vec![LiveTask {
        name: "latency_probe",
        kind: LiveTaskKind::Latency,
        description: "one greeting plus one tool call; a timing sample, not a correctness gate",
        prompt: "你好，调用一个工具。",
        final_contains: "",
        files: &[],
        allowed_tools: None,
        search_core: None,
        min_tool_calls: 1,
        max_tool_calls: Some(2),
        min_tool_errors: 0,
        max_tool_errors: 0,
        check: no_check,
    }]
}

fn all_live_tasks() -> Vec<LiveTask> {
    let mut tasks = live_tasks();
    tasks.extend(latency_tasks());
    tasks
}

fn run_live(options: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let path = match agent_evolution_config::default_path() {
        Ok(path) => path,
        Err(err) => {
            let _ = writeln!(stderr, "agent-evolution eval: config: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    let cfg = match agent_evolution_config::Config::load(&path) {
        Ok(cfg) => cfg,
        Err(err) => {
            let _ = writeln!(stderr, "agent-evolution eval: config: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    let model = if options.model.trim().is_empty() {
        cfg.model.trim().to_string()
    } else {
        options.model.trim().to_string()
    };
    if model.is_empty() {
        let _ = writeln!(
            stderr,
            "agent-evolution eval: no model configured; pass --model or set config.json model"
        );
        return EXIT_USAGE;
    }
    let (provider, _label) = match crate::build_provider(&cfg) {
        Ok(provider) => provider,
        Err(err) => {
            let _ = writeln!(stderr, "agent-evolution eval: provider: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    let tools = ToolFactory::plain();
    let mut selected = all_live_tasks();
    if let Some(name) = options.live_task.as_deref() {
        if !selected.iter().any(|task| task.name == name) {
            let known = selected
                .iter()
                .map(|task| task.name)
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(
                stderr,
                "agent-evolution eval: unknown live task {:?}; known: {known}",
                one_line(name)
            );
            return EXIT_USAGE;
        }
        selected.retain(|task| task.name == name);
    } else {
        // The probe spends a real model call and measures latency, not
        // correctness; running it every time would make `eval --live` cost
        // more without making the correctness verdict stronger.
        selected.retain(|task| task.kind == LiveTaskKind::Correctness);
    }
    let mut reports = Vec::with_capacity(selected.len());
    for task in &selected {
        reports.push(run_live_task(
            task,
            &model,
            Arc::clone(&provider),
            &tools,
            options.keep,
        ));
    }
    let passed = reports.iter().filter(|report| report.passed).count();
    let total = reports.len();
    let correctness = group_for(&reports, LiveTaskKind::Correctness);
    let latency = group_for(&reports, LiveTaskKind::Latency);
    if options.json {
        let doc = EvalReport {
            passed,
            total,
            correctness,
            latency,
            tasks: &reports,
        };
        let code = crate::write_json(stdout, stderr, "eval", &doc);
        if code != EXIT_OK {
            return code;
        }
    } else {
        render_human(stdout, &reports, passed, total);
    }
    // A latency probe is an observation, not a promise that every provider
    // sample is fast. It only gates the command when it is the only task run.
    let correctness_ok = if correctness.total > 0 {
        correctness.passed == correctness.total
    } else {
        passed == total
    };
    if correctness_ok {
        EXIT_OK
    } else {
        EXIT_FAILURE
    }
}

fn group_for(reports: &[Report], kind: LiveTaskKind) -> EvalGroup {
    EvalGroup {
        passed: reports
            .iter()
            .filter(|report| report.kind == kind && report.passed)
            .count(),
        total: reports.iter().filter(|report| report.kind == kind).count(),
    }
}

/// Prompt used for GAIA-style rows. It asks for the answer shape the scorer
/// compares, not for the tutorial's JSON envelope: the loop is textual and the
/// report records the last assistant text as-is.
const GAIA_PROMPT: &str = "You are a general AI assistant solving a benchmark question. \
Work through the task using the available tools when needed. Do not narrate progress, \
describe what you are about to do, or send a message unless it is the final answer; use \
a tool call for every intermediate step. When you are done, call the final_answer tool \
with only the final answer, with no explanation, label, units, markdown, or trailing \
punctuation. The answer should be a number, a few words, or a comma-separated list, \
matching the form the question asks for. If a file is attached, its local path is given \
in the question; read it with the file tools.";

/// GAIA level 1 routinely needs more than thirty steps: search, open pages,
/// download a file, inspect it, then verify. Thirty was low enough that four of
/// the first ten questions ended with a correct partial result but no answer;
/// sixty keeps a runaway turn bounded without cutting off the work.
const GAIA_MAX_STEPS: usize = 60;

#[derive(Clone, Debug, Deserialize, Serialize)]
struct GaiaRow {
    #[serde(rename = "task_id", alias = "taskId")]
    task_id: String,
    #[serde(rename = "Question", alias = "question")]
    question: String,
    #[serde(
        rename = "Level",
        alias = "level",
        default,
        deserialize_with = "deserialize_gaia_level"
    )]
    level: String,
    #[serde(rename = "Final answer", alias = "final_answer", alias = "finalAnswer")]
    final_answer: String,
    #[serde(default, rename = "file_name", alias = "fileName")]
    file_name: Option<String>,
    #[serde(default, rename = "file_path", alias = "filePath")]
    file_path: Option<String>,
}

fn deserialize_gaia_level<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    match value {
        Value::String(text) => Ok(text),
        Value::Number(number) => Ok(number.to_string()),
        _ => Err(serde::de::Error::custom(
            "GAIA Level must be a string or a number",
        )),
    }
}

fn normalize_gaia_level(value: &str) -> Option<String> {
    let lower = value.trim().to_ascii_lowercase();
    let level = lower.strip_prefix("level").unwrap_or(&lower).trim();
    let level = level.strip_suffix(".0").unwrap_or(level);
    match level {
        "1" | "2" | "3" => Some(level.to_string()),
        "all" => Some("all".to_string()),
        _ => None,
    }
}

fn load_gaia_rows(path: &Path) -> Result<Vec<GaiaRow>, String> {
    let text =
        fs::read_to_string(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    if text.trim().is_empty() {
        return Err(format!("{} is empty", path.display()));
    }

    if let Ok(rows) = serde_json::from_str::<Vec<GaiaRow>>(&text) {
        return validate_gaia_rows(rows, path);
    }
    if let Ok(row) = serde_json::from_str::<GaiaRow>(&text) {
        return validate_gaia_rows(vec![row], path);
    }
    if let Ok(value) = serde_json::from_str::<Value>(&text) {
        if let Some(rows) = value.get("rows").and_then(Value::as_array) {
            let mut parsed = Vec::with_capacity(rows.len());
            for (index, item) in rows.iter().enumerate() {
                let payload = item.get("row").unwrap_or(item);
                let row = serde_json::from_value::<GaiaRow>(payload.clone())
                    .map_err(|error| format!("{}: rows[{index}]: {error}", path.display()))?;
                parsed.push(row);
            }
            return validate_gaia_rows(parsed, path);
        }
    }

    let mut rows = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let row = serde_json::from_str::<GaiaRow>(line)
            .map_err(|error| format!("{}: line {}: {error}", path.display(), index + 1))?;
        rows.push(row);
    }
    validate_gaia_rows(rows, path)
}

fn validate_gaia_rows(rows: Vec<GaiaRow>, path: &Path) -> Result<Vec<GaiaRow>, String> {
    if rows.is_empty() {
        return Err(format!("{} contains no GAIA rows", path.display()));
    }
    for (index, row) in rows.iter().enumerate() {
        if row.task_id.trim().is_empty() {
            return Err(format!(
                "{}: row {index} has an empty task_id",
                path.display()
            ));
        }
        if row.question.trim().is_empty() {
            return Err(format!(
                "{}: row {index} ({}) has an empty Question",
                path.display(),
                row.task_id
            ));
        }
        if row.final_answer.trim().is_empty() {
            return Err(format!(
                "{}: row {index} ({}) has an empty Final answer",
                path.display(),
                row.task_id
            ));
        }
    }
    Ok(rows)
}

fn select_gaia_rows(
    rows: Vec<GaiaRow>,
    level: Option<&str>,
    limit: Option<usize>,
) -> Result<Vec<GaiaRow>, String> {
    let mut selected = rows;
    if let Some(level) = level {
        if level != "all" {
            selected.retain(|row| normalize_gaia_level(&row.level).as_deref() == Some(level));
        }
    }
    if let Some(limit) = limit {
        selected.truncate(limit);
    }
    if selected.is_empty() {
        Err("no GAIA rows selected".to_string())
    } else {
        Ok(selected)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GaiaTaskReport {
    task_id: String,
    level: String,
    correct: bool,
    /// The run never reached the model or lost the stream before it could be
    /// scored. Such a row is reported, but it must not enter the denominator.
    infra_failed: bool,
    prediction: String,
    answer: String,
    steps: usize,
    tool_calls: usize,
    tool_errors: usize,
    requests: usize,
    input_tokens: i64,
    output_tokens: i64,
    elapsed_ms: u64,
    model_ms: i64,
    error: Option<String>,
    failures: Vec<String>,
    kept_dir: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GaiaReport<'a> {
    dataset: String,
    model: &'a str,
    passed: usize,
    total: usize,
    /// Rows with a real answer attempt. `accuracy` is over this count, never
    /// over `total`: a gateway outage is not a wrong answer.
    valid: usize,
    invalid: usize,
    accuracy: f64,
    warnings: Vec<String>,
    tasks: &'a [GaiaTaskReport],
}

fn run_gaia(options: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let dataset = match options.gaia.as_deref() {
        Some(path) => path,
        None => return EXIT_USAGE,
    };
    let rows = match load_gaia_rows(dataset) {
        Ok(rows) => rows,
        Err(message) => {
            let _ = writeln!(stderr, "agent-evolution eval: gaia: {message}");
            return EXIT_FAILURE;
        }
    };
    let rows = match select_gaia_rows(rows, options.gaia_level.as_deref(), options.gaia_limit) {
        Ok(rows) => rows,
        Err(message) => {
            let _ = writeln!(stderr, "agent-evolution eval: gaia: {message}");
            return EXIT_FAILURE;
        }
    };

    let path = match agent_evolution_config::default_path() {
        Ok(path) => path,
        Err(err) => {
            let _ = writeln!(stderr, "agent-evolution eval: config: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    let cfg = match agent_evolution_config::Config::load(&path) {
        Ok(cfg) => cfg,
        Err(err) => {
            let _ = writeln!(stderr, "agent-evolution eval: config: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    let model = if options.model.trim().is_empty() {
        cfg.model.trim().to_string()
    } else {
        options.model.trim().to_string()
    };
    if model.is_empty() {
        let _ = writeln!(
            stderr,
            "agent-evolution eval: no model configured; pass --model or set config.json model"
        );
        return EXIT_USAGE;
    }
    let (provider, _label) = match crate::build_provider(&cfg) {
        Ok(provider) => provider,
        Err(err) => {
            let _ = writeln!(stderr, "agent-evolution eval: provider: {}", err.message());
            return EXIT_FAILURE;
        }
    };
    let tools = ToolFactory::from_config(&cfg);
    let mut warnings = Vec::new();
    if let Some(note) = tools.note() {
        warnings.push(note.to_string());
    }

    let mut reports = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        reports.push(run_gaia_task(
            row,
            index,
            dataset,
            &model,
            Arc::clone(&provider),
            &tools,
            options.keep,
        ));
    }
    let passed = reports.iter().filter(|report| report.correct).count();
    let total = reports.len();
    let invalid = reports.iter().filter(|report| report.infra_failed).count();
    let valid = total - invalid;
    let accuracy = if valid == 0 {
        0.0
    } else {
        passed as f64 / valid as f64
    };

    if options.json {
        let doc = GaiaReport {
            dataset: dataset.to_string_lossy().into_owned(),
            model: &model,
            passed,
            total,
            valid,
            invalid,
            accuracy,
            warnings,
            tasks: &reports,
        };
        let code = crate::write_json(stdout, stderr, "eval", &doc);
        if code != EXIT_OK {
            return code;
        }
    } else {
        for warning in &warnings {
            let _ = writeln!(stdout, "warning: {warning}");
        }
        for report in &reports {
            let status = if report.infra_failed {
                "INFRA"
            } else if report.correct {
                "PASS"
            } else {
                "FAIL"
            };
            let _ = writeln!(
                stdout,
                "{status} {} level={} steps={} tools={} errors={} tokens={}/{} wall={}ms",
                report.task_id,
                report.level,
                report.steps,
                report.tool_calls,
                report.tool_errors,
                report.input_tokens,
                report.output_tokens,
                report.elapsed_ms
            );
            for failure in &report.failures {
                let _ = writeln!(stdout, "  - {failure}");
            }
            if let Some(kept) = &report.kept_dir {
                let _ = writeln!(stdout, "  kept: {kept}");
            }
        }
        let _ = writeln!(
            stdout,
            "{passed}/{valid} correct ({:.1}%), {invalid} infrastructure failure(s) excluded",
            accuracy * 100.0
        );
    }
    if passed == total {
        EXIT_OK
    } else {
        EXIT_FAILURE
    }
}

fn run_gaia_task(
    row: &GaiaRow,
    index: usize,
    dataset: &Path,
    model: &str,
    provider: Arc<dyn Provider>,
    tools: &ToolFactory,
    keep: bool,
) -> GaiaTaskReport {
    let base = unique_base();
    let mut report = match run_gaia_task_inner(row, index, dataset, model, provider, tools, &base) {
        Ok(report) => report,
        Err(message) => failed_gaia_report(row, message),
    };
    if keep {
        report.kept_dir = Some(base.to_string_lossy().into_owned());
    } else {
        let _ = fs::remove_dir_all(&base);
    }
    report
}

fn is_infra_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("os error 10061")
        || lower.contains("os error 10060")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("stream_broken")
        || lower.contains("bad chunk size")
        || lower.contains("transport:")
        || lower.contains("timed out")
}

fn failed_gaia_report(row: &GaiaRow, message: String) -> GaiaTaskReport {
    GaiaTaskReport {
        task_id: row.task_id.clone(),
        level: row.level.clone(),
        correct: false,
        infra_failed: is_infra_error(&message),
        prediction: String::new(),
        answer: row.final_answer.clone(),
        steps: 0,
        tool_calls: 0,
        tool_errors: 0,
        requests: 0,
        input_tokens: 0,
        output_tokens: 0,
        elapsed_ms: 0,
        model_ms: 0,
        error: Some(message.clone()),
        failures: vec![message],
        kept_dir: None,
    }
}

fn run_gaia_task_inner(
    row: &GaiaRow,
    index: usize,
    dataset: &Path,
    model: &str,
    provider: Arc<dyn Provider>,
    tools: &ToolFactory,
    base: &Path,
) -> Result<GaiaTaskReport, String> {
    let workspace = base.join("workspace");
    let data_dir = base.join("data");
    fs::create_dir_all(&workspace).map_err(|err| format!("create GAIA workspace: {err}"))?;
    fs::create_dir_all(&data_dir).map_err(|err| format!("create GAIA data dir: {err}"))?;

    let attachment = resolve_gaia_attachment(dataset, row)?;
    let copied_name = if let Some(source) = attachment {
        let name = attachment_name(row, &source);
        let destination = workspace.join(&name);
        fs::copy(&source, &destination).map_err(|err| {
            format!(
                "copy attachment {} to {}: {err}",
                source.display(),
                destination.display()
            )
        })?;
        Some(name)
    } else {
        None
    };

    let mut prompt = row.question.clone();
    if let Some(name) = &copied_name {
        prompt.push_str(&format!(
            "\n\nThe attached file is located at: {}",
            workspace.join(name).display()
        ));
    }

    let session_id = format!("s_gaia_{index}");
    let log_path = data_dir
        .join("sessions")
        .join(format!("{session_id}.jsonl"));
    if let Some(sessions) = log_path.parent() {
        fs::create_dir_all(sessions).map_err(|err| format!("create GAIA sessions: {err}"))?;
    }
    let store = Arc::new(
        Store::open(
            &log_path,
            StoreOptions {
                no_fsync: true,
                ..StoreOptions::default()
            },
        )
        .map_err(|err| format!("open GAIA log: {}", err.message()))?,
    );
    let mut options = AgentOptions::new(
        provider,
        Arc::clone(&store) as Arc<dyn EventLog>,
        model,
        session_id.clone(),
        workspace.to_string_lossy().into_owned(),
    );
    options.system = GAIA_PROMPT.to_string();
    options.tools = Some(tools.build(&workspace, &data_dir));
    options.max_steps = GAIA_MAX_STEPS;
    options.dispatch = crate::telemetry::dispatch(&session_id, model, "gaia-eval");
    let agent =
        Agent::new(options).map_err(|err| format!("build GAIA agent: {}", err.message()))?;

    let started = Instant::now();
    let (result, error) = agent.run(&prompt);
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let stats = read_log(&store)?;

    let prediction = result
        .final_answer
        .clone()
        .unwrap_or_else(|| result.last_text.clone());
    let infra_failed = error
        .as_ref()
        .map(|err| is_infra_error(err.message()))
        .unwrap_or(false);
    let mut failures = Vec::new();
    if let Some(err) = &error {
        failures.push(format!("agent error: {}", err.message()));
    }
    if result.reason != "completed" {
        failures.push(format!("reason is {}", result.reason));
    }
    let correct = error.is_none()
        && result.reason == "completed"
        && answer_matches(&prediction, &row.final_answer);
    if !correct && error.is_none() && result.reason == "completed" {
        failures.push(format!(
            "expected {:?}, got {:?}",
            row.final_answer, prediction
        ));
    }

    Ok(GaiaTaskReport {
        task_id: row.task_id.clone(),
        level: row.level.clone(),
        correct,
        infra_failed,
        prediction,
        answer: row.final_answer.clone(),
        steps: result.steps,
        tool_calls: stats.tool_calls,
        tool_errors: stats.tool_errors,
        requests: stats.requests,
        input_tokens: stats.input_tokens,
        output_tokens: stats.output_tokens,
        elapsed_ms,
        model_ms: stats.model_ms,
        error: error.map(|err| err.message().to_string()),
        failures,
        kept_dir: None,
    })
}

fn resolve_gaia_attachment(dataset: &Path, row: &GaiaRow) -> Result<Option<PathBuf>, String> {
    let file_name = row.file_name.as_deref().map(str::trim).unwrap_or("");
    let file_path = row.file_path.as_deref().map(str::trim).unwrap_or("");
    if file_name.is_empty() && file_path.is_empty() {
        return Ok(None);
    }
    let dataset_dir = dataset
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut candidates = Vec::new();
    if !file_path.is_empty() {
        candidates.push(dataset_dir.join(file_path));
    }
    if !file_name.is_empty() {
        let name = Path::new(file_name)
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or(file_name);
        candidates.push(dataset_dir.join(name));
        candidates.push(dataset_dir.join("2023").join("validation").join(name));
        candidates.push(dataset_dir.join("attachments").join(name));
    }
    if let Some(found) = candidates.into_iter().find(|candidate| candidate.is_file()) {
        Ok(Some(found))
    } else {
        Err(format!(
            "attachment {:?} not found next to {}",
            if file_path.is_empty() {
                file_name
            } else {
                file_path
            },
            dataset.display()
        ))
    }
}

fn attachment_name(row: &GaiaRow, source: &Path) -> String {
    let declared = row
        .file_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|value| Path::new(value).file_name())
        .and_then(|value| value.to_str());
    let source_name = source.file_name().and_then(|value| value.to_str());
    declared
        .or(source_name)
        .filter(|value| !value.is_empty())
        .unwrap_or("attachment")
        .to_string()
}

fn normalize_answer(text: &str) -> String {
    let mut value = text
        .trim()
        .trim_matches(['`', '*', '"', '\''])
        .trim()
        .to_string();
    let lower = value.to_ascii_lowercase();
    for prefix in ["final answer:", "answer:"] {
        if lower.starts_with(prefix) {
            value = value[prefix.len()..].trim().to_string();
            break;
        }
    }
    let mut value = value
        .trim_matches(['`', '*', '"', '\''])
        .trim()
        .to_ascii_lowercase();
    for prefix in ["the answer is ", "answer is "] {
        if let Some(rest) = value.strip_prefix(prefix) {
            value = rest.trim().to_string();
            break;
        }
    }
    let mut value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    for prefix in ["the ", "a ", "an "] {
        if let Some(rest) = value.strip_prefix(prefix) {
            value = rest.to_string();
            break;
        }
    }
    value
        .trim_matches(|character: char| matches!(character, '.' | '!' | '?' | '"' | '\'' | '`'))
        .to_string()
}

fn answer_as_number(text: &str) -> Option<f64> {
    let cleaned = text
        .chars()
        .filter(|character| !matches!(character, ',' | '$' | '%'))
        .collect::<String>();
    cleaned.trim().parse::<f64>().ok()
}

fn answer_matches(prediction: &str, answer: &str) -> bool {
    let prediction = normalize_answer(prediction);
    let answer = normalize_answer(answer);
    if prediction.is_empty() {
        return false;
    }
    if prediction == answer {
        return true;
    }
    match (answer_as_number(&prediction), answer_as_number(&answer)) {
        (Some(left), Some(right)) => (left - right).abs() <= 1e-9,
        _ => false,
    }
}

fn run_live_task(
    task: &LiveTask,
    model: &str,
    provider: Arc<dyn Provider>,
    tools: &ToolFactory,
    keep: bool,
) -> Report {
    let base = unique_base();
    let mut report = match run_live_task_inner(task, model, provider, tools, &base) {
        Ok(report) => report,
        Err(message) => failed_live_report(task, message),
    };
    if keep {
        report.kept_dir = Some(base.to_string_lossy().into_owned());
    } else {
        let _ = fs::remove_dir_all(&base);
    }
    report
}

fn tool_usage_failures(task: &LiveTask, calls: usize, errors: usize) -> Vec<String> {
    let mut failures = Vec::new();
    if calls < task.min_tool_calls {
        failures.push(format!(
            "tool calls {calls}, expected at least {}",
            task.min_tool_calls
        ));
    }
    if let Some(max) = task.max_tool_calls {
        if calls > max {
            failures.push(format!("tool calls {calls}, expected at most {max}"));
        }
    }
    if errors < task.min_tool_errors {
        failures.push(format!(
            "tool errors {errors}, expected at least {}",
            task.min_tool_errors
        ));
    }
    if errors > task.max_tool_errors {
        failures.push(format!(
            "tool errors {errors}, expected at most {}",
            task.max_tool_errors
        ));
    }
    failures
}

fn failed_live_report(task: &LiveTask, message: String) -> Report {
    Report {
        task: task.name,
        kind: task.kind,
        passed: false,
        steps: 0,
        tool_calls: 0,
        tool_errors: 0,
        tool_names: Vec::new(),
        requests: 0,
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cache_read_calls: 0,
        uncached_input_tokens: 0,
        first_token_ms: 0,
        total_first_token_ms: 0,
        first_token_calls: 0,
        elapsed_ms: 0,
        model_ms: 0,
        final_text: String::new(),
        error: Some(message.clone()),
        failures: vec![message],
        kept_dir: None,
    }
}

fn run_live_task_inner(
    task: &LiveTask,
    model: &str,
    provider: Arc<dyn Provider>,
    tools: &ToolFactory,
    base: &Path,
) -> Result<Report, String> {
    let workspace = base.join("workspace");
    let data_dir = base.join("data");
    fs::create_dir_all(&workspace).map_err(|err| format!("create live workspace: {err}"))?;
    fs::create_dir_all(&data_dir).map_err(|err| format!("create live data dir: {err}"))?;
    for (name, contents) in task.files {
        let path = workspace.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("create fixture dir for {name}: {err}"))?;
        }
        fs::write(&path, contents).map_err(|err| format!("write live fixture {name}: {err}"))?;
    }

    let log_path = data_dir.join("sessions").join("s_live_eval.jsonl");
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
    let mut options = AgentOptions::new(
        provider,
        Arc::clone(&store) as Arc<dyn EventLog>,
        model,
        format!("s_live_eval_{}", task.name),
        workspace.to_string_lossy().into_owned(),
    );
    options.system =
        "You are running a small live eval task. Use a tool when the task names one.".to_string();
    options.tools =
        Some(tools.build_filtered(&workspace, &data_dir, task.allowed_tools, task.search_core));
    options.max_steps = 10;
    options.dispatch = crate::telemetry::dispatch("s_live_eval", model, "live-eval");
    let agent =
        Agent::new(options).map_err(|err| format!("build live agent: {}", err.message()))?;

    let started = Instant::now();
    let (result, error) = agent.run(task.prompt);
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let stats = read_log(&store)?;
    let steps = result.steps;

    let final_text = result
        .final_answer
        .clone()
        .unwrap_or_else(|| result.last_text.clone());
    let mut failures = Vec::new();
    if let Some(err) = &error {
        failures.push(format!("agent error: {}", err.message()));
    }
    if result.reason != "completed" {
        failures.push(format!("reason is {}", result.reason));
    }
    if !task.final_contains.is_empty() && !final_text.contains(task.final_contains) {
        failures.push(format!(
            "final text {:?} lacks {:?}",
            final_text, task.final_contains
        ));
    }
    if let Err(message) = (task.check)(&workspace) {
        failures.push(message);
    }
    failures.extend(tool_usage_failures(
        task,
        stats.tool_calls,
        stats.tool_errors,
    ));
    Ok(Report {
        task: task.name,
        kind: task.kind,
        passed: failures.is_empty(),
        steps,
        tool_calls: stats.tool_calls,
        tool_errors: stats.tool_errors,
        tool_names: stats.tool_names,
        requests: stats.requests,
        input_tokens: stats.input_tokens,
        output_tokens: stats.output_tokens,
        cache_read_tokens: stats.cache_read_tokens,
        cache_write_tokens: stats.cache_write_tokens,
        cache_read_calls: stats.cache_read_calls,
        uncached_input_tokens: stats.uncached_input_tokens,
        first_token_ms: stats.first_token_ms,
        total_first_token_ms: stats.total_first_token_ms,
        first_token_calls: stats.first_token_calls,
        elapsed_ms,
        model_ms: stats.model_ms,
        final_text,
        error: error.as_ref().map(|err| err.message().to_string()),
        failures,
        kept_dir: None,
    })
}

/// One scripted model step. The provider queue is per task, so a tool step and
/// its final answer cannot leak into the next task.
#[derive(Clone)]
enum Step {
    /// Call one tool, then wait for its result before the next step.
    Tool {
        name: &'static str,
        args: Value,
        usage: Usage,
    },
    /// Finish the turn with text.
    Final { text: &'static str, usage: Usage },
}

struct ScriptedProvider {
    steps: Mutex<VecDeque<Step>>,
    requests: Mutex<Vec<Request>>,
    usage: Mutex<Vec<Usage>>,
}

impl ScriptedProvider {
    fn new(steps: Vec<Step>) -> Self {
        Self {
            steps: Mutex::new(steps.into_iter().collect()),
            requests: Mutex::new(Vec::new()),
            usage: Mutex::new(Vec::new()),
        }
    }

    fn request_count(&self) -> usize {
        self.requests
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    fn total_usage(&self) -> (i64, i64) {
        let usage = self
            .usage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        (
            usage.iter().map(|u| u.input_tokens).sum(),
            usage.iter().map(|u| u.output_tokens).sum(),
        )
    }

    /// Whether a request after the first carries `needle` in a tool message.
    fn saw_tool_output(&self, needle: &str) -> bool {
        self.requests
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .iter()
            .skip(1)
            .any(|request| {
                request
                    .messages
                    .iter()
                    .any(|message| message.role == Role::Tool && message.content.contains(needle))
            })
    }
}

impl Provider for ScriptedProvider {
    fn stream(&self, req: &Request) -> agent_evolution_core::Result<Box<dyn Stream>> {
        self.requests
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(req.clone());
        let step = self
            .steps
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .pop_front()
            .ok_or_else(|| {
                agent_evolution_core::Error::new(
                    agent_evolution_core::ErrorKind::Invalid,
                    "eval: no script left",
                )
            })?;
        self.usage
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(step.usage());
        let mut deltas = Vec::new();
        match step {
            Step::Tool { name, args, usage } => {
                deltas.push(Delta {
                    tool_call: Some(ToolCallDelta {
                        index: 0,
                        id: format!("call_{}", self.request_count()),
                        name: name.to_string(),
                        args_fragment: args.to_string(),
                    }),
                    ..Default::default()
                });
                deltas.push(Delta {
                    usage: Some(usage),
                    stop_reason: Some("tool_calls".into()),
                    ..Default::default()
                });
            }
            Step::Final { text, usage } => {
                deltas.push(Delta {
                    text: text.to_string(),
                    usage: Some(usage),
                    stop_reason: Some("stop".into()),
                    ..Default::default()
                });
            }
        }
        Ok(Box::new(ScriptedStream {
            deltas: deltas.into_iter().collect(),
        }))
    }
}

impl Step {
    fn usage(&self) -> Usage {
        match self {
            Step::Tool { usage, .. } | Step::Final { usage, .. } => *usage,
        }
    }
}

struct ScriptedStream {
    deltas: VecDeque<Delta>,
}

impl Stream for ScriptedStream {
    fn recv(&mut self) -> agent_evolution_core::Result<Option<Delta>> {
        Ok(self.deltas.pop_front())
    }
    fn close(&mut self) {}
}

struct Task {
    name: &'static str,
    description: &'static str,
    prompt: &'static str,
    steps: Vec<Step>,
    expected_tool_calls: usize,
    expected_tool_errors: usize,
    /// The second model request must carry this text in a `tool` message. This
    /// is what separates "the tool ran" from "the loop fed the result back".
    expected_tool_output: Option<&'static str>,
    final_contains: &'static str,
    /// Optional post-condition, e.g. "the file the tool wrote really exists".
    check: fn(&Path) -> Result<(), String>,
}

#[derive(Default)]
pub(crate) struct LogStats {
    pub(crate) events: usize,
    pub(crate) tool_calls: usize,
    pub(crate) tool_errors: usize,
    pub(crate) tool_names: Vec<String>,
    pub(crate) requests: usize,
    pub(crate) input_tokens: i64,
    pub(crate) output_tokens: i64,
    pub(crate) cache_read_tokens: i64,
    pub(crate) cache_write_tokens: i64,
    pub(crate) cache_read_calls: usize,
    pub(crate) uncached_input_tokens: i64,
    pub(crate) first_token_ms: i64,
    pub(crate) total_first_token_ms: i64,
    pub(crate) first_token_calls: usize,
    pub(crate) approvals: usize,
    pub(crate) model_ms: i64,
    pub(crate) tool_ms: i64,
}

fn usage(input: i64, output: i64) -> Usage {
    Usage {
        input_tokens: input,
        output_tokens: output,
        ..Default::default()
    }
}

fn no_check(_: &Path) -> Result<(), String> {
    Ok(())
}

fn wrote_alpha(workspace: &Path) -> Result<(), String> {
    let text = fs::read_to_string(workspace.join("alpha.txt")).map_err(|e| e.to_string())?;
    if text.trim() == "alpha" {
        Ok(())
    } else {
        Err(format!("alpha.txt contains {:?}", text))
    }
}

fn wrote_ok(workspace: &Path) -> Result<(), String> {
    let text = fs::read_to_string(workspace.join("missing.txt")).map_err(|e| e.to_string())?;
    if text.trim() == "OK" {
        Ok(())
    } else {
        Err(format!("missing.txt contains {:?}", text))
    }
}

fn tasks() -> Vec<Task> {
    vec![
        Task {
            name: "read_one_file",
            description: "reads notes.txt and feeds the tool result back to the model",
            prompt: "Read notes.txt and tell me the word in it.",
            steps: vec![
                Step::Tool {
                    name: "fs_read",
                    args: json!({"path": "notes.txt"}),
                    usage: usage(11, 7),
                },
                Step::Final {
                    text: "agent-evolution",
                    usage: usage(12, 3),
                },
            ],
            expected_tool_calls: 1,
            expected_tool_errors: 0,
            expected_tool_output: Some("agent-evolution"),
            final_contains: "agent-evolution",
            check: no_check,
        },
        Task {
            name: "write_one_file",
            description: "writes alpha.txt through the real executor and verifies it on disk",
            prompt: "Write alpha to alpha.txt.",
            steps: vec![
                Step::Tool {
                    name: "fs_write",
                    args: json!({"path": "alpha.txt", "content": "alpha\n"}),
                    usage: usage(10, 6),
                },
                Step::Final {
                    text: "written",
                    usage: usage(10, 3),
                },
            ],
            expected_tool_calls: 1,
            expected_tool_errors: 0,
            expected_tool_output: Some("alpha.txt"),
            final_contains: "written",
            check: wrote_alpha,
        },
        Task {
            name: "tool_error_is_visible",
            description: "a missing file becomes a visible tool error, not a skipped step",
            prompt: "Read missing.txt and tell me it is not there.",
            steps: vec![
                Step::Tool {
                    name: "fs_read",
                    args: json!({"path": "missing.txt"}),
                    usage: usage(9, 5),
                },
                Step::Final {
                    text: "not found",
                    usage: usage(10, 3),
                },
            ],
            expected_tool_calls: 1,
            expected_tool_errors: 1,
            expected_tool_output: Some("missing.txt"),
            final_contains: "not found",
            check: no_check,
        },
        Task {
            name: "answer_without_tool",
            description: "a plain answer path with no tool call",
            prompt: "What is 6 times 7? Answer only.",
            steps: vec![Step::Final {
                text: "42",
                usage: usage(8, 2),
            }],
            expected_tool_calls: 0,
            expected_tool_errors: 0,
            expected_tool_output: None,
            final_contains: "42",
            check: no_check,
        },
    ]
}

fn unique_base() -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!("agent-evolution-eval-{}-{n}", std::process::id()))
}

struct Runner {
    executor: Executor,
}

impl ToolRunner for Runner {
    fn specs(&self) -> Vec<agent_evolution_llm::ToolSpec> {
        self.executor.specs()
    }

    fn parallel_safe(&self, name: &str) -> bool {
        self.executor.parallel_safe(name)
    }

    fn run(
        &self,
        call: agent_evolution_llm::ToolCall,
    ) -> agent_evolution_core::Result<AgentToolResult> {
        let call = ToolCall::from_tool_call(&call, self.executor.workspace());
        let result = self.executor.run(call);
        Ok(AgentToolResult {
            output: result.output,
            is_error: result.is_error,
            code: result.code,
            truncated: result.truncated,
            meta: if result.meta.is_empty() {
                None
            } else {
                Some(Value::Object(result.meta))
            },
            parts: result.parts,
        })
    }
}

/// Builds the same tool surface for every task in one eval run. The net client
/// is created once: doing it per row would repeat TLS setup and, on a bad CA,
/// repeat the same failure for every row.
pub(crate) struct ToolFactory {
    net: Option<Arc<agent_evolution_net::Client>>,
    search: Option<agent_evolution_tool::SearchConfig>,
    note: Option<String>,
}

impl ToolFactory {
    pub(crate) fn plain() -> Self {
        Self {
            net: None,
            search: None,
            note: None,
        }
    }

    fn from_config(cfg: &agent_evolution_config::Config) -> Self {
        let mut factory = Self::plain();
        let client = agent_evolution_net::Client::new(agent_evolution_net::ClientOptions {
            ca_file: cfg.ca_file.as_deref().map(PathBuf::from),
            ..agent_evolution_net::ClientOptions::default()
        });
        match client {
            Ok(client) => {
                factory.net = Some(Arc::new(client));
                factory.search = search_config_from_config(cfg);
            }
            Err(error) => {
                factory.note = Some(format!("web tools disabled: {error}"));
            }
        }
        factory
    }

    fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    pub(crate) fn build(&self, workspace: &Path, data_dir: &Path) -> Arc<dyn ToolRunner> {
        self.build_filtered(workspace, data_dir, None, None)
    }

    /// `allowed` is a hard surface cut: a model cannot call a name outside it.
    /// `search_core` keeps that small set advertised and wraps the rest in
    /// `tool_search`, which is how a workbench keeps its prefix short without
    /// hiding the long tail.
    pub(crate) fn build_filtered(
        &self,
        workspace: &Path,
        data_dir: &Path,
        allowed: Option<&[&str]>,
        search_core: Option<&[&str]>,
    ) -> Arc<dyn ToolRunner> {
        let mut options = agent_evolution_tool::Options::new(DefaultLimits);
        options.data_dir = data_dir.to_path_buf();
        // The eval harness is the only surface that reads `meta.finalAnswer`.
        // Normal chat deliberately does not advertise this tool.
        options.final_answer = true;
        options.net = self.net.clone();
        options.search = self.search.clone();
        let all = agent_evolution_tool::all(&options);
        let selected = match allowed {
            None => all,
            Some(allowed) => all
                .into_iter()
                .filter(|tool| allowed.contains(&tool.spec().name.as_str()))
                .collect(),
        };
        let registry = Registry::new(selected);
        let executor = Executor::new(
            Arc::new(registry),
            ExecutorOptions {
                policy: Some(Arc::new(AllowAll) as Arc<dyn agent_evolution_tool::Policy>),
                workspace: workspace.to_string_lossy().into_owned(),
                ..ExecutorOptions::default()
            },
        );
        let runner: Arc<dyn ToolRunner> = Arc::new(Runner { executor });
        match search_core {
            Some(core) => Arc::new(SearchingRunner::new(
                runner,
                core.iter().map(|name| name.to_string()).collect(),
            )),
            None => runner,
        }
    }
}

pub(crate) fn search_config_from_config(
    cfg: &agent_evolution_config::Config,
) -> Option<agent_evolution_tool::SearchConfig> {
    let provider = cfg.search.provider.trim().to_ascii_lowercase();
    let configured = cfg.search.endpoint.trim();
    let kind = match provider.as_str() {
        "duckduckgo" | "ddg" => Some(agent_evolution_tool::SearchKind::DuckDuckGo),
        "bing" => Some(agent_evolution_tool::SearchKind::Bing),
        _ if !configured.is_empty() => Some(agent_evolution_tool::SearchKind::Json),
        _ => None,
    }?;
    let endpoint = if !configured.is_empty() {
        configured.to_string()
    } else if kind == agent_evolution_tool::SearchKind::Bing {
        "https://www.bing.com/search".to_string()
    } else {
        "https://html.duckduckgo.com/html/".to_string()
    };
    Some(agent_evolution_tool::SearchConfig {
        kind,
        endpoint,
        key: cfg.search.key.clone(),
    })
}

fn make_tools(workspace: &Path, data_dir: &Path) -> Arc<dyn ToolRunner> {
    ToolFactory::plain().build(workspace, data_dir)
}

pub(crate) fn read_log(store: &Store) -> Result<LogStats, String> {
    let mut stats = LogStats::default();
    store
        .read_from(0, |event| {
            stats.events += 1;
            if event.typ == EventType::TOOL_CALL.0 {
                stats.tool_calls += 1;
                if let Some(name) = event
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("tool"))
                    .and_then(Value::as_str)
                {
                    stats.tool_names.push(name.to_string());
                }
            }
            if event.typ == EventType::APPROVAL_REQUEST.0 {
                stats.approvals += 1;
            }
            if event.typ == EventType::TOOL_RESULT.0 {
                if event
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("ok"))
                    .and_then(Value::as_bool)
                    == Some(false)
                {
                    stats.tool_errors += 1;
                }
                stats.tool_ms += event
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("meta"))
                    .and_then(|meta| meta.get("durationMs"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
            }
            if event.typ == EventType::ASSISTANT_MESSAGE.0 {
                stats.requests += 1;
                if let Some(payload) = event.payload.as_ref() {
                    stats.model_ms += payload
                        .get("durationMs")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let first_token = payload
                        .get("firstTokenMs")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    if first_token > 0 {
                        if stats.first_token_ms == 0 {
                            stats.first_token_ms = first_token;
                        }
                        stats.total_first_token_ms += first_token;
                        stats.first_token_calls += 1;
                    }
                    if let Some(usage) = payload.get("usage") {
                        let input = usage
                            .get("inputTokens")
                            .and_then(Value::as_i64)
                            .unwrap_or(0);
                        stats.input_tokens += input;
                        stats.output_tokens += usage
                            .get("outputTokens")
                            .and_then(Value::as_i64)
                            .unwrap_or(0);
                        let cache_read = usage
                            .get("cacheReadTokens")
                            .and_then(Value::as_i64)
                            .unwrap_or(0);
                        stats.cache_read_tokens += cache_read;
                        if cache_read > 0 {
                            stats.cache_read_calls += 1;
                        }
                        stats.cache_write_tokens += usage
                            .get("cacheWriteTokens")
                            .and_then(Value::as_i64)
                            .unwrap_or(0);
                        stats.uncached_input_tokens += usage
                            .get("uncachedInputTokens")
                            .and_then(Value::as_i64)
                            .unwrap_or((input - cache_read).max(0));
                    }
                }
            }
            Ok(())
        })
        .map_err(|err| format!("read eval log: {}", err.message()))?;
    Ok(stats)
}

fn failed_report(task: &Task, message: String) -> Report {
    Report {
        task: task.name,
        kind: LiveTaskKind::Correctness,
        passed: false,
        steps: 0,
        tool_calls: 0,
        tool_errors: 0,
        tool_names: Vec::new(),
        requests: 0,
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cache_read_calls: 0,
        uncached_input_tokens: 0,
        first_token_ms: 0,
        total_first_token_ms: 0,
        first_token_calls: 0,
        elapsed_ms: 0,
        model_ms: 0,
        final_text: String::new(),
        error: Some(message.clone()),
        failures: vec![message],
        kept_dir: None,
    }
}

fn run_task(task: &Task, keep: bool) -> Report {
    let base = unique_base();
    let mut report = match run_task_inner(task, &base) {
        Ok(report) => report,
        Err(message) => failed_report(task, message),
    };
    if keep {
        report.kept_dir = Some(base.to_string_lossy().into_owned());
    } else {
        let _ = fs::remove_dir_all(&base);
    }
    report
}

fn run_task_inner(task: &Task, base: &Path) -> Result<Report, String> {
    let workspace = base.join("workspace");
    let data_dir = base.join("data");
    fs::create_dir_all(&workspace).map_err(|err| format!("create eval workspace: {err}"))?;
    fs::create_dir_all(&data_dir).map_err(|err| format!("create eval data dir: {err}"))?;
    fs::write(workspace.join("notes.txt"), "agent-evolution\n")
        .map_err(|err| format!("write eval fixture: {err}"))?;

    let provider = Arc::new(ScriptedProvider::new(task.steps.clone()));
    let log_path = data_dir.join("sessions").join("s_eval.jsonl");
    let sessions = log_path
        .parent()
        .ok_or_else(|| "eval log path has no parent".to_string())?;
    fs::create_dir_all(sessions).map_err(|err| format!("create eval sessions: {err}"))?;
    let store = Arc::new(
        Store::open(
            &log_path,
            StoreOptions {
                no_fsync: true,
                ..StoreOptions::default()
            },
        )
        .map_err(|err| format!("open eval log: {}", err.message()))?,
    );

    let mut options = AgentOptions::new(
        provider.clone(),
        Arc::clone(&store) as Arc<dyn EventLog>,
        "scripted-eval",
        "s_eval",
        workspace.to_string_lossy().into_owned(),
    );
    options.system = "You are an eval task. Use a tool when the task asks for one.".into();
    options.tools = Some(make_tools(&workspace, &data_dir));
    options.max_steps = 8;
    let agent =
        Agent::new(options).map_err(|err| format!("build eval agent: {}", err.message()))?;

    let started = Instant::now();
    let (result, error) = agent.run(task.prompt);
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let stats = read_log(&store)?;
    let (provider_in, provider_out) = provider.total_usage();

    let mut failures = Vec::new();
    let final_text = result.last_text.clone();
    let error_text = error.as_ref().map(|err| err.message().to_string());
    if let Some(message) = &error_text {
        failures.push(format!("agent error: {message}"));
    }
    if result.reason != "completed" {
        failures.push(format!("reason is {}", result.reason));
    }
    if !final_text.contains(task.final_contains) {
        failures.push(format!(
            "final text {:?} lacks {:?}",
            final_text, task.final_contains
        ));
    }
    if stats.tool_calls != task.expected_tool_calls {
        failures.push(format!(
            "tool calls {}, expected {}",
            stats.tool_calls, task.expected_tool_calls
        ));
    }
    if stats.tool_errors != task.expected_tool_errors {
        failures.push(format!(
            "tool errors {}, expected {}",
            stats.tool_errors, task.expected_tool_errors
        ));
    }
    if (stats.input_tokens, stats.output_tokens) != (provider_in, provider_out) {
        failures.push(format!(
            "the log recorded {}/{} tokens, the provider reported {provider_in}/{provider_out}",
            stats.input_tokens, stats.output_tokens
        ));
    }
    if let Some(needle) = task.expected_tool_output {
        if !provider.saw_tool_output(needle) {
            failures.push(format!(
                "the follow-up model request never saw tool output {needle:?}"
            ));
        }
    }
    if stats.events == 0 {
        failures.push("the run wrote no events".into());
    }
    if let Err(message) = (task.check)(&workspace) {
        failures.push(format!("check: {message}"));
    }

    Ok(Report {
        task: task.name,
        kind: LiveTaskKind::Correctness,
        passed: failures.is_empty(),
        steps: result.steps,
        tool_calls: stats.tool_calls,
        tool_errors: stats.tool_errors,
        tool_names: stats.tool_names,
        requests: provider.request_count(),
        input_tokens: stats.input_tokens,
        output_tokens: stats.output_tokens,
        cache_read_tokens: stats.cache_read_tokens,
        cache_write_tokens: stats.cache_write_tokens,
        cache_read_calls: stats.cache_read_calls,
        uncached_input_tokens: stats.uncached_input_tokens,
        first_token_ms: stats.first_token_ms,
        total_first_token_ms: stats.total_first_token_ms,
        first_token_calls: stats.first_token_calls,
        elapsed_ms,
        model_ms: stats.model_ms,
        final_text,
        error: error_text,
        failures,
        kept_dir: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_cli(args: &[&str]) -> (i32, String, String) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run(&args, &mut stdout, &mut stderr);
        (
            code,
            String::from_utf8(stdout).expect("stdout is UTF-8"),
            String::from_utf8(stderr).expect("stderr is UTF-8"),
        )
    }

    #[test]
    fn help_prints_the_eval_usage() {
        let (code, stdout, stderr) = run_cli(&["--help"]);
        assert_eq!(code, 0);
        assert!(stderr.is_empty());
        assert!(stdout.starts_with("usage: agent-evolution eval [flags]\n"));
        assert!(stdout.contains("scripted provider"));
    }

    #[test]
    fn list_names_every_task_without_running_one() {
        let (code, stdout, stderr) = run_cli(&["--list"]);
        assert_eq!(code, 0);
        assert!(stderr.is_empty(), "{stderr}");
        for name in [
            "read_one_file",
            "write_one_file",
            "tool_error_is_visible",
            "answer_without_tool",
        ] {
            assert!(stdout.contains(name), "missing {name}: {stdout}");
        }
        assert_eq!(stdout.lines().count(), 4);
    }

    #[test]
    fn list_json_is_a_task_table() {
        let (code, stdout, stderr) = run_cli(&["--list", "--json"]);
        assert_eq!(code, 0);
        assert!(stderr.is_empty(), "{stderr}");
        let value: Value = serde_json::from_str(&stdout).expect("json");
        let tasks = value["tasks"].as_array().expect("tasks");
        assert_eq!(tasks.len(), 4);
        assert_eq!(tasks[0]["name"], "read_one_file");
        assert!(tasks[0]["description"]
            .as_str()
            .unwrap_or("")
            .contains("notes.txt"));
    }

    #[test]
    fn unknown_task_is_a_usage_error_naming_the_known_tasks() {
        let (code, stdout, stderr) = run_cli(&["--task", "nope"]);
        assert_eq!(code, 2);
        assert!(stdout.is_empty());
        assert!(stderr.contains("unknown task"), "{stderr}");
        assert!(stderr.contains("read_one_file"), "{stderr}");
    }

    #[test]
    fn list_and_task_cannot_be_combined() {
        let (code, _stdout, stderr) = run_cli(&["--list", "--task", "read_one_file"]);
        assert_eq!(code, 2);
        assert!(stderr.contains("--list and --task"), "{stderr}");
    }

    #[test]
    fn one_task_goes_through_the_real_loop_and_reports_json() {
        let (code, stdout, stderr) = run_cli(&["--json", "--task", "read_one_file"]);
        assert_eq!(code, 0, "{stderr}");
        assert!(stderr.is_empty(), "{stderr}");
        let value: Value = serde_json::from_str(&stdout).expect("json");
        assert_eq!(value["passed"], 1);
        assert_eq!(value["total"], 1);
        assert_eq!(value["correctness"]["passed"], 1);
        assert_eq!(value["latency"]["total"], 0);
        let tasks = value["tasks"].as_array().expect("tasks");
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0]["task"], "read_one_file");
        assert_eq!(tasks[0]["kind"], "correctness");
        assert_eq!(tasks[0]["passed"], true);
        assert_eq!(tasks[0]["steps"], 2);
        assert_eq!(tasks[0]["toolCalls"], 1);
        assert_eq!(tasks[0]["requests"], 2);
    }

    #[test]
    fn all_scripted_tasks_pass() {
        let (code, stdout, stderr) = run_cli(&["--json"]);
        assert_eq!(code, 0, "{stderr}");
        assert!(stderr.is_empty(), "{stderr}");
        let value: Value = serde_json::from_str(&stdout).expect("json");
        assert_eq!(value["passed"], 4);
        assert_eq!(value["total"], 4);
        assert_eq!(value["correctness"]["passed"], 4);
        assert_eq!(value["correctness"]["total"], 4);
        assert_eq!(value["latency"]["passed"], 0);
        assert_eq!(value["latency"]["total"], 0);
        assert_eq!(value["tasks"].as_array().expect("tasks").len(), 4);
    }

    #[test]
    fn live_flags_require_live_and_live_list_names_real_tasks() {
        let (code, _stdout, stderr) = run_cli(&["--model", "x"]);
        assert_eq!(code, 2);
        assert!(stderr.contains("require --live"), "{stderr}");
        let (code, stdout, stderr) = run_cli(&["--list", "--live"]);
        assert_eq!(code, 0, "{stderr}");
        for name in [
            "read_file",
            "write_file",
            "answer",
            "tool_call",
            "tool_select_grep",
            "tool_error_recovery",
            "tool_search_discovery",
            "latency_probe",
        ] {
            assert!(stdout.contains(name), "missing {name}: {stdout}");
        }
    }

    #[test]
    fn a_latency_probe_does_not_enter_the_correctness_denominator() {
        let tasks = all_live_tasks();
        let correctness = tasks
            .iter()
            .filter(|task| task.kind == LiveTaskKind::Correctness)
            .count();
        let latency = tasks
            .iter()
            .filter(|task| task.kind == LiveTaskKind::Latency)
            .count();
        assert_eq!(correctness, 7);
        assert_eq!(latency, 1);

        let default_tasks = live_tasks();
        assert!(default_tasks
            .iter()
            .all(|task| task.kind == LiveTaskKind::Correctness));
        let probe = tasks
            .iter()
            .find(|task| task.kind == LiveTaskKind::Latency)
            .expect("latency probe");
        assert_eq!(probe.name, "latency_probe");
        assert_eq!(probe.min_tool_calls, 1);
    }

    #[test]
    fn live_tool_budget_rejects_a_refusal_or_a_flood() {
        let task = live_tasks()
            .into_iter()
            .find(|task| task.name == "tool_call")
            .expect("tool_call task");
        assert!(tool_usage_failures(&task, 1, 0).is_empty());
        assert!(tool_usage_failures(&task, 0, 0)
            .iter()
            .any(|failure| failure.contains("expected at least 1")));
        assert!(tool_usage_failures(&task, 3, 0)
            .iter()
            .any(|failure| failure.contains("expected at most 2")));
        assert!(tool_usage_failures(&task, 1, 1)
            .iter()
            .any(|failure| failure.contains("tool errors 1")));
    }

    #[test]
    fn live_error_floor_makes_recovery_observable() {
        let task = live_tasks()
            .into_iter()
            .find(|task| task.name == "tool_error_recovery")
            .expect("recovery task");
        assert!(tool_usage_failures(&task, 3, 1).is_empty());
        assert!(tool_usage_failures(&task, 3, 0)
            .iter()
            .any(|failure| failure.contains("expected at least 1")));
        assert!(tool_usage_failures(&task, 3, 2)
            .iter()
            .any(|failure| failure.contains("expected at most 1")));
    }

    #[test]
    fn a_task_filter_is_a_hard_tool_surface_cut() {
        let base = unique_base();
        let workspace = base.join("workspace");
        let data = base.join("data");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::create_dir_all(&data).expect("data");
        let runner = ToolFactory::plain().build_filtered(
            &workspace,
            &data,
            Some(&["fs_read", "fs_write"]),
            None,
        );
        let names = runner
            .specs()
            .into_iter()
            .map(|spec| spec.name)
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["fs_read", "fs_write"]);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn searching_surface_keeps_only_the_core_then_tool_search() {
        let base = unique_base();
        let workspace = base.join("workspace");
        let data = base.join("data");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::create_dir_all(&data).expect("data");
        let runner = ToolFactory::plain().build_filtered(
            &workspace,
            &data,
            Some(&["fs_read", "fs_write", "fs_grep", "environment"]),
            Some(&["fs_read", "environment"]),
        );
        let names = runner
            .specs()
            .into_iter()
            .map(|spec| spec.name)
            .collect::<Vec<_>>();
        assert!(names.contains(&"fs_read".to_string()), "{names:?}");
        assert!(names.contains(&"environment".to_string()), "{names:?}");
        assert!(names.contains(&"tool_search".to_string()), "{names:?}");
        assert!(!names.contains(&"fs_grep".to_string()), "{names:?}");
        assert!(!names.contains(&"fs_write".to_string()), "{names:?}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_report_names_the_tool_it_actually_ran() {
        let report = run_task(&tasks()[0], false);
        assert_eq!(report.tool_calls, 1);
        assert_eq!(report.tool_names, vec!["fs_read".to_string()]);
    }

    #[test]
    fn a_wrong_expectation_turns_into_a_failed_report() {
        let mut task = tasks().into_iter().next().expect("a task");
        task.name = "failing_expectation";
        task.expected_tool_calls = 99;
        let report = run_task(&task, false);
        assert!(!report.passed);
        assert_eq!(report.tool_calls, 1);
        assert!(
            report
                .failures
                .iter()
                .any(|failure| failure.contains("tool calls 1, expected 99")),
            "{:?}",
            report.failures
        );
    }

    #[test]
    fn gaia_flags_need_a_dataset_and_do_not_mix_with_named_tasks() {
        for args in [
            vec!["--gaia-level", "1"],
            vec!["--gaia-limit", "1"],
            vec!["--gaia", "rows.json", "--list"],
            vec!["--gaia", "rows.json", "--task", "answer"],
            vec!["--gaia", "rows.json", "--live-task", "answer"],
        ] {
            let (code, _stdout, stderr) = run_cli(&args);
            assert_eq!(code, 2, "{args:?}: {stderr}");
            assert!(
                stderr.contains("agent-evolution eval:"),
                "{args:?}: {stderr}"
            );
        }
    }

    #[test]
    fn gaia_loader_reads_the_array_the_hf_wrapper_and_jsonl() {
        let base = unique_base();
        fs::create_dir_all(&base).expect("temp dir");
        let path = base.join("rows.json");

        fs::write(
            &path,
            r#"[
                {"task_id":"a","Question":"one?","Level":1,"Final answer":"1"},
                {"task_id":"b","Question":"two?","Level":2,"Final answer":"2",
                 "file_name":"two.txt","file_path":"2023/validation/two.txt"}
            ]"#,
        )
        .expect("write array");
        let rows = load_gaia_rows(&path).expect("array");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].level, "1");
        assert_eq!(rows[1].file_name.as_deref(), Some("two.txt"));

        fs::write(
            &path,
            r#"{"rows":[
                {"row":{"task_id":"c","Question":"three?","Level":"Level 3","Final answer":"3"}}
            ]}"#,
        )
        .expect("write wrapper");
        let rows = load_gaia_rows(&path).expect("wrapper");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].task_id, "c");
        assert_eq!(normalize_gaia_level(&rows[0].level).as_deref(), Some("3"));

        fs::write(
            &path,
            "{\"task_id\":\"d\",\"Question\":\"four?\",\"Level\":\"1\",\"Final answer\":\"4\"}\n\
             {\"task_id\":\"e\",\"Question\":\"five?\",\"Level\":\"1\",\"Final answer\":\"5\"}\n",
        )
        .expect("write jsonl");
        let rows = load_gaia_rows(&path).expect("jsonl");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].task_id, "e");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn gaia_scoring_is_case_punctuation_and_number_tolerant() {
        assert!(answer_matches(" Paris. ", "paris"));
        assert!(answer_matches("**42**", "42"));
        assert!(answer_matches("42.0", "42"));
        assert!(answer_matches("the answer is Paris", "Paris"));
        assert!(!answer_matches("41", "42"));
        assert!(!answer_matches("", "42"));
    }

    #[test]
    fn gaia_infra_errors_do_not_look_like_answers() {
        assert!(is_infra_error(
            "llm openai: transport: 由于目标计算机积极拒绝，无法连接。 (os error 10061)"
        ));
        assert!(is_infra_error(
            "llm openai: stream_broken: io: bad chunk size"
        ));
        assert!(!is_infra_error("expected \"17\", got \"17000\""));
    }

    #[test]
    fn gaia_selection_filters_level_then_limits() {
        let row = |task_id: &str, level: &str| GaiaRow {
            task_id: task_id.to_string(),
            question: "question?".to_string(),
            level: level.to_string(),
            final_answer: "answer".to_string(),
            file_name: None,
            file_path: None,
        };
        let rows = vec![row("a", "1"), row("b", "2"), row("c", "1.0"), row("d", "3")];
        let selected = select_gaia_rows(rows, Some("1"), Some(2)).expect("selected");
        assert_eq!(
            selected
                .iter()
                .map(|row| row.task_id.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "c"]
        );
        assert!(select_gaia_rows(vec![row("only", "2")], Some("1"), None).is_err());
    }

    #[test]
    fn a_gaia_task_runs_through_the_real_loop_and_scores() {
        let row = GaiaRow {
            task_id: "loop-1".to_string(),
            question: "What is 6 times 7?".to_string(),
            level: "1".to_string(),
            final_answer: "42".to_string(),
            file_name: None,
            file_path: None,
        };
        let provider = Arc::new(ScriptedProvider::new(vec![Step::Final {
            text: "42",
            usage: usage(9, 3),
        }]));
        let dataset = PathBuf::from("unused-rows.json");
        let report = run_gaia_task(
            &row,
            0,
            &dataset,
            "test-model",
            Arc::clone(&provider) as Arc<dyn Provider>,
            &ToolFactory::plain(),
            false,
        );
        assert!(report.correct, "{:?}", report.failures);
        assert_eq!(report.prediction, "42");
        assert_eq!(report.steps, 1);
        assert_eq!(report.requests, 1);
        let requests = provider.requests.lock().expect("requests");
        assert_eq!(requests.len(), 1);
        let text = requests[0]
            .messages
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("What is 6 times 7?"), "{text}");
    }

    #[test]
    fn the_eval_tool_factory_exposes_final_answer() {
        let tools = ToolFactory::plain().build(Path::new("."), Path::new("."));
        assert!(
            tools.specs().iter().any(|spec| spec.name == "final_answer"),
            "eval needs the machine-readable answer tool"
        );
    }

    #[test]
    fn a_gaia_task_copies_an_attachment_and_gives_the_agent_its_path() {
        let base = unique_base();
        fs::create_dir_all(&base).expect("temp dir");
        let dataset = base.join("rows.json");
        fs::write(&dataset, "[]").expect("dataset placeholder");
        fs::write(base.join("notes.txt"), "agent-evolution\n").expect("attachment");
        let row = GaiaRow {
            task_id: "attachment-1".to_string(),
            question: "Read the attached file and answer with its word.".to_string(),
            level: "1".to_string(),
            final_answer: "agent-evolution".to_string(),
            file_name: Some("notes.txt".to_string()),
            file_path: None,
        };
        let provider = Arc::new(ScriptedProvider::new(vec![Step::Final {
            text: "agent-evolution",
            usage: usage(9, 3),
        }]));
        let report = run_gaia_task(
            &row,
            0,
            &dataset,
            "test-model",
            Arc::clone(&provider) as Arc<dyn Provider>,
            &ToolFactory::plain(),
            false,
        );
        assert!(report.correct, "{:?}", report.failures);
        let requests = provider.requests.lock().expect("requests");
        let text = requests[0]
            .messages
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("The attached file is located at:"), "{text}");
        assert!(text.contains("notes.txt"), "{text}");
        let _ = fs::remove_dir_all(&base);
    }
}
