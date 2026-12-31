//! Every decision the built-in policy makes, written out.
//!
//! The rules are derived from one table of (tool, class) now, which is what
//! makes adding a tool a one-row change. The price of a table is that a class
//! edit moves several tools at once, and a moved security default is silent —
//! nothing fails, a write simply stops being asked about. So the outcome is
//! pinned here, independently of how it is produced: this file says what the
//! gate decides, the table says why.

use h_agent_tool::{default_rules, Call, ACTION_ALLOW, ACTION_ASK, ACTION_DENY};
use serde_json::json;

/// Sorted by name; `pairs` sorts before comparing.
const READ_ONLY: &[(&str, &str)] = &[
    ("ask_user_question", ACTION_ALLOW),
    ("browser_check", ACTION_ASK),
    ("browser_session", ACTION_ASK),
    ("computer", ACTION_DENY),
    ("data_inspect", ACTION_ALLOW),
    ("data_query", ACTION_ALLOW),
    ("email", ACTION_ASK),
    ("environment", ACTION_ALLOW),
    ("final_answer", ACTION_ALLOW),
    ("fs_glob", ACTION_ALLOW),
    ("fs_grep", ACTION_ALLOW),
    ("fs_read", ACTION_ALLOW),
    ("goal_end", ACTION_ALLOW),
    ("lsp", ACTION_ASK),
    ("office_read", ACTION_ALLOW),
    ("present", ACTION_ALLOW),
    ("progress", ACTION_ALLOW),
    ("pty", ACTION_DENY),
    ("read_image", ACTION_ALLOW),
    ("read_media", ACTION_ALLOW),
    ("read_pdf", ACTION_ALLOW),
    ("repo_map", ACTION_ALLOW),
    ("research", ACTION_ASK),
    ("run_script", ACTION_ALLOW),
    ("session_find", ACTION_ALLOW),
    ("session_summary", ACTION_ALLOW),
    ("session_trace", ACTION_ALLOW),
    ("structured_output", ACTION_ALLOW),
    ("transcribe", ACTION_ALLOW),
    ("verify", ACTION_ASK),
    ("video_understand", ACTION_ALLOW),
    ("web_fetch", ACTION_ASK),
    ("web_search", ACTION_ASK),
];

const WORKSPACE_WRITE: &[(&str, &str)] = &[
    ("ask_user_question", ACTION_ALLOW),
    ("browser_check", ACTION_ASK),
    ("browser_session", ACTION_ASK),
    ("chart", ACTION_ALLOW),
    ("checkpoint", ACTION_ALLOW),
    ("computer", ACTION_DENY),
    ("data_inspect", ACTION_ALLOW),
    ("data_query", ACTION_ALLOW),
    ("email", ACTION_ASK),
    ("environment", ACTION_ALLOW),
    ("final_answer", ACTION_ALLOW),
    ("fs_apply_patch", ACTION_ALLOW),
    ("fs_edit", ACTION_ALLOW),
    ("fs_glob", ACTION_ALLOW),
    ("fs_grep", ACTION_ALLOW),
    ("fs_read", ACTION_ALLOW),
    ("fs_write", ACTION_ALLOW),
    ("goal_end", ACTION_ALLOW),
    ("image_gen", ACTION_ALLOW),
    ("job", ACTION_ALLOW),
    ("lsp", ACTION_ASK),
    ("office_edit", ACTION_ALLOW),
    ("office_merge", ACTION_ALLOW),
    ("office_read", ACTION_ALLOW),
    ("office_split", ACTION_ALLOW),
    ("office_write", ACTION_ALLOW),
    ("present", ACTION_ALLOW),
    ("progress", ACTION_ALLOW),
    ("pty", ACTION_DENY),
    ("read_image", ACTION_ALLOW),
    ("read_media", ACTION_ALLOW),
    ("read_pdf", ACTION_ALLOW),
    ("repo_map", ACTION_ALLOW),
    ("research", ACTION_ASK),
    ("run_script", ACTION_ALLOW),
    ("session_find", ACTION_ALLOW),
    ("session_summary", ACTION_ALLOW),
    ("session_trace", ACTION_ALLOW),
    ("shell", ACTION_ALLOW),
    ("structured_output", ACTION_ALLOW),
    ("todo_write", ACTION_ALLOW),
    ("transcribe", ACTION_ALLOW),
    ("verify", ACTION_ALLOW),
    ("video_understand", ACTION_ALLOW),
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

/// The tables above are hand-written; `builtin::all` is not.
///
/// This test is the link between three lists that must agree: the tools a
/// default build wires, the class `policy.rs` gives each one, and the decision
/// this file pins for each mode. They disagreed once — `data_inspect` was wired,
/// documented as read-only, and absent from the class table, so `read-only` and
/// `workspace-write` denied it by fallback: advertised to the model, impossible
/// to run, and nothing failed. A tool in that state looks broken rather than
/// ungated, which is why it went unnoticed.
///
/// The check derives the expected decision from the class (`action_for`) instead
/// of restating it, so a class edit that moves a decision fails here — and a
/// mode that withholds a class is allowed to be absent from its table, because
/// that absence *is* the decision.
#[test]
fn every_wired_builtin_has_a_class_and_a_pinned_decision() {
    use h_agent_tool::builtin::{all, Options};
    use h_agent_tool::{action_for, Class};
    use std::collections::BTreeMap;

    let classes: BTreeMap<&str, Class> = h_agent_tool::policy::declared()
        .iter()
        .map(|(name, class, _)| (*name, *class))
        .collect();
    let read_only: BTreeMap<&str, &str> = READ_ONLY.iter().copied().collect();
    let workspace_write: BTreeMap<&str, &str> = WORKSPACE_WRITE.iter().copied().collect();

    let mut problems: Vec<String> = Vec::new();
    for tool in all(&Options::default()) {
        let name = tool.spec().name;
        let Some(class) = classes.get(name.as_str()) else {
            problems.push(format!(
                "{name}: no class in policy.rs, so every confined mode denies every call"
            ));
            continue;
        };
        for (mode, pinned) in [
            ("read-only", &read_only),
            ("workspace-write", &workspace_write),
        ] {
            match (action_for(mode, *class), pinned.get(name.as_str())) {
                (Some(expected), Some(actual)) if expected == *actual => {}
                (Some(expected), Some(actual)) => problems.push(format!(
                    "{name} in {mode}: the table pins {actual:?}, the class {class:?} gives {expected:?}"
                )),
                (Some(expected), None) => problems.push(format!(
                    "{name} in {mode}: no pinned decision, the class {class:?} gives {expected:?}"
                )),
                (None, Some(actual)) => problems.push(format!(
                    "{name} in {mode}: the table pins {actual:?}, but the class {class:?} gets no rule there"
                )),
                // No rule and no pinned row: the fallback denies, and both
                // halves say so. That is a decision, not a gap.
                (None, None) => {}
            }
        }
    }
    assert!(
        problems.is_empty(),
        "the wired tools, the class table and the pinned decisions disagree:\n  {}",
        problems.join("\n  ")
    );
}
