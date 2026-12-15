//! The post-edit verify contract, pinned once.
//!
//! Three runners apply it — the wiring's `ExecutorRunner`, a subagent's
//! `AdaptedTool`, a team worker — and they used to each own a copy. The copies
//! had already drifted: one propagated `truncated` from the verify result, the
//! other did not. These tests say what the one implementation owes all three.

use agent_evolution_tool::{is_edit_tool, Meta, Result};

fn meta(pairs: &[(&str, serde_json::Value)]) -> Meta {
    let mut map = Meta::new();
    for (key, value) in pairs {
        map.insert((*key).to_owned(), value.clone());
    }
    map
}

#[test]
fn a_verify_that_found_no_manifest_is_recorded_as_not_run() {
    let edit = Result::ok("wrote 12 bytes");
    let verify = Result {
        output: "no manifest here\n".into(),
        meta: meta(&[("present", serde_json::Value::Bool(false))]),
        ..Result::default()
    };

    let folded = edit.clone().with_auto_verify(verify);

    assert_eq!(
        folded.output, edit.output,
        "nothing was run, so nothing is pasted"
    );
    assert_eq!(
        folded.meta.get("autoVerify"),
        Some(&serde_json::json!({"ran": false, "reason": "no environment manifest"}))
    );
}

#[test]
fn a_verify_that_ran_is_appended_under_a_marker_and_keeps_the_edit_successful() {
    let edit = Result::ok("wrote 12 bytes");
    let verify = Result {
        output: "3 passed\n".into(),
        truncated: true,
        meta: meta(&[("present", serde_json::Value::Bool(true))]),
        ..Result::default()
    };

    let folded = edit.with_auto_verify(verify);

    assert_eq!(folded.output, "wrote 12 bytes\n\n[auto verify]\n3 passed\n");
    assert!(
        !folded.is_error,
        "a failing check does not rewrite the edit"
    );
    assert!(folded.truncated, "a truncated verify is still truncated");
    assert_eq!(
        folded.meta.get("autoVerify"),
        Some(&serde_json::json!({"ran": true, "isError": false, "code": ""}))
    );
}

#[test]
fn a_verify_that_ran_but_said_nothing_adds_no_marker() {
    let edit = Result::ok("wrote 12 bytes");
    let verify = Result {
        output: "   \n".into(),
        meta: meta(&[("present", serde_json::Value::Bool(true))]),
        ..Result::default()
    };

    let folded = edit.clone().with_auto_verify(verify);

    assert_eq!(folded.output, edit.output);
    assert_eq!(
        folded.meta.get("autoVerify"),
        Some(&serde_json::json!({"ran": true, "isError": false, "code": ""}))
    );
}

#[test]
fn only_edits_count_as_edits() {
    for name in ["fs_write", "fs_edit", "fs_apply_patch"] {
        assert!(is_edit_tool(name), "{name} edits");
    }
    for name in ["fs_read", "fs_glob", "shell", "verify", "todo_write"] {
        assert!(!is_edit_tool(name), "{name} does not edit");
    }
}
