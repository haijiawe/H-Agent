use super::repair::*;

use super::*;
use crate::selfcmd::habit::*;
use crate::selfcmd::review::*;

fn temp_dir(tag: &str) -> PathBuf {
    let unique = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "haijiawe-self-{tag}-{}-{unique}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("temp dir");
    path
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn child_report_keeps_plain_language_summary() {
    let value: Value = serde_json::from_str(
        r#"{"reason":"done","steps":17,"text":"Change: warn before compaction.\nFiles: crates/agent/src/loop/budget.rs\nArchitecture: none\nTest: context_warning\nUnverified: live sessions"}"#,
    )
    .expect("valid chat report");
    let report = child_report_from_chat(&value, 0).expect("child report");
    assert_eq!(report.steps, 17);
    assert!(report.summary.contains("Change: warn before compaction."));
    assert!(report.summary.contains("Architecture: none"));
}

#[test]
fn a_silent_change_still_reports_unknown_architecture() {
    let summary = change_summary("", true).expect("fallback");
    assert!(summary.contains("Change:"));
    assert!(summary.contains("Architecture: unknown"));
    assert!(summary.contains("review the patch"));
    assert!(change_summary("  ", false).is_none());
    assert_eq!(
        change_summary(" Change: one line. ", true).as_deref(),
        Some("Change: one line.")
    );
}

#[test]
fn help_goes_to_stdout_for_both_levels() {
    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(run(&[], &mut out, &mut err), EXIT_USAGE);
    assert!(err.ends_with(b"\n"), "{}", String::from_utf8_lossy(&err));

    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(run(&args(&["--help"]), &mut out, &mut err), EXIT_OK);
    assert!(String::from_utf8_lossy(&out).contains("self repair"));
    assert!(String::from_utf8_lossy(&out).contains("cycle --task"));
    assert!(String::from_utf8_lossy(&out).contains("grow --from"));
    assert!(String::from_utf8_lossy(&out).contains("skill --from"));
    assert!(err.is_empty());

    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(
        run(&args(&["repair", "--help"]), &mut out, &mut err),
        EXIT_OK
    );
    assert!(String::from_utf8_lossy(&out).contains("--dry-run"));
    assert!(err.is_empty());

    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(
        run(&args(&["cycle", "--help"]), &mut out, &mut err),
        EXIT_OK
    );
    assert!(String::from_utf8_lossy(&out).contains("--rounds"));
    assert!(err.is_empty());

    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(
        run(&args(&["evolve", "--help"]), &mut out, &mut err),
        EXIT_OK
    );
    assert!(String::from_utf8_lossy(&out).contains("--baseline"));
    assert!(err.is_empty());
}

#[test]
fn cycle_parse_requires_one_task_and_caps_rounds() {
    let mut err = Vec::new();
    assert!(matches!(parse_cycle(&[], &mut err), Err(EXIT_USAGE)));

    let mut err = Vec::new();
    assert!(matches!(
        parse_cycle(&args(&["--task", "G6", "--rounds", "0"]), &mut err),
        Err(EXIT_USAGE)
    ));

    let mut err = Vec::new();
    assert!(matches!(
        parse_cycle(&args(&["--task", "G6", "--rounds", "6"]), &mut err),
        Err(EXIT_USAGE)
    ));

    let mut err = Vec::new();
    assert!(matches!(
        parse_cycle(
            &args(&["--task", "G6", "--task", "G7", "--rounds", "3"]),
            &mut err
        ),
        Err(EXIT_USAGE)
    ));

    let mut err = Vec::new();
    let options = parse_cycle(
        &args(&[
            "--task", "G6", "--rounds", "3", "--apply", "--out", "evidence",
        ]),
        &mut err,
    )
    .expect("parse cycle");
    assert_eq!(options.task, "G6");
    assert_eq!(options.rounds, 3);
    assert!(options.apply);
    assert_eq!(options.out, Some(PathBuf::from("evidence")));
    assert!(err.is_empty());
}

#[test]
fn cycle_brief_selection_prefers_the_newest_run_directory() {
    let root = temp_dir("cycle-briefs");
    fs::create_dir_all(root.join("2026-01-01-001")).expect("old");
    fs::write(root.join("2026-01-01-001").join("index.md"), "old").expect("old index");
    fs::create_dir_all(root.join("2026-01-02-001")).expect("new");
    fs::write(root.join("2026-01-02-001").join("index.md"), "new").expect("new index");
    let selected = latest_brief(&root).expect("latest");
    assert!(
        selected.ends_with("2026-01-02-001"),
        "{}",
        selected.display()
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn grow_parse_requires_a_source_card_and_rejects_conflicting_flags() {
    let mut err = Vec::new();
    assert!(matches!(parse_grow(&[], &mut err), Err(EXIT_USAGE)));

    let mut err = Vec::new();
    assert!(matches!(
        parse_grow(
            &args(&["--from", "G6", "--no-verify", "--verify", "check.ps1"]),
            &mut err
        ),
        Err(EXIT_USAGE)
    ));

    let mut err = Vec::new();
    let options = parse_grow(
        &args(&[
            "--from",
            "G6",
            "--card",
            "g10.json",
            "--model",
            "m",
            "--apply",
            "--no-tag",
            "--out",
            "evidence",
            "--ledger",
            "ledger.jsonl",
        ]),
        &mut err,
    )
    .expect("parse grow");
    assert_eq!(options.from, "G6");
    assert_eq!(options.card, Some(PathBuf::from("g10.json")));
    assert_eq!(options.model, "m");
    assert!(options.apply);
    assert!(!options.tag);
    assert_eq!(options.out, Some(PathBuf::from("evidence")));
    assert_eq!(options.ledger, Some(PathBuf::from("ledger.jsonl")));
    assert!(err.is_empty());
}

#[test]
fn codify_parse_requires_a_card_and_a_safe_slug() {
    let mut err = Vec::new();
    assert!(matches!(parse_codify(&[], &mut err), Err(EXIT_USAGE)));

    let mut err = Vec::new();
    assert!(matches!(
        parse_codify(&args(&["--from", "G6", "--name", "Bad Name"]), &mut err),
        Err(EXIT_USAGE)
    ));

    let mut err = Vec::new();
    let options = parse_codify(
        &args(&[
            "--from",
            "G6",
            "--name",
            "xlsx-two-sheets",
            "--smoke-card",
            "G9",
            "--apply",
            "--no-tag",
        ]),
        &mut err,
    )
    .expect("parse codify");
    assert_eq!(options.from, "G6");
    assert_eq!(options.name, "xlsx-two-sheets");
    assert_eq!(options.smoke_card.as_deref(), Some("G9"));
    assert!(options.apply);
    assert!(!options.tag);
    assert!(err.is_empty());
}

#[test]
fn grow_chooses_the_next_free_card_id_and_counts_the_old_set() {
    let root = temp_dir("grow-cards");
    let dir = root.join("tests").join("golden").join("general");
    fs::create_dir_all(&dir).expect("card dir");
    fs::write(dir.join("g8.json"), r#"{"id":"G8"}"#).expect("g8");
    fs::write(dir.join("g3.json"), r#"{"id":"G3"}"#).expect("g3");
    fs::write(dir.join("baseline.json"), "{}").expect("baseline");
    let (id, total) = next_card_id(&root).expect("next id");
    assert_eq!(id, "G9");
    assert_eq!(total, 2);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn evolve_parse_defaults_to_a_per_repo_baseline_and_rejects_conflicting_verify_flags() {
    let mut err = Vec::new();
    let options = parse_evolve(&[], &mut err).expect("an omitted baseline is the default");
    assert!(options.baseline.is_none());
    assert!(err.is_empty());

    let mut err = Vec::new();
    assert!(matches!(
        parse_evolve(
            &args(&[
                "--baseline",
                "base.json",
                "--no-verify",
                "--verify",
                "check.ps1"
            ]),
            &mut err
        ),
        Err(EXIT_USAGE)
    ));

    let mut err = Vec::new();
    assert!(matches!(
        parse_evolve(
            &args(&[
                "--baseline",
                "base.json",
                "--no-ledger",
                "--ledger",
                "ledger.jsonl"
            ]),
            &mut err
        ),
        Err(EXIT_USAGE)
    ));

    let mut err = Vec::new();
    let options = parse_evolve(
        &args(&[
            "--baseline",
            "base.json",
            "--model",
            "m",
            "--rounds",
            "2",
            "--apply",
            "--restore",
            "--no-tag",
            "--out",
            "evidence",
            "--ledger",
            "ledger.jsonl",
        ]),
        &mut err,
    )
    .expect("parse evolve");
    assert_eq!(options.baseline, Some(PathBuf::from("base.json")));
    assert_eq!(options.model, "m");
    assert_eq!(options.rounds, 2);
    assert!(options.apply);
    assert!(options.restore);
    assert!(!options.tag);
    assert_eq!(options.out, Some(PathBuf::from("evidence")));
    assert_eq!(options.ledger, Some(PathBuf::from("ledger.jsonl")));
    assert!(!options.no_ledger);
    assert!(err.is_empty());
}

#[test]
fn evolve_summary_reads_the_score_and_first_failed_card() {
    let dir = temp_dir("evolve-summary");
    let path = dir.join("eval.json");
    fs::write(
        &path,
        r#"{"passed":7,"total":8,"tasks":[{"id":"G1","passed":true},{"id":"G2","passed":false},{"id":"G3","passed":false}]}"#,
    )
    .expect("eval json");
    let (score, failed) = eval_summary(&path);
    assert_eq!(score, "7/8");
    assert_eq!(failed.as_deref(), Some("G2"));
    assert!(strictly_stronger("7/8", "8/8"));
    assert!(!strictly_stronger("7/8", "7/8"));
    assert!(!strictly_stronger("7/8", "8/9"));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn restore_requires_a_strict_gain_that_reaches_the_best_score() {
    assert!(restore_reaches("6/8", "8/8", 8));
    assert!(restore_reaches("7/8", "8/8", 8));
    assert!(!restore_reaches("7/8", "7/8", 8));
    assert!(!restore_reaches("6/8", "7/8", 8));
    assert!(!restore_reaches("8/8", "8/8", 8));
    assert!(!restore_reaches("6/8", "8/9", 8));
}

#[test]
fn multi_round_ledger_records_each_applied_generation_and_the_final_failure() {
    let row =
        |result: &str, pre: &str, post: Option<&str>, applied: bool, generation: Option<usize>| {
            EvolveRound {
                score: pre.to_string(),
                post_score: post.map(str::to_string),
                result: result.to_string(),
                applied,
                generation,
                tag: generation.map(|generation| format!("evolve/gen-{generation:04}")),
                commit: generation.map(|generation| format!("commit-{generation}")),
                eval_passed: applied,
                ..EvolveRound::default()
            }
        };
    let rows = vec![
        row("evolved", "7/8", Some("8/8"), true, Some(1)),
        row("evolved", "8/8", Some("9/9"), true, Some(2)),
        row("regressed", "9/9", Some("8/9"), false, None),
    ];
    let entries = ledger_entries_for_rounds(&rows, "repo", "base", "model", "base-commit", "run");
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].generation, Some(1));
    assert_eq!(entries[0].tag.as_deref(), Some("evolve/gen-0001"));
    assert_eq!(entries[0].commit, "commit-1");
    assert_eq!(entries[1].generation, Some(2));
    assert_eq!(entries[1].pre_score, "8/8");
    assert_eq!(entries[1].post_score.as_deref(), Some("9/9"));
    assert_eq!(entries[2].result, "regressed");
    assert!(!entries[2].applied);
    assert_eq!(entries[2].post_score.as_deref(), Some("8/9"));
}

#[test]
fn a_trailing_green_round_after_an_apply_is_not_a_second_generation() {
    let rows = vec![
        EvolveRound {
            score: "7/8".to_string(),
            post_score: Some("8/8".to_string()),
            result: "evolved".to_string(),
            applied: true,
            generation: Some(1),
            ..EvolveRound::default()
        },
        EvolveRound {
            score: "8/8".to_string(),
            result: "passed".to_string(),
            eval_passed: true,
            ..EvolveRound::default()
        },
    ];
    let entries = ledger_entries_for_rounds(&rows, "repo", "base", "model", "base-commit", "run");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].generation, Some(1));
}

#[test]
fn evolve_ledger_only_raises_the_bar_for_applied_runs_of_the_same_repo() {
    let dir = temp_dir("evolve-ledger");
    let path = dir.join("ledger.jsonl");
    let entry = |post: &str, applied: bool, repo: &str| EvolveLedgerEntry {
        recorded_at: "2026-01-01T00:00:00Z".to_string(),
        repo: repo.to_string(),
        baseline: "base.json".to_string(),
        model: "m".to_string(),
        commit: "abc".to_string(),
        pre_score: "7/8".to_string(),
        post_score: Some(post.to_string()),
        result: if applied { "evolved" } else { "proposal" }.to_string(),
        applied,
        failed_task: Some("G2".to_string()),
        friction: None,
        generation: None,
        tag: None,
        run_root: "run".to_string(),
    };
    append_ledger(&path, &entry("7/8", false, "repo-a")).expect("append proposal");
    append_ledger(&path, &entry("8/8", true, "repo-a")).expect("append applied");
    append_ledger(&path, &entry("8/8", true, "repo-b")).expect("append other repo");
    let entries = read_ledger(&path).expect("read ledger");
    assert_eq!(entries.len(), 3);
    assert_eq!(
        best_applied_score(&entries, "repo-a", "base.json", "m", 8),
        Some(8)
    );
    assert_eq!(
        best_applied_score(&entries, "repo-b", "base.json", "m", 8),
        Some(8)
    );
    assert_eq!(
        best_applied_score(&entries, "repo-c", "base.json", "m", 8),
        None
    );
    assert_eq!(
        best_applied_score(&entries, "repo-a", "other.json", "m", 8),
        None
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn evolve_ledger_refuses_a_corrupt_line_instead_of_skipping_it() {
    let dir = temp_dir("evolve-ledger-corrupt");
    let path = dir.join("ledger.jsonl");
    let entry = EvolveLedgerEntry {
        recorded_at: "2026-01-01T00:00:00Z".to_string(),
        repo: "r".to_string(),
        baseline: "base.json".to_string(),
        model: "m".to_string(),
        commit: "abc".to_string(),
        pre_score: "7/8".to_string(),
        post_score: Some("8/8".to_string()),
        result: "evolved".to_string(),
        applied: true,
        failed_task: Some("G2".to_string()),
        friction: None,
        generation: Some(1),
        tag: Some("evolve/gen-0001".to_string()),
        run_root: "run".to_string(),
    };
    append_ledger(&path, &entry).expect("valid line");
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open ledger");
    writeln!(file, "not-json").expect("corrupt line");
    let error = read_ledger(&path).expect_err("corrupt ledger must be refused");
    assert!(error.contains("line 2"), "{error}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn cycle_repair_args_start_with_the_brief_and_parse_as_repair() {
    let args = cycle_repair_args(
        Path::new("brief"),
        "G2",
        "test-model",
        Some("check.ps1"),
        false,
        false,
    );
    assert_eq!(args.first().map(String::as_str), Some("brief"));
    assert!(!args.iter().any(|arg| arg == "repair"));
    let mut err = Vec::new();
    let parsed = parse(&args, &mut err).expect("cycle repair args must parse as repair");
    assert_eq!(parsed.brief, PathBuf::from("brief"));
    assert_eq!(parsed.task.as_deref(), Some("G2"));
    assert_eq!(parsed.model, "test-model");
    assert_eq!(parsed.verify.as_deref(), Some("check.ps1"));
    assert!(!parsed.no_verify);
    assert!(!parsed.apply);
    assert!(err.is_empty());

    let args = cycle_repair_args(Path::new("brief"), "G2", "", None, true, true);
    let mut err = Vec::new();
    let parsed = parse(&args, &mut err).expect("no-verify repair args");
    assert!(parsed.verify.is_none());
    assert!(parsed.no_verify);
    assert!(parsed.apply);
    assert!(err.is_empty());
}

#[test]
fn brief_reader_includes_the_index_and_task_files_in_order() {
    let dir = temp_dir("brief");
    fs::write(
        dir.join("index.md"),
        "# run\n- [G6 attempt 1](01-G6-a1.md)\n",
    )
    .expect("index");
    fs::write(dir.join("01-G6-a1.md"), "C5: expected 42, got 41\n").expect("task");
    let text = read_brief(&dir).expect("read brief");
    assert!(text.contains("G6 attempt 1"), "{text}");
    assert!(text.contains("expected 42"), "{text}");
    assert!(
        text.find("index.md").expect("index marker")
            < text.find("01-G6-a1.md").expect("task marker"),
        "{text}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn an_oversized_brief_is_refused_instead_of_truncated() {
    let dir = temp_dir("brief-large");
    fs::write(dir.join("index.md"), "x".repeat(24_001)).expect("brief");
    let error = read_brief(&dir).expect_err("oversized brief must be refused");
    assert!(error.contains("24000"), "{error}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn task_inference_accepts_one_card_and_refuses_two() {
    assert_eq!(
        infer_task("- [G6 attempt 1](01-G6-a1.md)\n"),
        Some("G6".to_string())
    );
    assert_eq!(
        infer_task("- [G6 attempt 1](a.md)\n- [G7 attempt 1](b.md)\n"),
        None
    );
    assert_eq!(infer_task("no links here"), None);
}

#[test]
fn repair_parse_requires_a_brief_and_rejects_conflicting_verify_flags() {
    let mut out = Vec::new();
    assert!(matches!(
        parse(
            &args(&["--no-verify", "--verify", "check.ps1", "brief"]),
            &mut out
        ),
        Err(EXIT_USAGE)
    ));
    let mut out = Vec::new();
    assert!(matches!(parse(&[], &mut out), Err(EXIT_USAGE)));

    let options = parse(
        &args(&[
            "--model",
            "auto/test",
            "--task",
            "G6",
            "--verify",
            "cargo test --offline",
            "--dry-run",
            "brief",
        ]),
        &mut out,
    )
    .expect("parse");
    assert_eq!(options.task.as_deref(), Some("G6"));
    assert_eq!(options.verify.as_deref(), Some("cargo test --offline"));
    assert!(options.dry_run);
}

#[test]
fn a_worktree_can_be_created_from_a_real_repository() {
    let root = temp_dir("repo");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init"]);
    git(&["config", "user.email", "self@example.test"]);
    git(&["config", "user.name", "H Self Test"]);
    fs::write(root.join("file.txt"), "before\n").expect("file");
    git(&["add", "file.txt"]);
    git(&["commit", "-m", "base"]);
    let base = git_text(&root, &["rev-parse", "HEAD"]).expect("head");
    let worktree = root.join("repair-worktree");
    create_worktree(&root, &worktree, "haijiawe-repair-test", &base).expect("worktree");
    assert!(worktree.join("file.txt").exists());
    fs::write(worktree.join("file.txt"), "after\n").expect("edit");
    let diff = git_text(&worktree, &["diff", "--stat"]).expect("diff");
    assert!(diff.contains("file.txt"), "{diff}");
    let worktree_arg = worktree.to_string_lossy().to_string();
    git_text(&root, &["worktree", "remove", "--force", &worktree_arg]).expect("remove worktree");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn the_patch_contains_a_new_source_file_but_not_agent_scratch() {
    let root = temp_dir("patch");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init"]);
    git(&["config", "user.email", "self@example.test"]);
    git(&["config", "user.name", "H Self Test"]);
    fs::write(root.join("file.txt"), "before\n").expect("file");
    git(&["add", "file.txt"]);
    git(&["commit", "-m", "base"]);
    let base = git_text(&root, &["rev-parse", "HEAD"]).expect("head");
    let worktree = root.join("repair-worktree");
    create_worktree(&root, &worktree, "haijiawe-repair-patch", &base).expect("worktree");
    exclude_agent_scratch(&worktree).expect("exclude");
    fs::write(worktree.join("new.py"), "print('new')\n").expect("new file");
    fs::create_dir_all(worktree.join(".haijiawe").join("checkpoints")).expect("scratch dir");
    fs::write(
        worktree.join(".haijiawe").join("checkpoints").join("0.bin"),
        "x",
    )
    .expect("scratch");
    let status = git_text(&worktree, &["status", "--porcelain"]).expect("status");
    let run_root = root.join("run");
    let patch = write_patch(&run_root, &worktree, &base, &status).expect("patch");
    let body = fs::read_to_string(&patch).expect("patch body");
    assert!(body.contains("new.py"), "{body}");
    assert!(!body.contains(".haijiawe"), "{body}");
    let worktree_arg = worktree.to_string_lossy().to_string();
    git_text(&root, &["worktree", "remove", "--force", &worktree_arg]).expect("remove worktree");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn apply_commits_leftover_changes_on_top_of_a_child_commit() {
    let root = temp_dir("apply");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init"]);
    git(&["config", "user.email", "self@example.test"]);
    git(&["config", "user.name", "H Self Test"]);
    fs::write(root.join("a.txt"), "a1\n").expect("a");
    fs::write(root.join("b.txt"), "b1\n").expect("b");
    git(&["add", "a.txt", "b.txt"]);
    git(&["commit", "-m", "base"]);
    let base = git_text(&root, &["rev-parse", "HEAD"]).expect("head");
    let worktree = root.join("repair-worktree");
    create_worktree(&root, &worktree, "haijiawe-repair-apply", &base).expect("worktree");
    fs::write(worktree.join("a.txt"), "a2\n").expect("a2");
    git_text(&worktree, &["add", "a.txt"]).expect("add a");
    git_text(&worktree, &["commit", "-m", "child commit"]).expect("commit a");
    fs::write(worktree.join("b.txt"), "b2\n").expect("b2");
    apply_repair(&root, &worktree, "haijiawe-repair-apply", &base).expect("apply");
    assert_eq!(
        fs::read_to_string(root.join("a.txt")).expect("a").trim(),
        "a2"
    );
    assert_eq!(
        fs::read_to_string(root.join("b.txt")).expect("b").trim(),
        "b2"
    );
    let worktree_arg = worktree.to_string_lossy().to_string();
    git_text(&root, &["worktree", "remove", "--force", &worktree_arg]).expect("remove worktree");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn agent_checkpoints_are_excluded_from_the_repair_diff() {
    let root = temp_dir("scratch");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init"]);
    git(&["config", "user.email", "self@example.test"]);
    git(&["config", "user.name", "H Self Test"]);
    fs::write(root.join("file.txt"), "before\n").expect("file");
    git(&["add", "file.txt"]);
    git(&["commit", "-m", "base"]);
    let base = git_text(&root, &["rev-parse", "HEAD"]).expect("head");
    let worktree = root.join("repair-worktree");
    create_worktree(&root, &worktree, "haijiawe-repair-scratch", &base).expect("worktree");
    exclude_agent_scratch(&worktree).expect("exclude");
    fs::create_dir_all(worktree.join(".haijiawe").join("checkpoints")).expect("scratch dir");
    fs::write(
        worktree.join(".haijiawe").join("checkpoints").join("0.bin"),
        "x",
    )
    .expect("scratch");
    let status = git_text(&worktree, &["status", "--porcelain"]).expect("status");
    assert!(
        status.trim().is_empty(),
        "scratch leaked into status: {status}"
    );
    let worktree_arg = worktree.to_string_lossy().to_string();
    git_text(&root, &["worktree", "remove", "--force", &worktree_arg]).expect("remove worktree");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn generation_tags_skip_numbers_that_already_exist() {
    let root = temp_dir("generation-tag");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init"]);
    git(&["config", "user.email", "self@example.test"]);
    git(&["config", "user.name", "H Self Test"]);
    fs::write(root.join("a.txt"), "a1\n").expect("a");
    git(&["add", "a.txt"]);
    git(&["commit", "-m", "base"]);
    let first = create_generation_tag(&root, 1).expect("first tag");
    assert_eq!(first, "evolve/gen-0001");
    let second = create_generation_tag(&root, 1).expect("second tag");
    assert_eq!(second, "evolve/gen-0002");
    let tags = git_text(&root, &["tag", "--list", "evolve/gen-*"]).expect("tags");
    assert!(tags.contains("evolve/gen-0001"), "{tags}");
    assert!(tags.contains("evolve/gen-0002"), "{tags}");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn history_json_lists_the_ledger_without_touching_a_repository() {
    let dir = temp_dir("history-json");
    let path = dir.join("ledger.jsonl");
    let entry = EvolveLedgerEntry {
        recorded_at: "2026-01-01T00:00:00Z".to_string(),
        repo: "repo-a".to_string(),
        baseline: "base.json".to_string(),
        model: "m".to_string(),
        commit: "abc".to_string(),
        pre_score: "7/8".to_string(),
        post_score: Some("8/8".to_string()),
        result: "evolved".to_string(),
        applied: true,
        failed_task: Some("G2".to_string()),
        friction: None,
        generation: Some(1),
        tag: Some("evolve/gen-0001".to_string()),
        run_root: "run".to_string(),
    };
    append_ledger(&path, &entry).expect("append");
    let path_arg = path.display().to_string();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = history(
        &args(&["--ledger", &path_arg, "--all", "--json"]),
        &mut out,
        &mut err,
    );
    assert_eq!(code, EXIT_OK, "{}", String::from_utf8_lossy(&err));
    let doc: Value = serde_json::from_slice(&out).expect("history json");
    assert_eq!(doc["entries"].as_array().expect("entries").len(), 1);
    assert_eq!(doc["entries"][0]["tag"], "evolve/gen-0001");
    assert_eq!(doc["entries"][0]["postScore"], "8/8");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn review_reads_commits_files_and_categories_between_two_tags() {
    let root = temp_dir("review-diff");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init"]);
    git(&["config", "user.email", "review@example.test"]);
    git(&["config", "user.name", "H Review Test"]);
    fs::create_dir_all(root.join("crates").join("core").join("src")).expect("code dir");
    fs::create_dir_all(root.join("docs")).expect("docs dir");
    fs::write(
        root.join("crates").join("core").join("src").join("lib.rs"),
        "pub fn a() {}\n",
    )
    .expect("code");
    git(&["add", "-A"]);
    git(&["commit", "-m", "base"]);
    git(&["tag", "evolve/gen-0001"]);
    fs::write(
        root.join("crates").join("core").join("src").join("lib.rs"),
        "pub fn a() {}\npub fn b() {}\n",
    )
    .expect("code");
    fs::write(root.join("docs").join("note.md"), "new note\n").expect("docs");
    git(&["add", "-A"]);
    git(&["commit", "-m", "add b and the note"]);
    git(&["tag", "evolve/gen-0002"]);

    assert_eq!(
        review_refs(&root, None, None).expect("default refs"),
        ("evolve/gen-0001".to_string(), "evolve/gen-0002".to_string())
    );
    let range = "evolve/gen-0001..evolve/gen-0002";
    let commits = review_commits(&root, range).expect("commits");
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].subject, "add b and the note");
    let files = review_files(&root, range).expect("files");
    assert_eq!(files.len(), 2, "{files:?}");
    let categories = review_categories(&files);
    assert_eq!(
        categories
            .iter()
            .find(|category| category.name == "code")
            .expect("code category")
            .additions,
        1
    );
    assert_eq!(
        categories
            .iter()
            .find(|category| category.name == "docs")
            .expect("docs category")
            .files,
        1
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn review_refs_uses_an_ancestor_tag_not_the_newest_tag() {
    let root = temp_dir("review-ancestor");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init"]);
    git(&["config", "user.email", "review@example.test"]);
    git(&["config", "user.name", "H Review Test"]);
    fs::write(root.join("a.txt"), "a\n").expect("a");
    git(&["add", "a.txt"]);
    git(&["commit", "-m", "base"]);
    git(&["tag", "evolve/gen-0001"]);
    fs::write(root.join("a.txt"), "a2\n").expect("a2");
    git(&["commit", "-am", "second"]);
    git(&["tag", "evolve/gen-0002"]);
    let main = git_text(&root, &["rev-parse", "--abbrev-ref", "HEAD"]).expect("branch");
    git(&["checkout", "-b", "side", "evolve/gen-0001"]);
    fs::write(root.join("side.txt"), "side\n").expect("side");
    git(&["add", "side.txt"]);
    git(&["commit", "-m", "side"]);
    git(&["tag", "evolve/gen-0003"]);
    git(&["checkout", &main]);
    fs::write(root.join("a.txt"), "a3\n").expect("a3");
    git(&["commit", "-am", "third"]);

    assert!(
        !git_is_ancestor(&root, "evolve/gen-0003", "HEAD").expect("ancestor"),
        "the newest tag is on another branch"
    );
    assert_eq!(
        review_refs(&root, None, Some("HEAD")).expect("refs"),
        ("evolve/gen-0002".to_string(), "HEAD".to_string())
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn primary_repo_root_ignores_a_linked_worktree() {
    let root = temp_dir("primary-root");
    let worktree = temp_dir("primary-root-worktree");
    let _ = fs::remove_dir_all(&worktree);
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init"]);
    git(&["config", "user.email", "root@example.test"]);
    git(&["config", "user.name", "H Root Test"]);
    fs::write(root.join("a.txt"), "a\n").expect("a");
    git(&["add", "a.txt"]);
    git(&["commit", "-m", "base"]);
    let worktree_arg = worktree.to_string_lossy().into_owned();
    git(&["worktree", "add", &worktree_arg, "-b", "side"]);

    let expected = fs::canonicalize(&root).expect("root");
    let actual =
        fs::canonicalize(primary_repo_root_at(&worktree).expect("primary")).expect("actual");
    assert_eq!(actual, expected);
    git(&["worktree", "remove", "--force", &worktree_arg]);
    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(worktree);
}

#[test]
fn review_gate_counts_only_worse_generations() {
    let mut worse = review_generation("from", "a", "aaaaaaaaaaaaaaaa", None);
    worse.verdict = "worse".to_string();
    let mut flat = review_generation("to", "b", "bbbbbbbbbbbbbbbb", None);
    flat.verdict = "flat".to_string();
    assert_eq!(review_worse_count(&[worse, flat]), 1);
}

#[test]
fn review_verdict_respects_metric_direction() {
    let habit = |pre: &str, post: &str| EvolveLedgerEntry {
        recorded_at: "2026-01-01T00:00:00Z".to_string(),
        repo: "r".to_string(),
        baseline: "habit/v2:H3".to_string(),
        model: "m".to_string(),
        commit: "abc".to_string(),
        pre_score: pre.to_string(),
        post_score: Some(post.to_string()),
        result: "evolved".to_string(),
        applied: true,
        failed_task: None,
        friction: Some("H3".to_string()),
        generation: Some(2),
        tag: Some("evolve/gen-0002".to_string()),
        run_root: "run".to_string(),
    };
    assert_eq!(
        review_verdict(&habit("H3=14", "H3=15")).0,
        "worse",
        "a higher raw friction count is worse"
    );
    assert_eq!(review_verdict(&habit("H3=14", "H3=14")).0, "flat");
    assert_eq!(review_verdict(&habit("H3=15", "H3=14")).0, "better");

    let mut old = habit("H1=14", "H1=15");
    old.baseline = "habit:H1".to_string();
    old.friction = Some("H1".to_string());
    assert_eq!(review_verdict(&old).0, "worse");

    let mut eval = habit("7/10", "8/10");
    eval.baseline = "cards.json".to_string();
    eval.friction = None;
    assert_eq!(
        review_verdict(&eval),
        ("better".to_string(), "higher-is-better".to_string())
    );
}

#[test]
fn review_reads_a_summary_next_to_report_json() {
    let root = temp_dir("review-summary");
    fs::write(root.join("report.json"), "{}").expect("report");
    fs::write(root.join("summary.md"), "Change: one thing\n").expect("summary");
    assert_eq!(
        review_summary(&root.join("report.json")).as_deref(),
        Some("Change: one thing")
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn review_help_and_human_report_default_to_chinese() {
    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(
        review(&args(&["--help", "--lang", "zh"]), &mut out, &mut err),
        EXIT_OK
    );
    let help = String::from_utf8_lossy(&out);
    assert!(help.contains("审核只读"), "{help}");
    assert!(help.contains("--lang <zh|en>"), "{help}");

    let mut out = Vec::new();
    assert_eq!(
        review(&args(&["--help", "--lang", "en"]), &mut out, &mut err),
        EXIT_OK
    );
    let help = String::from_utf8_lossy(&out);
    assert!(help.contains("read-only"), "{help}");
    assert!(help.contains("--lang <zh|en>"), "{help}");
    assert!(help.contains("--fail-on-worse"), "{help}");
    let options = parse_review(&args(&["--fail-on-worse"]), &mut err).expect("parse");
    assert!(options.fail_on_worse);

    let mut report = ReviewReport {
        ok: true,
        worse: 0,
        fail_on_worse: false,
        repo: "repo".to_string(),
        from: "from".to_string(),
        to: "to".to_string(),
        from_commit: "aaaaaaaaaaaaaaaa".to_string(),
        to_commit: "bbbbbbbbbbbbbbbb".to_string(),
        commits: Vec::new(),
        stat: String::new(),
        files: Vec::new(),
        categories: Vec::new(),
        generations: vec![review_generation("from", "HEAD", "cccccccccccccccc", None)],
        ledger: None,
        ledger_error: None,
    };
    let mut out = Vec::new();
    render_review(&report, &mut out, ReviewLang::Zh);
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("判定"), "{text}");
    assert!(text.contains("没有标记为"), "{text}");
    let mut out = Vec::new();
    render_review(&report, &mut out, ReviewLang::En);
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("verdict"), "{text}");
    assert!(text.contains("no entry tagged"), "{text}");

    report.fail_on_worse = true;
    report.worse = 1;
    let mut out = Vec::new();
    render_review(&report, &mut out, ReviewLang::Zh);
    assert!(
        String::from_utf8_lossy(&out).contains("门禁: 失败（1 代变差）"),
        "{}",
        String::from_utf8_lossy(&out)
    );
    let mut out = Vec::new();
    render_review(&report, &mut out, ReviewLang::En);
    assert!(
        String::from_utf8_lossy(&out).contains("gate: failed (1 worse)"),
        "{}",
        String::from_utf8_lossy(&out)
    );
}

#[test]
fn review_does_not_call_a_worse_generation_evolved() {
    let mut generation = review_generation("to", "HEAD", "aaaaaaaaaaaaaaaa", None);
    generation.verdict = "worse".to_string();
    generation.result = Some("evolved".to_string());
    generation.applied = Some(true);
    let report = ReviewReport {
        ok: true,
        worse: 1,
        fail_on_worse: false,
        repo: "repo".to_string(),
        from: "from".to_string(),
        to: "to".to_string(),
        from_commit: "bbbbbbbbbbbbbbbb".to_string(),
        to_commit: "aaaaaaaaaaaaaaaa".to_string(),
        commits: Vec::new(),
        stat: String::new(),
        files: Vec::new(),
        categories: Vec::new(),
        generations: vec![generation],
        ledger: None,
        ledger_error: None,
    };
    let mut out = Vec::new();
    render_review(&report, &mut out, ReviewLang::Zh);
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("已应用（复测变差）"), "{text}");
    assert!(!text.contains("结果: 已进化"), "{text}");
}

#[test]
fn a_worktree_links_existing_web_dependencies() {
    let repo = temp_dir("deps-repo");
    let worktree = temp_dir("deps-worktree");
    let modules = repo.join("web").join("node_modules");
    fs::create_dir_all(modules.join(".bin")).expect("modules");
    fs::write(modules.join("probe.txt"), "present").expect("probe");
    fs::create_dir_all(worktree.join("web")).expect("worktree web");

    share_web_dependencies(&repo, &worktree).expect("link");

    let linked = worktree.join("web").join("node_modules").join("probe.txt");
    assert!(linked.exists(), "{}", linked.display());
    assert_eq!(fs::read_to_string(&linked).expect("read"), "present");
}

#[test]
fn habit_evolve_parses_selection_and_refuses_apply_without_a_gate() {
    let mut err = Vec::new();
    let options = parse_habit_evolve(
        &args(&[
            "--evolve",
            "--friction",
            "h3",
            "--days",
            "7",
            "--recheck",
            "--apply",
        ]),
        &mut err,
    )
    .expect("parse");
    assert_eq!(options.friction.as_deref(), Some("H3"));
    assert_eq!(options.days, Some(7));
    assert!(options.recheck);
    assert!(options.apply);
    assert!(options.tag);
    assert!(err.is_empty());

    let mut err = Vec::new();
    let code = parse_habit_evolve(&args(&["--evolve", "--apply", "--no-verify"]), &mut err)
        .expect_err("apply without a gate must be refused");
    assert_eq!(code, EXIT_USAGE);
    assert!(String::from_utf8_lossy(&err).contains("--apply needs a gate"));
}

#[test]
fn friction_metric_keeps_the_raw_count() {
    let friction = json!({"id": "H1", "count": 11, "title": "long turns"});
    assert_eq!(friction_metric(&friction), "H1=11");
}

#[test]
fn habit_gate_never_lets_a_worse_or_unknown_count_through() {
    assert_eq!(habit_gate("H1=14", "H1=15"), "worse");
    assert_eq!(habit_gate("H1=14", "H1=14"), "flat");
    assert_eq!(habit_gate("H1=14", "H1=9"), "better");
    assert_eq!(habit_gate("H1=14", ""), "unknown");
    assert_eq!(habit_gate("not-a-count", "H1=9"), "unknown");
}

#[test]
fn from_habit_prompt_asks_for_the_feature_not_the_evaluation() {
    let prompt = repair_prompt(
        Path::new("C:/worktree"),
        Path::new("C:/brief"),
        "# brief\n\nH1 long turns",
        None,
        true,
    );
    assert!(prompt.contains("not an evaluation card"));
    assert!(prompt.contains("Add a focused test"));
    assert!(prompt.contains("not the smallest patch that hides it"));
    assert!(prompt.contains("H1 long turns"));
    assert!(prompt.contains("Do not run the repository gate"));
    assert!(prompt.contains("no fixed step cap"));
    assert!(prompt.contains("after 12 steps"));
    assert!(prompt.contains("Architecture:"));
    assert!(prompt.contains("module boundary"));
}
