//! The board's contract: compare-and-set, readiness, and the graph defects that
//! would otherwise be silent deadlocks.
//!
//! The race test is the important one. Everything else here is arithmetic; the
//! race is the failure this crate exists to prevent, and a test that only ran
//! one thread claiming would pass even if `claim` ignored `expected_revision`
//! entirely.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use h_agent_core::ErrorKind;
use h_agent_team::{Board, NewTask, ProblemKind, Status, TaskPatch};

fn temp_dir(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    // The nanosecond stamp matters: a process id is recycled by the OS, so a
    // name built from it alone can land on a directory an earlier run left
    // behind — and then a test reads that run's board and believes it is new.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "agent-team-board-{}-{}-{}-{}",
        std::process::id(),
        stamp,
        NEXT.fetch_add(1, Ordering::SeqCst),
        label
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn board(label: &str) -> Board {
    Board::open(temp_dir(label)).expect("open board")
}

#[test]
fn a_transiently_missing_board_file_keeps_the_last_good_snapshot() {
    let root = temp_dir("transient-missing");
    let board = Board::open(root.clone()).expect("open board");
    board
        .add_task(NewTask::new("still here").id("t1"))
        .expect("add task");
    // A concurrent writer replaces board.json with temp + rename; a reader on
    // Windows can observe NotFound for a moment in between. That must not be
    // frozen into the cache as an empty board and hide the task/lease.
    std::fs::remove_file(board.path()).expect("remove board file");
    let task = board
        .task("t1")
        .expect("a transiently missing file must not hide the cached task");
    assert_eq!(task.id, "t1");
    assert_eq!(board.revision(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_leftover_lock_file_without_a_live_owner_does_not_block_writes() {
    let root = temp_dir("leftover-lock");
    std::fs::write(root.join("board.lock"), b"999999\n").expect("write leftover lock");
    let board = Board::open(root.clone()).expect("open board");
    let started = std::time::Instant::now();
    let task = board
        .add_task(NewTask::new("after a crash").id("t1"))
        .expect("a dead process's lock file must not block the board");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "the stale file added a wait: {:?}",
        started.elapsed()
    );
    assert_eq!(task.id, "t1");
    assert!(
        root.join("board.lock").exists(),
        "the lock file is the handle's substrate, not something to unlink"
    );
    assert!(
        !root.join("board.lease").exists(),
        "the cross-host lease must be released after the write"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn separate_board_handles_still_serialize_one_transition() {
    let root = temp_dir("two-handles");
    Board::open(root.clone())
        .expect("open setup board")
        .add_task(NewTask::new("contended").id("t1"))
        .expect("add task");
    let gate = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for owner in ["alpha", "beta"] {
        let root = root.clone();
        let gate = Arc::clone(&gate);
        handles.push(std::thread::spawn(move || {
            let board = Board::open(root).expect("open board");
            gate.wait();
            board.claim("t1", 1, owner)
        }));
    }
    let results: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().expect("join claim thread"))
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|result| matches!(result, Err(error) if error.kind() == ErrorKind::Conflict))
            .count(),
        1
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_new_task_starts_pending_at_revision_one() {
    let board = board("new");
    let task = board
        .add_task(NewTask::new("write the tests").id("t1"))
        .expect("add task");
    assert_eq!(task.status, Status::Pending);
    assert_eq!(task.revision, 1);
    assert_eq!(task.owner, None);
    // Adding a task is itself a board transition, so the board revision moved.
    assert_eq!(board.revision(), 1);
}

#[test]
fn two_threads_claiming_with_the_same_revision_produce_exactly_one_winner() {
    let board = Arc::new(board("race"));
    board
        .add_task(NewTask::new("contended").id("t1"))
        .expect("add task");

    // Both threads read revision 1 before either writes, which is exactly the
    // stale-snapshot the CAS must catch. The barrier makes that deterministic.
    let gate = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for owner in ["alpha", "beta"] {
        let board = Arc::clone(&board);
        let gate = Arc::clone(&gate);
        handles.push(std::thread::spawn(move || {
            gate.wait();
            board.claim("t1", 1, owner)
        }));
    }
    let results: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().expect("join claim thread"))
        .collect();

    let winners = results.iter().filter(|result| result.is_ok()).count();
    let conflicts = results
        .iter()
        .filter(|result| {
            matches!(
                result,
                Err(error) if error.kind() == ErrorKind::Conflict
            )
        })
        .count();
    assert_eq!(winners, 1, "exactly one claim may win: {results:?}");
    assert_eq!(conflicts, 1, "the loser must see a conflict: {results:?}");

    let task = board.task("t1").expect("task still exists");
    assert_eq!(task.status, Status::InProgress);
    assert_eq!(task.revision, 2, "one applied transition, not two");
    let winner = results
        .iter()
        .find_map(|result| match result {
            Ok(task) => task.owner.clone(),
            Err(_) => None,
        })
        .expect("the winning claim names an owner");
    assert!(
        winner == "alpha" || winner == "beta",
        "the owner must be one of the two claimants, not {winner:?}"
    );
    assert_eq!(task.owner.as_deref(), Some(winner.as_str()));
}

#[test]
fn a_stale_revision_is_a_conflict_not_a_silent_overwrite() {
    let board = board("stale");
    board
        .add_task(NewTask::new("one").id("t1"))
        .expect("add task");
    board.claim("t1", 1, "alpha").expect("first claim");
    let error = board
        .claim("t1", 1, "beta")
        .expect_err("stale claim must fail");
    assert_eq!(error.kind(), ErrorKind::Conflict);
    assert!(
        error.message().contains("revision 2"),
        "the message must name the current revision: {}",
        error.message()
    );
    assert_eq!(
        board.task("t1").expect("task").owner.as_deref(),
        Some("alpha")
    );
}

#[test]
fn a_completed_task_cannot_be_claimed_again() {
    let board = board("completed");
    board
        .add_task(NewTask::new("one").id("t1"))
        .expect("add task");
    board.claim("t1", 1, "alpha").expect("claim");
    board.complete("t1", 2).expect("complete");
    let error = board
        .claim("t1", 3, "beta")
        .expect_err("completed task is not claimable");
    assert_eq!(error.kind(), ErrorKind::Conflict);
    assert!(error.message().contains("completed"));
}

#[test]
fn a_dependency_holds_a_task_until_its_blocker_completes() {
    let board = board("dependency");
    board.add_task(NewTask::new("a").id("a")).expect("add a");
    board
        .add_task(NewTask::new("b").id("b").blocked_by(["a"]))
        .expect("add b");

    assert_eq!(ready_ids(&board), vec!["a"], "b must not be ready yet");
    // The strict claim refuses a task whose blockers have not completed:
    // readiness and the claim gate are the same rule, enforced under the CAS.
    let refused = board
        .claim("b", 1, "beta")
        .expect_err("b is still blocked, so it must not be claimable");
    assert_eq!(refused.kind(), ErrorKind::Conflict);
    assert!(
        refused.message().contains("blocked"),
        "{}",
        refused.message()
    );
    board.claim("a", 1, "alpha").expect("claim a");
    board.complete("a", 2).expect("complete a");
    assert_eq!(
        ready_ids(&board),
        vec!["b"],
        "b becomes ready once a is done"
    );
    board
        .claim("b", 1, "beta")
        .expect("claim b after a finished");
}

#[test]
fn a_dependency_on_a_missing_task_is_named_as_a_problem() {
    let board = board("dangling");
    board
        .add_task(NewTask::new("b").id("b").blocked_by(["ghost"]))
        .expect("add b");

    // The task is unready forever, and readiness alone cannot say why.
    assert!(ready_ids(&board).is_empty());
    let problems = board.board_problems();
    assert_eq!(problems.len(), 1, "one problem, not a silent deadlock");
    assert_eq!(problems[0].kind, ProblemKind::DanglingDependency);
    assert_eq!(
        problems[0].tasks,
        vec!["b".to_string(), "ghost".to_string()]
    );
    assert!(
        problems[0].message.contains("ghost"),
        "the problem must name the phantom id: {}",
        problems[0].message
    );
}

#[test]
fn a_dependency_ring_is_reported_once_per_ring() {
    let board = board("cycle");
    board
        .add_task(NewTask::new("a").id("a").blocked_by(["b"]))
        .expect("add a");
    board
        .add_task(NewTask::new("b").id("b").blocked_by(["a"]))
        .expect("add b");
    let problems = board.board_problems();
    assert_eq!(problems.len(), 1, "one ring, one problem: {problems:?}");
    assert_eq!(problems[0].kind, ProblemKind::DependencyCycle);
    assert_eq!(problems[0].tasks, vec!["a".to_string(), "b".to_string()]);
    assert!(ready_ids(&board).is_empty());
}

#[test]
fn a_self_dependency_is_its_own_problem() {
    let board = board("self");
    board
        .add_task(NewTask::new("a").id("a").blocked_by(["a"]))
        .expect("add a");
    let problems = board.board_problems();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].kind, ProblemKind::SelfDependency);
    assert!(ready_ids(&board).is_empty());
}

#[test]
fn overlapping_write_scopes_warn_without_blocking_the_claim() {
    let board = board("overlap");
    board
        .add_task(NewTask::new("a").id("a").scope("crates/team/src"))
        .expect("add a");
    board
        .add_task(
            NewTask::new("b")
                .id("b")
                .scope("crates/team/src/board/board.rs"),
        )
        .expect("add b");

    // Both claims succeed: a warning is a hint, not a lock. If this ever starts
    // failing, the crate has turned advice into a gate and callers will learn to
    // ignore it.
    board.claim("a", 1, "alpha").expect("claim a");
    board.claim("b", 1, "beta").expect("claim b");

    let warnings = board.warned_scopes();
    assert_eq!(warnings.len(), 1, "one warning per task pair: {warnings:?}");
    assert_eq!(warnings[0].tasks, vec!["a".to_string(), "b".to_string()]);
    assert_eq!(
        warnings[0].scopes,
        vec![
            "crates/team/src".to_string(),
            "crates/team/src/board/board.rs".to_string()
        ]
    );
}

#[test]
fn sibling_names_that_only_share_a_prefix_do_not_warn() {
    let board = board("siblings");
    board
        .add_task(NewTask::new("a").id("a").scope("src/a"))
        .expect("add a");
    board
        .add_task(NewTask::new("b").id("b").scope("src/ab"))
        .expect("add b");
    board.claim("a", 1, "alpha").expect("claim a");
    board.claim("b", 1, "beta").expect("claim b");
    assert!(
        board.warned_scopes().is_empty(),
        "src/a and src/ab are different directories, not a prefix overlap"
    );
}

#[test]
fn only_in_progress_tasks_are_compared_for_scope_overlap() {
    let board = board("overlap-status");
    board
        .add_task(NewTask::new("a").id("a").scope("src"))
        .expect("add a");
    board
        .add_task(NewTask::new("b").id("b").scope("src"))
        .expect("add b");
    board.claim("a", 1, "alpha").expect("claim a");
    assert!(
        board.warned_scopes().is_empty(),
        "a pending task is not competing with anyone yet"
    );
    board.claim("b", 1, "beta").expect("claim b");
    assert_eq!(board.warned_scopes().len(), 1);
    board.complete("b", 2).expect("complete b");
    assert!(
        board.warned_scopes().is_empty(),
        "a completed task has stopped editing"
    );
}

#[test]
fn every_transition_advances_both_revisions_by_exactly_one() {
    let board = board("revisions");
    board
        .add_task(NewTask::new("one").id("t1"))
        .expect("add task");
    assert_eq!(board.revision(), 1);
    assert_eq!(board.task("t1").expect("task").revision, 1);

    board.claim("t1", 1, "alpha").expect("claim");
    assert_eq!(board.revision(), 2);
    assert_eq!(board.task("t1").expect("task").revision, 2);

    board
        .edit("t1", 2, TaskPatch::new().describe("more detail"))
        .expect("edit");
    assert_eq!(board.revision(), 3);
    assert_eq!(board.task("t1").expect("task").revision, 3);

    board
        .set_dependencies("t1", 3, vec!["x".into(), "x".into()])
        .expect("set dependencies");
    assert_eq!(board.revision(), 4);
    let task = board.task("t1").expect("task");
    assert_eq!(task.revision, 4);
    assert_eq!(task.blocked_by, vec!["x".to_string()], "deduplicated");
}

#[test]
fn a_reopened_task_is_pending_and_unowned() {
    let board = board("reopen");
    board
        .add_task(NewTask::new("one").id("t1"))
        .expect("add task");
    board.claim("t1", 1, "alpha").expect("claim");
    let task = board.reopen("t1", 2).expect("reopen");
    assert_eq!(task.status, Status::Pending);
    assert_eq!(task.owner, None);
    // Reopening an already-pending task is a conflict: it would be a transition
    // that changed nothing, and the caller is clearly acting on stale state.
    assert_eq!(
        board.reopen("t1", 3).expect_err("no-op reopen").kind(),
        ErrorKind::Conflict
    );
}

#[test]
fn the_board_survives_a_reopen_from_disk() {
    let dir = temp_dir("persist");
    {
        let board = Board::open(&dir).expect("open");
        board
            .add_task(NewTask::new("one").id("t1"))
            .expect("add task");
        board.claim("t1", 1, "alpha").expect("claim");
    }
    let reopened = Board::open(&dir).expect("reopen");
    let task = reopened.task("t1").expect("task survived");
    assert_eq!(task.status, Status::InProgress);
    assert_eq!(task.owner.as_deref(), Some("alpha"));
    assert_eq!(task.revision, 2);
    assert_eq!(reopened.revision(), 2);
}

#[test]
fn the_board_file_is_valid_json_with_the_documented_shape() {
    let board = board("shape");
    board
        .add_task(NewTask::new("one").id("t1").scope("src"))
        .expect("add task");
    let text = std::fs::read_to_string(board.path()).expect("read board");
    let value: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
    assert_eq!(value["version"], 2);
    assert_eq!(value["revision"], 1);
    let task = &value["tasks"][0];
    assert_eq!(task["id"], "t1");
    assert_eq!(task["status"], "pending");
    assert_eq!(task["revision"], 1);
    assert_eq!(task["blockedBy"], serde_json::json!([]));
    assert_eq!(task["writeScopes"], serde_json::json!(["src"]));
    assert!(task.get("leaseUntil").is_none());
}

#[test]
fn a_v1_board_without_lease_fields_still_opens() {
    let dir = temp_dir("v1");
    std::fs::write(
        dir.join("board.json"),
        r#"{"version": 1, "revision": 1, "tasks": [{"id": "t1", "subject": "one", "status": "pending", "revision": 1}]}"#,
    )
    .expect("write board");
    let board = Board::open(&dir).expect("v1 must stay readable");
    let task = board.task("t1").expect("task");
    assert_eq!(task.status, Status::Pending);
    assert_eq!(task.lease_until, None);
    board
        .try_claim_with_lease("t1", "alpha", 1000)
        .expect("claim");
    let text = std::fs::read_to_string(board.path()).expect("read");
    let value: serde_json::Value = serde_json::from_str(&text).expect("json");
    assert_eq!(value["version"], 2, "the next write uses the current shape");
}

#[test]
fn a_newer_board_version_is_refused_rather_than_silently_downgraded() {
    let dir = temp_dir("version");
    std::fs::write(
        dir.join("board.json"),
        r#"{"version": 3, "revision": 0, "tasks": []}"#,
    )
    .expect("write board");
    let error = Board::open(&dir).expect_err("newer version must be refused");
    assert_eq!(error.kind(), ErrorKind::UnsupportedVersion);
}

#[test]
fn a_bad_worker_name_is_refused_before_it_becomes_a_path() {
    let board = board("names");
    // An empty id is not in this list on purpose: it means "mint one", which is
    // the board's documented convenience rather than an unusable name.
    for bad in ["../escape", "a/b", "con", ".hidden", "trailing."] {
        let error = board
            .add_task(NewTask::new("one").id(bad))
            .expect_err("unusable id must be refused");
        assert_eq!(error.kind(), ErrorKind::Invalid, "id {bad:?}");
    }
    let long = "x".repeat(65);
    let error = board
        .add_task(NewTask::new("one").id(long.as_str()))
        .expect_err("an over-long id must be refused");
    assert_eq!(error.kind(), ErrorKind::Invalid, "id too long");
}

#[test]
fn separate_board_instances_do_not_overwrite_each_others_writes() {
    let dir = temp_dir("two-writers");
    let first = Board::open(&dir).expect("open first");
    let second = Board::open(&dir).expect("open second");
    first
        .add_task(NewTask::new("one").id("t1"))
        .expect("add t1");
    second
        .add_task(NewTask::new("two").id("t2"))
        .expect("add t2");
    second
        .add_task(NewTask::new("three").id("t3"))
        .expect("add t3");

    let fresh = Board::open(&dir).expect("reopen");
    let ids: Vec<String> = fresh.tasks().into_iter().map(|task| task.id).collect();
    assert_eq!(ids, ["t1", "t2", "t3"]);
    assert_eq!(fresh.revision(), 3);
}

#[test]
fn separate_board_instances_claiming_one_task_produce_one_winner() {
    let dir = temp_dir("two-claimers");
    let setup = Board::open(&dir).expect("open setup");
    setup
        .add_task(NewTask::new("one").id("t1"))
        .expect("add task");
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for owner in ["alpha", "beta"] {
        let dir = dir.clone();
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            let board = Board::open(&dir).expect("open claimer");
            barrier.wait();
            board.try_claim("t1", owner).map(|task| task.owner)
        }));
    }
    let mut wins = Vec::new();
    for handle in handles {
        if let Ok(owner) = handle.join().expect("join") {
            wins.push(owner);
        }
    }
    assert_eq!(wins.len(), 1, "exactly one claim may win: {wins:?}");
    let task = Board::open(&dir).expect("reopen").task("t1").expect("task");
    assert_eq!(task.status, Status::InProgress);
    assert_eq!(task.owner, wins[0]);
    assert_eq!(task.revision, 2);
}

