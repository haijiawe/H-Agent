//! Saved plans: a workflow is a document, not a script.
//!
//! A `team run` is one dispatch that exists for as long as the command does. A
//! workflow is the same fan-out written down: steps, what each one is for, and
//! which steps have to finish before it may start. The file is the plan; a run
//! is a dispatch of it, and the board on disk is what lets a second run pick up
//! where the first one stopped.
//!
//! Why a document and not an orchestration script (the shape the reference
//! implementation uses): a script is a second language with its own failures, and
//! every one of them arrives at run time, after the work has started. A document
//! is refused before anything runs — an unknown field, a dependency that names
//! nothing, a ring of steps that can never start — with the offending ids in the
//! message. What a document cannot express is a step that decides what to do next
//! from what an earlier step returned; that is what `team run` plus a model
//! reading the board is for, and pretending otherwise would be a script again.
//!
//! Three rules this module keeps:
//!
//! * **Levels, not a scheduler.** Steps are grouped into levels by their
//!   dependencies, and each level is one ordinary [`run`] dispatch. A level's
//!   members never depend on each other, which is exactly why the existing
//!   bounded-concurrency dispatcher is the right thing to run it with.
//! * **A finished step is not re-run.** A step whose board task is `completed`
//!   is reported as already done and is not dispatched again, so re-running a
//!   workflow after a failure retries the failure instead of redoing the work —
//!   and costs nothing on the steps that already succeeded.
//! * **A failed level stops the run and names the steps it never started.** A
//!   later level whose dependencies did not complete is not "skipped silently": it
//!   is in [`WorkflowReport::skipped`] with the reason.

use crate::board::{Board, NewTask, Status};
use crate::run::{run, Plan, Report, TaskCounts};
use crate::worker::{Call, WorkerResult, WorkerRunner, WorkerSpec};
use crate::{valid_name, MAX_NAME_LEN};
use h_agent_core::{Error, ErrorKind, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The only workflow generation this build reads.
///
/// A document that says `2` is refused by number: the field it adds is exactly
/// the one that would change what a step means.
pub const WORKFLOW_VERSION: u32 = 1;

/// How many steps one workflow may have.
///
/// A bound rather than a taste: every level is a dispatch with one thread per
/// worker, and a document with a thousand steps would start a thousand children
/// from a typo. A workflow that needs more is several workflows.
pub const MAX_STEPS: usize = 64;

/// Upper bound for a workflow-declared concurrency cap.
pub const MAX_PARALLEL: usize = 64;

/// Upper bound for extra attempts declared on one step.
pub const MAX_RETRIES: u32 = 8;

/// Upper bound for a step's `timeoutMs`: one day.
pub const MAX_TIMEOUT_MS: u64 = 86_400_000;

/// How deeply workflow steps may nest other workflow steps.
pub const MAX_WORKFLOW_DEPTH: usize = 8;

/// A saved plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Workflow {
    /// Declared, not defaulted: `0` means "the field was missing" and is refused
    /// with the reason, because a document without a generation is a document
    /// whose shape this build is guessing at.
    #[serde(default)]
    pub v: u32,
    /// The workflow's name. It becomes a board directory name, so it is held to
    /// the same rule as a worker name.
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Optional cap on workers running at once inside one level. The effective
    /// cap is the smaller of this and the dispatcher's own bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_parallel: Option<usize>,
    pub steps: Vec<Step>,
}

/// One step: a prompt, an id, and what must finish first.
///
/// A step is either a leaf worker (`prompt` set, `steps` empty) or a nested
/// workflow (`steps` set, `prompt` empty). The nested workflow runs on its own
/// board below `<root>/nested/<id>` so its completed steps are reused on a
/// retry without hiding them from the parent board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Step {
    /// The board task id, and what `needs` refers to.
    pub id: String,
    /// What the worker is asked to do. Empty for a nested workflow.
    #[serde(default)]
    pub prompt: String,
    /// Nested steps. Empty for a leaf worker; non-empty makes this step a
    /// composite whose success means the whole nested workflow succeeded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
    /// Cap on workers running at once inside this step's nested workflow. Only
    /// valid on a step that has `steps`; defaults to the enclosing workflow's
    /// effective parallel bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_parallel: Option<usize>,
    /// Ids that must be `completed` before this step starts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    /// The worker's name, for a transcript path and a report row. Empty means the
    /// step id, which is the common case: one step, one worker.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub worker: String,
    /// Extra attempts after a failed dispatch. Zero means run once.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retries: u32,
    /// When this step is allowed to run. Defaults to success only.
    #[serde(default, skip_serializing_if = "StepWhen::is_success")]
    pub when: StepWhen,
    /// Wall-clock budget for one attempt of this step. The worker's cancel
    /// token flips at the deadline and a late answer is still a timeout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// What the rest of the workflow does when this step exhausts its retries.
    #[serde(default, skip_serializing_if = "FailurePolicy::is_fail")]
    pub on_failure: FailurePolicy,
}

