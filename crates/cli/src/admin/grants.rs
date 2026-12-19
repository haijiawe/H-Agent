//! What a sandboxed tool process is allowed to touch outside its workspace, and
//! whether it may use the network.
//!
//! * Windows prefers AppContainer: package SID ACEs confine **reads and writes**
//!   to the workspace plus the named grants, and `allow_net` adds the
//!   `internetClient` capability. `sandboxAccess.read` is therefore a real read
//!   grant there. Hosts without AppContainer fall back to a write-restricted
//!   token: only writes are intersected, and reads/sockets stay open, so the read
//!   set is a no-op on that fallback.
//! * The set that matters on every Windows path is `sandboxAccess.write`:
//!   `%TEMP%` is the one directory tools genuinely need to write. The fallback
//!   maps it to a per-run scratch directory under `%LOCALAPPDATA%` rather than
//!   rewriting the shared `%TEMP%` root, whose inherited AppContainer ACEs reject
//!   Low tokens; AppContainer uses its own package `AC\Temp`.
//! * Network access travels with the paths so one call answers all of it:
//!   [`Grants`]. Splitting it into two calls would let a caller set the paths
//!   and forget the switch, which is the bug this file exists to avoid.
//!
//! Paths that do not exist are dropped rather than refused (see `resolve.rs`): the
//! lists below name what a *typical* machine has, and a machine without `.npmrc` must
//! not be a machine where the sandbox refuses to start.

use std::path::{Path, PathBuf};

use h_agent_config::Config;

/// Read grants for the platforms that deny reads by default.
///
/// Deliberately a list of tool-owned paths rather than the whole home directory: the
/// point is to let tools find their configuration, not to hand a model access to
/// every credential on the machine. `~/.ssh` is a directory, and nothing here grants
/// it.
const READ_CANDIDATES: &[&str] = &[
    // git
    ".gitconfig",
    ".gitignore_global",
    ".gitmodules",
    // rust
    ".cargo",
    ".rustup",
    // node
    ".npmrc",
    ".npm",
    "AppData/Roaming/npm",
    "AppData/Roaming/npm-cache",
    // python
    ".python_history",
    "AppData/Roaming/pip",
    "AppData/Local/pip",
    // generic
    ".config",
];

/// Write grants. `%TEMP%` is the one directory tools genuinely need to write: an
/// editor, a linker and a package manager all put scratch files there, and none of
/// them ask first.
const WRITE_CANDIDATES: &[&str] = &["tmp"];

/// Default read grants are conveniences, not promises. A directory with hundreds
/// of thousands of files costs Windows minutes to propagate one inheritable ACE
/// (measured: 284,063 files in `~/.rustup`), and the shell call times out before
/// the command even starts. Defaults therefore skip a tree larger than this; an
/// explicit `sandboxAccess.read` entry is always granted, because the operator
/// asked for that cost by name.
const MAX_DEFAULT_READ_ENTRIES: usize = 5_000;

/// Everything one sandboxed execution gets from the config.
///
/// One struct rather than three return values: the three answer one question ("what
/// may this child touch") and a caller that had to remember a third name to set
/// `Spec::allow_net` would eventually forget it, leaving a switch that never moves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grants {
    /// Absolute paths the child may read outside its workspace.
    pub read: Vec<String>,
    /// Absolute paths the child may write outside its workspace.
    pub write: Vec<String>,
    /// Whether the child may use the network. Travels with the paths so the
    /// sandbox spec can be filled from one source.
    pub allow_net: bool,
    /// cgroup v2 memory ceiling in MB, `Some(0)` means explicitly uncapped.
    pub memory_max_mb: Option<u64>,
    /// cgroup v2 pids ceiling, `Some(0)` means explicitly uncapped.
    pub pids_max: Option<u32>,
    /// cgroup v2 CPU ceiling in `"quota period"` form.
    pub cpu_max: Option<String>,
    /// Hosts reachable through the sandbox's allowlisting proxy.
    pub net_allowlist: Vec<String>,
}

/// Resolve the effective grants for this configuration and host.
///
/// Both lists are absolute and possibly empty. `allow_net` comes from
/// [`Config::sandbox_allow_net`], which is `false` unless the file says `true`.
pub fn effective(cfg: &Config) -> Grants {
    effective_with_home(cfg, home_dir())
}

