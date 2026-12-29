//! The dispatcher: a roster in, bounded concurrency, one deterministic report.
//!
//! Four rules shape this module:
//!
//! 1. **No thread is left unjoined.** Every worker thread is spawned inside a
//!    [`std::thread::scope`] and joined inside it, so a panic in one worker
//!    unwinds only that worker and the scope still joins the rest. A team that
//!    hangs is worse than a team that reports one failed member.
//! 2. **A panic is a failed worker, not a failed team.** The runner call runs
//!    under [`std::panic::catch_unwind`], the payload becomes the worker's note,
//!    its task is reopened, and its result is counted as failed. The point is not
//!    to hide bugs — it is that the caller asked for N results, and N-1 plus an
//!    unwind is the failure this crate exists to avoid.
//! 3. **The report is ordered, not interleaved.** Workers are sorted by name,
//!    problems are sorted and deduplicated, scopes come sorted from the board.
//!    Two runs of one plan produce structurally identical reports, which is what
//!    lets a test compare the whole structure instead of poking at fields.
//! 4. **Claims happen before any worker runs, in name order.** Racing the claim
//!    itself would make a team's outcome depend on thread scheduling: the same
//!    plan could put the task in a different worker's hands on every run. The
//!    parent claims for the whole roster first (still through the board's CAS, so
//!    another process is still excluded), which makes "who owns what" a property
//!    of the plan. The race the CAS exists for is tested where it belongs, on
//!    [`Board::claim`](crate::Board::claim) itself.
//!
//! Concurrency is bounded by permits, not by thread count. The roster gets one
//! thread each (so a worker's stack and its panic are its own), but a thread waits
//! for a permit before it enters the runner. That is `h-agent-subagent`'s serial
//! semaphore widened to N — and it is measured, not inferred from timing, by
//! [`RecordingRunner::max_inside`](crate::RecordingRunner::max_inside).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use serde::{Deserialize, Serialize};

use crate::board::Board;
use crate::mailbox::Mailbox;
use crate::worker::{clip, Call, TaskBoard, TaskTracker, WorkerResult, WorkerRunner, WorkerSpec};
use crate::{lock, now_millis, write_atomic};

/// Directory under the team root holding each worker's transcript.
pub const WORKERS_DIR: &str = "workers";

/// How many workers may be inside the runner at once when a plan says nothing.
///
/// Four is what the tier doc's acceptance case needs with room to spare, and it
/// is low enough that a mistake here costs four processes rather than sixty-four.
/// A plan that wants more says so explicitly.
pub const DEFAULT_MAX_PARALLEL: usize = 4;

/// What to dispatch.
///
/// A plan is data, not a closure: the caller builds it, this crate runs it, and a
/// test can therefore describe a team without owning a scheduler.
#[derive(Debug, Clone)]
pub struct Plan {
    root: PathBuf,
    workers: Vec<WorkerSpec>,
    max_parallel: usize,
    mailbox: Option<Mailbox>,
    cancelled: Arc<AtomicBool>,
    task_lease_ms: Option<u64>,
}

