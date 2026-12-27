//! Integration tests: what `scan` does to a real directory tree.
//!
//! Every refusal branch that a user can hit by editing a file is exercised here
//! against real bytes on disk, because a pack reader that only works on the
//! happy path is a reader that will silently start the wrong agent.

use std::fs;
use std::path::{Path, PathBuf};

use h_agent_workbench::{
    effective_tools, missing_tools, scan, Dock, ErrorKind, Set, Tab, PACK_FILE,
};

/// A throwaway root, removed on drop. Each test uses its own tag so parallel
/// tests never share a directory.
struct Temp(PathBuf);

impl Temp {
    fn new(tag: &str) -> Temp {
        let path = std::env::temp_dir().join(format!("agent-wb-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp root");
        Temp(path)
    }

    fn root(&self) -> &Path {
        &self.0
    }

    fn pack(&self, dir: &str, text: &str) {
        let path = self.0.join(dir);
        fs::create_dir_all(&path).expect("create pack dir");
        fs::write(path.join(PACK_FILE), text).expect("write pack");
    }

    fn file(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).expect("write file");
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(slug: &str) -> String {
    format!("---\nslug: {slug}\nname: Title\ntools: [\"*\"]\n---\nbody of {slug}\n")
}

fn refusal(root: &Path) -> h_agent_workbench::Error {
    scan(root).expect_err("must refuse")
}

#[test]
fn an_absent_root_is_an_empty_set() {
    let path = std::env::temp_dir().join(format!("agent-wb-absent-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    let set = scan(&path).expect("an absent root is a normal machine");
    assert!(set.is_empty());
}

#[test]
fn a_root_that_is_a_file_is_refused() {
    let temp = Temp::new("rootfile");
    let path = temp.root().join("not-a-dir");
    fs::write(&path, "x").expect("write");
    let err = refusal(&path);
    assert_eq!(err.kind(), ErrorKind::Unreadable);
    assert!(err.message().contains("is not a directory"));
}

#[test]
fn one_pack_is_read_with_its_body_verbatim() {
    let temp = Temp::new("one");
    temp.pack("general", "---\nslug: general\nname: 通用\ndescription: d\nemoji: 🧭\ndock: none\ntabs: [files, terminal]\ntools: [\"*\"]\n---\n第一行\r\n第二行\t带 tab\n");
    let set = scan(temp.root()).expect("scan");
    assert_eq!(set.len(), 1);
    let pack = set.get("general").expect("general");
    assert_eq!(pack.name, "通用");
    assert_eq!(pack.description, "d");
    assert_eq!(pack.emoji, "🧭");
    assert_eq!(pack.dock, Dock::None);
    assert_eq!(pack.tabs, [Tab::Files, Tab::Terminal]);
    assert!(pack.unrestricted());
    assert!(!pack.builtin);
    assert_eq!(pack.prompt, "第一行\r\n第二行\t带 tab\n");
    assert!(pack.path.ends_with("general/WORKBENCH.md"));
}

#[test]
fn a_readme_beside_the_packs_is_not_a_pack() {
    let temp = Temp::new("readme");
    temp.pack("general", &text("general"));
    temp.file("README.md", "# documentation, not a pack\n");
    let set = scan(temp.root()).expect("scan");
    assert_eq!(set.len(), 1);
}

#[test]
fn a_nested_pack_is_found() {
    let temp = Temp::new("nested");
    temp.pack("group/coding", &text("coding"));
    let set = scan(temp.root()).expect("scan");
    assert_eq!(set.len(), 1);
    assert!(set.get("coding").is_some());
}

#[test]
fn a_slug_that_disagrees_with_its_directory_is_refused() {
    let temp = Temp::new("mismatch");
    temp.pack("coding", &text("general"));
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::BadSlug);
    assert!(err.message().contains("does not match its directory"));
}

#[test]
fn two_directories_with_one_slug_are_refused_naming_both() {
    let temp = Temp::new("dup");
    temp.pack("a/general", &text("general"));
    temp.pack("b/general", &text("general"));
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::DuplicateSlug);
    assert!(err.message().contains("a/general/WORKBENCH.md"));
    assert!(err.message().contains("b/general/WORKBENCH.md"));
}

#[test]
fn an_unknown_key_is_refused_with_the_vocabulary() {
    let temp = Temp::new("unknownkey");
    temp.pack(
        "general",
        "---\nslug: general\nname: N\ntool: [\"*\"]\n---\n",
    );
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::BadFrontmatter);
    assert!(err.message().contains("unknown key"));
    assert!(err.message().contains("tools"));
}

#[test]
fn a_pack_without_tools_is_refused() {
    let temp = Temp::new("notools");
    temp.pack("general", "---\nslug: general\nname: N\n---\n");
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::MissingField);
    assert!(err.message().contains("missing required key tools"));
}

