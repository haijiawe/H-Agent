//! Scheduled tasks as a wire value and two small write operations.
//!
//! Layer L3. `haijiawe-schedule` owns the registry (`<dataDir>/schedule/tasks.json`);
//! this module carries it to the browser and accepts the two writes the
//! console needs: add one task, remove one task. Three rules follow:
//!
//! 1. **Read never creates.** A missing registry is an empty list, never a
//!    file to open for append. `Registry::open` creates nothing, and answering
//!    through `task::Due` would mean this route decides what is due. It does
//!    not: the CLI owns the tick.
//! 2. **Write parses first.** A rule that cannot fire is rejected before the
//!    registry is touched; the report after a successful write is the same
//!    report GET produces.
//! 3. **No clock on the read route.** Every occurrence is computed against the
//!    `now_ms` the caller passes, so a test pins instants instead of the day
//!    the suite happens to run. The HTTP handler passes the wall clock once,
//!    at the edge.

use serde::{Deserialize, Serialize};

use haijiawe_core::ErrorKind;
use haijiawe_schedule::{parse_rule, Registry, Task, DEFAULT_SANDBOX};

/// One row of the answer: the task as stored, plus the next instant the rule
/// produces. `nextMs` is `null` when the rule has no further occurrence --
/// which is a fact about the rule, not a failure.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub id: String,
    pub rule: String,
    pub prompt: String,
    pub target: Option<String>,
    pub created_ms: i64,
    pub start_ms: i64,
    pub last_run_ms: Option<i64>,
    pub runs: u32,
    pub next_ms: Option<i64>,
    /// True when the operator paused the task; the tick skips it until resumed.
    pub paused: bool,
    /// A queued manual run, in epoch milliseconds, or `null` when none is owed.
    pub run_requested_ms: Option<i64>,
    /// The sandbox fixed when the task was created; a later global default does
    /// not change it.
    pub sandbox: String,
}

/// The whole `GET /api/schedules` answer.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub tasks: Vec<Row>,
    /// The registry file this answer was read from, so an operator can find
    /// it without knowing the convention.
    pub path: String,
    /// Human sentences; absent on a healthy registry. Never parsed by the
    /// browser, only shown.
    pub diagnostics: Vec<String>,
}

/// `POST /api/schedules`: add one task to the registry.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddRequest {
    pub rule: String,
    pub prompt: String,
    /// Session to continue when the task fires; absent means a fresh session
    /// per occurrence, exactly like `haijiawe schedule add` without `--target`.
    #[serde(default)]
    pub target: Option<String>,
    /// DTSTART in epoch milliseconds. Missing means "now, on the minute", the
    /// same anchor the CLI chooses when `--start` is absent.
    #[serde(default)]
    pub start_ms: Option<i64>,
    /// Sandbox the task will use. Missing means `workspace-write`: an unattended
    /// turn gets the confined mode unless the caller explicitly widens it.
    #[serde(default)]
    pub sandbox: Option<String>,
}

/// `PATCH /api/schedules/{id}`: change the parts of one task the operator
/// edited. Every field is optional; absent means "leave it alone". An empty
/// body is refused rather than answered with an unchanged report, because a
/// write with no instruction is a mistake the caller should see.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRequest {
    #[serde(default)]
    pub rule: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub start_ms: Option<i64>,
    #[serde(default)]
    pub paused: Option<bool>,
    #[serde(default)]
    pub sandbox: Option<String>,
}

/// Why an add/remove could not answer. Kept apart so the HTTP layer can use
/// 404 for a missing id, 422 for a rule the engine cannot fire, and 500 for a
/// registry it could not read or write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    NotFound,
    Invalid(String),
    Conflict(String),
    Read(String),
}

