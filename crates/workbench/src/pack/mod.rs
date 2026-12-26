//! The pack itself: what a workbench declares, and the two pure functions that
//! turn a declaration into a tool set.
//!
//! Three decisions are load-bearing here.
//!
//! **`tools:` is required.** A pack that forgets the line would otherwise mean
//! "every tool this build has", which is how a read-only reviewer quietly becomes
//! a persona that can run commands. `tools: ["*"]` is the one explicit way to say
//! "everything", and it has to be typed.
//!
//! **The key vocabulary is closed.** An unknown key is refused, not ignored: a
//! typo of `tool:` for `tools:` would otherwise parse as a pack with no
//! restriction at all.
//!
//! **Assembly is a pure function.** [`missing_tools`] and [`effective_tools`]
//! take the available names and return names; no clock, no filesystem, no
//! registry. Two calls with the same inputs return the same bytes, which is what
//! makes "the same pack produces the same agent" testable.

use std::path::{Path, PathBuf};

use crate::error::{Error, ErrorKind, Result};
use crate::frontmatter;
use crate::fsio::{read_capped, Fs, RealFs, MAX_FILE_BYTES};
use crate::util::{describe_io, display, quote};

/// The only file name this reader treats as a pack.
///
/// Not "any `.md`": a workbench root also holds a `README.md`, and refusing a
/// whole tree because a human wrote documentation in it would be absurd.
pub const PACK_FILE: &str = "WORKBENCH.md";

/// Every `dock` value, in the order the UI lists them.
pub const DOCKS: [&str; 4] = ["none", "files", "terminal", "manuscript"];

/// Every page a workbench may put in the right-hand dock.
pub const TABS: [&str; 3] = ["files", "terminal", "manuscript"];

/// Every frontmatter key this reader accepts. Closed on purpose.
pub const KEYS: [&str; 15] = [
    "slug",
    "name",
    "description",
    "emoji",
    "dock",
    "tabs",
    "tools",
    "deny",
    "mcp",
    "search",
    "core",
    "skills",
    "experts",
    "model",
    "plugins",
];

/// How deep a root may nest before the walker refuses.
///
/// `metadata` follows symlinks, so a link back to an ancestor would otherwise
/// walk forever. The cap is a refusal, not a silent stop: a pack nobody read must
/// not look like a pack that was read.
const MAX_DEPTH: usize = 8;

/// Which page the right-hand dock opens on when a session starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Dock {
    /// No dock: the conversation owns the width until the user opens a page.
    None,
    Files,
    Terminal,
    Manuscript,
}

impl Dock {
    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Dock::None => "none",
            Dock::Files => "files",
            Dock::Terminal => "terminal",
            Dock::Manuscript => "manuscript",
        }
    }

    /// Parse a wire spelling, or `None` when it is not one.
    pub fn parse(text: &str) -> Option<Dock> {
        match text {
            "none" => Some(Dock::None),
            "files" => Some(Dock::Files),
            "terminal" => Some(Dock::Terminal),
            "manuscript" => Some(Dock::Manuscript),
            _ => None,
        }
    }
}

/// One page the dock may show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tab {
    Files,
    Terminal,
    Manuscript,
}

impl Tab {
    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Tab::Files => "files",
            Tab::Terminal => "terminal",
            Tab::Manuscript => "manuscript",
        }
    }

    /// Parse a wire spelling, or `None` when it is not one.
    pub fn parse(text: &str) -> Option<Tab> {
        match text {
            "files" => Some(Tab::Files),
            "terminal" => Some(Tab::Terminal),
            "manuscript" => Some(Tab::Manuscript),
            _ => None,
        }
    }
}