impl Plan {
    /// An empty plan rooted at `root` (the directory holding `board.json`).
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
            workers: Vec::new(),
            max_parallel: DEFAULT_MAX_PARALLEL,
            mailbox: None,
            cancelled: Arc::new(AtomicBool::new(false)),
            task_lease_ms: None,
        }
    }

    /// Give each claimed task a lease of `ms`; the dispatcher renews live
    /// leases while it runs, and another dispatch may recover claims whose
    /// lease has expired. Default: no lease.
    pub fn task_lease_ms(mut self, ms: u64) -> Self {
        self.task_lease_ms = Some(ms.max(1));
        self
    }

    /// The configured lease, if any.
    pub fn lease_ms(&self) -> Option<u64> {
        self.task_lease_ms
    }

    /// Append one worker.
    pub fn worker(mut self, worker: WorkerSpec) -> Self {
        self.workers.push(worker);
        self
    }

    /// Append a named worker with a prompt and no board task.
    pub fn member(self, name: impl Into<String>, prompt: impl Into<String>) -> Self {
        self.worker(WorkerSpec::new(name, prompt))
    }

    /// Set the concurrency bound. Zero is treated as one, so a caller that
    /// computed it from an empty config gets a working team rather than a team
    /// that never starts.
    pub fn max_parallel(mut self, max_parallel: usize) -> Self {
        self.max_parallel = max_parallel;
        self
    }

    /// Give the team a mailbox: each worker's queued mail is drained and handed
    /// to its runner before the runner is called.
    pub fn mailbox(mut self, mailbox: Mailbox) -> Self {
        self.mailbox = Some(mailbox);
        self
    }

    /// A handle another thread can set to stop the team. Every worker that has
    /// not started yet is reported as cancelled and its claimed task is
    /// reopened. The same flag is also handed to in-flight workers as
    /// [`crate::Call::cancel`]: a cooperative runner can stop its work when it
    /// flips (the subagent-backed runner cancels its child token); a runner
    /// that ignores it still finishes normally.
    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancelled)
    }

    /// Share an existing cancellation token instead of creating a fresh one.
    /// A workflow level can then stop when the enclosing run is cancelled.
    pub fn with_cancel(mut self, cancel: Arc<AtomicBool>) -> Self {
        self.cancelled = cancel;
        self
    }

    /// Has cancellation been requested?
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// The team root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The roster, in the order it was added.
    pub fn workers(&self) -> &[WorkerSpec] {
        &self.workers
    }

    /// The effective concurrency bound (never zero).
    pub fn parallelism(&self) -> usize {
        self.max_parallel.max(1)
    }
}

/// Counts of tasks touched by the dispatch.
///
/// Three numbers, not two: "claimed but not completed" is the interesting one and
/// it cannot be derived from a claimed/completed pair when a claim itself failed.
///
/// * `claimed` — tasks this dispatch took ownership of.
/// * `completed` — claimed tasks it moved to `completed`.
/// * `failed` — claimed tasks left incomplete, plus tasks whose claim was refused
///   (another worker owned them, or the board said no).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskCounts {
    pub claimed: usize,
    pub completed: usize,
    pub failed: usize,
}

/// One worker in the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkerReport {
    pub name: String,
    pub ok: bool,
    /// The child's exit status when a child ran, `None` when the runner reports
    /// none (a pure in-process runner) or when the worker never got that far.
    pub exit: Option<i32>,
    pub note: String,
    /// The worker's text output, clipped to the transcript's 8000-character
    /// budget. Omitted when empty so older reports keep their JSON shape.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

/// What one dispatch produced.
///
/// `problems` is the union of the board's own graph defects and the dispatch's
/// own failures, as stable one-line strings, sorted and deduplicated. A caller
/// that needs the typed defects for branching reads the board directly; the
/// report is for "what should a human be told".
///
/// `scopes` is the overlap as it stood *after the roster was claimed and before
/// any worker ran*, not the overlap at the end: by then every claimed task is
/// completed and the board has nothing left in progress to compare. A snapshot
/// taken at the moment the hint was actionable is the only one worth reporting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Report {
    pub tasks: TaskCounts,
    pub workers: Vec<WorkerReport>,
    pub scopes: Vec<crate::ScopeWarning>,
    pub problems: Vec<String>,
}

impl Report {
    /// Did the team do what it was asked?
    ///
    /// An empty roster is not a success: it means nothing was attempted, and a
    /// caller that read `true` there would report work that never happened. A
    /// board defect alone does not make the report not-ok — the workers may have
    /// done everything asked of them on a board that needs fixing — so defects
    /// live in `problems` and the caller decides.
    pub fn ok(&self) -> bool {
        !self.workers.is_empty()
            && self.tasks.failed == 0
            && self.workers.iter().all(|worker| worker.ok)
    }

    /// The worker named `name`, if it ran.
    pub fn worker(&self, name: &str) -> Option<&WorkerReport> {
        self.workers.iter().find(|worker| worker.name == name)
    }
}

/// A task this dispatch owns, and the revision its owner was given.
struct Claimed {
    id: String,
    revision: u32,
    task: crate::Task,
}