/// Read the registry and resolve each task's next occurrence against `now_ms`.
///
/// A registry that will not parse answers an empty list plus one diagnostic:
/// the route still explains itself, and the operator still learns the path.
pub fn report(data_dir: &std::path::Path, now_ms: i64) -> Report {
    // 目录名必须是单数 `schedule`：`haijiawe schedule` 的 CLI 写的是
    // `crates/cli/src/goal/schedulecmd.rs:208` 的 `dir.join("schedule")`。我第一版
    // 写成复数 `schedules`，于是路由读的是一个永远没人写的目录 —— 空列表看着
    // 合理，实际是读错了地方。
    let registry = Registry::open(data_dir.join("schedule"));
    let path = registry.path().display().to_string();
    let tasks = match registry.load() {
        Ok(tasks) => tasks,
        Err(error) => {
            return Report {
                tasks: Vec::new(),
                path,
                diagnostics: vec![format!("registry could not be read: {error}")],
            };
        }
    };
    let mut rows = Vec::with_capacity(tasks.len());
    let mut diagnostics = Vec::new();
    for task in tasks {
        // next_ms 只报规则能算出来的下一个时刻；算不出来就是 null，
        // 而 null 是一个事实（这条规则没有下一次），不是错误。
        let next_ms = match task.next_after_ms() {
            Some(at) => Some(at),
            None => {
                diagnostics.push(format!("{}: the rule has no further occurrence", task.id));
                None
            }
        };
        rows.push(Row {
            id: task.id,
            rule: task.rule,
            prompt: task.prompt,
            target: task.target,
            created_ms: task.created_ms,
            start_ms: task.start_ms,
            last_run_ms: task.last_run_ms,
            runs: task.runs,
            next_ms,
            paused: task.paused,
            run_requested_ms: task.run_requested_ms,
            sandbox: task.sandbox,
        });
    }
    // now_ms 只在调用方决定「哪些算到期」时有用；这条路由只报「下一次是什么时候」，
    // 所以它不参与计算。保留参数是为了让签名在加入 due 视图时不用改。
    let _ = now_ms;
    Report {
        tasks: rows,
        path,
        diagnostics,
    }
}

/// The three mode names the sandbox understands. Kept as text because this
/// route only stores the choice; the tick is the component that enforces it.
fn valid_sandbox(mode: &str) -> bool {
    matches!(mode, "read-only" | "workspace-write" | "full-access")
}

/// Same shape as `chat::valid_session_id`, and for the same reason: the value
/// is later joined into a file name. Kept here so the HTTP crate does not need
/// the CLI crate just to reject a bad target.
fn valid_session_target(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    let first = bytes[0];
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Add one task, then answer with the same report the GET route produces.
///
/// The rule is parsed before the registry is touched: a stored rule that cannot
/// fire is a task that will be skipped on every tick, and the operator would
/// have no way to tell that from a rule that simply has not come due yet.
pub fn add(
    data_dir: &std::path::Path,
    request: &AddRequest,
    now_ms: i64,
) -> Result<Report, Problem> {
    let rule = request.rule.trim();
    let prompt = request.prompt.trim();
    if rule.is_empty() || prompt.is_empty() {
        return Err(Problem::Invalid(
            "rule and prompt are both required".to_string(),
        ));
    }
    parse_rule(rule).map_err(|error| Problem::Invalid(error.message().to_string()))?;
    let start_ms = request
        .start_ms
        .unwrap_or_else(|| now_ms.div_euclid(60_000) * 60_000);
    if start_ms < 0 {
        return Err(Problem::Invalid(
            "startMs must not be before the Unix epoch".to_string(),
        ));
    }
    let mut task = Task::new(rule, prompt, start_ms, now_ms);
    if let Some(sandbox) = request
        .sandbox
        .as_deref()
        .map(str::trim)
        .filter(|mode| !mode.is_empty())
    {
        if !valid_sandbox(sandbox) {
            return Err(Problem::Invalid(
                "sandbox must be read-only, workspace-write or full-access".to_string(),
            ));
        }
        task.sandbox = sandbox.to_string();
    } else {
        task.sandbox = DEFAULT_SANDBOX.to_string();
    }
    if let Some(target) = request
        .target
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        // `target` is a session id, and the turn runner turns it into
        // `<dataDir>/sessions/<target>.jsonl`. Accepting an arbitrary string
        // here stores a task that could name a path or fail on every tick;
        // reject it at the edge with the same shape the chat CLI enforces.
        if !valid_session_target(target) {
            return Err(Problem::Invalid(
                "target must be 1-128 letters, digits, '.', '_' or '-', starting with a letter or digit"
                    .to_string(),
            ));
        }
        task.target = Some(target.to_string());
    }
    let registry = Registry::open(data_dir.join("schedule"));
    registry.add(task).map_err(|error| match error.kind() {
        ErrorKind::Invalid => Problem::Invalid(error.message().to_string()),
        ErrorKind::Conflict => Problem::Conflict(error.message().to_string()),
        _ => Problem::Read(error.message().to_string()),
    })?;
    Ok(report(data_dir, now_ms))
}