/// One validated workbench pack.
///
/// Only [`scan`] and [`builtin`] produce these, so holding one means the file
/// was read and checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workbench {
    /// Stable identity: the directory name, and what the CLI and the wire use.
    pub slug: String,
    /// Human title for the picker card.
    pub name: String,
    /// One sentence for the card; empty when the pack does not write one.
    pub description: String,
    /// One glyph for the card; empty when the pack does not write one.
    pub emoji: String,
    /// The page the dock opens on.
    pub dock: Dock,
    /// The pages this workbench allows, in file order.
    pub tabs: Vec<Tab>,
    /// The allow list. `["*"]` means every tool the build provides.
    pub tools: Vec<String>,
    /// Subtracted after the allow list. Deny wins over allow.
    pub deny: Vec<String>,
    /// MCP server names this workbench may expose. Empty means every configured
    /// server; a non-empty list narrows `mcp__<server>__<tool>` tools to those
    /// servers. The wildcard `*` is explicit "all" and cannot be mixed.
    pub mcp: Vec<String>,
    /// When true, only [`core`](Self::core) is advertised up front; the rest is
    /// loaded on demand through `tool_search`.
    pub search: bool,
    /// The tools advertised directly when [`search`](Self::search) is on.
    pub core: Vec<String>,
    /// Skill slugs this workbench asks for.
    pub skills: Vec<String>,
    /// Expert slugs this workbench asks for.
    pub experts: Vec<String>,
    /// A model override, when the pack names one.
    pub model: Option<String>,
    /// Built-in preset plugin ids composed by this pack, plus installed-plugin
    /// names it references, in declaration order.
    pub plugins: Vec<String>,
    /// The body after the fence, byte for byte. This is the system prompt.
    pub prompt: String,
    /// Where it came from, forward slashes, for diagnostics.
    pub path: String,
    /// True when it was compiled in rather than read from a root.
    pub builtin: bool,
}

impl Workbench {
    /// True when the allow list is the wildcard, i.e. no restriction.
    pub fn unrestricted(&self) -> bool {
        self.tools.iter().any(|name| name == "*")
    }

    /// The built-in plugin descriptors this pack composes, in declaration order.
    /// External plugin names are not descriptors here; the host resolves them
    /// against installed plugins, and a silently edited struct still yields only
    /// known built-ins.
    pub fn plugin_descriptors(&self) -> Vec<&'static crate::plugins::PresetPlugin> {
        self.plugins
            .iter()
            .filter_map(|id| crate::plugins::find(id))
            .collect()
    }

    /// Installed external plugin names this mode composes, in declaration order.
    ///
    /// Each name is a legal plugin name validated at parse time. Whether the
    /// plugin is actually installed is resolved by the host at turn build time;
    /// a missing one is a refusal there, not a silent omission.
    pub fn external_plugins(&self) -> Vec<&str> {
        self.plugins
            .iter()
            .map(String::as_str)
            .filter(|id| crate::plugins::find(id).is_none())
            .collect()
    }

    /// True when `id` names a built-in plugin in this pack.
    pub fn is_builtin_plugin(&self, id: &str) -> bool {
        crate::plugins::find(id).is_some()
    }

    /// The persona body plus every composed plugin's prompt section.
    pub fn full_prompt(&self) -> String {
        crate::plugins::compose_prompt(&self.prompt, &self.plugin_descriptors())
    }

    /// Whether a composed plugin requests the PTC root presentation.
    pub fn ptc_root(&self) -> bool {
        self.plugin_descriptors()
            .iter()
            .any(|plugin| plugin.mode == Some("ptc-root"))
    }

    /// Tools contributed by composed plugins. A pack that is not the wildcard
    /// allows these alongside its own `tools`; deny still subtracts afterwards.
    pub fn plugin_tools(&self) -> Vec<&'static str> {
        self.plugin_descriptors()
            .iter()
            .flat_map(|plugin| plugin.tools.iter().copied())
            .collect()
    }
}

/// The plain-data view of a pack, for a caller that serialises it.
///
/// This crate has no serialisation dependency: the HTTP layer owns the wire
/// shape, and this struct is the seam between them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub emoji: String,
    pub dock: String,
    pub tabs: Vec<String>,
    pub tools: Vec<String>,
    pub deny: Vec<String>,
    pub mcp: Vec<String>,
    pub skills: Vec<String>,
    pub experts: Vec<String>,
    pub plugins: Vec<String>,
    pub model: Option<String>,
    pub ptc_root: bool,
    pub builtin: bool,
    pub path: String,
}

/// A checked set of packs, in walk order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Set {
    items: Vec<Workbench>,
}