/// What a failed step does to later levels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FailurePolicy {
    /// Stop the workflow; later steps are reported as skipped (the default).
    #[default]
    Fail,
    /// Let independent later steps run. Steps that need the failed step are
    /// still skipped, so `continue` never dispatches work against a missing
    /// prerequisite.
    Continue,
}

impl FailurePolicy {
    fn is_fail(value: &Self) -> bool {
        *value == Self::Fail
    }
}

/// The gate that decides whether a step may run after an earlier level failed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepWhen {
    /// Run only while no earlier level has failed (the default).
    #[default]
    Success,
    /// Run even after an earlier level failed; dependencies order the step but
    /// do not block it, so a cleanup or report step can still run.
    Always,
}

impl StepWhen {
    fn is_success(value: &Self) -> bool {
        *value == Self::Success
    }
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

impl Step {
    /// The name this step's worker is dispatched under.
    pub fn worker_name(&self) -> &str {
        if self.worker.trim().is_empty() {
            &self.id
        } else {
            &self.worker
        }
    }

    /// True when this step runs a nested workflow instead of a single worker.
    pub fn is_nested(&self) -> bool {
        !self.steps.is_empty()
    }
}

impl Workflow {
    /// Parse and check a document. Every refusal names what is wrong with which
    /// step; nothing here starts work.
    pub fn parse(bytes: &[u8]) -> Result<Workflow> {
        let workflow: Workflow = serde_json::from_slice(bytes).map_err(|error| {
            Error::new(
                ErrorKind::Json,
                format!(
                    "workflow: not a workflow document: {error}; the shape is \
                     {{\"v\":1,\"name\":\"...\",\"steps\":[{{\"id\":\"...\",\"prompt\":\"...\",\"needs\":[\"...\"]}}]}}"
                ),
            )
        })?;
        workflow.check()?;
        Ok(workflow)
    }

    /// The checks that do not need the file system, run again by [`run_workflow`]
    /// so a struct built in code cannot skip them.
    pub fn check(&self) -> Result<()> {
        if self.v != WORKFLOW_VERSION {
            return Err(Error::new(
                ErrorKind::UnsupportedVersion,
                if self.v == 0 {
                    format!(
                        "workflow: \"v\" is missing; this build reads workflow documents of version {WORKFLOW_VERSION}"
                    )
                } else {
                    format!(
                        "workflow: this document is version {} but this build reads {WORKFLOW_VERSION}",
                        self.v
                    )
                },
            ));
        }
        if !valid_name(&self.name) {
            return Err(invalid(format!(
                "workflow: name {:?} is not usable (1..={MAX_NAME_LEN} chars of [A-Za-z0-9._-], not a Windows device name)",
                self.name
            )));
        }
        if let Some(max_parallel) = self.max_parallel {
            if !(1..=MAX_PARALLEL).contains(&max_parallel) {
                return Err(invalid(format!(
                    "workflow {:?}: maxParallel must be between 1 and {MAX_PARALLEL}, got {max_parallel}",
                    self.name
                )));
            }
        }
        let mut total = 0usize;
        check_scope(&self.name, &self.steps, 1, &mut total)
    }