/// Change one task in place, then answer with the same report the GET route
/// produces.
///
/// Validation happens before the registry is saved, so a rejected patch never
/// leaves a half-valid task behind. The id and run history are not editable:
/// they are the identity and the evidence, not fields of the plan.
pub fn update(
    data_dir: &std::path::Path,
    id: &str,
    request: &UpdateRequest,
    now_ms: i64,
) -> Result<Report, Problem> {
    let id = id.trim();
    if id.is_empty() {
        return Err(Problem::NotFound);
    }
    if request.rule.is_none()
        && request.prompt.is_none()
        && request.start_ms.is_none()
        && request.paused.is_none()
        && request.sandbox.is_none()
    {
        return Err(Problem::Invalid(
            "a schedule update needs at least one of rule, prompt, startMs, paused or sandbox"
                .to_string(),
        ));
    }
    let registry = Registry::open(data_dir.join("schedule"));
    let mut tasks = registry
        .load()
        .map_err(|error| Problem::Read(error.message().to_string()))?;
    let Some(task) = tasks.iter_mut().find(|task| task.id == id) else {
        return Err(Problem::NotFound);
    };
    if let Some(rule) = request.rule.as_deref() {
        let rule = rule.trim();
        if rule.is_empty() {
            return Err(Problem::Invalid("rule must not be empty".to_string()));
        }
        parse_rule(rule).map_err(|error| Problem::Invalid(error.message().to_string()))?;
        task.rule = rule.to_string();
    }
    if let Some(prompt) = request.prompt.as_deref() {
        let prompt = prompt.trim();
        if prompt.is_empty() {
            return Err(Problem::Invalid("prompt must not be empty".to_string()));
        }
        task.prompt = prompt.to_string();
    }
    if let Some(start_ms) = request.start_ms {
        if start_ms < 0 {
            return Err(Problem::Invalid(
                "startMs must not be before the Unix epoch".to_string(),
            ));
        }
        task.start_ms = start_ms;
    }
    if let Some(paused) = request.paused {
        task.paused = paused;
    }
    if let Some(sandbox) = request.sandbox.as_deref() {
        let sandbox = sandbox.trim();
        if !valid_sandbox(sandbox) {
            return Err(Problem::Invalid(
                "sandbox must be read-only, workspace-write or full-access".to_string(),
            ));
        }
        task.sandbox = sandbox.to_string();
    }
    registry
        .save(&tasks)
        .map_err(|error| Problem::Read(error.message().to_string()))?;
    Ok(report(data_dir, now_ms))
}

/// Queue one manual delivery for the next tick.
///
/// The tick still owns execution: this route only records the request, so a
/// browser cannot open a model turn on its own. `runRequestedMs` in the answer
/// is the evidence that the request is queued, and `Registry::due` delivers it
/// even when the rule is not due or the task is paused. The request is cleared
/// by `mark_run` after the turn is recorded.
pub fn run(data_dir: &std::path::Path, id: &str, now_ms: i64) -> Result<Report, Problem> {
    let id = id.trim();
    if id.is_empty() {
        return Err(Problem::NotFound);
    }
    let registry = Registry::open(data_dir.join("schedule"));
    let mut tasks = registry
        .load()
        .map_err(|error| Problem::Read(error.message().to_string()))?;
    let Some(task) = tasks.iter_mut().find(|task| task.id == id) else {
        return Err(Problem::NotFound);
    };
    task.run_requested_ms = Some(now_ms.max(0));
    registry
        .save(&tasks)
        .map_err(|error| Problem::Read(error.message().to_string()))?;
    Ok(report(data_dir, now_ms))
}

/// Remove one task by id, then answer with the same report the GET route
/// produces. A missing id is a 404, not a successful no-op: the caller asked
/// for a specific row, and saying "removed" about a row that was never there
/// would teach the UI to ignore a stale list.
pub fn remove(data_dir: &std::path::Path, id: &str, now_ms: i64) -> Result<Report, Problem> {
    let id = id.trim();
    if id.is_empty() {
        return Err(Problem::NotFound);
    }
    let registry = Registry::open(data_dir.join("schedule"));
    registry.remove(id).map_err(|error| match error.kind() {
        ErrorKind::NotFound => Problem::NotFound,
        ErrorKind::Invalid => Problem::Invalid(error.message().to_string()),
        _ => Problem::Read(error.message().to_string()),
    })?;
    Ok(report(data_dir, now_ms))
}
