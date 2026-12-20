//! Workbench capability packs: one Markdown file per workbench, read once.
//!
//! A workbench is what a session *is*: which system prompt it carries, which
//! tools it may call, and which page the right-hand dock opens on. It is written
//! as `workbenches/<slug>/WORKBENCH.md` — frontmatter for the declarations, body
//! for the prompt — so an operator can add one without touching Rust.
//!
//! Three decisions shape this crate, and they are the same three that
//! `h-agent-experts` made for the same reason:
//!
//! 1. **Refuse, do not warn.** A pack that does not parse is an error naming the
//!    file and the fix. A warning would let a half-read pack start a session, and
//!    the half that got lost is usually the half that constrained it.
//! 2. **The body is bytes.** The prompt is returned exactly as written, CRLF and
//!    all. Normalising line endings would change what the model is told.
//! 3. **Assembly is a pure function.** [`missing_tools`] and [`effective_tools`]
//!    take names and return names. No clock, no filesystem, no registry handle, so
//!    "the same pack produces the same agent" is a test rather than a hope.
//!
//! This crate is L1 with no dependencies. It does not know what a session is, what
//! a tool registry is, or what HTTP is; it reads files and answers questions about
//! them. Filtering a real registry, and assembling the final system prompt, belong
//! to the caller that owns those things.

#![forbid(unsafe_code)]

mod pack;
mod store;
mod support;

pub(crate) use support::{error, frontmatter, fsio, util};

pub use pack::{
    builtin, effective_tools, effective_tools_with_external, missing_tools, prompt_for, scan,
    valid_slug, CatalogEntry, Dock, Set, Tab, Workbench, DOCKS, KEYS, PACK_FILE, TABS,
};
pub mod plugins;
pub use plugins::PresetPlugin;
pub use store::{default_root, remove, save, Draft};
pub use support::error::{Error, ErrorKind, Result};

