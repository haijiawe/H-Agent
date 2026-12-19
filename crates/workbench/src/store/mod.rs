//! Writing one workbench pack back to disk.
//!
//! The reader is the authority. This module only serialises a [`Draft`] in the
//! same closed frontmatter subset the reader accepts, then parses the bytes it
//! just wrote before returning. A save that the reader would refuse is refused
//! here instead of leaving a directory the scanner later fails on.
//!
//! The writer deliberately does not implement YAML. Scalars are quoted with the
//! first quote style the value does not contain; a value containing both quote
//! characters is refused, because this reader does not interpret escapes and
//! silently changing a name is worse than asking the operator to remove one.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{Error, ErrorKind, Result};
use crate::pack::{parse_pack, valid_slug, Dock, Tab, Workbench, PACK_FILE};
use crate::util::display;

/// The editable fields of a pack, as the settings panel sends them.
///
/// `builtin` and `path` are facts about the file, not fields an editor may set,
/// so they are absent here and filled in after the save by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub emoji: String,
    pub dock: String,
    pub tabs: Vec<String>,
    pub tools: Vec<String>,
    pub deny: Vec<String>,
    pub mcp: Vec<String>,
    pub search: bool,
    pub core: Vec<String>,
    pub skills: Vec<String>,
    pub experts: Vec<String>,
    pub plugins: Vec<String>,
    pub model: String,
    pub prompt: String,
}

impl Draft {
    /// A new pack with the smallest valid header: one wildcard tool and no
    /// prompt yet. The editor starts from this rather than from an empty form
    /// that would fail the reader on save.
    pub fn blank(slug: &str) -> Draft {
        Draft {
            slug: slug.to_string(),
            name: slug.to_string(),
            description: String::new(),
            emoji: String::new(),
            dock: "none".to_string(),
            tabs: Vec::new(),
            tools: vec!["*".to_string()],
            deny: Vec::new(),
            mcp: Vec::new(),
            search: false,
            core: Vec::new(),
            skills: Vec::new(),
            experts: Vec::new(),
            plugins: Vec::new(),
            model: String::new(),
            prompt: format!("# {slug}\n\nDescribe how this agent should behave.\n"),
        }
    }
}

/// Write `draft` under `root/<slug>/WORKBENCH.md`.
///
/// The directory is created when absent, so a first save works on a machine
/// that has never used workbenches. An existing pack is replaced atomically:
/// the bytes go to a sibling temporary file, are parsed there, and only then
/// replace the real file. A refused draft leaves the previous pack intact.
pub fn save(root: &Path, draft: &Draft) -> Result<Workbench> {
    if !valid_slug(&draft.slug) {
        return Err(Error::new(
            ErrorKind::BadSlug,
            format!(
                "workbench: slug {:?} is not legal; use 1-64 lowercase letters, digits and dashes",
                draft.slug
            ),
        ));
    }
    let text = render(draft)?;
    let source = format!("workbenches/{}/{PACK_FILE}", draft.slug);
    // Parse before touching the real file. `parse_pack` is the same function
    // the scanner uses, so a save cannot create a pack the scanner refuses.
    let mut pack = parse_pack(text.as_bytes(), &source, Some(&draft.slug), false)?;

    let dir = root.join(&draft.slug);
    fs::create_dir_all(&dir).map_err(|err| {
        Error::new(
            ErrorKind::Unreadable,
            format!("create {}: {}", display(&dir), err),
        )
    })?;
    let target = dir.join(PACK_FILE);
    let temp = dir.join(format!(".{PACK_FILE}.tmp-{}", std::process::id()));
    fs::write(&temp, text.as_bytes()).map_err(|err| {
        Error::new(
            ErrorKind::Unreadable,
            format!("write {}: {}", display(&temp), err),
        )
    })?;
    // `rename` replaces an existing file on both Unix and Windows in Rust's
    // standard library. If it fails, remove the temp so a retry is clean.
    if let Err(err) = fs::rename(&temp, &target) {
        let _ = fs::remove_file(&temp);
        return Err(Error::new(
            ErrorKind::Unreadable,
            format!(
                "replace {}: {}; the previous pack was left unchanged",
                display(&target),
                err
            ),
        ));
    }
    pack.path = display(&target);
    Ok(pack)
}

/// Delete one user pack. Built-ins have no file and are never touched.
///
/// The directory is removed only after `WORKBENCH.md` is gone and only when it
/// holds nothing else. A pack directory that also carries notes is a directory
/// the operator built, not a cache this writer may erase.
pub fn remove(root: &Path, slug: &str) -> Result<()> {
    if !valid_slug(slug) {
        return Err(Error::new(
            ErrorKind::BadSlug,
            format!("workbench: slug {:?} is not legal", slug),
        ));
    }
    let dir = root.join(slug);
    let target = dir.join(PACK_FILE);
    if !target.is_file() {
        return Err(Error::new(
            ErrorKind::Unreadable,
            format!(
                "workbench: no user pack named {:?}; built-in packs are compiled in and cannot be deleted",
                slug
            ),
        ));
    }
    let entries = fs::read_dir(&dir)
        .map_err(|err| {
            Error::new(
                ErrorKind::Unreadable,
                format!("read {}: {}", display(&dir), err),
            )
        })?
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name != PACK_FILE)
        .collect::<Vec<_>>();
    if !entries.is_empty() {
        return Err(Error::new(
            ErrorKind::Unreadable,
            format!(
                "workbench: {} also holds {}; remove those files before deleting the pack",
                display(&dir),
                entries.join(", ")
            ),
        ));
    }
    fs::remove_file(&target).map_err(|err| {
        Error::new(
            ErrorKind::Unreadable,
            format!("remove {}: {}", display(&target), err),
        )
    })?;
    let _ = fs::remove_dir(&dir);
    Ok(())
}

