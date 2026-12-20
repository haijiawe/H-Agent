//! Resolving the workbench (capability pack) a turn runs under.
//!
//! Two questions, answered in one place so `chat`, `web` and the capability
//! panel cannot disagree about them:
//!
//! 1. **Which packs exist?** The built-ins are compiled into the binary and
//!    always reachable. The first configured root that scans non-empty overlays
//!    them by slug, so a user's own `coding` replaces the built-in one without
//!    removing `general`. A root that cannot be read is a note naming the path and
//!    the refusal: the operator wrote a pack and deserves to know it was refused,
//!    not to watch it silently disappear.
//! 2. **Which one is this session running?** The log says. `session/start` may
//!    carry `workbench`, and every `workbench/switch` after it wins over the one
//!    before, so the answer survives a restart with no second source of truth. A
//!    log that records none falls back to the process's default — the reader
//!    reports empty and the *process* decides (events-v1 §4.0.14).
//!
//! A log that exists but cannot be read is a refusal, not a fallback. Falling
//! back would hand the turn the default pack, and the default pack is the
//! unrestricted one: a session that recorded `writing` (no shell) would get its
//! shell back because its history was unreadable. That is the one direction this
//! must never fail in.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use h_agent_config::Config;
use h_agent_workbench::Set;

/// The slug a process starts with when nothing else says otherwise.
///
/// A process default, deliberately not a reader default: a log written before
/// workbenches existed reads as empty, and only the process knows what it would
/// have started.
pub const DEFAULT_SLUG: &str = "general";

/// The packs this process can offer, plus what went wrong finding them.
///
/// The set is behind a lock because the settings panel can write a pack while
/// the web host is running. A new session should be able to pick it without a
/// restart; the runner reads through [`Packs::set`] on every host build, so a
/// reload is visible to the next turn and never mutates a set a live agent is
/// already holding.
pub struct Packs {
    set: RwLock<Arc<Set>>,
    notes: RwLock<Vec<String>>,
    roots: Vec<PathBuf>,
    /// `<dataDir>/market/bundles`, when the config names a data directory.
    /// Scanned on every reload after the configured roots, because an installed
    /// workbench bundle is updated by reinstalling it and must be seen without
    /// a restart.
    market_bundles: Option<PathBuf>,
}

impl Packs {
    /// A set that never rescans. Tests and embedders that already own a `Set`
    /// use this instead of inventing a filesystem; `reload` keeps the fixed
    /// set and only reports no notes.
    pub fn fixed(set: Set) -> Packs {
        Packs {
            set: RwLock::new(Arc::new(set)),
            notes: RwLock::new(Vec::new()),
            roots: Vec::new(),
            market_bundles: None,
        }
    }