impl Set {
    /// The empty set: a machine that has never created a workbench root.
    pub fn empty() -> Self {
        Set { items: Vec::new() }
    }

    /// Every pack, in walk order.
    pub fn workbenches(&self) -> &[Workbench] {
        &self.items
    }

    /// Look up one pack by slug.
    pub fn get(&self, slug: &str) -> Option<&Workbench> {
        self.items.iter().find(|item| item.slug == slug)
    }

    /// How many packs there are.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// True when there are none.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The plain-data view, in the same order.
    pub fn catalog(&self) -> Vec<CatalogEntry> {
        self.items
            .iter()
            .map(|item| CatalogEntry {
                slug: item.slug.clone(),
                name: item.name.clone(),
                description: item.description.clone(),
                emoji: item.emoji.clone(),
                dock: item.dock.as_str().to_string(),
                tabs: item
                    .tabs
                    .iter()
                    .map(|tab| tab.as_str().to_string())
                    .collect(),
                tools: item.tools.clone(),
                deny: item.deny.clone(),
                mcp: item.mcp.clone(),
                skills: item.skills.clone(),
                experts: item.experts.clone(),
                plugins: item.plugins.clone(),
                model: item.model.clone(),
                ptc_root: item.ptc_root(),
                builtin: item.builtin,
                path: item.path.clone(),
            })
            .collect()
    }

    /// Overlay `other` on this set: a slug `other` defines wins, and the slugs
    /// it does not define keep this set's pack and order.
    ///
    /// This is how the built-ins stay reachable when a user writes their own.
    /// Replacing the set would mean a root holding only `coding` silently
    /// removed `general` — the slug a session falls back to — and the failure
    /// would surface as "unknown workbench" on a machine that did nothing wrong.
    /// Both sets were validated by `scan` or `builtin`, so the result needs no
    /// second check. The overlay's packs come last, in their own walk order.
    pub fn overlay(self, other: Set) -> Set {
        let mut items: Vec<Workbench> = self
            .items
            .into_iter()
            .filter(|item| other.get(&item.slug).is_none())
            .collect();
        items.extend(other.items);
        Set { items }
    }
}

/// Read every pack under `root`.
///
/// An absent root is an empty set, not an error: a machine that never created
/// the directory is a normal machine and must still start. A root that is a
/// file, or a pack that does not validate, is refused with its path.
pub fn scan(root: &Path) -> Result<Set> {
    scan_with(&RealFs, root)
}

pub(crate) fn scan_with(fs: &dyn Fs, root: &Path) -> Result<Set> {
    let meta = match fs.metadata(root) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Set::empty()),
        Err(err) => {
            return Err(Error::new(
                ErrorKind::Unreadable,
                format!("stat {}: {}", display(root), describe_io(&err)),
            ))
        }
    };
    if !meta.is_dir {
        return Err(Error::new(
            ErrorKind::Unreadable,
            format!(
                "{} is not a directory; a workbench root holds one directory per pack",
                display(root)
            ),
        ));
    }

    let mut files = Vec::new();
    walk(fs, root, 0, &mut files)?;
    files.sort();

    let mut items: Vec<Workbench> = Vec::new();
    for path in files {
        let (data, truncated) = read_capped(fs, &path)?;
        if truncated {
            return Err(Error::new(
                ErrorKind::Unreadable,
                format!(
                    "{} is larger than {MAX_FILE_BYTES} bytes; refused, not truncated, because half a prompt is a prompt nobody reviewed",
                    display(&path)
                ),
            ));
        }
        let dir_slug = path
            .parent()
            .and_then(|parent| parent.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        let pack = parse_pack(&data, &display(&path), dir_slug.as_deref(), false)?;
        if let Some(previous) = items.iter().find(|item| item.slug == pack.slug) {
            return Err(Error::new(
                ErrorKind::DuplicateSlug,
                format!(
                    "{} and {} both define slug {}; rename one directory",
                    previous.path, pack.path, pack.slug
                ),
            ));
        }
        items.push(pack);
    }
    Ok(Set { items })
}