/// Same as [`effective`], with the home directory named by the caller.
///
/// Tests use a temporary home so the default read-grant scan never depends on
/// which files happen to live on a developer or CI machine, nor on whether a
/// cold directory walk crosses its time budget.
fn effective_with_home(cfg: &Config, home: Option<PathBuf>) -> Grants {
    let read = match &cfg.sandbox_access.read {
        Some(explicit) => expand_all(explicit, home.as_deref()),
        None => candidates(home.as_deref(), READ_CANDIDATES)
            .into_iter()
            .filter(|path| {
                let cheap = default_read_is_cheap(Path::new(path), MAX_DEFAULT_READ_ENTRIES);
                if !cheap {
                    eprintln!(
                        "h-agent: sandbox: skipping default read grant {path}: more than \
                         {MAX_DEFAULT_READ_ENTRIES} entries; add it to sandboxAccess.read to \
                         grant it explicitly"
                    );
                }
                cheap
            })
            .collect(),
    };
    let write = match &cfg.sandbox_access.write {
        Some(explicit) => expand_all(explicit, home.as_deref()),
        None => candidates(home.as_deref(), WRITE_CANDIDATES),
    };
    Grants {
        read,
        write,
        allow_net: cfg.sandbox_allow_net(),
        memory_max_mb: cfg.sandbox_access.memory_max_mb,
        pids_max: cfg.sandbox_access.pids_max,
        cpu_max: cfg.sandbox_access.cpu_max.clone(),
        net_allowlist: cfg.sandbox_access.net_allowlist.clone().unwrap_or_default(),
    }
}

/// Fill a sandbox spec from one effective grant set, including the resource
/// ceilings and host allowlist. `Some(0)` is the explicit "uncapped" spelling.
pub fn apply_to_spec(spec: &mut h_agent_sandbox::Spec, grants: &Grants) {
    spec.extra_read = grants.read.clone();
    spec.extra_write = grants.write.clone();
    spec.allow_net = grants.allow_net;
    spec.net_allowlist = grants.net_allowlist.clone();
    if let Some(mb) = grants.memory_max_mb {
        spec.resources.memory_max_bytes = (mb > 0).then(|| mb.saturating_mul(1024 * 1024));
    }
    if let Some(pids) = grants.pids_max {
        spec.resources.pids_max = (pids > 0).then_some(pids);
    }
    if let Some(cpu) = &grants.cpu_max {
        let cpu = cpu.trim();
        spec.resources.cpu_max = (!cpu.is_empty() && cpu != "max").then(|| cpu.to_string());
    }
}

fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

/// Whether a default read grant is small enough to be worth an inheritable ACE.
///
/// A file is always cheap. A directory is walked with a hard cap and answered
/// "no" as soon as the cap is crossed; the walk itself must never cost what the
/// grant would. An unreadable directory is left in the list so the enforcer can
/// fail loudly instead of silently dropping a grant it could not inspect.
fn default_read_is_cheap(path: &Path, limit: usize) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return true;
    };
    if !meta.is_dir() {
        return true;
    }
    count_entries(path, limit).is_none_or(|count| count <= limit)
}

/// A tree can also be expensive without holding many files: thousands of tiny
/// directories cost one directory open each, and a junction can point back at an
/// ancestor. The walk therefore stops after this many directories as well, and
/// never follows a symlink.
const MAX_DEFAULT_READ_DIRECTORIES: usize = 256;