    /// The current set, cheap to clone for a caller that builds an agent.
    pub fn set(&self) -> Arc<Set> {
        Arc::clone(
            &self
                .set
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    /// Scanner notes for this process, copied so a caller can write them out
    /// without holding the lock.
    pub fn notes(&self) -> Vec<String> {
        self.notes
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// The first configured root: where a new user pack is written.
    ///
    /// `Config::workbench_roots` always has a leading default, so this is
    /// `None` only for a `Packs` built by a test with no roots.
    pub fn root(&self) -> Option<PathBuf> {
        self.roots.first().cloned()
    }

    /// Rescan the configured roots and replace the set.
    ///
    /// A failed scan keeps the previous set: an operator who saves one good pack
    /// must not lose every other pack because a neighbour in the same root has a
    /// typo. The returned notes name the failure, and the next successful scan
    /// clears them. The caller writes them to stderr or the settings response.
    pub fn reload(&self) -> Vec<String> {
        if self.roots.is_empty() {
            return Vec::new();
        }
        let (set, notes, failed) = scan_roots(&self.roots, self.market_bundles.as_deref());
        if !failed {
            *self
                .set
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::new(set);
        }
        *self
            .notes
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = notes.clone();
        notes
    }
}

/// Built-ins overlaid by the first non-empty configured root, then by any
/// workbench bundle installed under `<dataDir>/market/bundles`.
pub fn load(cfg: &Config) -> Packs {
    let roots: Vec<PathBuf> = cfg
        .workbench_roots()
        .iter()
        .map(|root| PathBuf::from(root.trim()))
        .filter(|root| !root.as_os_str().is_empty())
        .collect();
    let market_bundles = (!cfg.data_dir.trim().is_empty())
        .then(|| Path::new(&cfg.data_dir).join("market").join("bundles"));
    let (set, notes, _) = scan_roots(&roots, market_bundles.as_deref());
    Packs {
        set: RwLock::new(Arc::new(set)),
        notes: RwLock::new(notes),
        roots,
        market_bundles,
    }
}

fn scan_roots(roots: &[PathBuf], market_bundles: Option<&Path>) -> (Set, Vec<String>, bool) {
    let mut notes: Vec<String> = Vec::new();
    let mut failed = false;
    let mut set = match h_agent_workbench::builtin() {
        Ok(set) => set,
        Err(err) => {
            // Compiled-in packs can only fail if the tree itself is broken. Say
            // so rather than reporting an empty catalog, which would look like a
            // machine with no workbenches instead of a build with a bad pack.
            notes.push(format!(
                "workbench: built-in packs refused: {}",
                err.message()
            ));
            failed = true;
            Set::empty()
        }
    };
    for root in roots {
        match h_agent_workbench::scan(root) {
            Ok(found) if !found.is_empty() => {
                set = set.overlay(found);
                break;
            }
            Ok(_) => {}
            Err(err) => {
                failed = true;
                notes.push(format!("workbench: {}: {}", root.display(), err.message()));
            }
        }
    }
    // Installed workbench bundles live in `<dataDir>/market/bundles/<name>/WORKBENCH.md`
    // beside plugin and skill bundles. They overlay the built-ins and the
    // configured roots instead of joining the "first non-empty root wins" loop:
    // the operator's own directory and an installed bundle can both contribute,
    // and a reinstalled bundle replaces the pack whose slug it repeats. The
    // workbench scanner only reads `WORKBENCH.md` files, so plugin and skill
    // bundles sharing the directory are ignored.
    if let Some(bundles) = market_bundles {
        if bundles.is_dir() {
            match h_agent_workbench::scan(bundles) {
                Ok(found) if !found.is_empty() => {
                    set = set.overlay(found);
                }
                Ok(_) => {}
                Err(err) => {
                    failed = true;
                    notes.push(format!(
                        "workbench: {}: {}",
                        bundles.display(),
                        err.message()
                    ));
                }
            }
        }
    }
    (set, notes, failed)
}

/// The slug in force for the session whose log is `log`.
///
/// Reads through a short-lived [`h_agent_session::Store`] and drops it before
/// returning, because the caller may be about to append through the server's own
/// handle: two handles on one log are two seq counters.
pub fn slug_in_force(log: &Path, fallback: &str) -> h_agent_core::Result<String> {
    field_in_force(log, fallback, |snapshot| snapshot.workbench.clone())
}

/// The approval mode in force for the session whose log is `log`.
///
/// Same fold as [`slug_in_force`], and the same refusal rule: a log that exists
/// but cannot be read is an error, never a fallback to the loosest mode.
pub fn approve_in_force(log: &Path, fallback: &str) -> h_agent_core::Result<String> {
    field_in_force(log, fallback, |snapshot| snapshot.approve.clone())
}

/// The sandbox mode in force for the session whose log is `log`.
///
/// Same fold and the same refusal rule as [`approve_in_force`]: a log that
/// exists but cannot be read is an error, never a fallback to the loosest mode.
pub fn sandbox_in_force(log: &Path, fallback: &str) -> h_agent_core::Result<String> {
    field_in_force(log, fallback, |snapshot| snapshot.sandbox.clone())
}

fn field_in_force(
    log: &Path,
    fallback: &str,
    field: impl FnOnce(&h_agent_session::Snapshot) -> String,
) -> h_agent_core::Result<String> {
    if !log.exists() {
        // Nothing has been written yet, so nothing has been recorded yet.
        return Ok(fallback.to_string());
    }
    let store = h_agent_session::Store::open(log, h_agent_session::store::configured())?;
    let mut projection = h_agent_session::Projection::new();
    let read = store.read_from(1, |event| projection.apply(event));
    drop(store);
    read?;
    let value = field(&projection.into_snapshot());
    if value.is_empty() {
        Ok(fallback.to_string())
    } else {
        Ok(value)
    }
}

/// The catalog as the wire carries it.
///
/// The conversion lives here rather than in `h-agent-workbench` because that
/// crate is L1 and must not know the protocol; and rather than in the server
/// because reading packs needs a crate the server must not depend on. The prompt
/// body is deliberately absent: a browser picks a pack, it does not read the
/// instructions the model will be given.
pub fn infos(set: &Set) -> Vec<h_agent_protocol::WorkbenchInfo> {
    set.catalog()
        .into_iter()
        .map(|entry| h_agent_protocol::WorkbenchInfo {
            slug: entry.slug,
            name: entry.name,
            description: entry.description,
            emoji: entry.emoji,
            dock: entry.dock,
            tabs: entry.tabs,
            tools: entry.tools,
            deny: entry.deny,
            mcp: entry.mcp,
            skills: entry.skills,
            experts: entry.experts,
            plugins: entry.plugins,
            ptc_root: entry.ptc_root,
            model: entry.model,
            builtin: entry.builtin,
            path: entry.path,
        })
        .collect()
}

/// One pack including the prompt body, for the settings editor.
///
/// The catalog deliberately omits the prompt; the detail route is the one place
/// that hands it to a browser, and only after the editor asked for that slug.
pub fn detail(pack: &h_agent_workbench::Workbench) -> h_agent_protocol::WorkbenchDetail {
    h_agent_protocol::WorkbenchDetail {
        slug: pack.slug.clone(),
        name: pack.name.clone(),
        description: pack.description.clone(),
        emoji: pack.emoji.clone(),
        dock: pack.dock.as_str().to_string(),
        tabs: pack
            .tabs
            .iter()
            .map(|tab| tab.as_str().to_string())
            .collect(),
        tools: pack.tools.clone(),
        deny: pack.deny.clone(),
        mcp: pack.mcp.clone(),
        search: pack.search,
        core: pack.core.clone(),
        skills: pack.skills.clone(),
        experts: pack.experts.clone(),
        plugins: pack.plugins.clone(),
        plugin_details: crate::plugin_catalog::mode_plugin_details(pack, None),
        ptc_root: pack.ptc_root(),
        model: pack.model.clone().unwrap_or_default(),
        prompt: pack.prompt.clone(),
        resolved_prompt: pack.full_prompt(),
        builtin: pack.builtin,
        path: pack.path.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-packs-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    fn packs_at(root: &Path) -> Packs {
        let (set, notes, _) = scan_roots(&[root.to_path_buf()], None);
        Packs {
            set: RwLock::new(Arc::new(set)),
            notes: RwLock::new(notes),
            roots: vec![root.to_path_buf()],
            market_bundles: None,
        }
    }

    #[test]
    fn the_ptc_builtin_detail_exposes_its_plugins_and_root_mode() {
        let set = h_agent_workbench::builtin().expect("builtin");
        let pack = set.get("ptc").expect("ptc pack");
        let detail = detail(pack);
        assert!(detail.ptc_root);
        assert!(!detail.search);
        assert!(detail.plugins.iter().any(|id| id == "ptc-root"));
        assert!(
            detail.plugin_details.iter().any(|plugin| {
                plugin.id == "ptc-root" && plugin.mode.as_deref() == Some("ptc-root")
            }),
            "{:?}",
            detail.plugin_details
        );
        assert!(detail.resolved_prompt.contains("你是 H-Agent 的 PTC 模式"));
        let info = infos(&set)
            .into_iter()
            .find(|info| info.slug == "ptc")
            .expect("ptc info");
        assert!(info.ptc_root);
        assert!(info.plugins.iter().any(|id| id == "ptc-root"));
    }

    #[test]
    fn a_workbench_bundle_installed_under_market_bundles_is_offered() {
        let data = scratch("market-bundles");
        let wb_root = data.join("workbenches");
        std::fs::create_dir_all(&wb_root).expect("workbench root");
        let bundle = data.join("market").join("bundles").join("marketprobe");
        std::fs::create_dir_all(&bundle).expect("bundle dir");
        std::fs::write(
            bundle.join("WORKBENCH.md"),
            "---\nslug: marketprobe\nname: Market Probe\ntools: [\"*\"]\ndescription: from the market\n---\n\n你是探针。\n",
        )
        .expect("write installed pack");
        // Plugin and skill bundles share the directory; neither has a
        // WORKBENCH.md, so the workbench scan passes them over.
        let plugin = data.join("market").join("bundles").join("hello");
        std::fs::create_dir_all(&plugin).expect("plugin dir");
        std::fs::write(plugin.join("plugin.json"), "{}").expect("write plugin");

        let mut cfg = Config {
            data_dir: data.to_string_lossy().into_owned(),
            ..Config::default()
        };
        cfg.workbench.roots = vec![wb_root.to_string_lossy().into_owned()];
        let packs = load(&cfg);
        let product = packs
            .set()
            .get("marketprobe")
            .cloned()
            .expect("installed workbench bundle is offered");
        assert_eq!(product.description, "from the market");
        assert!(
            packs.set().get("general").is_some(),
            "builtins stay reachable"
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_failed_reload_keeps_the_last_good_set_instead_of_falling_back_to_builtins() {
        let root = scratch("reload");
        h_agent_workbench::save(&root, &h_agent_workbench::Draft::blank("custom"))
            .expect("save a valid pack");
        let packs = packs_at(&root);
        assert!(packs.set().get("custom").is_some());

        // A neighbour with an unknown key makes the whole root scan fail. The
        // valid custom pack must survive, or one typo erases every definition.
        std::fs::create_dir_all(root.join("broken")).expect("broken dir");
        std::fs::write(
            root.join("broken").join("WORKBENCH.md"),
            "---\nslug: broken\nname: Broken\ntools: []\nwat: 1\n---\n",
        )
        .expect("broken pack");
        let notes = packs.reload();
        assert!(
            notes.iter().any(|note| note.contains("unknown key")),
            "reload must name the refusal: {notes:?}"
        );
        assert!(
            packs.set().get("custom").is_some(),
            "a failed scan must keep the previous set"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