#[test]
fn an_expired_lease_returns_the_claim_to_pending() {
    let board = board("lease-recover");
    board
        .add_task(NewTask::new("one").id("t1"))
        .expect("add task");
    let claimed = board
        .try_claim_with_lease("t1", "alpha", 1_000)
        .expect("claim");
    let expiry = claimed.lease_until.expect("lease recorded");
    assert_eq!(
        board.recover_expired_leases(expiry - 1).expect("early"),
        vec![]
    );
    let reopened = board.recover_expired_leases(expiry).expect("recover");
    assert_eq!(reopened.len(), 1);
    assert_eq!(reopened[0].status, Status::Pending);
    assert_eq!(reopened[0].owner, None);
    assert_eq!(reopened[0].lease_until, None);
    assert_eq!(reopened[0].revision, 3);
    let stale = board
        .complete("t1", 2)
        .expect_err("the old owner's revision is stale");
    assert_eq!(stale.kind(), ErrorKind::Conflict);
}

#[test]
fn an_unleased_claim_is_reopened_only_by_the_takeover_path() {
    let board = board("unleased-recover");
    board
        .add_task(NewTask::new("one").id("t1"))
        .expect("add task");
    let claimed = board.try_claim("t1", "legacy").expect("legacy claim");
    assert_eq!(claimed.lease_until, None);
    assert_eq!(
        board
            .recover_expired_leases(u64::MAX)
            .expect("expired recovery leaves unleased claims"),
        vec![]
    );
    assert_eq!(board.task("t1").expect("task").status, Status::InProgress);

    let reopened = board.recover_unleased_claims().expect("takeover");
    assert_eq!(reopened.len(), 1);
    assert_eq!(reopened[0].status, Status::Pending);
    assert_eq!(reopened[0].owner, None);
    assert_eq!(reopened[0].lease_until, None);
    assert_eq!(reopened[0].revision, claimed.revision + 1);
    assert!(reopened[0]
        .last_error
        .as_deref()
        .is_some_and(|message| message.contains("no lease")));
    let stale = board
        .complete("t1", claimed.revision)
        .expect_err("the legacy owner's revision is stale");
    assert_eq!(stale.kind(), ErrorKind::Conflict);

    let exhausted_dir = temp_dir("unleased-budget");
    let exhausted = Board::open(&exhausted_dir).expect("board");
    exhausted
        .add_task(NewTask::new("bounded").id("t2").max_attempts(1))
        .expect("add task");
    exhausted.try_claim("t2", "legacy").expect("legacy claim");
    let reopened = exhausted.recover_unleased_claims().expect("takeover");
    assert_eq!(reopened.len(), 1);
    assert_eq!(reopened[0].status, Status::Failed);
    assert_eq!(reopened[0].owner, None);
}