/// Run a plan against a board.
///
/// Never returns `Err`, and that is deliberate: a caller that got an error would
/// learn nothing about the four workers that did run, and its next move (retry
/// what failed, report what passed) needs exactly that information. An unusable
/// plan is reported the same way — as problems.
pub fn run(plan: &Plan, board: &Board, runner: &dyn WorkerRunner) -> Report {
    let mut problems: BTreeSet<String> = BTreeSet::new();

    // The board's own defects come first: they explain why a worker may
    // legitimately find nothing ready, and a report of only successes would hide
    // the reason.
    for problem in board.board_problems() {
        problems.insert(format!(
            "board: {} ({})",
            problem.message,
            problem.kind.as_str()
        ));
    }

    // A duplicate name would mean two threads writing one transcript and two
    // workers believing one inbox is theirs. Refuse the second rather than let
    // the file decide.
    let mut seen_names: BTreeSet<String> = BTreeSet::new();
    let mut roster: Vec<WorkerSpec> = Vec::new();
    for worker in plan.workers() {
        if let Err(error) = worker.validate() {
            problems.insert(format!(
                "plan: worker {:?} skipped: {}",
                worker.name,
                error.message()
            ));
            continue;
        }
        if !seen_names.insert(worker.name.clone()) {
            problems.insert(format!(
                "plan: worker {:?} appears twice in the roster; the second entry was skipped",
                worker.name
            ));
            continue;
        }
        roster.push(worker.clone());
    }
    roster.sort_by(|a, b| a.name.cmp(&b.name));

    if roster.is_empty() {
        problems.insert("plan: the roster has no runnable worker".to_string());
        return Report {
            tasks: TaskCounts::default(),
            workers: Vec::new(),
            scopes: board.warned_scopes(),
            problems: problems.into_iter().collect(),
        };
    }

    let workers_dir = plan.root().join(WORKERS_DIR);
    if let Err(error) = std::fs::create_dir_all(&workers_dir) {
        // Not fatal: a team that can work without a transcript should work, and
        // each transcript write reports its own failure.
        problems.insert(format!(
            "plan: cannot create {}: {error}",
            workers_dir.display()
        ));
    }

    // Claim for the whole roster before any worker runs. Deterministic in name
    // order (the roster is sorted above), so the same plan produces the same
    // ownership; still the board's compare-and-set, so a worker in another
    // process cannot be talking itself into the same task at the same time.
    let mut refusals: Vec<WorkerOutcome> = Vec::new();
    let mut runnable: Vec<(WorkerSpec, Option<Claimed>)> = Vec::with_capacity(roster.len());
    if plan.task_lease_ms.is_some() {
        match board.recover_unleased_claims() {
            Ok(reopened) => {
                for task in reopened {
                    problems.insert(format!(
                        "board: reopened legacy claim without a lease on task {:?}",
                        task.id
                    ));
                }
            }
            Err(error) => {
                problems.insert(format!(
                    "board: could not recover legacy claims without leases: {}",
                    error.message()
                ));
            }
        }
        match board.recover_expired_leases(now_millis().max(0) as u64) {
            Ok(reopened) => {
                for task in reopened {
                    problems.insert(format!(
                        "board: reopened expired lease on task {:?}",
                        task.id
                    ));
                }
            }
            Err(error) => {
                problems.insert(format!(
                    "board: could not recover expired leases: {}",
                    error.message()
                ));
            }
        }
    }
    for worker in roster {
        let claim = match &worker.task {
            None => None,
            Some(id) => {
                let claimed = match plan.task_lease_ms {
                    Some(ms) => board.try_claim_with_lease(id, &worker.name, ms),
                    None => board.try_claim(id, &worker.name),
                };
                match claimed {
                    Ok(task) => Some(Claimed {
                        id: id.clone(),
                        revision: task.revision,
                        task,
                    }),
                    Err(error) => {
                        refusals.push(refused(
                            &worker,
                            &workers_dir,
                            format!("could not claim task {id:?}: {}", error.message()),
                        ));
                        continue;
                    }
                }
            }
        };
        runnable.push((worker, claim));
    }

    // The hint is only visible while the tasks are in progress, which is exactly
    // now: after this loop every claim either completes or is reopened.
    let scopes = board.warned_scopes();

    let permits = Permits::new(plan.parallelism());
    let stop = Arc::clone(&plan.cancelled);
    let tracker = TaskTracker::new();
    let mut outcomes: Vec<WorkerOutcome> = refusals;
    let owners: Vec<String> = runnable
        .iter()
        .map(|(worker, _)| worker.name.clone())
        .collect();
    // Claims were written just above. Give them a fresh full lease before any
    // worker thread or the heartbeat thread has to be scheduled, so thread
    // startup latency cannot consume a short lease.
    if let Some(lease_ms) = plan.task_lease_ms {
        let _ = board.renew_leases(&owners, lease_ms);
    }
    let dispatch = Dispatch {
        root: plan.root(),
        workers_dir: workers_dir.as_path(),
        mailbox: plan.mailbox.as_ref(),
        stop: &stop,
        tracker: &tracker,
        lease_ms: plan.task_lease_ms,
    };
    std::thread::scope(|scope| {
        let heartbeat_stop = Arc::new(AtomicBool::new(false));
        let heartbeat = plan.task_lease_ms.map(|lease_ms| {
            let stop = Arc::clone(&heartbeat_stop);
            let owners = owners.clone();
            let interval = std::time::Duration::from_millis((lease_ms / 3).max(1));
            scope.spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    // Renew once before the first wait: a tiny lease can expire
                    // before a newly spawned heartbeat thread gets scheduled.
                    let _ = board.renew_leases(&owners, lease_ms);
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::park_timeout(interval);
                }
            })
        });
        let mut jobs = Vec::with_capacity(runnable.len());
        for (worker, claim) in &runnable {
            let name = worker.name.clone();
            let guard_name = name.clone();
            let permits = &permits;
            let dispatch = &dispatch;
            let handle = scope.spawn(move || {
                permits.acquire();
                // Unwind-only diagnostics (debug/tests); release uses
                // panic = "abort" and terminates the host. See ADR-37.
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if dispatch.stop.load(Ordering::SeqCst) {
                        cancelled(worker, claim.as_ref(), board, dispatch.workers_dir)
                    } else {
                        dispatch_one(worker, claim.as_ref(), board, runner, dispatch)
                    }
                }));
                permits.release();
                match outcome {
                    Ok(outcome) => outcome,
                    // A panic outside the runner guard (in the board code or a
                    // transcript write). Still one worker's failure, still joined.
                    Err(payload) => WorkerOutcome::panicked(&guard_name, payload.as_ref()),
                }
            });
            jobs.push((name, handle));
        }
        for (name, handle) in jobs {
            // A failed `join` means the worker's own guard did not hold (a panic
            // in a destructor, say). Report it as that worker's failure instead
            // of losing every other result by unwinding here.
            match handle.join() {
                Ok(outcome) => outcomes.push(outcome),
                Err(payload) => outcomes.push(WorkerOutcome::panicked(&name, payload.as_ref())),
            }
        }
        heartbeat_stop.store(true, Ordering::SeqCst);
        if let Some(heartbeat) = heartbeat {
            heartbeat.thread().unpark();
            let _ = heartbeat.join();
        }
    });

    outcomes.sort_by(|a, b| a.report.name.cmp(&b.report.name));
    let mut tasks = TaskCounts::default();
    for outcome in &outcomes {
        tasks.claimed += usize::from(outcome.claimed);
        tasks.completed += usize::from(outcome.completed);
        tasks.failed += usize::from(outcome.failed_task);
        for problem in &outcome.problems {
            problems.insert(problem.clone());
        }
    }
    let dynamic = tracker.counts();
    tasks.claimed += dynamic.claimed;
    tasks.completed += dynamic.completed;
    tasks.failed += dynamic.failed;

    let mut scopes = scopes;
    scopes.extend(tracker.scopes());
    scopes.sort();
    scopes.dedup();
    Report {
        tasks,
        workers: outcomes.into_iter().map(|outcome| outcome.report).collect(),
        scopes,
        problems: problems.into_iter().collect(),
    }
}