fn walk(fs: &dyn Fs, dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::new(
            ErrorKind::Unreadable,
            format!(
                "{} nests deeper than {MAX_DEPTH} levels; refused rather than walked, because a symlink loop would never end",
                display(dir)
            ),
        ));
    }
    let mut names: Vec<String> = fs
        .read_dir(dir)
        .map_err(|err| {
            Error::new(
                ErrorKind::Unreadable,
                format!("read {}: {}", display(dir), describe_io(&err)),
            )
        })?
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    // Sorted so a duplicate-slug refusal names the same two files on every run.
    names.sort();
    for name in names {
        let path = dir.join(&name);
        let meta = match fs.metadata(&path) {
            Ok(meta) => meta,
            // A name that vanished between listing and stat is a race, not a pack.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(Error::new(
                    ErrorKind::Unreadable,
                    format!("stat {}: {}", display(&path), describe_io(&err)),
                ))
            }
        };
        if meta.is_dir {
            walk(fs, &path, depth + 1, out)?;
        } else if name == PACK_FILE {
            out.push(path);
        }
    }
    Ok(())
}

/// The built-in packs compiled into the binary, used when no root has any.
///
/// Fallible rather than panicking: these files are parsed like any other, and a
/// broken one is a build bug that must be loud at the call site, not a panic in
/// a library. The test suite asserts all four parse.
pub fn builtin() -> Result<Set> {
    const GENERAL: &str = include_str!("../../../../workbenches/general/WORKBENCH.md");
    const CHAT: &str = include_str!("../../../../workbenches/chat/WORKBENCH.md");
    const CODING: &str = include_str!("../../../../workbenches/coding/WORKBENCH.md");
    const WRITING: &str = include_str!("../../../../workbenches/writing/WORKBENCH.md");
    const PTC: &str = include_str!("../../../../workbenches/ptc/WORKBENCH.md");
    const CREATOR: &str = include_str!("../../../../workbenches/creator/WORKBENCH.md");
    let mut items = Vec::new();
    for (slug, text) in [
        ("general", GENERAL),
        ("chat", CHAT),
        ("coding", CODING),
        ("writing", WRITING),
        ("ptc", PTC),
        ("creator", CREATOR),
    ] {
        let source = format!("workbenches/{slug}/{PACK_FILE}");
        items.push(parse_pack(text.as_bytes(), &source, Some(slug), true)?);
    }
    Ok(Set { items })
}

/// The system prompt a slug contributes, verbatim, or `None` for an unknown slug.
///
/// Assembly with the operator's own system prompt is the caller's job; this
/// function only hands back the bytes the pack author wrote.
pub fn prompt_for(set: &Set, slug: &str) -> Option<String> {
    set.get(slug).map(|pack| pack.prompt.clone())
}

/// Tool names the pack asks for that this build does not provide.
///
/// Empty when the allow list is the wildcard. A `deny` entry naming an absent
/// tool is a no-op, not an error: subtracting something that is not there changes
/// nothing, and refusing it would break a pack moved between builds.
pub fn missing_tools(pack: &Workbench, available: &[String]) -> Vec<String> {
    if pack.unrestricted() {
        return Vec::new();
    }
    pack.tools
        .iter()
        .filter(|name| !available.iter().any(|have| have == *name))
        .cloned()
        .collect()
}

/// The effective tool names: allow first, then deny, in `available` order.
///
/// Tool names contributed by composed preset plugins count as allowed too.
/// A plugin's list describes what the plugin surfaces; tools this build does
/// not provide are ignored here (only the pack's own `tools` list is strict),
/// because plugins such as `jobs` cover host-dependent tools like `computer`.
///
/// Deny wins over allow, so a pack cannot re-grant what it subtracted. The order
/// is the caller's, which keeps a registry's sorted listing sorted.
/// Tool names contributed by the external plugins this mode composes that
/// actually loaded for this turn. The host computes `loaded` from the plugin
/// handshakes (empty when a mode composes only built-ins, or when an external
/// plugin failed to load).
pub fn effective_tools_with_external(
    pack: &Workbench,
    available: &[String],
    external_tools: &[String],
) -> Vec<String> {
    let plugin_tools = pack.plugin_tools();
    available
        .iter()
        .filter(|name| {
            pack.unrestricted()
                || pack.tools.iter().any(|want| want == *name)
                || plugin_tools.iter().any(|want| want == name)
                || external_tools.iter().any(|want| want == *name)
        })
        .filter(|name| !pack.deny.iter().any(|blocked| blocked == *name))
        .cloned()
        .collect()
}