/// Count entries under `root`, stopping as soon as `limit` is exceeded.
///
/// Returns `None` when a directory cannot be read: that is not evidence of a
/// large tree, and the caller must not turn it into a silent skip.
fn count_entries(root: &Path, limit: usize) -> Option<usize> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    let mut stack = vec![root.to_path_buf()];
    let mut count = 0usize;
    let mut directories = 0usize;
    while let Some(directory) = stack.pop() {
        directories += 1;
        if directories > MAX_DEFAULT_READ_DIRECTORIES || std::time::Instant::now() > deadline {
            return Some(limit + 1);
        }
        let entries = std::fs::read_dir(&directory).ok()?;
        for entry in entries {
            let Ok(entry) = entry else {
                continue;
            };
            count += 1;
            if count > limit || std::time::Instant::now() > deadline {
                return Some(count.max(limit + 1));
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    Some(count)
}

fn temp_dir() -> Option<PathBuf> {
    std::env::var_os("TEMP")
        .or_else(|| std::env::var_os("TMPDIR"))
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| Some(std::env::temp_dir()).filter(|p| p.is_dir()))
}

/// Join each candidate onto the home directory and keep the ones that exist.
///
/// A candidate of `"tmp"` refers to the temp directory, not to `~/tmp`, because that is
/// what tools actually use.
fn candidates(home: Option<&Path>, list: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in list {
        let path = if *entry == "tmp" {
            temp_dir()
        } else {
            home.map(|root| root.join(entry))
        };
        if let Some(path) = path {
            if path.exists() {
                out.push(path.display().to_string());
            }
        }
    }
    out
}

/// Expand `~` and drop everything that does not exist.
fn expand_all(entries: &[String], home: Option<&Path>) -> Vec<String> {
    let mut out = Vec::new();
    for entry in entries {
        let expanded = if let Some(rest) = entry.strip_prefix("~/") {
            match home {
                Some(root) => root.join(rest),
                None => continue,
            }
        } else if entry == "~" {
            match home {
                Some(root) => root.to_path_buf(),
                None => continue,
            }
        } else {
            PathBuf::from(entry)
        };
        if expanded.exists() {
            out.push(expanded.display().to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_lists_replace_the_defaults() {
        let mut cfg = Config::defaults();
        cfg.sandbox_access.read = Some(Vec::new());
        cfg.sandbox_access.write = Some(Vec::new());
        let grants = effective(&cfg);
        // Empty means "grant nothing extra"; it must not fall back to the built-in
        // list, or narrowing the sandbox would be impossible.
        assert!(grants.read.is_empty(), "got {:?}", grants.read);
        assert!(grants.write.is_empty(), "got {:?}", grants.write);
    }

    #[test]
    fn missing_paths_are_dropped_not_refused() {
        let mut cfg = Config::defaults();
        cfg.sandbox_access.read = Some(vec![
            "/definitely/not/here/one".to_string(),
            "/definitely/not/here/two".to_string(),
        ]);
        let grants = effective(&cfg);
        assert!(grants.read.is_empty(), "got {:?}", grants.read);
    }

    #[test]
    fn the_defaults_are_absolute_and_exist() {
        let grants = effective(&Config::defaults());
        for path in grants.read.iter().chain(grants.write.iter()) {
            assert!(Path::new(path).is_absolute(), "{path} is not absolute");
            assert!(Path::new(path).exists(), "{path} does not exist");
        }
    }

    #[test]
    fn a_default_read_tree_over_the_cap_is_skipped() {
        let root = std::env::temp_dir().join(format!("agent-grants-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create the test tree");
        for index in 0..6 {
            std::fs::write(root.join(format!("{index}.txt")), b"x").expect("write a test file");
        }
        // Six entries fit under a cap of six, but not under five. The walk must
        // stop at the cap rather than count the whole tree.
        assert!(default_read_is_cheap(&root, 6));
        assert!(!default_read_is_cheap(&root, 5));
        // A plain file is always one entry, whatever the cap.
        assert!(default_read_is_cheap(&root.join("0.txt"), 0));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_tree_spread_over_too_many_directories_is_skipped() {
        let root = std::env::temp_dir().join(format!("agent-grants-dirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create the test tree");
        for index in 0..(MAX_DEFAULT_READ_DIRECTORIES + 2) {
            let dir = root.join(format!("d{index}"));
            std::fs::create_dir_all(&dir).expect("create a test directory");
            std::fs::write(dir.join("x.txt"), b"x").expect("write a test file");
        }
        // Fewer than the entry cap, but more directories than the walk will open:
        // a junction cycle must not turn a cheap-looking tree into a hang.
        assert!(!default_read_is_cheap(&root, 5_000));
        let _ = std::fs::remove_dir_all(&root);
    }

    // -----------------------------------------------------------------------
    // The network switch travels with the paths
    // -----------------------------------------------------------------------

    #[test]
    fn the_network_is_denied_by_default() {
        // Nothing in the file means no outbound sockets, which is the sandbox's
        // own default. A default that granted the network would make the switch
        // meaningless on the day it was added.
        let grants = effective(&Config::defaults());
        assert!(!grants.allow_net, "the default must deny the network");
    }

    #[test]
    fn an_explicit_true_wins_over_the_default() {
        let home = std::env::temp_dir().join(format!(
            "agent-grants-home-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".cargo")).expect("create cargo dir");
        std::fs::create_dir_all(home.join(".rustup")).expect("create rustup dir");

        let baseline = effective_with_home(&Config::defaults(), Some(home.clone()));
        assert!(
            baseline.read.iter().any(|path| path.ends_with(".rustup")),
            "a small temporary home must contribute its rustup grant: {:?}",
            baseline.read
        );
        let mut cfg = Config::defaults();
        cfg.sandbox_access.network = Some(true);
        let grants = effective_with_home(&cfg, Some(home.clone()));
        assert!(grants.allow_net, "an explicit true must be honoured");
        // One member's presence is not a statement about the other two:
        // flipping the network switch must leave the resolved path grants
        // untouched.
        assert_eq!(
            grants.read, baseline.read,
            "`network: true` must not change the default read grants"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_explicit_false_stays_false_even_under_a_permissive_default() {
        // The scenario this shape exists for: a caller (or a future default) hands
        // in a config whose `network` member is written as false while everything
        // else is wide open. The written false must win, not be re-derived.
        let mut cfg = Config::defaults();
        cfg.sandbox = h_agent_config::SANDBOX_FULL_ACCESS.to_string();
        cfg.sandbox_access.read = Some(Vec::new());
        cfg.sandbox_access.write = Some(Vec::new());
        cfg.sandbox_access.network = Some(false);
        let grants = effective(&cfg);
        assert!(!grants.allow_net, "an explicit false must stay false");
        assert_eq!(grants.allow_net, cfg.sandbox_allow_net());
    }
}