#[test]
fn search_requires_a_non_empty_core() {
    let temp = Temp::new("search-core");
    temp.pack(
        "coding",
        "---\nslug: coding\nname: Title\ntools: [\"*\"]\nsearch: true\n---\nbody\n",
    );
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::MissingField);
    assert!(err.message().contains("core"));
}

#[test]
fn core_without_search_is_refused() {
    let temp = Temp::new("core-search");
    temp.pack(
        "coding",
        "---\nslug: coding\nname: Title\ntools: [\"*\"]\ncore: [fs_read]\n---\nbody\n",
    );
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::BadToolList);
    assert!(err.message().contains("search"));
}

#[test]
fn tools_as_a_scalar_is_refused() {
    let temp = Temp::new("toolsscalar");
    temp.pack(
        "general",
        "---\nslug: general\nname: N\ntools: shell\n---\n",
    );
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::BadFrontmatter);
    assert!(err.message().contains("must be a list"));
}

#[test]
fn a_wildcard_mixed_with_names_is_refused() {
    let temp = Temp::new("mixwild");
    temp.pack(
        "general",
        "---\nslug: general\nname: N\ntools: [\"*\", shell]\n---\n",
    );
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::BadToolList);
    assert!(err.message().contains("mixes the wildcard"));
}

#[test]
fn denying_everything_is_refused_with_a_fix() {
    let temp = Temp::new("denyall");
    temp.pack(
        "general",
        "---\nslug: general\nname: N\ntools: [\"*\"]\ndeny: [\"*\"]\n---\n",
    );
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::BadToolList);
    assert!(err.message().contains("tools: []"));
}

#[test]
fn an_empty_allow_list_is_legal_and_means_no_tools() {
    let temp = Temp::new("allowempty");
    temp.pack("general", "---\nslug: general\nname: N\ntools: []\n---\n");
    let set = scan(temp.root()).expect("scan");
    let pack = set.get("general").expect("general");
    assert!(!pack.unrestricted());
    let available = ["shell".to_string(), "fs_read".to_string()];
    assert!(effective_tools(pack, &available).is_empty());
}

#[test]
fn an_unknown_dock_is_refused_with_the_list() {
    let temp = Temp::new("baddock");
    temp.pack(
        "general",
        "---\nslug: general\nname: N\ntools: [\"*\"]\ndock: browser\n---\n",
    );
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::BadDock);
    assert!(err.message().contains("manuscript"));
}

#[test]
fn a_dock_missing_from_tabs_is_refused() {
    let temp = Temp::new("docktabs");
    temp.pack(
        "general",
        "---\nslug: general\nname: N\ntools: [\"*\"]\ndock: files\ntabs: [terminal]\n---\n",
    );
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::BadTabs);
    assert!(err.message().contains("does not include it"));
}

#[test]
fn an_unknown_tab_is_refused() {
    let temp = Temp::new("badtab");
    temp.pack(
        "general",
        "---\nslug: general\nname: N\ntools: [\"*\"]\ntabs: [browser]\n---\n",
    );
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::BadTabs);
}

#[test]
fn a_repeated_tab_is_refused() {
    let temp = Temp::new("duptab");
    temp.pack(
        "general",
        "---\nslug: general\nname: N\ntools: [\"*\"]\ntabs: [files, files]\n---\n",
    );
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::BadTabs);
    assert!(err.message().contains("twice"));
}