pub fn effective_tools(pack: &Workbench, available: &[String]) -> Vec<String> {
    effective_tools_with_external(pack, available, &[])
}

/// `^[a-z0-9][a-z0-9-]{0,63}$`.
///
/// A slug is a directory name and a command-line argument at once: lowercase,
/// digits and dashes need no quoting in either, do not case-fold on Windows, and
/// cannot start with a dash that a shell would read as a flag.
pub fn valid_slug(slug: &str) -> bool {
    let mut chars = slug.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() || first.is_ascii_digit() => {}
        _ => return false,
    }
    if slug.len() > 64 {
        return false;
    }
    chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
}

/// A tool name: lowercase letters, digits, `_`, `-`, `/`, `.`, or the wildcard.
fn valid_tool_name(name: &str) -> bool {
    if name == "*" {
        return true;
    }
    !name.is_empty()
        && name.chars().all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '_' | '-' | '/' | '.')
        })
}

/// An MCP server name is the middle segment of `mcp__<server>__<tool>`.
///
/// Config validation only requires it to be non-empty; the pack reader is
/// narrower so a name cannot smuggle `__` into the prefix or a path separator
/// into a list. Uppercase is allowed because the operator's config may use it.
fn valid_mcp_name(name: &str) -> bool {
    if name == "*" {
        return true;
    }
    !name.is_empty()
        && !name.contains("__")
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
}

fn bad_frontmatter(source: &str, detail: String) -> Error {
    Error::new(ErrorKind::BadFrontmatter, format!("{source}: {detail}"))
}

fn required_scalar(fm: &frontmatter::Frontmatter, key: &str, source: &str) -> Result<String> {
    let value = fm.get(key).ok_or_else(|| {
        Error::new(
            ErrorKind::MissingField,
            format!("{source}: missing required key {key}; add a line {key}: ..."),
        )
    })?;
    let text = value.as_str().ok_or_else(|| {
        bad_frontmatter(
            source,
            format!("{key} must be a scalar, but it is {}", value.shape()),
        )
    })?;
    if text.trim().is_empty() {
        return Err(Error::new(
            ErrorKind::MissingField,
            format!("{source}: {key} is empty; write a value"),
        ));
    }
    Ok(text.to_string())
}

fn optional_scalar(
    fm: &frontmatter::Frontmatter,
    key: &str,
    source: &str,
) -> Result<Option<String>> {
    match fm.get(key) {
        None => Ok(None),
        Some(value) => {
            let text = value.as_str().ok_or_else(|| {
                bad_frontmatter(
                    source,
                    format!("{key} must be a scalar, but it is {}", value.shape()),
                )
            })?;
            if text.trim().is_empty() {
                Ok(None)
            } else {
                Ok(Some(text.to_string()))
            }
        }
    }
}

fn required_list(fm: &frontmatter::Frontmatter, key: &str, source: &str) -> Result<Vec<String>> {
    let value = fm.get(key).ok_or_else(|| {
        Error::new(
            ErrorKind::MissingField,
            format!(
                "{source}: missing required key {key}; write {key}: [\"*\"] for every tool, or name them"
            ),
        )
    })?;
    let items = value.as_list().ok_or_else(|| {
        bad_frontmatter(
            source,
            format!("{key} must be a list, but it is {}", value.shape()),
        )
    })?;
    Ok(items.to_vec())
}

fn optional_list(fm: &frontmatter::Frontmatter, key: &str, source: &str) -> Result<Vec<String>> {
    match fm.get(key) {
        None => Ok(Vec::new()),
        Some(value) => {
            let items = value.as_list().ok_or_else(|| {
                bad_frontmatter(
                    source,
                    format!("{key} must be a list, but it is {}", value.shape()),
                )
            })?;
            Ok(items.to_vec())
        }
    }
}

