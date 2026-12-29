//! Which tools say their output came from outside.
//!
//! The answer used to live in the agent crate, in a list of names kept in step
//! with the tools by hand — and it was not. It lives on the tool now, next to
//! the code that reads, so this test asks the tools themselves and makes every
//! built-in answer: a new tool cannot slip in without saying which side it is
//! on.

use h_agent_tool::builtin::{all, Options};

/// `true` means the tool hands the model something an outsider wrote.
///
/// The set that needs an option to appear — `job` (a runner), `ask_user_question`
/// (a person), `session_*` (a log), `web_*`/`browser_*` (a network client),
/// `pty`, `computer`, `lsp` — is declared where those tools are built and
/// checked again by `crates/runtime/src/wiring/tests.rs`, which wires them.
fn reads_outside(name: &str) -> Option<bool> {
    Some(match name {
        "fs_read" | "fs_grep" | "fs_apply_patch" | "read_image" | "read_media" | "read_pdf"
        | "video_understand" | "office_read" | "office_write" | "office_edit" | "office_merge"
        | "office_split" | "shell" | "data_inspect" | "data_query" | "chart" | "worktree" => true,
        "fs_write" | "fs_edit" | "fs_glob" | "todo_write" | "present" | "progress" | "verify"
        | "checkpoint" | "environment" | "repo_map" => false,
        _ => return None,
    })
}

#[test]
fn every_builtin_says_where_its_output_comes_from() {
    for tool in all(&Options::default()) {
        let name = tool.spec().name;
        let expected = reads_outside(&name).unwrap_or_else(|| {
            panic!("{name} has no declared trust; add it to the table in this test")
        });
        assert_eq!(
            tool.untrusted(),
            expected,
            "{name} declares untrusted={} but the table says {expected}",
            tool.untrusted()
        );
    }
}