/// What one worker contributed to the report.
struct WorkerOutcome {
    report: WorkerReport,
    claimed: bool,
    completed: bool,
    failed_task: bool,
    problems: Vec<String>,
}

impl WorkerOutcome {
    /// The verdict for a worker whose thread panicked outside its own guard.
    fn panicked(name: &str, payload: &(dyn std::any::Any + Send)) -> Self {
        Self {
            report: WorkerReport {
                name: name.to_string(),
                ok: false,
                exit: None,
                note: format!("panicked: {}", panic_text(payload)),
                text: String::new(),
            },
            claimed: false,
            completed: false,
            failed_task: false,
            problems: vec![format!("worker {name:?} panicked")],
        }
    }
}

/// The verdict for a worker that never ran because its task could not be claimed.
///
/// The transcript is still written: "this worker was asked to do X and never
/// started" is exactly what someone debugging a stuck board needs to see, and a
/// missing file would look like the worker was never in the roster.
fn refused(worker: &WorkerSpec, workers_dir: &Path, note: String) -> WorkerOutcome {
    let transcript = workers_dir.join(format!("{}.jsonl", worker.name));
    let mut problems = Vec::new();
    write_start(&transcript, worker, &mut problems);
    write_end(&transcript, worker, false, None, &note, "", &mut problems);
    WorkerOutcome {
        report: WorkerReport {
            name: worker.name.clone(),
            ok: false,
            exit: None,
            note,
            text: String::new(),
        },
        claimed: false,
        completed: false,
        failed_task: true,
        problems,
    }
}

