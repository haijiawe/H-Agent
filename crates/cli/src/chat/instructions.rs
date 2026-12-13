//! Project instructions that live beside the code.
//!
//! The workspace-root rule is a standing instruction: a coding agent that makes
//! the model discover it on its own is guessing. This module reads it once per
//! turn and gives the system-prompt builder a bounded block. Package-level rules
//! below the root are read when the model works in that directory, so every
//! turn does not pay for every package.
//!
//! The content is untrusted workspace text. It is capped, it never follows a
//! symlink, and a file that is not UTF-8 is skipped rather than mangled. The
//! marker names the file so a reader of `session/start` can tell where the text
//! came from.

use std::fs;
use std::io::Read;
use std::path::Path;

/// Files read in priority order. The first one present wins.
pub const CANDIDATES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
/// Hard cap on injected project instructions.
pub const MAX_BYTES: usize = 32 * 1024;
/// How deep below the workspace nested `AGENTS.md`/`CLAUDE.md` files are read.
/// Two levels covers `packages/api` and `services/billing/api` without turning
/// the system prompt into a directory walk of the whole tree.
pub const MAX_DEPTH: usize = 2;

/// One loaded file, after the cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInstructions {
    /// The file name that was read.
    pub file: &'static str,
    /// Path relative to the workspace, using `/` even on Windows. For the root
    /// file this is the file name; for a nested rule it is e.g.
    /// `packages/api/AGENTS.md`.
    pub relative: String,
    /// UTF-8 body, trimmed and capped.
    pub text: String,
    /// Whether the cap cut the body.
    pub truncated: bool,
}

/// Read the first project-instruction file under `workspace`, if any.
///
/// A symlink is skipped: following one could turn a repository file into a path
/// outside the workspace, and the system prompt is the wrong place to discover
/// that. A missing, empty, or non-UTF-8 file is `None`; the turn still runs.
pub fn load(workspace: &str) -> Option<ProjectInstructions> {
    let root = Path::new(workspace);
    for file in CANDIDATES {
        if let Some(loaded) = read_one(root, file, file) {
            return Some(loaded);
        }
    }
    None
}

fn read_one(root: &Path, file: &'static str, relative: &str) -> Option<ProjectInstructions> {
    let path = root.join(file);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(_) => return None,
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    let mut handle = match fs::File::open(&path) {
        Ok(handle) => handle,
        Err(_) => return None,
    };
    // Read one byte past the cap so a file exactly at the cap is not marked
    // truncated, and a file over it has a body to cut. The extra four bytes
    // leave room for a complete UTF-8 sequence at the boundary.
    let limit = MAX_BYTES as u64 + 4;
    handle.by_ref().take(limit).read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let truncated = meta.len() > MAX_BYTES as u64 || bytes.len() > MAX_BYTES;
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        // A prefix cut through a multi-byte character is the only expected
        // invalid case; a file that is not UTF-8 from the start is skipped.
        Err(err) if truncated && err.utf8_error().valid_up_to() > 0 => {
            String::from_utf8_lossy(err.as_bytes()).into_owned()
        }
        Err(_) => return None,
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let body = agent_evolution_core::truncate_utf8(trimmed, MAX_BYTES);
    Some(ProjectInstructions {
        file,
        relative: relative.replace('\\', "/"),
        text: body.to_string(),
        truncated: truncated || body.len() < trimmed.len(),
    })
}

/// The system-prompt block, including a greppable marker.
///
/// The system prompt carries the root rule only. Nested `AGENTS.md` files are
/// package instructions: the model reads the one for a directory when it edits
/// there, through `fs_read`. Injecting every nested rule into every request
/// spends the same tokens on a question that will never touch that package.
pub fn block(workspace: &str) -> Option<String> {
    let loaded = load(workspace)?;
    let mut out = format!(
        "\n\n<!-- project instructions:{} -->\n\n{}",
        loaded.relative, loaded.text
    );
    if loaded.truncated {
        out.push_str("\n\n[project instructions truncated at ");
        out.push_str(&MAX_BYTES.to_string());
        out.push_str(" bytes]");
    }
    Some(out)
}

/// Read the root rule and nested rules up to [`MAX_DEPTH`] directories deep.
///
/// A monorepo's `packages/api/AGENTS.md` is a standing instruction for that
/// package, but loading the root file alone silently drops it. The walk is
/// deliberately shallow and sorted: the root rule wins first, then sibling
/// directories in lexical order, and the total block is capped. A directory
/// symlink is never followed.
pub fn load_all(workspace: &str) -> Vec<ProjectInstructions> {
    let root = Path::new(workspace);
    let mut out = Vec::new();
    if let Some(loaded) = load(workspace) {
        out.push(loaded);
    }
    let mut dirs = vec![root.to_path_buf()];
    for depth in 1..=MAX_DEPTH {
        let mut next = Vec::new();
        for parent in &dirs {
            let entries = match fs::read_dir(parent) {
                Ok(entries) => entries,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let meta = match fs::symlink_metadata(&path) {
                    Ok(meta) => meta,
                    Err(_) => continue,
                };
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    continue;
                }
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if matches!(
                    name.as_ref(),
                    ".git" | "target" | "node_modules" | ".agent-evolution" | "dist" | "build"
                ) {
                    continue;
                }
                next.push(path);
            }
        }
        next.sort();
        for dir in &next {
            let relative = dir
                .strip_prefix(root)
                .unwrap_or(dir)
                .to_string_lossy()
                .replace('\\', "/");
            for file in CANDIDATES {
                let rel = format!("{relative}/{file}");
                if let Some(loaded) = read_one(dir, file, &rel) {
                    out.push(loaded);
                    break;
                }
            }
        }
        dirs = next;
        if depth == MAX_DEPTH {
            break;
        }
    }
    out
}

