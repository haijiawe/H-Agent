//! The builtin tool surface a standalone child runs with.
//!
//! A child the runner spawns in-process inherits the parent's `ToolRunner`.
//! A child that `h-agent subagent start` launches has no parent process to
//! inherit from, so it builds its own registry from `h_agent_tool::builtin` and
//! narrows it with the same [`ToolFilter`] the `subagent` tool uses. The default
//! is the read-only set: a child asked to look at a workspace can list, search
//! and read, and cannot write or execute unless the caller names those tools
//! explicitly. That keeps "give the child eyes" from silently becoming "give
//! the child a shell".

use std::path::Path;
use std::sync::Arc;

use h_agent_agent::ToolRunner;
use h_agent_tool::{builtin, Limits, Registry};

use crate::descriptor::ToolFilter;

/// What `--tools read-only` (and an omitted `--tools`) resolves to.
///
/// Every name here only reads: nothing creates, edits, deletes, executes or
/// talks to the network. `read_image` / `read_pdf` / `office_read` decode and
/// describe a file the model explicitly opened; `data_inspect` describes a
/// table and `data_query` filters, groups and aggregates it; they never list
/// the workspace on their own.
pub const READ_ONLY: &[&str] = &[
    "fs_read",
    "fs_glob",
    "fs_grep",
    "repo_map",
    "read_pdf",
    "read_image",
    "office_read",
    "data_inspect",
    "data_query",
];

/// The tool names this process can actually build from `builtin::all`.
fn builtin_options(data_dir: &Path, limits: Limits) -> builtin::Options {
    let mut options = builtin::Options::new(limits);
    options.data_dir = data_dir.to_path_buf();
    options
}