/// A worker that never started because cancellation was requested.
///
/// The claim is reopened: cancelling a team must not leave tasks `in_progress`
/// with nobody working on them. The transcript records the request so a later
/// reader can tell "stopped before start" from "runner failed".
fn cancelled(
    worker: &WorkerSpec,
    claim: Option<&Claimed>,
    board: &Board,
    workers_dir: &Path,
) -> WorkerOutcome {
    let transcript = workers_dir.join(format!("{}.jsonl", worker.name));
    let mut problems = Vec::new();
    let note = "cancelled before start".to_string();
    write_start(&transcript, worker, &mut problems);
    write_end(&transcript, worker, false, None, &note, "", &mut problems);
    if let Some(claim) = claim {
        if let Err(error) = board.reopen(&claim.id, claim.revision) {
            problems.push(format!(
                "worker {:?} was cancelled but task {:?} could not be reopened: {}",
                worker.name,
                claim.id,
                error.message()
            ));
        }
    }
    WorkerOutcome {
        report: WorkerReport {
            name: worker.name.clone(),
            ok: false,
            exit: None,
            note,
            text: String::new(),
        },
        claimed: claim.is_some(),
        completed: false,
        failed_task: claim.is_some(),
        problems,
    }
}

/// Run one worker: mail, transcript, runner, board transition.
///
/// The order matters. The claim happened before this function was called so two
/// workers can never both be told "you own this task"; the transcript start line
/// comes before the runner so a worker that hangs still leaves evidence of what
/// it was asked; the board transition comes after the runner returned, and a
/// failed worker's task is reopened rather than left `in_progress` — an owned task
/// nobody is working on blocks the board forever.
/// Shared dispatch context handed to each worker thread.
struct Dispatch<'a> {
    root: &'a Path,
    workers_dir: &'a Path,
    mailbox: Option<&'a Mailbox>,
    stop: &'a Arc<AtomicBool>,
    tracker: &'a TaskTracker,
    lease_ms: Option<u64>,
}