#[test]
fn renewing_a_lease_touches_only_live_leases_of_named_owners() {
    let board = board("lease-renew");
    board
        .add_task(NewTask::new("one").id("t1"))
        .expect("add task");
    let claimed = board
        .try_claim_with_lease("t1", "alpha", 10_000)
        .expect("claim");
    assert_eq!(
        board
            .renew_leases(&["beta".to_string()], 60_000)
            .expect("other"),
        0
    );
    assert_eq!(
        board
            .renew_leases(&["alpha".to_string()], 60_000)
            .expect("own"),
        1
    );
    let renewed = board.task("t1").expect("task");
    assert!(renewed.lease_until > claimed.lease_until);
    assert_eq!(
        renewed.revision, claimed.revision,
        "a heartbeat is not a transition"
    );
    assert_eq!(
        board
            .recover_expired_leases(claimed.lease_until.expect("old expiry"))
            .expect("old expiry no longer matters"),
        vec![]
    );
}

fn ready_ids(board: &Board) -> Vec<String> {
    board.ready().into_iter().map(|task| task.id).collect()
}

#[test]
fn a_failed_task_keeps_its_attempts_and_error_and_stops_at_its_budget() {
    let dir = temp_dir("failure-budget");
    let board = Board::open(&dir).expect("board");
    let task = board
        .add_task(NewTask::new("bounded").max_attempts(2))
        .expect("add");
    assert_eq!(task.attempts, 0);
    assert_eq!(task.max_attempts, Some(2));

    let first = board.try_claim(&task.id, "worker-a").expect("first claim");
    assert_eq!(first.attempts, 1);
    let reopened = board
        .fail(&task.id, first.revision, "first try broke")
        .expect("fail once");
    assert_eq!(reopened.status, Status::Pending);
    assert_eq!(reopened.attempts, 1);
    assert_eq!(reopened.last_error.as_deref(), Some("first try broke"));
    assert!(reopened.owner.is_none());

    let second = board.try_claim(&task.id, "worker-b").expect("second claim");
    assert_eq!(second.attempts, 2);
    assert!(
        second.last_error.is_none(),
        "a new claim clears the stale error"
    );
    let failed = board
        .fail(&task.id, second.revision, "second try broke too")
        .expect("exhaust budget");
    assert_eq!(failed.status, Status::Failed);
    assert_eq!(failed.attempts, 2);
    assert_eq!(failed.last_error.as_deref(), Some("second try broke too"));

    let refused = board
        .try_claim(&task.id, "worker-c")
        .expect_err("a failed task is not automatically claimed");
    assert_eq!(refused.kind(), ErrorKind::Conflict);
    assert!(
        refused.message().contains("failed after 2 attempt"),
        "{}",
        refused.message()
    );

    let reopened = board
        .reopen(&task.id, failed.revision)
        .expect("manual retry");
    assert_eq!(reopened.status, Status::Pending);
    let manual = board
        .try_claim(&task.id, "worker-c")
        .expect_err("budget is still spent until raised");
    assert!(
        manual.message().contains("allowed attempt"),
        "{}",
        manual.message()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn retry_restores_a_failed_task_to_pending_keeping_its_history() {
    let dir = temp_dir("retry-keep");
    let board = Board::open(&dir).expect("board");
    let task = board
        .add_task(NewTask::new("bounded").max_attempts(2))
        .expect("add");
    let first = board.try_claim(&task.id, "w1").expect("claim 1");
    let reopened = board
        .fail(&task.id, first.revision, "first broke")
        .expect("fail 1");
    assert_eq!(reopened.status, Status::Pending);
    assert_eq!(reopened.attempts, 1);

    let second = board.try_claim(&task.id, "w2").expect("claim 2");
    let failed = board
        .fail(&task.id, second.revision, "second broke")
        .expect("fail 2");
    assert_eq!(failed.status, Status::Failed);
    assert_eq!(failed.attempts, 2);
    assert_eq!(failed.last_error.as_deref(), Some("second broke"));

    // The explicit retry opens the next attempt without erasing the history:
    // the count and the last reason stay on the row, the owner and lease go.
    let retried = board.retry(&task.id, failed.revision).expect("retry");
    assert_eq!(retried.status, Status::Pending);
    assert!(retried.owner.is_none());
    assert_eq!(retried.attempts, 2);
    assert_eq!(retried.last_error.as_deref(), Some("second broke"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_retried_exhausted_task_stays_unclaimable_until_the_budget_is_raised() {
    let dir = temp_dir("retry-budget-gate");
    let board = Board::open(&dir).expect("board");
    let task = board
        .add_task(NewTask::new("bounded").max_attempts(1))
        .expect("add");
    let first = board.try_claim(&task.id, "w1").expect("claim");
    let failed = board
        .fail(&task.id, first.revision, "broke")
        .expect("exhaust");
    assert_eq!(failed.status, Status::Failed);

    let retried = board.retry(&task.id, failed.revision).expect("retry");
    assert_eq!(retried.status, Status::Pending);
    // The claim gate still enforces the ceiling: a retried exhausted task is
    // not handed out again until the budget grows, the same rule as reopen.
    let refused = board
        .try_claim(&task.id, "w2")
        .expect_err("budget is still spent");
    assert_eq!(refused.kind(), ErrorKind::Conflict);
    assert!(
        refused.message().contains("allowed attempt"),
        "{}",
        refused.message()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn retry_refuses_a_task_that_is_not_failed() {
    let board = board("retry-not-failed");
    let task = board
        .add_task(NewTask::new("pending").id("t"))
        .expect("add");
    let error = board
        .retry(&task.id, task.revision)
        .expect_err("pending cannot be retried");
    assert_eq!(error.kind(), ErrorKind::Conflict);
    assert!(error.message().contains("pending"), "{}", error.message());

    let claimed = board.try_claim("t", "w").expect("claim");
    let error = board
        .retry("t", claimed.revision)
        .expect_err("in_progress cannot be retried");
    assert_eq!(error.kind(), ErrorKind::Conflict);
}

#[test]
fn retry_refuses_an_unknown_task() {
    let board = board("retry-missing");
    let error = board.retry("ghost", 1).expect_err("missing task");
    assert_eq!(error.kind(), ErrorKind::NotFound);
}