/// All project-instruction blocks, capped across files. The marker names each
/// file so a reader of `session/start` can tell a root rule from a package rule.
pub fn block_all(workspace: &str) -> Option<String> {
    let loaded = load_all(workspace);
    if loaded.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut remaining = MAX_BYTES;
    for item in loaded {
        if remaining == 0 {
            break;
        }
        let header = format!("\n\n<!-- project instructions:{} -->\n\n", item.relative);
        let body = agent_evolution_core::truncate_utf8(&item.text, remaining);
        if body.is_empty() {
            break;
        }
        out.push_str(&header);
        out.push_str(body);
        remaining = remaining.saturating_sub(body.len());
        if item.truncated || body.len() < item.text.len() {
            out.push_str("\n\n[project instructions truncated at ");
            out.push_str(&MAX_BYTES.to_string());
            out.push_str(" bytes]");
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch(tag: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "agent-evolution-instructions-{tag}-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn agents_md_is_read_and_marked() {
        let dir = scratch("read");
        fs::write(dir.join("AGENTS.md"), "  use tabs\nrun tests  ").expect("write");
        let block = block(&dir.to_string_lossy()).expect("block");
        assert!(block.contains("<!-- project instructions:AGENTS.md -->"));
        assert!(block.contains("use tabs\nrun tests"));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn claude_md_is_the_fallback() {
        let dir = scratch("fallback");
        fs::write(dir.join("CLAUDE.md"), "fallback rules").expect("write");
        let loaded = load(&dir.to_string_lossy()).expect("loaded");
        assert_eq!(loaded.file, "CLAUDE.md");
        assert_eq!(loaded.text, "fallback rules");
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn an_absent_or_empty_file_is_not_a_prompt() {
        let dir = scratch("absent");
        assert!(block(&dir.to_string_lossy()).is_none());
        fs::write(dir.join("AGENTS.md"), "   \n").expect("write");
        assert!(block(&dir.to_string_lossy()).is_none());
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn oversized_instructions_are_cut_and_say_so() {
        let dir = scratch("large");
        fs::write(dir.join("AGENTS.md"), "x".repeat(MAX_BYTES + 100)).expect("write");
        let loaded = load(&dir.to_string_lossy()).expect("loaded");
        assert!(loaded.truncated);
        assert!(loaded.text.len() <= MAX_BYTES);
        let block = block(&dir.to_string_lossy()).expect("block");
        assert!(block.contains("truncated at 32768 bytes"));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn an_invalid_utf8_file_is_skipped_instead_of_mangled() {
        let dir = scratch("binary");
        fs::write(dir.join("AGENTS.md"), [0xff, 0xfe, 0x00]).expect("write");
        assert!(load(&dir.to_string_lossy()).is_none());
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn a_nested_package_rule_is_loaded_with_its_relative_path() {
        let dir = scratch("nested");
        let package = dir.join("packages").join("api");
        fs::create_dir_all(&package).expect("package");
        fs::write(dir.join("AGENTS.md"), "ROOT-RULE").expect("root");
        fs::write(package.join("AGENTS.md"), "API-RULE").expect("package");
        let all = load_all(&dir.to_string_lossy());
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(all[0].relative, "AGENTS.md");
        assert_eq!(all[1].relative, "packages/api/AGENTS.md");
        assert!(all[1].text.contains("API-RULE"));
        let block = block_all(&dir.to_string_lossy()).expect("block");
        assert!(block.contains("ROOT-RULE"));
        assert!(block.contains("API-RULE"));
        assert!(block.contains("packages/api/AGENTS.md"));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn the_system_prompt_carries_project_instructions_before_memory() {
        let dir = scratch("system");
        let workspace = dir.join("project");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(
            workspace.join("AGENTS.md"),
            "PROJECT-RULE: run the gate first",
        )
        .expect("write");
        let system = crate::memory_prompt::system_with_memory(
            None,
            "base",
            &dir,
            &workspace.to_string_lossy(),
        );
        assert!(
            system.contains("<!-- project instructions:AGENTS.md -->"),
            "{system}"
        );
        assert!(
            system.contains("PROJECT-RULE: run the gate first"),
            "{system}"
        );
        assert!(
            system.find("PROJECT-RULE").unwrap() > system.find("base").unwrap(),
            "project rules should follow the caller's base prompt: {system}"
        );
        fs::remove_dir_all(&dir).expect("cleanup");
    }
}