fn optional_bool(fm: &frontmatter::Frontmatter, key: &str, source: &str) -> Result<bool> {
    let Some(value) = fm.get(key) else {
        return Ok(false);
    };
    match value.as_str() {
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        Some(other) => Err(bad_frontmatter(
            source,
            format!("{key} must be true or false, but it is {other:?}"),
        )),
        None => Err(bad_frontmatter(
            source,
            format!(
                "{key} must be a scalar true/false, but it is {}",
                value.shape()
            ),
        )),
    }
}

/// Parse and validate one pack. `dir_slug` is the directory the file sits in.
pub(crate) fn parse_pack(
    data: &[u8],
    source: &str,
    dir_slug: Option<&str>,
    builtin: bool,
) -> Result<Workbench> {
    let fm = frontmatter::parse(data, source)?;

    for (key, _) in fm.fields() {
        if !KEYS.contains(&key.as_str()) {
            return Err(bad_frontmatter(
                source,
                format!(
                    "unknown key {}; the keys this reader accepts are {}",
                    quote(key),
                    KEYS.join(", ")
                ),
            ));
        }
    }

    let slug = required_scalar(&fm, "slug", source)?;
    if !valid_slug(&slug) {
        return Err(Error::new(
            ErrorKind::BadSlug,
            format!(
                "{source}: slug {} is not legal; use 1-64 lowercase letters, digits and dashes, starting with a letter or digit",
                quote(&slug)
            ),
        ));
    }
    if let Some(dir) = dir_slug {
        if dir != slug {
            return Err(Error::new(
                ErrorKind::BadSlug,
                format!(
                    "{source}: slug {} does not match its directory {}; rename one so they agree",
                    quote(&slug),
                    quote(dir)
                ),
            ));
        }
    }
    let name = required_scalar(&fm, "name", source)?;

    let tools = required_list(&fm, "tools", source)?;
    for tool in &tools {
        if !valid_tool_name(tool) {
            return Err(Error::new(
                ErrorKind::BadToolList,
                format!(
                    "{source}: tools contains {}, which is not a tool name; use lowercase letters, digits, _ - / . or the wildcard *",
                    quote(tool)
                ),
            ));
        }
    }
    if tools.iter().any(|tool| tool == "*") && tools.len() > 1 {
        return Err(Error::new(
            ErrorKind::BadToolList,
            format!(
                "{source}: tools mixes the wildcard * with named tools; write tools: [\"*\"] alone, or name every tool"
            ),
        ));
    }

    let deny = optional_list(&fm, "deny", source)?;
    for tool in &deny {
        if tool == "*" {
            return Err(Error::new(
                ErrorKind::BadToolList,
                format!(
                    "{source}: deny contains *, which would leave no tool at all; write tools: [] instead"
                ),
            ));
        }
        if !valid_tool_name(tool) {
            return Err(Error::new(
                ErrorKind::BadToolList,
                format!(
                    "{source}: deny contains {}, which is not a tool name",
                    quote(tool)
                ),
            ));
        }
    }

    let mcp = optional_list(&fm, "mcp", source)?;
    for server in &mcp {
        if server == "*" {
            continue;
        }
        if !valid_mcp_name(server) {
            return Err(Error::new(
                ErrorKind::BadToolList,
                format!(
                    "{source}: mcp contains {}, which is not a server name; use letters, digits, _ - . or the wildcard *",
                    quote(server)
                ),
            ));
        }
    }
    if mcp.iter().any(|server| server == "*") && mcp.len() > 1 {
        return Err(Error::new(
            ErrorKind::BadToolList,
            format!(
                "{source}: mcp mixes the wildcard * with server names; write mcp: [\"*\"] alone, or name every server"
            ),
        ));
    }

    let search = optional_bool(&fm, "search", source)?;
    let core = optional_list(&fm, "core", source)?;
    for tool in &core {
        if tool == "*" || tool == "batch" || !valid_tool_name(tool) {
            return Err(Error::new(
                ErrorKind::BadToolList,
                format!(
                    "{source}: core contains {}, which is not a directly advertised tool name; name concrete tools, not * or batch",
                    quote(tool)
                ),
            ));
        }
    }
    if search {
        if core.is_empty() {
            return Err(Error::new(
                ErrorKind::MissingField,
                format!(
                    "{source}: search is true but core is empty; name the tools that stay advertised every step"
                ),
            ));
        }
        if !tools.iter().any(|tool| tool == "*")
            && core
                .iter()
                .any(|want| !tools.iter().any(|have| have == want))
        {
            return Err(Error::new(
                ErrorKind::BadToolList,
                format!(
                    "{source}: core names a tool that tools does not allow; core is a subset of tools"
                ),
            ));
        }
    } else if !core.is_empty() {
        return Err(Error::new(
            ErrorKind::BadToolList,
            format!("{source}: core is set but search is false; set search: true or remove core"),
        ));
    }

    let dock_text = optional_scalar(&fm, "dock", source)?.unwrap_or_else(|| "none".to_string());
    let dock = Dock::parse(&dock_text).ok_or_else(|| {
        Error::new(
            ErrorKind::BadDock,
            format!(
                "{source}: dock {} is not a page; use one of {}",
                quote(&dock_text),
                DOCKS.join(", ")
            ),
        )
    })?;

    let tab_texts = optional_list(&fm, "tabs", source)?;
    let mut tabs: Vec<Tab> = Vec::new();
    for text in &tab_texts {
        let tab = Tab::parse(text).ok_or_else(|| {
            Error::new(
                ErrorKind::BadTabs,
                format!(
                    "{source}: tabs contains {}, which is not a page; use one of {}",
                    quote(text),
                    TABS.join(", ")
                ),
            )
        })?;
        if tabs.contains(&tab) {
            return Err(Error::new(
                ErrorKind::BadTabs,
                format!("{source}: tabs lists {} twice; keep one", quote(text)),
            ));
        }
        tabs.push(tab);
    }
    if dock != Dock::None {
        let wanted = Tab::parse(dock.as_str());
        if !tabs.iter().any(|tab| Some(*tab) == wanted) {
            return Err(Error::new(
                ErrorKind::BadTabs,
                format!(
                    "{source}: dock is {} but tabs does not include it; add it to tabs or set dock: none",
                    quote(dock.as_str())
                ),
            ));
        }
    }

    let skills = slug_list(&fm, "skills", source)?;
    let experts = slug_list(&fm, "experts", source)?;
    let plugins = optional_list(&fm, "plugins", source)?;
    let resolved_plugins = crate::plugins::resolve(&plugins, source)?;
    let wants_ptc_root = resolved_plugins
        .iter()
        .any(|plugin| plugin.mode == Some("ptc-root"));
    if wants_ptc_root {
        let allows_script = tools.iter().any(|tool| tool == "*" || tool == "run_script");
        let denies_script = deny.iter().any(|tool| tool == "run_script");
        if !allows_script || denies_script {
            return Err(Error::new(
                ErrorKind::BadToolList,
                format!(
                    "{source}: plugin ptc-root needs run_script in tools and not in deny; allow \"*\" or run_script"
                ),
            ));
        }
    }
    let model = optional_scalar(&fm, "model", source)?;
    let description = optional_scalar(&fm, "description", source)?.unwrap_or_default();
    let emoji = optional_scalar(&fm, "emoji", source)?.unwrap_or_default();

    Ok(Workbench {
        slug,
        name,
        description,
        emoji,
        dock,
        tabs,
        tools,
        deny,
        mcp,
        search,
        core,
        skills,
        experts,
        plugins,
        model,
        prompt: fm.body,
        path: source.to_string(),
        builtin,
    })
}

fn slug_list(fm: &frontmatter::Frontmatter, key: &str, source: &str) -> Result<Vec<String>> {
    let items = optional_list(fm, key, source)?;
    for item in &items {
        if !valid_slug(item) {
            return Err(Error::new(
                ErrorKind::BadSlug,
                format!(
                    "{source}: {key} contains {}, which is not a legal slug",
                    quote(item)
                ),
            ));
        }
    }
    Ok(items)
}