#[test]
fn an_illegal_skill_slug_is_refused() {
    let temp = Temp::new("badskill");
    temp.pack(
        "general",
        "---\nslug: general\nname: N\ntools: [\"*\"]\nskills: [Not_A_Slug]\n---\n",
    );
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::BadSlug);
    assert!(err.message().contains("skills"));
}

#[test]
fn a_pack_over_the_cap_is_refused_not_truncated() {
    let temp = Temp::new("toobig");
    let mut big = String::from("---\nslug: general\nname: N\ntools: [\"*\"]\n---\n");
    big.push_str(&"x".repeat((1 << 20) + 1));
    temp.pack("general", &big);
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::Unreadable);
    assert!(err.message().contains("refused, not truncated"));
}

#[test]
fn the_packs_shipped_in_this_tree_validate() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../workbenches");
    let set = scan(&root).expect("the shipped packs must scan");
    let slugs: Vec<&str> = set.workbenches().iter().map(|p| p.slug.as_str()).collect();
    assert_eq!(
        slugs,
        ["chat", "coding", "creator", "general", "ptc", "writing"]
    );
    let ptc = set.get("ptc").expect("ptc");
    assert!(ptc.ptc_root());
    assert!(ptc.unrestricted());
    let creator = set.get("creator").expect("creator");
    assert!(creator.unrestricted());
    assert!(creator.plugins.iter().any(|id| id == "plugin-dev"));
    assert!(!creator.ptc_root());
    let general = set.get("general").expect("general");
    assert!(
        general.search,
        "general must load long-tail tools on demand"
    );
    assert!(general.core.iter().any(|name| name == "fs_read"));
    assert!(general.core.iter().any(|name| name == "web_fetch"));
    assert!(!general.core.iter().any(|name| name == "repo_map"));
    let writing = set.get("writing").expect("writing");
    assert_eq!(writing.dock, Dock::Manuscript);
    assert_eq!(writing.deny, ["shell".to_string(), "worktree".to_string()]);
}

#[test]
fn allow_then_deny_in_available_order() {
    let temp = Temp::new("select");
    temp.pack(
        "coding",
        "---\nslug: coding\nname: N\ntools: [shell, fs_read, fs_write]\ndeny: [shell]\n---\n",
    );
    let set = scan(temp.root()).expect("scan");
    let pack = set.get("coding").expect("coding");
    let available = [
        "fs_read".to_string(),
        "fs_write".to_string(),
        "shell".to_string(),
        "web_fetch".to_string(),
    ];
    assert_eq!(
        effective_tools(pack, &available),
        ["fs_read".to_string(), "fs_write".to_string()]
    );
    assert!(missing_tools(pack, &available).is_empty());
}

#[test]
fn a_named_tool_the_build_lacks_is_reported() {
    let temp = Temp::new("missing");
    temp.pack(
        "coding",
        "---\nslug: coding\nname: N\ntools: [shell, teleport]\n---\n",
    );
    let set = scan(temp.root()).expect("scan");
    let pack = set.get("coding").expect("coding");
    let available = ["shell".to_string()];
    assert_eq!(missing_tools(pack, &available), ["teleport".to_string()]);
    assert_eq!(effective_tools(pack, &available), ["shell".to_string()]);
}

#[test]
fn a_wildcard_pack_reports_nothing_missing_and_denies_still_apply() {
    let temp = Temp::new("wild");
    temp.pack(
        "general",
        "---\nslug: general\nname: N\ntools: [\"*\"]\ndeny: [shell, absent]\n---\n",
    );
    let set = scan(temp.root()).expect("scan");
    let pack = set.get("general").expect("general");
    let available = ["fs_read".to_string(), "shell".to_string()];
    assert!(missing_tools(pack, &available).is_empty());
    assert_eq!(effective_tools(pack, &available), ["fs_read".to_string()]);
}

#[test]
fn an_empty_set_answers_none_for_every_slug() {
    let set = Set::empty();
    assert!(set.get("anything").is_none());
    assert!(set.catalog().is_empty());
}