    /// The steps, grouped so every step's dependencies are in an earlier group.
    ///
    /// Members of one level are independent by construction; each level is sorted
    /// by id so two runs of one document dispatch in the same order. A ring of
    /// steps is refused here, naming every member of it. Nested workflows are
    /// validated by [`Workflow::check`] and run as one composite worker.
    pub fn levels(&self) -> Result<Vec<Vec<&Step>>> {
        levels_of(&self.name, &self.steps)
    }
}

fn check_scope(name: &str, steps: &[Step], depth: usize, total: &mut usize) -> Result<()> {
    if depth > MAX_WORKFLOW_DEPTH {
        return Err(invalid(format!(
            "workflow {name:?}: steps nest more than {MAX_WORKFLOW_DEPTH} levels deep"
        )));
    }
    if steps.is_empty() {
        return Err(invalid(format!(
            "workflow {name:?}: has no steps; a workflow with nothing to do is refused rather than reported as a success"
        )));
    }
    *total = (*total).saturating_add(steps.len());
    if *total > MAX_STEPS {
        return Err(invalid(format!(
            "workflow {name:?}: has {} steps including nested steps; this build runs at most {MAX_STEPS}",
            *total
        )));
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for step in steps {
        if !valid_name(&step.id) {
            return Err(invalid(format!(
                "workflow {name:?}: step id {:?} is not usable (1..={MAX_NAME_LEN} chars of [A-Za-z0-9._-])",
                step.id
            )));
        }
        if !seen.insert(step.id.as_str()) {
            return Err(invalid(format!(
                "workflow {name:?}: step {:?} appears twice; two steps with one id would share a board task",
                step.id
            )));
        }
        if !step.worker.trim().is_empty() && !valid_name(step.worker.trim()) {
            return Err(invalid(format!(
                "workflow {name:?}: step {:?} names worker {:?}, which is not usable (1..={MAX_NAME_LEN} chars of [A-Za-z0-9._-])",
                step.id, step.worker
            )));
        }
        if step.retries > MAX_RETRIES {
            return Err(invalid(format!(
                "workflow {name:?}: step {:?} asks for {} retries; this build runs at most {MAX_RETRIES}",
                step.id, step.retries
            )));
        }
        if let Some(timeout_ms) = step.timeout_ms {
            if timeout_ms == 0 || timeout_ms > MAX_TIMEOUT_MS {
                return Err(invalid(format!(
                    "workflow {name:?}: step {:?} timeoutMs must be between 1 and {MAX_TIMEOUT_MS}, got {timeout_ms}",
                    step.id
                )));
            }
        }
        if step.is_nested() {
            if !step.prompt.trim().is_empty() {
                return Err(invalid(format!(
                    "workflow {name:?}: step {:?} has both prompt and nested steps; a step is either one worker or one nested workflow",
                    step.id
                )));
            }
            if let Some(max_parallel) = step.max_parallel {
                if !(1..=MAX_PARALLEL).contains(&max_parallel) {
                    return Err(invalid(format!(
                        "workflow {name:?}: step {:?} maxParallel must be between 1 and {MAX_PARALLEL}, got {max_parallel}",
                        step.id
                    )));
                }
            }
            let nested_name = format!("{name}.{}", step.id);
            check_scope(&nested_name, &step.steps, depth + 1, total)?;
        } else {
            if step.prompt.trim().is_empty() {
                return Err(invalid(format!(
                    "workflow {name:?}: step {:?} has an empty prompt; a worker with nothing to do is refused",
                    step.id
                )));
            }
            if step.max_parallel.is_some() {
                return Err(invalid(format!(
                    "workflow {name:?}: step {:?} declares maxParallel without nested steps; put maxParallel on a step that has steps",
                    step.id
                )));
            }
        }
        for need in &step.needs {
            if need == &step.id {
                return Err(invalid(format!(
                    "workflow {name:?}: step {:?} needs itself; it would never start",
                    step.id
                )));
            }
            if !steps.iter().any(|other| &other.id == need) {
                return Err(invalid(format!(
                    "workflow {name:?}: step {:?} needs {need:?}, which is not a step in this document; \
                     a dependency nothing can satisfy is refused, not reported later",
                    step.id
                )));
            }
        }
    }
    // Levels are computed here so a ring is refused before the first child
    // starts rather than discovered as "three steps that never became ready".
    let levels = levels_of(name, steps)?;
    for (index, level) in levels.iter().enumerate() {
        let mut names: BTreeMap<&str, &str> = BTreeMap::new();
        for step in level {
            if let Some(other) = names.insert(step.worker_name(), &step.id) {
                return Err(invalid(format!(
                    "workflow {name:?}: steps {other:?} and {:?} both run as worker {:?} in level {}; \
                     one level is one dispatch, and two workers with one name would share a transcript",
                    step.id,
                    step.worker_name(),
                    index + 1
                )));
            }
        }
    }
    Ok(())
}

fn levels_of<'a>(name: &str, steps: &'a [Step]) -> Result<Vec<Vec<&'a Step>>> {
    let mut remaining: BTreeMap<&str, &Step> =
        steps.iter().map(|step| (step.id.as_str(), step)).collect();
    let mut done: BTreeSet<&str> = BTreeSet::new();
    let mut levels: Vec<Vec<&Step>> = Vec::new();
    while !remaining.is_empty() {
        let mut level: Vec<&Step> = remaining
            .values()
            .filter(|step| step.needs.iter().all(|need| done.contains(need.as_str())))
            .copied()
            .collect();
        if level.is_empty() {
            // Everything left waits on something left: one ring, or a ring per
            // component. Naming the whole remainder is honest — every one of
            // them is unstartable, and narrowing it would mean guessing which
            // member the reader meant to fix.
            let mut stuck: Vec<&str> = remaining.keys().copied().collect();
            stuck.sort_unstable();
            return Err(invalid(format!(
                "workflow {name:?}: steps {} depend on each other in a ring and none can start",
                stuck
                    .iter()
                    .map(|id| format!("{id:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        level.sort_by(|a, b| a.id.cmp(&b.id));
        for step in &level {
            done.insert(step.id.as_str());
        }
        for step in &level {
            remaining.remove(step.id.as_str());
        }
        levels.push(level);
    }
    Ok(levels)
}

/// One step's outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StepReport {
    pub id: String,
    pub worker: String,
    pub ok: bool,
    /// The dispatcher's note, or why this step was not dispatched.
    pub note: String,
    /// The worker's text output, when it returned one. Omitted when empty so
    /// older reports keep their exact JSON shape.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    /// True when the board already had this step completed and it was not re-run.
    pub resumed: bool,
    /// How many dispatch attempts this run spent on the step. Omitted when one.
    #[serde(default = "one_attempt", skip_serializing_if = "is_one_attempt")]
    pub attempts: u32,
}

fn one_attempt() -> u32 {
    1
}

fn is_one_attempt(value: &u32) -> bool {
    *value <= 1
}

/// A step that never ran, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Skipped {
    pub id: String,
    pub why: String,
}

/// What one workflow run produced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowReport {
    pub name: String,
    /// How many levels the document has, whether or not they all ran.
    pub levels: usize,
    pub steps: Vec<StepReport>,
    pub skipped: Vec<Skipped>,
    pub tasks: TaskCounts,
    pub problems: Vec<String>,
}

impl WorkflowReport {
    /// Did every step either finish or already have been finished?
    ///
    /// A run that started nothing is not a success: an empty report with no
    /// skipped steps would otherwise read as "everything was fine".
    pub fn ok(&self) -> bool {
        !self.steps.is_empty() && self.skipped.is_empty() && self.steps.iter().all(|step| step.ok)
    }
}

/// A composite step runs its nested workflow through this wrapper, which
/// delegates every leaf worker to the runner the caller supplied.
struct NestedWorkflowRunner<'a> {
    inner: &'a dyn WorkerRunner,
    workflow: &'a Workflow,
    parallel: usize,
}

impl WorkerRunner for NestedWorkflowRunner<'_> {
    fn run(&self, call: &Call<'_>) -> Result<WorkerResult> {
        let Some(step) =
            self.workflow.steps.iter().find(|step| {
                step.is_nested() && call.spec.task.as_deref() == Some(step.id.as_str())
            })
        else {
            return self.inner.run(call);
        };
        let nested = Workflow {
            v: WORKFLOW_VERSION,
            name: step.id.clone(),
            description: String::new(),
            max_parallel: step.max_parallel,
            steps: step.steps.clone(),
        };
        let nested_root = call.root.join("nested").join(&step.id);
        let board = Board::open(&nested_root)?;
        let report = run_workflow_with_cancel(
            &nested,
            &board,
            &nested_root,
            self.inner,
            self.parallel,
            Some(Arc::clone(&call.cancel)),
        )?;
        let ok_count = report.steps.iter().filter(|row| row.ok).count();
        let note = format!(
            "nested workflow {:?}: {} ok, {} failed, {} skipped across {} level(s)",
            step.id,
            ok_count,
            report.steps.len().saturating_sub(ok_count),
            report.skipped.len(),
            report.levels
        );
        let text = serde_json::to_string(&report).map_err(|err| {
            Error::new(
                ErrorKind::Json,
                format!("workflow {:?}: encode nested report: {err}", step.id),
            )
        })?;
        let result = if report.ok() {
            WorkerResult::ok(note)
        } else {
            WorkerResult::failed(note)
        };
        Ok(result.text(text))
    }
}

/// Run a workflow against a board, one level at a time.
///
/// Errors are the caller's own doing — a board that cannot be written. A step
/// that fails is data, in [`WorkflowReport::steps`], exactly like a worker in
/// [`Report`]: a workflow that returned `Err` after two of five steps ran would
/// leave the caller with nothing to report and the board half-updated.
pub fn run_workflow(
    workflow: &Workflow,
    board: &Board,
    root: &Path,
    runner: &dyn WorkerRunner,
    max_parallel: usize,
) -> Result<WorkflowReport> {
    run_workflow_with_cancel(workflow, board, root, runner, max_parallel, None)
}

/// Run a workflow with an optional shared cancellation token.
///
/// The token is handed to every level's [`Plan`], so in-flight workers see it
/// as [`Call::cancel`](crate::Call::cancel); a level that has not started yet
/// is reported as skipped with the cancellation reason. The board stays the
/// source of truth for which steps finished.
pub fn run_workflow_with_cancel(
    workflow: &Workflow,
    board: &Board,
    root: &Path,
    runner: &dyn WorkerRunner,
    max_parallel: usize,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<WorkflowReport> {
    workflow.check()?;
    let levels = workflow.levels()?;
    let mut report = WorkflowReport {
        name: workflow.name.clone(),
        levels: levels.len(),
        steps: Vec::new(),
        skipped: Vec::new(),
        tasks: TaskCounts::default(),
        problems: Vec::new(),
    };
    let mut stop: Option<String> = None;
    let effective_parallel = workflow
        .max_parallel
        .map_or(max_parallel.max(1), |cap| cap.min(max_parallel.max(1)));
    let cancelled = || {
        cancel
            .as_ref()
            .is_some_and(|token| token.load(Ordering::SeqCst))
    };
    let nested_runner = NestedWorkflowRunner {
        inner: runner,
        workflow,
        parallel: effective_parallel,
    };

    for level in &levels {
        if stop.is_none() && cancelled() {
            stop = Some("run was cancelled before this level started".to_string());
        }
        let mut eligible: Vec<&Step> = Vec::new();
        for step in level {
            if let Some(why) = &stop {
                if cancelled() || step.when != StepWhen::Always {
                    report.skipped.push(Skipped {
                        id: step.id.clone(),
                        why: why.clone(),
                    });
                    continue;
                }
            }
            if stop.is_none() && step.when != StepWhen::Always && !cancelled() {
                if let Some(missing) = step.needs.iter().find(|need| {
                    board
                        .task(need)
                        .map(|task| task.status != Status::Completed)
                        .unwrap_or(true)
                }) {
                    report.skipped.push(Skipped {
                        id: step.id.clone(),
                        why: format!(
                            "needs step {missing:?}, which did not complete; an earlier failure was allowed to continue"
                        ),
                    });
                    continue;
                }
            }
            eligible.push(step);
        }
        if eligible.is_empty() {
            continue;
        }
        let level: &[&Step] = &eligible;

        // A step already completed by an earlier run is not dispatched again. The
        // check is on the board, not on a file this module owns: the board is the
        // record of what was done, and a second record would be a second truth.
        let mut pending: Vec<&Step> = Vec::new();
        for step in level {
            match board.task(&step.id).map(|task| task.status) {
                Some(Status::Completed) => report.steps.push(StepReport {
                    id: step.id.clone(),
                    worker: step.worker_name().to_string(),
                    ok: true,
                    note: "already completed on the board; not re-run".to_string(),
                    output: String::new(),
                    resumed: true,
                    attempts: 1,
                }),
                _ => pending.push(step),
            }
        }
        if pending.is_empty() {
            continue;
        }

        let mut rows: BTreeMap<&str, StepReport> = BTreeMap::new();
        let mut retries_left: BTreeMap<&str, u32> = pending
            .iter()
            .map(|step| (step.id.as_str(), step.retries))
            .collect();
        let mut attempts: BTreeMap<&str, u32> =
            pending.iter().map(|step| (step.id.as_str(), 0)).collect();
        let mut active: Vec<&Step> = pending.clone();
        while !active.is_empty() {
            let mut plan = Plan::new(root).max_parallel(effective_parallel);
            if let Some(token) = &cancel {
                plan = plan.with_cancel(Arc::clone(token));
            }
            for step in &pending {
                // The task carries the prompt, so a reader of the board sees what
                // each step was asked to do without the workflow file next to it.
                if board.task(&step.id).is_none() {
                    let description = if step.is_nested() {
                        format!("nested workflow with {} step(s)", step.steps.len())
                    } else {
                        step.prompt.clone()
                    };
                    let mut task =
                        NewTask::new(format!("workflow {:?}: {}", workflow.name, step.id))
                            .id(&step.id)
                            .describe(description);
                    if step.when != StepWhen::Always {
                        task = task.blocked_by(step.needs.clone());
                    }
                    board.add_task(task)?;
                }
                let prompt = if step.is_nested() {
                    format!("nested workflow {:?} ({} steps)", step.id, step.steps.len())
                } else {
                    step.prompt.clone()
                };
                let mut spec = WorkerSpec::new(step.worker_name(), prompt).task(step.id.clone());
                if let Some(timeout_ms) = step.timeout_ms {
                    spec = spec.timeout_ms(timeout_ms);
                }
                plan = plan.worker(spec);
            }

            let dispatched: Report = run(&plan, board, &nested_runner);
            report.tasks.claimed += dispatched.tasks.claimed;
            report.tasks.completed += dispatched.tasks.completed;
            report.tasks.failed += dispatched.tasks.failed;
            report.problems.extend(dispatched.problems.clone());

            let mut next: Vec<&Step> = Vec::new();
            for step in active {
                let used = attempts.entry(step.id.as_str()).or_default();
                *used += 1;
                let used = *used;
                let outcome = dispatched.worker(step.worker_name());
                let mut row = match outcome {
                    Some(worker) => StepReport {
                        id: step.id.clone(),
                        worker: step.worker_name().to_string(),
                        ok: worker.ok,
                        note: worker.note.clone(),
                        output: worker.text.clone(),
                        resumed: false,
                        attempts: used,
                    },
                    None => StepReport {
                        id: step.id.clone(),
                        worker: step.worker_name().to_string(),
                        ok: false,
                        note: "the dispatcher did not report this worker; see problems".to_string(),
                        output: String::new(),
                        resumed: false,
                        attempts: used,
                    },
                };
                if !row.ok && !cancelled() {
                    let left = retries_left.entry(step.id.as_str()).or_default();
                    if *left > 0 {
                        *left -= 1;
                        next.push(step);
                        continue;
                    }
                    if used > 1 {
                        row.note = format!("{}; failed after {used} attempts", row.note);
                    }
                }
                rows.insert(step.id.as_str(), row);
            }
            active = next;
        }
        for step in &pending {
            if let Some(row) = rows.remove(step.id.as_str()) {
                report.steps.push(row);
            }
        }

        let mut failed: Vec<String> = pending
            .iter()
            .filter(|step| step.on_failure == FailurePolicy::Fail)
            .filter(|step| {
                report
                    .steps
                    .iter()
                    .find(|row| row.id == step.id)
                    .is_some_and(|row| !row.ok)
            })
            .map(|step| step.id.clone())
            .collect();
        failed.sort();
        if cancelled() {
            stop = Some("run was cancelled before this level finished".to_string());
        } else if !failed.is_empty() && stop.is_none() {
            stop = Some(format!(
                "an earlier level failed at {}; this step was never started",
                failed
                    .iter()
                    .map(|id| format!("{id:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }

    report.steps.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(report)
}

fn invalid(message: String) -> Error {
    Error::new(ErrorKind::Invalid, message)
}