fn dispatch_one(
    worker: &WorkerSpec,
    claim: Option<&Claimed>,
    board: &Board,
    runner: &dyn WorkerRunner,
    shared: &Dispatch<'_>,
) -> WorkerOutcome {
    let name = worker.name.clone();
    let transcript = shared.workers_dir.join(format!("{name}.jsonl"));
    let mut problems: Vec<String> = Vec::new();

    // Mail is drained before the runner so a message that arrived while the
    // worker did not exist is delivered on its first run.
    let mut mail = Vec::new();
    if let Some(mailbox) = shared.mailbox {
        match mailbox.drain(&name) {
            Ok(messages) => mail = messages,
            Err(error) => problems.push(format!(
                "worker {name:?} could not read its mailbox: {}",
                error.message()
            )),
        }
    }

    let task_board = TaskBoard::new(board, shared.tracker, &name, shared.lease_ms);
    // A timed worker gets its own cancel token so its deadline does not stop
    // the other workers in the same level. The watchdog mirrors the shared
    // plan stop into that token while it waits for the deadline.
    let (worker_stop, timed_out, watchdog) = match worker.timeout_ms {
        Some(ms) => {
            let worker_stop = Arc::new(AtomicBool::new(shared.stop.load(Ordering::SeqCst)));
            let timed_out = Arc::new(AtomicBool::new(false));
            let done = Arc::new(AtomicBool::new(false));
            let stop = Arc::clone(shared.stop);
            let token = Arc::clone(&worker_stop);
            let flag = Arc::clone(&timed_out);
            let finished = Arc::clone(&done);
            let handle = std::thread::Builder::new()
                .name(format!("team-timeout-{name}"))
                .spawn(move || {
                    let deadline = std::time::Instant::now()
                        .checked_add(std::time::Duration::from_millis(ms))
                        .unwrap_or_else(std::time::Instant::now);
                    while !finished.load(Ordering::SeqCst) {
                        if stop.load(Ordering::SeqCst) {
                            token.store(true, Ordering::SeqCst);
                            break;
                        }
                        let now = std::time::Instant::now();
                        if now >= deadline {
                            flag.store(true, Ordering::SeqCst);
                            token.store(true, Ordering::SeqCst);
                            break;
                        }
                        let slice = std::time::Duration::from_millis(5);
                        std::thread::sleep((deadline - now).min(slice));
                    }
                })
                .ok();
            (worker_stop, timed_out, (done, handle))
        }
        None => (
            Arc::clone(shared.stop),
            Arc::new(AtomicBool::new(false)),
            (Arc::new(AtomicBool::new(true)), None),
        ),
    };
    let call = Call {
        spec: worker,
        task: claim.map(|claim| claim.task.clone()),
        root: shared.root,
        transcript: &transcript,
        mail,
        mailbox: shared.mailbox.cloned(),
        cancel: Arc::clone(&worker_stop),
        tasks: Some(task_board),
    };
    write_start(&transcript, worker, &mut problems);

    // A guard around the runner call: an in-process runner can panic, and the
    // end line plus the reopen below must still happen. `AssertUnwindSafe` is
    // honest here — the runner is shared immutably and the panic path only
    // records a note.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runner.run(&call)));
    let (done, handle) = watchdog;
    done.store(true, Ordering::SeqCst);
    if let Some(handle) = handle {
        let _ = handle.join();
    }
    let mut result = match outcome {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => WorkerResult::failed(format!("runner failed: {}", error.message())),
        Err(payload) => {
            let note = format!("panicked: {}", panic_text(payload.as_ref()));
            problems.push(format!("worker {name:?} {note}"));
            WorkerResult::failed(note)
        }
    };
    if timed_out.load(Ordering::SeqCst) {
        if let Some(ms) = worker.timeout_ms {
            let extra = if result.note.trim().is_empty() {
                String::new()
            } else {
                format!("; runner reported: {}", clip(&result.note, 200))
            };
            result = WorkerResult::failed(format!("timed out after {ms} ms{extra}"));
            problems.push(format!("worker {name:?} timed out after {ms} ms"));
        }
    }
    write_end(
        &transcript,
        worker,
        result.ok,
        result.exit,
        &result.note,
        &result.text,
        &mut problems,
    );

    // Dynamic claims the runner did not close follow the same verdict as its
    // assigned task: completed when the runner said ok, reopened otherwise.
    let mut note = clip(&result.note, 400);
    if !result.ok && note.trim().is_empty() {
        note = "worker did not succeed and gave no note".to_string();
    }
    let dynamic_failed = task_board.close_open(result.ok, &note, &mut problems);

    let mut completed = false;
    let mut failed_task = false;
    if let Some(claim) = claim {
        let id = claim.id.as_str();
        if result.ok {
            match board.complete(id, claim.revision) {
                Ok(_) => completed = true,
                Err(error) => {
                    // The runner said it succeeded but the board would not accept
                    // the completion (another writer moved the task). Report it
                    // rather than silently claiming a completed task.
                    failed_task = true;
                    problems.push(format!(
                        "worker {name:?} finished task {id:?} but the board refused the completion: {}",
                        error.message()
                    ));
                }
            }
        } else {
            failed_task = true;
            if let Err(error) = board.fail(id, claim.revision, &note) {
                problems.push(format!(
                    "worker {name:?} failed and task {id:?} could not be reopened: {}",
                    error.message()
                ));
            }
        }
    }

    WorkerOutcome {
        report: WorkerReport {
            name,
            ok: result.ok && !failed_task && !dynamic_failed,
            exit: result.exit,
            note,
            text: clip(&result.text, 8000),
        },
        claimed: claim.is_some(),
        completed,
        failed_task,
        problems,
    }
}