#[test]
fn an_overlay_replaces_only_the_slugs_it_defines() {
    let temp = Temp::new("overlay");
    temp.pack(
        "coding",
        "---\nslug: coding\nname: Mine\ntools: [fs_read]\n---\nmy body\n",
    );
    let user = scan(temp.root()).expect("scan");
    let set = h_agent_workbench::builtin().expect("builtin").overlay(user);
    // general, chat and writing survive: a user who writes their own coding
    // must not thereby lose the slug a session falls back to.
    assert_eq!(set.len(), 6);
    assert!(set.get("general").is_some());
    assert!(set.get("chat").is_some());
    assert!(set.get("writing").is_some());
    assert!(set.get("ptc").is_some());
    assert!(set.get("creator").is_some());
    let coding = set.get("coding").expect("coding");
    assert_eq!(coding.prompt, "my body\n");
    assert_eq!(coding.tools, ["fs_read".to_string()]);
    assert!(!coding.builtin);
    // The built-in general is still the built-in one, byte for byte.
    let general = set.get("general").expect("general");
    assert!(general.builtin);
}

#[test]
fn an_overlay_of_an_empty_set_changes_nothing() {
    let base = h_agent_workbench::builtin().expect("builtin");
    let before = base.catalog();
    let after = base.overlay(Set::empty()).catalog();
    assert_eq!(before.len(), after.len());
    for (a, b) in before.iter().zip(after.iter()) {
        assert_eq!(a.slug, b.slug);
        assert_eq!(a.path, b.path);
    }
}

#[test]
fn preset_plugins_are_validated_when_a_pack_is_read() {
    let temp = Temp::new("plugins");
    temp.pack(
        "unknown",
        "---\nslug: unknown\nname: U\ntools: [\"*\"]\nplugins: [files, Bad Plugin]\n---\n",
    );
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::BadFrontmatter);
    assert!(err.message().contains("Bad Plugin"), "{}", err.message());
    assert!(
        err.message().contains("valid plugin name"),
        "{}",
        err.message()
    );

    let temp = Temp::new("plugins-dup");
    temp.pack(
        "dup",
        "---\nslug: dup\nname: D\ntools: [\"*\"]\nplugins: [files, files]\n---\n",
    );
    let err = refusal(temp.root());
    assert!(err.message().contains("twice"), "{}", err.message());
}

#[test]
fn external_plugin_names_are_composed_and_their_tools_join_an_explicit_allow_list() {
    let temp = Temp::new("plugins-external");
    temp.pack(
        "composer",
        "---\nslug: composer\nname: C\ntools: [fs_read]\ndeny: [notes.secret]\nplugins: [files, project-notes]\n---\nbody\n",
    );
    let set = scan(temp.root()).expect("scan");
    let pack = set.get("composer").expect("composer");
    assert_eq!(pack.plugin_descriptors().len(), 1);
    assert_eq!(pack.external_plugins(), ["project-notes"]);
    let available = vec![
        "fs_read".to_string(),
        "notes.scan".to_string(),
        "notes.secret".to_string(),
        "notes.write".to_string(),
    ];
    let allowed = h_agent_workbench::effective_tools_with_external(
        pack,
        &available,
        &["notes.scan".to_string(), "notes.secret".to_string()],
    );
    assert_eq!(allowed, ["fs_read", "notes.scan"]);
    assert_eq!(
        h_agent_workbench::effective_tools(pack, &available),
        ["fs_read"]
    );
}

#[test]
fn plugin_tools_join_an_explicit_allow_list_and_deny_still_wins() {
    let temp = Temp::new("plugins-policy");
    temp.pack(
        "composer",
        "---\nslug: composer\nname: C\ntools: [fs_read]\ndeny: [shell]\nplugins: [files, shell]\n---\nbody\n",
    );
    let set = scan(temp.root()).expect("scan");
    let pack = set.get("composer").expect("composer");
    let available = [
        "fs_read".to_string(),
        "fs_write".to_string(),
        "shell".to_string(),
        "computer".to_string(),
    ];
    assert_eq!(
        effective_tools(pack, &available),
        ["fs_read".to_string(), "fs_write".to_string()]
    );
    assert!(
        missing_tools(pack, &available).is_empty(),
        "plugin tools must not be strict like the pack's own tools list"
    );
}