/// Every refusal code this crate can produce, in enum order.
///
/// Published here so `doctor` can print the whole set without matching on the
/// enum, and so adding a variant breaks the test below until this array is
/// updated too. A code that exists but is not listed is a code nobody can look up.
pub const ERROR_CODES: [&str; 9] = [
    "missing_frontmatter",
    "bad_frontmatter",
    "missing_field",
    "bad_slug",
    "duplicate_slug",
    "bad_dock",
    "bad_tabs",
    "bad_tool_list",
    "unreadable",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_match_the_enum() {
        let kinds = [
            ErrorKind::MissingFrontmatter,
            ErrorKind::BadFrontmatter,
            ErrorKind::MissingField,
            ErrorKind::BadSlug,
            ErrorKind::DuplicateSlug,
            ErrorKind::BadDock,
            ErrorKind::BadTabs,
            ErrorKind::BadToolList,
            ErrorKind::Unreadable,
        ];
        let codes: Vec<&str> = kinds.iter().map(|kind| kind.as_str()).collect();
        assert_eq!(codes, ERROR_CODES);
    }

    #[test]
    fn an_empty_set_is_empty_and_answers_none() {
        let set = Set::empty();
        assert!(set.is_empty());
        assert_eq!(set.len(), 0);
        assert!(set.workbenches().is_empty());
        assert!(set.get("general").is_none());
        assert!(set.catalog().is_empty());
        assert_eq!(prompt_for(&set, "general"), None);
    }

    #[test]
    fn the_builtin_packs_parse_and_declare_their_docks() {
        let set = builtin().expect("the compiled-in packs must parse");
        assert_eq!(set.len(), 6);
        let slugs: Vec<&str> = set.workbenches().iter().map(|p| p.slug.as_str()).collect();
        assert_eq!(
            slugs,
            ["general", "chat", "coding", "writing", "ptc", "creator"]
        );
        assert_eq!(set.get("general").expect("general").dock, Dock::None);
        let general = set.get("general").expect("general");
        assert!(
            general.search,
            "general must load long-tail tools on demand"
        );
        for name in [
            "skill",
            "fs_read",
            "fs_write",
            "shell",
            "web_fetch",
            "data_inspect",
            "data_query",
            "chart",
        ] {
            assert!(
                general.core.iter().any(|tool| tool == name),
                "general core must carry {name}"
            );
        }
        for name in ["repo_map", "worktree", "verify", "batch"] {
            assert!(
                !general.core.iter().any(|tool| tool == name),
                "general core must not carry coding-only {name}"
            );
        }
        assert_eq!(set.get("chat").expect("chat").dock, Dock::None);
        assert!(
            set.get("chat").expect("chat").tools.is_empty(),
            "chat must not carry tools"
        );
        let ptc = set.get("ptc").expect("ptc");
        assert_eq!(ptc.name, "PTC 模式");
        assert!(ptc.ptc_root(), "the PTC preset must request root mode");
        assert!(!ptc.search, "root mode does not need tool_search catalog");
        assert!(ptc.plugins.iter().any(|id| id == "ptc-root"));
        assert_eq!(ptc.full_prompt(), ptc.prompt);
        let catalog = set.catalog();
        let ptc_entry = catalog
            .iter()
            .find(|entry| entry.slug == "ptc")
            .expect("ptc entry");
        assert!(ptc_entry.ptc_root);
        assert!(ptc_entry.plugins.iter().any(|id| id == "ptc-root"));
        let creator = set.get("creator").expect("creator");
        assert_eq!(creator.name, "创造模式");
        assert!(creator.unrestricted());
        assert!(creator.plugins.iter().any(|id| id == "plugin-dev"));
        assert!(
            creator.full_prompt().contains("插件是能力包"),
            "plugin-dev must append its authoring guidance"
        );
        assert!(
            creator.full_prompt().contains("热更新由你自己完成"),
            "creator must own plugin hot reload instead of asking the user to restart"
        );
        assert_eq!(set.get("coding").expect("coding").dock, Dock::Files);
        let coding = set.get("coding").expect("coding");
        assert!(coding.search, "coding must load long-tail tools on demand");
        assert!(coding.core.iter().any(|name| name == "fs_read"));
        assert!(coding.core.iter().any(|name| name == "shell"));
        assert!(!coding.core.iter().any(|name| name == "batch"));
        assert_eq!(set.get("writing").expect("writing").dock, Dock::Manuscript);
        let writing = set.get("writing").expect("writing");
        assert!(
            writing.search,
            "writing must keep its long-tail tool schemas behind tool_search"
        );
        assert!(
            writing.core.len() <= 10,
            "writing core must stay a small always-on set, got {:?}",
            writing.core
        );
        for name in ["fs_read", "fs_write", "fs_edit", "present"] {
            assert!(
                writing.core.iter().any(|tool| tool == name),
                "writing core must carry {name}"
            );
        }
        assert!(
            !writing
                .core
                .iter()
                .any(|name| name == "shell" || name == "worktree"),
            "writing must not promote denied tools into core"
        );
        for pack in set.workbenches() {
            assert!(pack.builtin);
            assert!(
                !pack.prompt.trim().is_empty(),
                "{} has no prompt",
                pack.slug
            );
            assert!(pack.path.starts_with("workbenches/"));
        }
    }

    #[test]
    fn prompt_for_returns_the_body_verbatim() {
        let set = builtin().expect("parse");
        let pack = set.get("general").expect("general");
        assert_eq!(prompt_for(&set, "general"), Some(pack.prompt.clone()));
        assert_eq!(prompt_for(&set, "nope"), None);
    }

    #[test]
    fn the_catalog_mirrors_the_packs() {
        let set = builtin().expect("parse");
        let catalog = set.catalog();
        assert_eq!(catalog.len(), set.len());
        for (entry, pack) in catalog.iter().zip(set.workbenches()) {
            assert_eq!(entry.slug, pack.slug);
            assert_eq!(entry.dock, pack.dock.as_str());
            assert_eq!(entry.tabs.len(), pack.tabs.len());
            assert_eq!(entry.builtin, pack.builtin);
        }
    }

    #[test]
    fn dock_and_tab_spellings_round_trip() {
        for text in DOCKS {
            let dock = Dock::parse(text).expect("known dock");
            assert_eq!(dock.as_str(), text);
        }
        for text in TABS {
            let tab = Tab::parse(text).expect("known tab");
            assert_eq!(tab.as_str(), text);
        }
        assert_eq!(Dock::parse("nope"), None);
        assert_eq!(Tab::parse("none"), None);
    }

    #[test]
    fn slug_grammar_is_what_the_docs_say() {
        assert!(valid_slug("general"));
        assert!(valid_slug("code-2"));
        assert!(valid_slug("9lives"));
        assert!(!valid_slug(""));
        assert!(!valid_slug("-lead"));
        assert!(!valid_slug("Upper"));
        assert!(!valid_slug("under_score"));
        assert!(!valid_slug("has space"));
        assert!(!valid_slug(&"a".repeat(65)));
        assert!(valid_slug(&"a".repeat(64)));
    }
}