/// Every name a standalone child could be given in this process, sorted.
pub fn available_names(data_dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = builtin::all(&builtin_options(data_dir, Limits::default()))
        .iter()
        .map(|tool| tool.spec().name)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Resolve a `--tools` value into the allow-list to record on the child.
///
/// - `read-only` (or empty): [`READ_ONLY`].
/// - `none`: no tools at all (an empty allow-list, which the runner already
///   treats as "no inherited tools"; the receipt tool is separate).
/// - anything else: a comma-separated list of builtin names. A name this
///   process cannot build is an error naming what it can, because a typo that
///   silently yields a child without the tool is the failure this flag exists
///   to prevent.
pub fn allow_list(spec: &str, data_dir: &Path) -> Result<Vec<String>, String> {
    let spec = spec.trim();
    if spec.is_empty() || spec == "read-only" {
        return Ok(READ_ONLY.iter().map(|name| (*name).to_string()).collect());
    }
    if spec == "none" {
        return Ok(Vec::new());
    }
    let known = available_names(data_dir);
    let mut allow: Vec<String> = Vec::new();
    for part in spec.split(',') {
        let name = part.trim();
        if name.is_empty() {
            continue;
        }
        if !known.iter().any(|item| item == name) {
            return Err(format!(
                "unknown tool {name:?}; available here: {}",
                known.join(", ")
            ));
        }
        if !allow.iter().any(|item| item == name) {
            allow.push(name.to_string());
        }
    }
    if allow.is_empty() {
        return Err("--tools listed no tool names".to_string());
    }
    Ok(allow)
}

/// The filter recorded on the child's descriptor and applied when its registry
/// is built: an allow-list, no deny-list.
pub fn filter(allow: Vec<String>) -> ToolFilter {
    ToolFilter {
        allow: Some(allow),
        deny: None,
    }
}

/// Resolve the `tools` list an in-process parent hands to the `subagent` tool.
///
/// The list is normally tool names, but the two preset words the CLI's
/// `--tools` accepts mean the same thing here: a lone `read-only` expands to
/// [`READ_ONLY`] and a lone `none` to an empty allow-list. Without this a
/// parent that writes `["read-only"]` would be recording a tool literally named
/// `read-only`, which no registry advertises — the child would silently get no
/// tools at all. Any other list is taken verbatim, deduplicated in order.
pub fn resolve_tool_names(names: &[String]) -> Vec<String> {
    let cleaned: Vec<&str> = names
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .collect();
    if cleaned.len() == 1 {
        match cleaned[0] {
            "read-only" => return READ_ONLY.iter().map(|name| (*name).to_string()).collect(),
            "none" => return Vec::new(),
            _ => {}
        }
    }
    let mut allow: Vec<String> = Vec::new();
    for name in cleaned {
        if !allow.iter().any(|item| item == name) {
            allow.push(name.to_string());
        }
    }
    allow
}

/// A runner over every builtin tool this process can build.
///
/// The registry is deliberately built whole and then narrowed by the child's
/// [`ToolFilter`] inside `Runner::child_tools`: a resumed child carries its
/// allow-list in its own descriptor, so the resuming process must be able to
/// produce any tool the original process may have granted, not only the
/// default read-only set.
pub fn builtin_runner(workspace: &str, data_dir: &Path, limits: Limits) -> Arc<dyn ToolRunner> {
    let tools = builtin::all(&builtin_options(data_dir, limits));
    let registry = Arc::new(Registry::new(tools));
    crate::runner::standalone_runner(registry, limits, workspace.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(runner: &dyn ToolRunner) -> Vec<String> {
        let mut names: Vec<String> = runner.specs().into_iter().map(|spec| spec.name).collect();
        names.sort();
        names
    }

    #[test]
    fn the_read_only_set_is_a_subset_of_what_the_process_can_build() {
        let dir = std::env::temp_dir();
        let known = available_names(&dir);
        for name in READ_ONLY {
            assert!(
                known.iter().any(|item| item == name),
                "{name} is missing: {known:?}"
            );
        }
    }

    #[test]
    fn the_read_only_set_contains_no_writing_or_executing_tool() {
        for forbidden in [
            "fs_write",
            "fs_edit",
            "fs_apply_patch",
            "office_write",
            "office_edit",
            "office_merge",
            "office_split",
            "shell",
            "job",
            "pty",
            "computer",
            "worktree",
            "verify",
            "todo_write",
        ] {
            assert!(
                !READ_ONLY.contains(&forbidden),
                "{forbidden} must not be in the read-only set"
            );
        }
    }

    #[test]
    fn read_only_and_empty_resolve_to_the_same_list() {
        let dir = std::env::temp_dir();
        assert_eq!(allow_list("", &dir), allow_list("read-only", &dir));
        assert_eq!(
            allow_list("read-only", &dir).unwrap(),
            READ_ONLY
                .iter()
                .map(|name| (*name).to_string())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn none_is_an_empty_allow_list_not_an_error() {
        assert_eq!(
            allow_list("none", &std::env::temp_dir()).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_named_list_is_kept_in_order_and_deduplicated() {
        let dir = std::env::temp_dir();
        assert_eq!(
            allow_list("fs_read, fs_write,fs_read", &dir).unwrap(),
            vec!["fs_read".to_string(), "fs_write".to_string()]
        );
    }

    #[test]
    fn an_unknown_name_is_refused_with_the_available_ones() {
        let dir = std::env::temp_dir();
        let error = allow_list("fs_read,fs_teleport", &dir).unwrap_err();
        assert!(error.contains("fs_teleport"), "{error}");
        assert!(error.contains("fs_read"), "{error}");
    }

    #[test]
    fn the_builtin_runner_advertises_real_tools() {
        let dir = std::env::temp_dir();
        let runner = builtin_runner(".", &dir, Limits::default());
        let names = names(runner.as_ref());
        for name in READ_ONLY {
            assert!(
                names.iter().any(|item| item == name),
                "{name} missing from {names:?}"
            );
        }
    }

    #[test]
    fn a_lone_preset_word_resolves_like_the_cli_flag() {
        let read_only = resolve_tool_names(&["read-only".to_string()]);
        assert_eq!(
            read_only,
            READ_ONLY
                .iter()
                .map(|name| (*name).to_string())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            resolve_tool_names(&["none".to_string()]),
            Vec::<String>::new()
        );
        assert_eq!(
            resolve_tool_names(&[
                " fs_read ".to_string(),
                "fs_read".to_string(),
                "fs_grep".to_string()
            ]),
            vec!["fs_read".to_string(), "fs_grep".to_string()]
        );
        assert_eq!(resolve_tool_names(&[]), Vec::<String>::new());
    }
}