/// The default root when a caller has no configured one.
pub fn default_root(data_dir: &Path) -> PathBuf {
    data_dir.join("workbenches")
}

fn render(draft: &Draft) -> Result<String> {
    let dock = Dock::parse(draft.dock.trim()).ok_or_else(|| {
        Error::new(
            ErrorKind::BadDock,
            format!("workbench: dock {:?} is not a page", draft.dock),
        )
    })?;
    let tabs = draft
        .tabs
        .iter()
        .map(|text| {
            Tab::parse(text.trim())
                .map(|tab| tab.as_str().to_string())
                .ok_or_else(|| {
                    Error::new(
                        ErrorKind::BadTabs,
                        format!("workbench: tabs contains {:?}, which is not a page", text),
                    )
                })
        })
        .collect::<Result<Vec<_>>>()?;

    let mut out = String::from("---\n");
    scalar(&mut out, "slug", &draft.slug)?;
    scalar(&mut out, "name", &draft.name)?;
    scalar(&mut out, "description", &draft.description)?;
    scalar(&mut out, "emoji", &draft.emoji)?;
    scalar(&mut out, "dock", dock.as_str())?;
    flow(&mut out, "tabs", &tabs)?;
    flow(&mut out, "tools", &draft.tools)?;
    flow(&mut out, "deny", &draft.deny)?;
    flow(&mut out, "mcp", &draft.mcp)?;
    out.push_str(if draft.search {
        "search: true\n"
    } else {
        "search: false\n"
    });
    flow(&mut out, "core", &draft.core)?;
    flow(&mut out, "skills", &draft.skills)?;
    flow(&mut out, "experts", &draft.experts)?;
    if !draft.plugins.is_empty() {
        flow(&mut out, "plugins", &draft.plugins)?;
    }
    if draft.model.trim().is_empty() {
        out.push_str("model: \"\"\n");
    } else {
        scalar(&mut out, "model", draft.model.trim())?;
    }
    out.push_str("---\n");
    // The reader slices the body immediately after the closing fence's newline,
    // so writing the prompt without an extra blank line round-trips it exactly.
    out.push_str(&draft.prompt);
    Ok(out)
}

fn scalar(out: &mut String, key: &str, value: &str) -> Result<()> {
    out.push_str(key);
    out.push_str(": ");
    out.push_str(&quoted(value)?);
    out.push('\n');
    Ok(())
}

fn flow(out: &mut String, key: &str, values: &[String]) -> Result<()> {
    out.push_str(key);
    out.push_str(": [");
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&quoted(value)?);
    }
    out.push_str("]\n");
    Ok(())
}

fn quoted(value: &str) -> Result<String> {
    if value.contains('\n') || value.contains('\r') {
        return Err(Error::new(
            ErrorKind::BadFrontmatter,
            format!(
                "workbench: a frontmatter value contains a line break; keep it to one line: {:?}",
                value
            ),
        ));
    }
    if !value.contains('"') {
        return Ok(format!("\"{value}\""));
    }
    if !value.contains('\'') {
        return Ok(format!("'{value}'"));
    }
    Err(Error::new(
        ErrorKind::BadFrontmatter,
        format!(
            "workbench: a frontmatter value contains both quote characters; remove one: {:?}",
            value
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "agent-workbench-store-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create temp root");
        root
    }

    #[test]
    fn a_saved_pack_scans_back_with_the_same_fields() {
        let root = temp_root("roundtrip");
        let draft = Draft {
            slug: "reviewer".to_string(),
            name: "审阅者".to_string(),
            description: "只读 review".to_string(),
            emoji: "🔍".to_string(),
            dock: "files".to_string(),
            tabs: vec!["files".to_string()],
            tools: vec!["fs_read".to_string(), "fs_list".to_string()],
            deny: vec!["shell".to_string()],
            mcp: vec!["github".to_string()],
            search: false,
            core: Vec::new(),
            skills: vec!["review".to_string()],
            experts: Vec::new(),
            plugins: vec!["files".to_string(), "shell".to_string()],
            model: "test-model".to_string(),
            prompt: "你是审阅者。\n\n只读，不改文件。\n".to_string(),
        };
        save(&root, &draft).expect("save");
        let set = crate::scan(&root).expect("scan");
        let pack = set.get("reviewer").expect("pack");
        assert_eq!(pack.name, "审阅者");
        assert_eq!(pack.mcp, vec!["github"]);
        assert_eq!(pack.plugins, vec!["files", "shell"]);
        assert_eq!(pack.prompt, draft.prompt);
        assert_eq!(pack.dock, Dock::Files);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_refused_draft_leaves_the_previous_file_alone() {
        let root = temp_root("refuse");
        let good = Draft::blank("agent");
        save(&root, &good).expect("first save");
        let mut bad = good.clone();
        bad.tools = vec!["*".to_string(), "fs_read".to_string()];
        let err = save(&root, &bad).expect_err("mixed wildcard must fail");
        assert!(err.message().contains("wildcard"));
        let text = fs::read_to_string(root.join("agent").join(PACK_FILE)).expect("read");
        assert!(text.contains("tools: [\"*\"]"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn remove_refuses_a_directory_with_other_files() {
        let root = temp_root("remove");
        save(&root, &Draft::blank("agent")).expect("save");
        fs::write(root.join("agent").join("notes.md"), "keep me").expect("notes");
        let err = remove(&root, "agent").expect_err("must refuse");
        assert!(err.message().contains("notes.md"));
        fs::remove_file(root.join("agent").join("notes.md")).expect("remove notes");
        remove(&root, "agent").expect("remove");
        assert!(!root.join("agent").join(PACK_FILE).exists());
        let _ = fs::remove_dir_all(root);
    }
}
