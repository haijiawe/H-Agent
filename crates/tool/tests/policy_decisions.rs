//! Every decision the built-in policy makes, written out.
//!
//! The rules are derived from one table of (tool, class) now, which is what
//! makes adding a tool a one-row change. The price of a table is that a class
//! edit moves several tools at once, and a moved security default is silent —
//! nothing fails, a write simply stops being asked about. So the outcome is
//! pinned here, independently of how it is produced: this file says what the
//! gate decides, the table says why.

use agent_evolution_tool::{default_rules, Call, ACTION_ALLOW, ACTION_ASK, ACTION_DENY};
use serde_json::json;

/// Sorted by name; `pairs` sorts before comparing.
const READ_ONLY: &[(&str, &str)] = &[
    ("ask_user_question", ACTION_ALLOW),
    ("browser_check", ACTION_ASK),
    ("browser_session", ACTION_ASK),
    ("computer", ACTION_DENY),
    ("environment", ACTION_ALLOW),
    ("final_answer", ACTION_ALLOW),
    ("fs_glob", ACTION_ALLOW),
    ("fs_grep", ACTION_ALLOW),
    ("fs_read", ACTION_ALLOW),
    ("goal_end", ACTION_ALLOW),
    ("lsp", ACTION_ASK),
    ("present", ACTION_ALLOW),
    ("progress", ACTION_ALLOW),
    ("pty", ACTION_DENY),
    ("read_image", ACTION_ALLOW),
    ("read_media", ACTION_ALLOW),
    ("read_pdf", ACTION_ALLOW),
    ("repo_map", ACTION_ALLOW),
    ("run_script", ACTION_ALLOW),
    ("session_find", ACTION_ALLOW),
    ("session_summary", ACTION_ALLOW),
    ("session_trace", ACTION_ALLOW),
    ("structured_output", ACTION_ALLOW),
    ("verify", ACTION_ASK),
    ("web_fetch", ACTION_ASK),
    ("web_search", ACTION_ASK),
];

const WORKSPACE_WRITE: &[(&str, &str)] = &[
    ("ask_user_question", ACTION_ALLOW),
    ("browser_check", ACTION_ASK),
    ("browser_session", ACTION_ASK),
    ("checkpoint", ACTION_ALLOW),
    ("computer", ACTION_DENY),
    ("environment", ACTION_ALLOW),
    ("final_answer", ACTION_ALLOW),
    ("fs_apply_patch", ACTION_ALLOW),
    ("fs_edit", ACTION_ALLOW),
    ("fs_glob", ACTION_ALLOW),
    ("fs_grep", ACTION_ALLOW),
    ("fs_read", ACTION_ALLOW),
    ("fs_write", ACTION_ALLOW),
    ("goal_end", ACTION_ALLOW),
    ("job", ACTION_ALLOW),
    ("lsp", ACTION_ASK),
    ("present", ACTION_ALLOW),
    ("progress", ACTION_ALLOW),
    ("pty", ACTION_DENY),
    ("read_image", ACTION_ALLOW),
    ("read_media", ACTION_ALLOW),
    ("read_pdf", ACTION_ALLOW),
    ("repo_map", ACTION_ALLOW),
    ("run_script", ACTION_ALLOW),
    ("session_find", ACTION_ALLOW),
    ("session_summary", ACTION_ALLOW),
    ("session_trace", ACTION_ALLOW),
    ("shell", ACTION_ALLOW),
    ("structured_output", ACTION_ALLOW),
    ("todo_write", ACTION_ALLOW),
    ("verify", ACTION_ALLOW),
    ("web_fetch", ACTION_ASK),
    ("web_search", ACTION_ASK),
    ("worktree", ACTION_ASK),
];

fn pairs(mode: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = default_rules(mode)
        .rules
        .iter()
        .map(|rule| (rule.tool.clone(), rule.action.clone()))
        .collect();
    out.sort();
    out
}

fn expected(table: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = table
        .iter()
        .map(|(name, action)| ((*name).to_string(), (*action).to_string()))
        .collect();
    out.sort();
    out
}

#[test]
fn read_only_decides_what_it_always_decided() {
    assert_eq!(pairs("read-only"), expected(READ_ONLY));
}

#[test]
fn workspace_write_decides_what_it_always_decided() {
    assert_eq!(pairs("workspace-write"), expected(WORKSPACE_WRITE));
}

#[test]
fn full_access_carries_no_rules_and_allows_the_fallback() {
    let rules = default_rules("full-access");
    assert!(rules.rules.is_empty());
    let text = rules.explain(&Call::new("c", "shell", json!({}), "/work"));
    assert!(text.contains("no gate"), "{text}");
}

#[test]
fn an_unknown_mode_is_read_only_with_a_note() {
    let unknown = default_rules("sandbox-ish");
    assert_eq!(pairs("sandbox-ish"), expected(READ_ONLY));
    let text = unknown.explain(&Call::new("c", "fs_write", json!({"path": "a"}), "/work"));
    assert!(
        text.contains("read-only"),
        "an unrecognised mode must fall back to read-only: {text}"
    );
}

/// The write rule's path is not cosmetic: an empty path matches nothing, and
/// the rule would then allow a call it never matched.
#[test]
fn the_write_rules_carry_the_any_path() {
    let rules = default_rules("workspace-write");
    for name in ["fs_write", "fs_edit"] {
        let rule = rules
            .rules
            .iter()
            .find(|rule| rule.tool == name)
            .unwrap_or_else(|| panic!("{name} must have a rule"));
        assert_eq!(rule.path, "**", "{name} needs a path that matches");
    }
}