/// A counting semaphore over a mutex and a condition variable.
///
/// `std::sync::Semaphore` is still unstable and a dependency is not worth one
/// permit. Acquire and release are separate calls rather than a guard because the
/// guard would be dropped during an unwind, and the count must stay correct in
/// exactly that path.
struct Permits {
    available: Mutex<usize>,
    wake: Condvar,
}

impl Permits {
    fn new(limit: usize) -> Self {
        Self {
            available: Mutex::new(limit.max(1)),
            wake: Condvar::new(),
        }
    }

    fn acquire(&self) {
        let mut available = lock(&self.available);
        while *available == 0 {
            available = self
                .wake
                .wait(available)
                .unwrap_or_else(|poison| poison.into_inner());
        }
        *available -= 1;
    }

    fn release(&self) {
        let mut available = lock(&self.available);
        *available += 1;
        self.wake.notify_one();
    }
}

/// The transcript's first line: what this worker was told.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StartLine<'a> {
    kind: &'static str,
    ts: i64,
    worker: &'a str,
    task: Option<&'a str>,
    prompt: String,
}

/// The transcript's last line: what it answered.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EndLine<'a> {
    kind: &'static str,
    ts: i64,
    worker: &'a str,
    ok: bool,
    exit: Option<i32>,
    note: String,
    text: String,
}

fn write_start(path: &Path, worker: &WorkerSpec, problems: &mut Vec<String>) {
    let line = StartLine {
        kind: "worker/start",
        ts: now_millis(),
        worker: &worker.name,
        task: worker.task.as_deref(),
        prompt: clip(&worker.prompt, 4000),
    };
    let text = match serde_json::to_string(&line) {
        Ok(text) => text,
        Err(error) => {
            problems.push(format!(
                "transcript {} could not be encoded: {error}",
                path.display()
            ));
            return;
        }
    };
    // Replace, don't append: a transcript holding two runs with no separator is
    // worse than none, because the reader cannot tell which prompt produced which
    // answer. Replacing is safe because exactly one writer owns the file per run,
    // so law 1 ("one writer per log") still holds for it.
    if let Err(error) = write_atomic(path, format!("{text}\n").as_bytes()) {
        problems.push(format!(
            "transcript {} could not be written: {}",
            path.display(),
            error.message()
        ));
    }
}

fn write_end(
    path: &Path,
    worker: &WorkerSpec,
    ok: bool,
    exit: Option<i32>,
    note: &str,
    text: &str,
    problems: &mut Vec<String>,
) {
    use std::io::Write;

    let line = EndLine {
        kind: "worker/end",
        ts: now_millis(),
        worker: &worker.name,
        ok,
        exit,
        note: clip(note, 400),
        text: clip(text, 8000),
    };
    let json = match serde_json::to_string(&line) {
        Ok(json) => json,
        Err(error) => {
            problems.push(format!(
                "transcript {} could not be encoded: {error}",
                path.display()
            ));
            return;
        }
    };
    let appended = (|| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        file.write_all(json.as_bytes())?;
        file.write_all(b"\n")?;
        file.flush()
    })();
    if let Err(error) = appended {
        problems.push(format!(
            "transcript {} could not be appended: {error}",
            path.display()
        ));
    }
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        return (*text).to_string();
    }
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }
    "non-string panic payload".to_string()
}