#[test]
fn a_ptc_root_pack_must_allow_run_script() {
    let temp = Temp::new("plugins-ptc-denied");
    temp.pack(
        "ptc",
        "---\nslug: ptc\nname: P\ntools: [fs_read]\nplugins: [ptc-root]\n---\n",
    );
    let err = refusal(temp.root());
    assert_eq!(err.kind(), ErrorKind::BadToolList);
    assert!(err.message().contains("run_script"), "{}", err.message());

    let temp = Temp::new("plugins-ptc-ok");
    temp.pack(
        "ptc",
        "---\nslug: ptc\nname: P\ntools: [run_script, fs_read]\nplugins: [files, ptc-root]\n---\nbody\n",
    );
    let set = scan(temp.root()).expect("scan");
    let pack = set.get("ptc").expect("ptc");
    assert!(pack.ptc_root());
    assert_eq!(pack.plugins, ["files", "ptc-root"]);
    assert_eq!(pack.plugin_descriptors().len(), 2);
    assert_eq!(pack.full_prompt(), "body\n");
}

#[test]
fn research_and_finance_templates_compose_existing_tools_without_loop_changes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/workbenches");
    let set = scan(&root).expect("the example templates must scan");
    let slugs: Vec<&str> = set.workbenches().iter().map(|p| p.slug.as_str()).collect();
    assert_eq!(slugs, ["finance", "research"]);

    let available: Vec<String> = [
        "skill",
        "fs_read",
        "fs_glob",
        "fs_grep",
        "fs_write",
        "fs_edit",
        "fs_apply_patch",
        "web_search",
        "web_fetch",
        "research",
        "read_pdf",
        "read_image",
        "data_inspect",
        "data_query",
        "chart",
        "todo_write",
        "progress",
        "ask_user_question",
        "present",
        "shell",
        "worktree",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();

    let research = set.get("research").expect("research");
    assert!(missing_tools(research, &available).is_empty());
    let allowed = effective_tools(research, &available);
    assert!(allowed.iter().any(|name| name == "web_search"));
    assert!(allowed.iter().any(|name| name == "present"));
    // A denied tool has no entry in the effective list, so an attempted
    // forbidden call cannot be dispatched: count is zero.
    let denied_calls = ["shell", "worktree", "fs_write", "fs_edit"]
        .iter()
        .filter(|name| allowed.iter().any(|tool| tool == *name))
        .count();
    assert_eq!(denied_calls, 0);

    let finance = set.get("finance").expect("finance");
    assert!(missing_tools(finance, &available).is_empty());
    let allowed = effective_tools(finance, &available);
    assert!(allowed.iter().any(|name| name == "data_query"));
    assert!(allowed.iter().any(|name| name == "chart"));
    assert!(allowed.iter().any(|name| name == "present"));
    let denied_calls = ["shell", "worktree"]
        .iter()
        .filter(|name| allowed.iter().any(|tool| tool == *name))
        .count();
    assert_eq!(denied_calls, 0);

    // A tool the build lacks is reported by name rather than silently left out.
    let partial = ["fs_read".to_string(), "present".to_string()];
    let missing = missing_tools(research, &partial);
    assert!(missing.contains(&"web_search".to_string()), "{missing:?}");
    assert_eq!(effective_tools(research, &partial), ["fs_read", "present"]);

    // A new workbench is data only: create the pack and scan it, no code path.
    let temp = Temp::new("template-only");
    temp.pack(
        "synthesis",
        "---\nslug: synthesis\nname: S\ntools: [fs_read, present]\ndeny: [shell]\n---\nbody\n",
    );
    let added = scan(temp.root()).expect("scan a new pack");
    let pack = added.get("synthesis").expect("new slug is live");
    assert_eq!(
        effective_tools(pack, &available),
        ["fs_read".to_string(), "present".to_string()]
    );
}
