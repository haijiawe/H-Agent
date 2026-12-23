//! Linux containment through a bwrap-first, Landlock-fallback runner chain.
//!
//! The primary runner is bubblewrap: a read-only bind of the host root, a
//! private `/dev`, PID namespace and `/proc`, plus bind mounts for the writable
//! workspace. When bwrap cannot be probed (not installed, user namespaces
//! disabled, or the probe command fails), the enforcer falls back to Landlock.
//! Landlock is a per-process, unprivileged filesystem policy applied by the
//! process that is about to call `execve`; the wrapper applies the ruleset to
//! its own thread, then becomes the real command.
//!
//! The syscall numbers are stable across the architectures this workspace
//! supports (x86_64, aarch64, x86, arm). The ABI number returned by
//! `landlock_create_ruleset(NULL, 0, VERSION)` decides which bits may be set in
//! `handled_access_fs`; setting a bit the running kernel does not know is
//! EINVAL, which would turn a working policy into a refused command.

use std::ffi::{CString, OsStr, OsString};
use std::io::{self, BufRead, BufReader, Write};
use std::os::raw::{c_char, c_int, c_long};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use h_agent_core::{Error, ErrorKind, Result as CoreResult};

use crate::{Mode, Platform, Spec, Support, ERR_CLOSED, ERR_UNAVAILABLE};

#[path = "proxy.rs"]
mod proxy;

pub(crate) static PLATFORM: LinuxPlatform = LinuxPlatform;

/// A functional probe is a bounded startup, not a command run. Five seconds
/// matches DSH's default and leaves room for a large workspace bind without
/// turning a slow host into a false "bwrap unusable" verdict.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct LinuxPlatform;

impl Platform for LinuxPlatform {
    fn support(&self) -> Support {
        if bwrap_path().is_some() {
            return Support {
                filesystem: true,
                network: true,
                process_tree: true,
                enforced: false,
                detail: "linux: bwrap runner available (read-only host root, writable workspace and private /tmp, PID namespace; network-only namespaces stay separate). \
                         Landlock remains the fallback when bwrap cannot probe."
                    .to_string(),
            };
        }
        match landlock_abi() {
            Ok(abi) => Support {
                filesystem: true,
                network: abi >= 4,
                process_tree: false,
                enforced: false,
                detail: format!(
                    "linux: bwrap unavailable; landlock ABI {abi} detected (filesystem writes confinable; TCP bind/connect {}). \
                     Process-tree teardown is internal/exec's job.",
                    if abi >= 4 { "confined" } else { "NOT confined" }
                ),
            },
            Err(error) => Support {
                filesystem: false,
                network: false,
                process_tree: false,
                enforced: false,
                detail: format!(
                    "linux: neither bwrap nor landlock is usable ({error}); filesystem writes cannot be confined. \
                     Process-tree teardown is internal/exec's job, not this package's."
                ),
            },
        }
    }

    fn install(
        &self,
        spec: &Spec,
        _logger: &dyn crate::Logger,
    ) -> CoreResult<Box<dyn crate::Enforcer>> {
        // The launcher is needed both by the Landlock fallback and by the
        // cgroup/allowlist paths inside bwrap, so resolve it once.
        let self_path = match spec.wrapper.as_deref() {
            Some(path) if !path.trim().is_empty() => PathBuf::from(path),
            _ => std::env::current_exe().map_err(|error| {
                Error::new(
                    ErrorKind::Refused,
                    format!(
                        "sandbox: linux: cannot locate own executable: {error}: {ERR_UNAVAILABLE}"
                    ),
                )
            })?,
        };
        let (cgroup, cgroup_error) = match Cgroup::install(&spec.resources) {
            Ok(cgroup) => (Some(cgroup), None),
            Err(error) => (None, Some(error)),
        };
        // The strict network path needs no Landlock network rule at all: the
        // child is put in an empty network namespace and reaches only a Unix
        // socket bound outside it. The proxy must start before bwrap launches
        // so the socket exists when the namespace is built.
        if let Some(bwrap) = bwrap_path() {
            // A base probe proves the binary and namespaces work; it does not
            // prove the exact workspace/extra/net profile for this request.
            // Probe that profile before selecting bwrap, so a bad bind or an
            // unavailable network namespace falls back here instead of failing
            // the first real command after the user has already asked for it.
            if probe_bwrap_profile(&bwrap, spec) {
                let proxy = start_proxy(spec, true)?;
                return Ok(Box::new(BwrapEnforcer {
                    spec: spec.clone(),
                    bwrap,
                    self_path,
                    cgroup,
                    cgroup_error,
                    proxy,
                    closed: Mutex::new(false),
                }));
            }
        }
        let abi = landlock_abi().map_err(|error| {
            Error::new(
                ErrorKind::Refused,
                format!("sandbox: linux: landlock unavailable: {error}: {ERR_UNAVAILABLE}"),
            )
        })?;
        if !spec.net_allowlist.is_empty() && abi < 4 {
            return Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "sandbox: linux: network allowlist needs Landlock ABI 4+ when bwrap is unavailable; this kernel reports ABI {abi}: {ERR_UNAVAILABLE}"
                ),
            ));
        }
        let proxy = start_proxy(spec, false)?;
        Ok(Box::new(LandlockEnforcer {
            spec: spec.clone(),
            abi,
            self_path,
            cgroup,
            cgroup_error,
            proxy,
            closed: Mutex::new(false),
        }))
    }
}

fn start_proxy(spec: &Spec, strict: bool) -> CoreResult<Option<proxy::AllowlistProxy>> {
    if spec.net_allowlist.is_empty() {
        return Ok(None);
    }
    let proxy = if strict {
        proxy::AllowlistProxy::start_unix(proxy_socket_path(), spec.net_allowlist.clone())
    } else {
        proxy::AllowlistProxy::start(spec.net_allowlist.clone())
    };
    proxy.map(Some).map_err(|error| {
        Error::new(
            ErrorKind::Refused,
            format!("sandbox: linux: cannot start the network-allowlist proxy: {error}: {ERR_UNAVAILABLE}"),
        )
    })
}

static PROXY_COUNTER: AtomicU64 = AtomicU64::new(0);

fn proxy_socket_path() -> PathBuf {
    // A Unix socket path is limited to roughly 108 bytes. The host temp dir is
    // short, and bwrap bind-mounts this one file at the same absolute path inside
    // the namespace, so the child does not need a writable workspace for it.
    std::env::temp_dir().join(format!(
        "agent-proxy-{}-{}.sock",
        std::process::id(),
        PROXY_COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

struct LandlockEnforcer {
    spec: Spec,
    abi: u32,
    self_path: PathBuf,
    cgroup: Option<Cgroup>,
    cgroup_error: Option<String>,
    proxy: Option<proxy::AllowlistProxy>,
    closed: Mutex<bool>,
}

/// One delegated cgroup v2 directory holding the sandboxed process tree.
///
/// The directory is created while the enforcer is built, not per command: a
/// command can spawn before `after_start` runs, so the launcher writes its own
/// PID into `cgroup.procs` before `execve`. That closes the race the same way
/// systemd's own scope launcher does.
struct Cgroup {
    dir: PathBuf,
}

static CGROUP_COUNTER: AtomicU64 = AtomicU64::new(0);

impl Cgroup {
    fn install(limits: &crate::ResourceLimits) -> Result<Self, String> {
        if limits.is_empty() {
            return Err("no resource limits configured".to_string());
        }
        let mut errors = Vec::new();
        for parent in outer_cgroup_candidates()? {
            match Self::install_at(&parent, limits) {
                Ok(cgroup) => return Ok(cgroup),
                Err(error) => errors.push(error),
            }
        }
        Err(errors.join("; "))
    }

    fn install_at(parent: &Path, limits: &crate::ResourceLimits) -> Result<Self, String> {
        let dir = parent.join(format!(
            "agent-{}-{}",
            std::process::id(),
            CGROUP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        enable_controllers(parent, limits)?;
        std::fs::create_dir(&dir).map_err(|error| format!("create {}: {error}", dir.display()))?;
        let result = (|| -> Result<(), String> {
            if let Some(bytes) = limits.memory_max_bytes {
                write_cgroup(&dir, "memory.max", &bytes.to_string())?;
            }
            if let Some(pids) = limits.pids_max {
                write_cgroup(&dir, "pids.max", &pids.to_string())?;
            }
            if let Some(cpu) = &limits.cpu_max {
                write_cgroup(&dir, "cpu.max", cpu)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            let _ = std::fs::remove_dir(&dir);
            return Err(format!("{}: {error}", parent.display()));
        }
        Ok(Self { dir })
    }

    fn place(&self, pid: u32) -> Result<(), String> {
        write_cgroup(&self.dir, "cgroup.procs", &pid.to_string())
    }

    fn close(&self) {
        // `cgroup.kill` exists on kernel 5.14+, the minimum for cgroup v2 in
        // practice. Older hosts fall back to removing an empty directory; a
        // stubborn process keeps the directory, which is better than killing
        // the wrong pid.
        let _ = std::fs::write(self.dir.join("cgroup.kill"), "1");
        let _ = std::fs::remove_dir(&self.dir);
    }
}

fn outer_cgroup_candidates() -> Result<Vec<PathBuf>, String> {
    let raw = std::fs::read_to_string("/proc/self/cgroup")
        .map_err(|error| format!("read /proc/self/cgroup: {error}"))?;
    let relative = raw
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .ok_or_else(|| "no cgroup v2 line in /proc/self/cgroup".to_string())?;
    let relative = relative.trim_start_matches('/');
    let root = Path::new("/sys/fs/cgroup");
    let current = if relative.is_empty() {
        root.to_path_buf()
    } else {
        root.join(relative)
    };
    // The current cgroup is the correctly delegated place when the host set
    // one up. A bare hierarchy (WSL without systemd, for example) leaves the
    // process in a leaf where controllers cannot be enabled because it has
    // processes; the root is then the only workable parent, and only root can
    // write it. Try the delegated location first, then the root.
    let mut candidates = vec![current];
    if candidates[0] != root {
        candidates.push(root.to_path_buf());
    }
    candidates.retain(|path| path.is_dir());
    if candidates.is_empty() {
        return Err("no cgroup v2 directory is available".to_string());
    }
    Ok(candidates)
}

fn enable_controllers(parent: &Path, limits: &crate::ResourceLimits) -> Result<(), String> {
    let mut wanted = Vec::new();
    if limits.memory_max_bytes.is_some() {
        wanted.push("+memory");
    }
    if limits.pids_max.is_some() {
        wanted.push("+pids");
    }
    if limits.cpu_max.is_some() {
        wanted.push("+cpu");
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let value = wanted.join(" ");
    match write_cgroup(parent, "cgroup.subtree_control", &value) {
        Ok(()) => Ok(()),
        Err(original) => {
            // A delegated cgroup that still contains the harness cannot enable
            // domain controllers: cgroup v2 forbids internal processes. Move
            // those processes down into a leaf first, then retry. The root is
            // never touched this way — moving unrelated host processes would
            // be a system-wide side effect, not a sandbox setup.
            if parent == Path::new("/sys/fs/cgroup") {
                return Err(original);
            }
            let mut leaf = match move_to_leaf(parent) {
                Ok(leaf) => leaf,
                Err(error) => return Err(format!("{original}; {error}")),
            };
            match write_cgroup(parent, "cgroup.subtree_control", &value) {
                Ok(()) => Ok(()),
                Err(retry) => {
                    leaf.restore();
                    Err(format!(
                        "{original}; after moving processes to a leaf: {retry}"
                    ))
                }
            }
        }
    }
}

struct Leaf {
    dir: PathBuf,
    moved: Vec<u32>,
}

impl Leaf {
    fn restore(&mut self) {
        let parent = self.dir.parent().unwrap_or(Path::new("/sys/fs/cgroup"));
        for pid in &self.moved {
            let _ = write_cgroup(parent, "cgroup.procs", &pid.to_string());
        }
        let _ = std::fs::remove_dir(&self.dir);
        self.moved.clear();
    }
}

fn move_to_leaf(parent: &Path) -> Result<Leaf, String> {
    let dir = parent.join(format!(
        "agent-leaf-{}-{}",
        std::process::id(),
        CGROUP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&dir).map_err(|error| format!("create {}: {error}", dir.display()))?;
    let raw = std::fs::read_to_string(parent.join("cgroup.procs"))
        .map_err(|error| format!("read {}/cgroup.procs: {error}", parent.display()))?;
    let mut moved = Vec::new();
    for line in raw.lines() {
        let Ok(pid) = line.trim().parse::<u32>() else {
            continue;
        };
        match write_cgroup(&dir, "cgroup.procs", &pid.to_string()) {
            Ok(()) => moved.push(pid),
            Err(error) => {
                let mut leaf = Leaf { dir, moved };
                leaf.restore();
                return Err(format!("move pid {pid} to a leaf: {error}"));
            }
        }
    }
    if moved.is_empty() {
        let _ = std::fs::remove_dir(&dir);
        return Err(format!(
            "{} has no processes to move but still refuses controllers",
            parent.display()
        ));
    }
    Ok(Leaf { dir, moved })
}

fn write_cgroup(dir: &Path, file: &str, value: &str) -> Result<(), String> {
    std::fs::write(dir.join(file), value)
        .map_err(|error| format!("write {}/{}: {error}", dir.display(), file))
}

impl Cgroup {
    fn path(&self) -> &Path {
        &self.dir
    }

    fn detail(&self) -> String {
        format!(
            "cgroup v2 limits active at {} (memory.max, pids.max, cpu.max when set)",
            self.dir.display()
        )
    }
}

/// DSH-style Linux runner chain: bwrap first, Landlock when bwrap cannot run.
///
/// The bwrap profile is deliberately small and mirrors the reference backend:
/// the whole host root is read-only, `/dev` and a private PID namespace are
/// mounted, and only the workspace plus explicit writable roots are bind-mounted
/// read-write. `/tmp` is private in workspace-write so a command cannot escape
/// through the shared temp directory. `--unshare-net` is this tree's optional
/// network switch; without it bwrap would silently leave sockets open even when
/// the caller asked for a confined network.
static BWRAP: OnceLock<Option<PathBuf>> = OnceLock::new();

fn bwrap_path() -> Option<PathBuf> {
    BWRAP
        .get_or_init(|| {
            if let Some(raw) = std::env::var_os("H_AGENT_BWRAP") {
                if raw.is_empty() {
                    return None;
                }
                let candidate = PathBuf::from(raw);
                return (candidate.is_file() && probe_bwrap(&candidate)).then_some(candidate);
            }
            let path = std::env::var_os("PATH")?;
            std::env::split_paths(&path)
                .map(|directory| directory.join("bwrap"))
                .find(|candidate| candidate.is_file() && probe_bwrap(candidate))
        })
        .clone()
}

fn probe_bwrap(bwrap: &Path) -> bool {
    // Match DSH's functional probe: run a real read-only profile, not a
    // version check. A bwrap binary can exist while unprivileged user
    // namespaces are disabled, and that must fall back rather than fail later.
    run_bwrap_probe(
        bwrap,
        &[
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--unshare-pid",
            "--proc",
            "/proc",
            "--die-with-parent",
            "--",
            "true",
        ],
    )
}

fn probe_bwrap_profile(bwrap: &Path, spec: &Spec) -> bool {
    let mut args = bwrap_args(spec);
    args.push("true".to_string());
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_bwrap_probe(bwrap, &refs)
}

fn run_bwrap_probe(bwrap: &Path, args: &[&str]) -> bool {
    let mut child = match std::process::Command::new(bwrap)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };
    let deadline = Instant::now() + PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {}
            Err(_) => return false,
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn apply_proxy_env(command: &mut std::process::Command, url: &str) {
    for key in [
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
    ] {
        command.env(key, url);
    }
    // An inherited exemption would let a client bypass both the proxy and,
    // because only the proxy port is allowed, fail in a confusing way.
    command.env_remove("no_proxy");
    command.env_remove("NO_PROXY");
}

fn bwrap_args(spec: &Spec) -> Vec<String> {
    let mut args = vec![
        "--ro-bind".to_string(),
        "/".to_string(),
        "/".to_string(),
        "--dev".to_string(),
        "/dev".to_string(),
        "--unshare-pid".to_string(),
        "--proc".to_string(),
        "/proc".to_string(),
    ];
    // An allowlist is enforced by an empty network namespace plus a Unix-socket
    // proxy. `allow_net` alone still means "share the host namespace"; an
    // allowlist means "no route except the relay".
    if !spec.allow_net || !spec.net_allowlist.is_empty() {
        args.push("--unshare-net".to_string());
    }
    args.push("--die-with-parent".to_string());
    if spec.mode == Mode::WorkspaceWrite {
        args.push("--tmpfs".to_string());
        args.push("/tmp".to_string());
        for root in std::iter::once(&spec.workspace).chain(spec.extra_write.iter()) {
            args.push("--bind".to_string());
            args.push(root.clone());
            args.push(root.clone());
        }
    }
    args.push("--".to_string());
    args
}

struct BwrapEnforcer {
    spec: Spec,
    bwrap: PathBuf,
    self_path: PathBuf,
    cgroup: Option<Cgroup>,
    cgroup_error: Option<String>,
    proxy: Option<proxy::AllowlistProxy>,
    closed: Mutex<bool>,
}

impl crate::Enforcer for BwrapEnforcer {
    fn name(&self) -> &str {
        "linux-bwrap"
    }

    fn enforcement(&self) -> crate::Enforcement {
        // Strict mode puts the child in an empty network namespace and exposes
        // only a Unix socket bound outside it. UDP, direct DNS and same-port
        // direct TCP have no route, so the whole network policy is enforced.
        // A TCP-loopback proxy (only used if a future caller asks for it here)
        // remains partial because the host namespace is still shared.
        match &self.proxy {
            Some(proxy) if proxy.socket_path().is_some() => crate::Enforcement::Full,
            Some(_) => crate::Enforcement::Partial,
            None => crate::Enforcement::Full,
        }
    }

    fn support(&self) -> Support {
        let cgroup = match (&self.cgroup, &self.cgroup_error) {
            (Some(cgroup), _) => cgroup.detail(),
            (None, Some(error)) => format!("cgroup v2 limits unavailable: {error}"),
            (None, None) => "no cgroup v2 limits configured".to_string(),
        };
        let network = match &self.proxy {
            Some(proxy) if proxy.socket_path().is_some() => {
                "is isolated in its own namespace; only an allowlisting CONNECT proxy is reachable through a local relay (UDP, direct DNS and direct TCP have no route)".to_string()
            }
            Some(_) => "is restricted to an allowlisting CONNECT proxy on loopback (TCP only; UDP and direct DNS are not confined)".to_string(),
            None if self.spec.allow_net => "shares the host namespace".to_string(),
            None => "is isolated in its own namespace".to_string(),
        };
        Support {
            filesystem: true,
            network: true,
            process_tree: true,
            enforced: true,
            detail: format!(
                "linux bwrap: host root is read-only, {} is writable, explicit roots are bind-mounted; /tmp is private; network {network}; {cgroup}",
                self.spec.workspace,
            ),
        }
    }

    fn apply(&self, command: &mut std::process::Command) -> CoreResult<()> {
        {
            let closed = self
                .closed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *closed {
                return Err(Error::new(
                    ErrorKind::Conflict,
                    format!("sandbox: apply on \"{}\": {}", self.name(), ERR_CLOSED),
                ));
            }
        }
        let mut args = bwrap_args(&self.spec);
        if let Some(cgroup) = &self.cgroup {
            command.env(CGROUP_ENV, cgroup.path().as_os_str());
        }
        if let Some(proxy) = &self.proxy {
            if let Some(socket) = proxy.socket_path() {
                // The socket lives in the host `/tmp`; bind exactly that file
                // into the namespace at the same absolute path. A private tmpfs
                // in workspace-write mode is already in place by this point.
                let socket_text = socket.display().to_string();
                let end = args.len().saturating_sub(1);
                args.insert(end, "--ro-bind".to_string());
                args.insert(end + 1, socket_text.clone());
                args.insert(end + 2, socket_text);
                let payload = HelperPayload {
                    mode: self.spec.mode.as_str().to_string(),
                    workspace: self.spec.workspace.clone(),
                    extra_write: self.spec.extra_write.clone(),
                    // The network namespace, not Landlock, is the network
                    // boundary here. Leaving `allow_net` true lets the relay
                    // reach its loopback port; there is no outside route.
                    allow_net: true,
                    net_connect_ports: Vec::new(),
                    net_relay_socket: proxy.socket_path().map(|path| path.display().to_string()),
                };
                let json = serde_json::to_string(&payload).map_err(|error| {
                    Error::new(
                        ErrorKind::Invalid,
                        format!("sandbox: linux: cannot encode relay policy: {error}"),
                    )
                })?;
                command.env(HELPER_ENV, json);
            } else {
                if let Some(url) = proxy.tcp_url() {
                    apply_proxy_env(command, &url);
                }
                let payload = HelperPayload {
                    mode: self.spec.mode.as_str().to_string(),
                    workspace: self.spec.workspace.clone(),
                    extra_write: self.spec.extra_write.clone(),
                    allow_net: self.spec.allow_net,
                    net_connect_ports: vec![proxy.port()],
                    net_relay_socket: None,
                };
                let json = serde_json::to_string(&payload).map_err(|error| {
                    Error::new(
                        ErrorKind::Invalid,
                        format!("sandbox: linux: cannot encode proxy policy: {error}"),
                    )
                })?;
                command.env(HELPER_ENV, json);
            }
        }
        if self.cgroup.is_some() || self.proxy.is_some() {
            args.push(self.self_path.display().to_string());
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        crate::wrap_command(command, &self.bwrap, &refs)
    }

    fn after_start(&self, pid: u32) -> CoreResult<()> {
        if let Some(cgroup) = &self.cgroup {
            cgroup.place(pid).map_err(|error| {
                Error::new(
                    ErrorKind::Refused,
                    format!("sandbox: linux: cgroup placement failed: {error}"),
                )
            })?;
        }
        Ok(())
    }

    fn denial_signatures(&self) -> &'static [&'static str] {
        &["read-only file system"]
    }

    fn runner_failure_signatures(&self) -> &'static [&'static str] {
        &["bwrap:"]
    }

    fn close(&self) -> CoreResult<()> {
        let mut closed = self
            .closed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*closed {
            if let Some(proxy) = &self.proxy {
                proxy.stop();
            }
            if let Some(cgroup) = &self.cgroup {
                cgroup.close();
            }
        }
        *closed = true;
        Ok(())
    }
}

impl crate::Enforcer for LandlockEnforcer {
    fn name(&self) -> &str {
        "linux-landlock"
    }

    fn enforcement(&self) -> crate::Enforcement {
        // Two cases cannot claim the whole policy: an allowlist is TCP-only, and
        // an ABI below 4 cannot deny the network at all even though the spec
        // asked for `allow_net = false`.
        if self.proxy.is_some() || (!self.spec.allow_net && self.abi < 4) {
            crate::Enforcement::Partial
        } else {
            crate::Enforcement::Full
        }
    }

    fn support(&self) -> Support {
        let cgroup = match (&self.cgroup, &self.cgroup_error) {
            (Some(cgroup), _) => cgroup.detail(),
            (None, Some(error)) => format!("cgroup v2 limits unavailable: {error}"),
            (None, None) => "no cgroup v2 limits configured".to_string(),
        };
        Support {
            filesystem: true,
            network: self.abi >= 4,
            process_tree: false,
            enforced: true,
            detail: format!(
                "linux landlock ABI {}: writes confined to {} plus /tmp and /dev/null; TCP bind/connect {}. \
                 Process-tree teardown is internal/exec's job; {cgroup}.",
                self.abi,
                self.spec.workspace,
                if self.abi >= 4 && !self.spec.allow_net {
                    "confined"
                } else if self.proxy.is_some() {
                    "restricted to an allowlisting CONNECT proxy on loopback (TCP only; UDP and direct DNS are not confined)"
                } else {
                    "NOT confined"
                }
            ),
        }
    }

    fn apply(&self, command: &mut std::process::Command) -> CoreResult<()> {
        {
            let closed = self
                .closed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *closed {
                return Err(Error::new(
                    ErrorKind::Conflict,
                    format!("sandbox: apply on \"{}\": {}", self.name(), ERR_CLOSED),
                ));
            }
        }

        let payload = HelperPayload {
            mode: self.spec.mode.as_str().to_string(),
            workspace: self.spec.workspace.clone(),
            extra_write: self.spec.extra_write.clone(),
            allow_net: self.spec.allow_net,
            net_connect_ports: self.proxy.as_ref().map(|p| p.port()).into_iter().collect(),
            net_relay_socket: None,
        };
        let json = serde_json::to_string(&payload).map_err(|error| {
            Error::new(
                ErrorKind::Invalid,
                format!("sandbox: linux: cannot encode landlock spec: {error}"),
            )
        })?;
        command.env(HELPER_ENV, json);
        if let Some(cgroup) = &self.cgroup {
            command.env(CGROUP_ENV, cgroup.path().as_os_str());
        }
        if let Some(proxy) = &self.proxy {
            if let Some(url) = proxy.tcp_url() {
                apply_proxy_env(command, &url);
            }
        }
        crate::wrap_command(command, &self.self_path, &[])?;
        Ok(())
    }

    fn after_start(&self, pid: u32) -> CoreResult<()> {
        if let Some(cgroup) = &self.cgroup {
            cgroup.place(pid).map_err(|error| {
                Error::new(
                    ErrorKind::Refused,
                    format!("sandbox: linux: cgroup placement failed: {error}"),
                )
            })?;
        }
        Ok(())
    }

    fn denial_signatures(&self) -> &'static [&'static str] {
        &["permission denied"]
    }

    fn runner_failure_signatures(&self) -> &'static [&'static str] {
        &["sandbox: landlock helper:"]
    }

    fn runner_failure_exit_codes(&self) -> &'static [i32] {
        &[126]
    }

    fn close(&self) -> CoreResult<()> {
        let mut closed = self
            .closed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*closed {
            if let Some(proxy) = &self.proxy {
                proxy.stop();
            }
            if let Some(cgroup) = &self.cgroup {
                cgroup.close();
            }
        }
        *closed = true;
        Ok(())
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct HelperPayload {
    mode: String,
    workspace: String,
    #[serde(default)]
    extra_write: Vec<String>,
    allow_net: bool,
    #[serde(default)]
    net_connect_ports: Vec<u16>,
    /// Strict bwrap mode: the child is in an empty net namespace and this
    /// host-bound Unix socket is its only reachable network endpoint.
    #[serde(default)]
    net_relay_socket: Option<String>,
}

const HELPER_ENV: &str = "H_AGENT_SANDBOX_LANDLOCK_SPEC";
const CGROUP_ENV: &str = "H_AGENT_SANDBOX_CGROUP";
const RELAY_ENV: &str = "H_AGENT_SANDBOX_NET_RELAY";
const PR_SET_PDEATHSIG: c_int = 1;
const SIGKILL: c_int = 9;

const SYS_LANDLOCK_CREATE_RULESET: c_long = 444;
const SYS_LANDLOCK_ADD_RULE: c_long = 445;
const SYS_LANDLOCK_RESTRICT_SELF: c_long = 446;
const LANDLOCK_CREATE_RULESET_VERSION: usize = 1;
const LANDLOCK_RULE_PATH_BENEATH: usize = 1;
const LANDLOCK_RULE_NET_PORT: usize = 2;
const PR_SET_NO_NEW_PRIVS: c_int = 38;

const O_PATH: c_int = 0x200000;
const O_DIRECTORY: c_int = 0x10000;
const O_CLOEXEC: c_int = 0x80000;

const ACCESS_FS_EXECUTE: u64 = 0x1;
const ACCESS_FS_WRITE_FILE: u64 = 0x2;
const ACCESS_FS_READ_FILE: u64 = 0x4;
const ACCESS_FS_READ_DIR: u64 = 0x8;
const ACCESS_FS_REMOVE_DIR: u64 = 0x10;
const ACCESS_FS_REMOVE_FILE: u64 = 0x20;
const ACCESS_FS_MAKE_CHAR: u64 = 0x40;
const ACCESS_FS_MAKE_DIR: u64 = 0x80;
const ACCESS_FS_MAKE_REG: u64 = 0x100;
const ACCESS_FS_MAKE_SOCK: u64 = 0x200;
const ACCESS_FS_MAKE_FIFO: u64 = 0x400;
const ACCESS_FS_MAKE_BLOCK: u64 = 0x800;
const ACCESS_FS_MAKE_SYM: u64 = 0x1000;
const ACCESS_FS_REFER: u64 = 0x2000;
const ACCESS_FS_TRUNCATE: u64 = 0x4000;
const ACCESS_NET_BIND_TCP: u64 = 0x1;
const ACCESS_NET_CONNECT_TCP: u64 = 0x2;

unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn prctl(option: c_int, ...) -> c_int;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn execvp(file: *const c_char, argv: *const *const c_char) -> c_int;
}

#[repr(C)]
struct RulesetAttrV1 {
    handled_access_fs: u64,
}

#[repr(C)]
struct RulesetAttrV4 {
    handled_access_fs: u64,
    handled_access_net: u64,
}

#[repr(C, packed)]
struct PathBeneath {
    allowed_access: u64,
    parent_fd: i32,
}

#[repr(C)]
struct NetPort {
    allowed_access: u64,
    port: u64,
}

fn landlock_abi() -> io::Result<u32> {
    // SAFETY: Landlock's ABI probe takes a null ruleset pointer, a zero size and
    // the VERSION flag; the kernel only reads those three integer arguments.
    let result = unsafe {
        syscall(
            SYS_LANDLOCK_CREATE_RULESET,
            std::ptr::null::<RulesetAttrV1>() as usize,
            0usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result as u32)
    }
}

fn supported_write_rights(abi: u32) -> u64 {
    let mut rights = ACCESS_FS_WRITE_FILE
        | ACCESS_FS_REMOVE_DIR
        | ACCESS_FS_REMOVE_FILE
        | ACCESS_FS_MAKE_CHAR
        | ACCESS_FS_MAKE_DIR
        | ACCESS_FS_MAKE_REG
        | ACCESS_FS_MAKE_SOCK
        | ACCESS_FS_MAKE_FIFO
        | ACCESS_FS_MAKE_BLOCK
        | ACCESS_FS_MAKE_SYM;
    if abi >= 2 {
        rights |= ACCESS_FS_REFER;
    }
    if abi >= 3 {
        rights |= ACCESS_FS_TRUNCATE;
    }
    rights
}

fn create_ruleset(abi: u32, allow_net: bool, ports: &[u16]) -> io::Result<c_int> {
    let handled_fs = supported_write_rights(abi);
    let handle_net = abi >= 4 && (!allow_net || !ports.is_empty());
    let result = if handle_net {
        let mut handled_access_net = ACCESS_NET_CONNECT_TCP;
        if !allow_net {
            handled_access_net |= ACCESS_NET_BIND_TCP;
        }
        let attr = RulesetAttrV4 {
            handled_access_fs: handled_fs,
            handled_access_net,
        };
        // SAFETY: `attr` is a correctly aligned C struct and 16 is its size.
        unsafe {
            syscall(
                SYS_LANDLOCK_CREATE_RULESET,
                &attr as *const RulesetAttrV4 as usize,
                std::mem::size_of::<RulesetAttrV4>(),
                0usize,
            )
        }
    } else {
        let attr = RulesetAttrV1 {
            handled_access_fs: handled_fs,
        };
        // SAFETY: as above with the 8-byte v1 layout.
        unsafe {
            syscall(
                SYS_LANDLOCK_CREATE_RULESET,
                &attr as *const RulesetAttrV1 as usize,
                std::mem::size_of::<RulesetAttrV1>(),
                0usize,
            )
        }
    };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result as c_int)
    }
}

fn add_path_rule(ruleset_fd: c_int, path: &str, abi: u32) -> io::Result<()> {
    let path = CString::new(path.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
    // A rule on a directory may grant every write right below it; a rule on a
    // single file may grant only writing (and truncating) that file. Opening a
    // file with O_DIRECTORY fails, which would turn a valid `extra_write` file
    // into a wrapper that exits 126 instead of running the command.
    let metadata = std::fs::metadata(Path::new(OsStr::from_bytes(path.as_bytes())))
        .map_err(|error| io::Error::new(error.kind(), format!("stat {path:?}: {error}")))?;
    let (open_flags, allowed_access) = if metadata.is_dir() {
        (
            O_PATH | O_DIRECTORY | O_CLOEXEC,
            supported_write_rights(abi),
        )
    } else {
        let mut rights = ACCESS_FS_WRITE_FILE;
        if abi >= 3 {
            rights |= ACCESS_FS_TRUNCATE;
        }
        (O_PATH | O_CLOEXEC, rights)
    };
    // SAFETY: `path` is a valid NUL-terminated string and the flags are the
    // documented O_PATH combination for the stat result above.
    let fd = unsafe { open(path.as_ptr(), open_flags, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let rule = PathBeneath {
        allowed_access,
        parent_fd: fd,
    };
    // SAFETY: `rule` is the exact packed 12-byte path_beneath layout the kernel
    // expects; the borrowed fd stays open until after the syscall.
    let result = unsafe {
        syscall(
            SYS_LANDLOCK_ADD_RULE,
            ruleset_fd as usize,
            LANDLOCK_RULE_PATH_BENEATH,
            &rule as *const PathBeneath as usize,
            0usize,
        )
    };
    // SAFETY: the fd was produced by open above and is owned by this function.
    unsafe {
        close(fd);
    }
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn add_net_port_rule(ruleset_fd: c_int, port: u16) -> io::Result<()> {
    let rule = NetPort {
        allowed_access: ACCESS_NET_CONNECT_TCP,
        port: u64::from(port),
    };
    // SAFETY: `rule` is the documented 16-byte net_port layout; the ruleset fd
    // stays open for the duration of the call.
    let result = unsafe {
        syscall(
            SYS_LANDLOCK_ADD_RULE,
            ruleset_fd as usize,
            LANDLOCK_RULE_NET_PORT,
            &rule as *const NetPort as usize,
            0usize,
        )
    };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn restrict_self(ruleset_fd: c_int) -> io::Result<()> {
    // SAFETY: PR_SET_NO_NEW_PRIVS takes one integer; the remaining arguments are
    // unused and zero.
    let result = unsafe { prctl(PR_SET_NO_NEW_PRIVS, 1usize, 0usize, 0usize, 0usize) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `ruleset_fd` is a live Landlock ruleset descriptor.
    let result = unsafe {
        syscall(
            SYS_LANDLOCK_RESTRICT_SELF,
            ruleset_fd as usize,
            0usize,
            0usize,
        )
    };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Entry point when the process was launched as the Landlock wrapper. Returns
/// normally when the helper variable is absent; otherwise it either execs the
/// real program or terminates with exit code 126.
pub(crate) fn maybe_exec_helper() {
    if let Some(raw) = std::env::var_os(RELAY_ENV) {
        if let Err(error) = run_relay(&raw.to_string_lossy()) {
            eprintln!("sandbox: network relay: {error}");
            std::process::exit(126);
        }
        std::process::exit(0);
    }
    let landlock = std::env::var_os(HELPER_ENV).map(|raw| raw.to_string_lossy().into_owned());
    let cgroup = std::env::var_os(CGROUP_ENV).map(|raw| raw.to_string_lossy().into_owned());
    if landlock.is_none() && cgroup.is_none() {
        return;
    }
    if let Err(error) = run_as_helper(landlock.as_deref(), cgroup.as_deref()) {
        eprintln!("sandbox: landlock helper: {error}");
        std::process::exit(126);
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct RelayPayload {
    socket: String,
}

/// Start the child-side TCP-to-Unix relay. It runs inside the sandboxed
/// network namespace, so binding `127.0.0.1` gives the child a normal
/// `HTTP_PROXY` endpoint while the only crossing to the host is the bound Unix
/// socket. The relay dies with the target process through PDEATHSIG.
fn run_relay(raw: &str) -> Result<(), String> {
    let payload: RelayPayload =
        serde_json::from_str(raw).map_err(|error| format!("decode relay spec: {error}"))?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|error| format!("bind relay port: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("relay address: {error}"))?
        .port();
    // SAFETY: PR_SET_PDEATHSIG takes one integer; the remaining arguments are
    // unused. SIGKILL makes the relay leave with the command process even when
    // the command execs over the helper without waiting for children.
    unsafe {
        prctl(PR_SET_PDEATHSIG, SIGKILL as usize, 0usize, 0usize, 0usize);
    }
    let mut stdout = io::stdout();
    writeln!(stdout, "{port}").map_err(|error| format!("report relay port: {error}"))?;
    stdout
        .flush()
        .map_err(|error| format!("flush relay port: {error}"))?;
    for stream in listener.incoming() {
        let Ok(client) = stream else { continue };
        let socket = payload.socket.clone();
        let _ = std::thread::Builder::new()
            .name("ae-sandbox-relay-conn".to_string())
            .spawn(move || {
                let _ = relay_one(client, &socket);
            });
    }
    Ok(())
}

fn relay_one(mut client: std::net::TcpStream, socket: &str) -> io::Result<()> {
    client.set_read_timeout(Some(Duration::from_secs(30)))?;
    client.set_write_timeout(Some(Duration::from_secs(30)))?;
    let mut upstream = std::os::unix::net::UnixStream::connect(socket)?;
    upstream.set_read_timeout(Some(Duration::from_secs(30)))?;
    upstream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let mut client_reader = client.try_clone()?;
    let mut upstream_writer = upstream.try_clone()?;
    let forward = std::thread::spawn(move || {
        let _ = io::copy(&mut client_reader, &mut upstream_writer);
    });
    let _ = io::copy(&mut upstream, &mut client);
    let _ = client.shutdown(std::net::Shutdown::Write);
    let _ = forward.join();
    Ok(())
}

fn set_relay_proxy_env(port: u16) {
    let url = format!("http://127.0.0.1:{port}");
    // SAFETY: the sandbox helper is single-threaded here: it has not spawned
    // any threads and is about to exec the target command.
    unsafe {
        for key in [
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
        ] {
            std::env::set_var(key, &url);
        }
        std::env::remove_var("no_proxy");
        std::env::remove_var("NO_PROXY");
    }
}

fn start_relay(socket: &str) -> Result<u16, String> {
    let payload = serde_json::to_string(&RelayPayload {
        socket: socket.to_string(),
    })
    .map_err(|error| format!("encode relay spec: {error}"))?;
    let exe =
        std::env::current_exe().map_err(|error| format!("locate relay executable: {error}"))?;
    let mut child = std::process::Command::new(exe)
        .env_remove(HELPER_ENV)
        .env_remove(CGROUP_ENV)
        .env(RELAY_ENV, payload)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|error| format!("spawn relay: {error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "relay has no stdout pipe".to_string())?;
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|error| format!("read relay port: {error}"))?;
    let port = line
        .trim()
        .parse::<u16>()
        .map_err(|error| format!("invalid relay port {line:?}: {error}"))?;
    // The relay keeps running as a child; it is not waited on because the
    // helper is about to replace itself with the target command.
    Ok(port)
}

fn run_as_helper(landlock_raw: Option<&str>, cgroup_dir: Option<&str>) -> Result<(), String> {
    let args: Vec<OsString> = std::env::args_os().collect();
    if args.len() < 2 {
        return Err("missing command after the wrapper".to_string());
    }
    if let Some(dir) = cgroup_dir {
        write_cgroup(
            Path::new(dir),
            "cgroup.procs",
            &std::process::id().to_string(),
        )
        .map_err(|error| format!("join cgroup: {error}"))?;
    }
    let Some(raw) = landlock_raw else {
        // A cgroup-only helper still has to become the real command.
        return exec_target(&args);
    };
    let payload: HelperPayload =
        serde_json::from_str(raw).map_err(|error| format!("decode spec: {error}"))?;
    let mode = crate::mode_from_str(&payload.mode)
        .ok_or_else(|| format!("unknown mode {:?}", payload.mode))?;

    if let Some(socket) = &payload.net_relay_socket {
        let port = start_relay(socket)?;
        set_relay_proxy_env(port);
    }

    let abi = landlock_abi().map_err(|error| format!("landlock ABI probe: {error}"))?;
    let ruleset = create_ruleset(abi, payload.allow_net, &payload.net_connect_ports)
        .map_err(|error| format!("create ruleset: {error}"))?;
    for port in &payload.net_connect_ports {
        add_net_port_rule(ruleset, *port)
            .map_err(|error| format!("allow TCP connect to port {port}: {error}"))?;
    }
    // DSH's Landlock fallback grants the required character sink in both
    // modes: a read-only command may still write `> /dev/null`. The bwrap runner
    // gets the same sink from `--dev /dev`; this path must not silently make a
    // common redirection fail.
    add_path_rule(ruleset, "/dev/null", abi)
        .map_err(|error| format!("allow /dev/null: {error}"))?;
    if mode == Mode::WorkspaceWrite {
        add_path_rule(ruleset, "/tmp", abi).map_err(|error| format!("allow /tmp: {error}"))?;
        add_path_rule(ruleset, &payload.workspace, abi)
            .map_err(|error| format!("allow workspace {:?}: {error}", payload.workspace))?;
        for path in &payload.extra_write {
            add_path_rule(ruleset, path, abi)
                .map_err(|error| format!("allow extra path {path:?}: {error}"))?;
        }
    }
    restrict_self(ruleset).map_err(|error| format!("restrict self: {error}"))?;
    // SAFETY: the descriptor is live and owned by this function.
    unsafe {
        close(ruleset);
    }

    // SAFETY: the sandbox helper is single-threaded and has not spawned any
    // threads before replacing itself with the target command.
    unsafe {
        std::env::remove_var(HELPER_ENV);
    }
    exec_target(&args)
}

fn exec_target(args: &[OsString]) -> Result<(), String> {
    let target = &args[1];
    let target =
        CString::new(target.as_bytes()).map_err(|_| "command contains a NUL byte".to_string())?;
    let argv: Vec<CString> = args[1..]
        .iter()
        .map(|arg| CString::new(arg.as_bytes()))
        .collect::<Result<_, _>>()
        .map_err(|_| "argument contains a NUL byte".to_string())?;
    let mut argv_ptrs: Vec<*const c_char> = argv.iter().map(|arg| arg.as_ptr()).collect();
    argv_ptrs.push(std::ptr::null());

    // SAFETY: every pointer in `argv_ptrs` points to a live CString, and the
    // vector ends with the required null terminator.
    unsafe {
        execvp(target.as_ptr(), argv_ptrs.as_ptr());
    }
    Err(format!(
        "exec {:?}: {}",
        args[1],
        io::Error::last_os_error()
    ))
}

const _: () = {
    // Keep the read/execute constants visible in the policy documentation even
    // though the write-only policy never grants them.
    let _ = ACCESS_FS_EXECUTE | ACCESS_FS_READ_FILE | ACCESS_FS_READ_DIR;
};

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(mode: Mode, allow_net: bool) -> Spec {
        let mut spec = Spec::new(mode);
        spec.workspace = "/workspace".to_string();
        spec.allow_net = allow_net;
        spec
    }

    #[test]
    fn workspace_write_bwrap_profile_matches_the_reference_shape() {
        let mut spec = spec(Mode::WorkspaceWrite, false);
        spec.extra_write = vec!["/extra".to_string()];
        assert_eq!(
            bwrap_args(&spec),
            vec![
                "--ro-bind".to_string(),
                "/".to_string(),
                "/".to_string(),
                "--dev".to_string(),
                "/dev".to_string(),
                "--unshare-pid".to_string(),
                "--proc".to_string(),
                "/proc".to_string(),
                "--unshare-net".to_string(),
                "--die-with-parent".to_string(),
                "--tmpfs".to_string(),
                "/tmp".to_string(),
                "--bind".to_string(),
                "/workspace".to_string(),
                "/workspace".to_string(),
                "--bind".to_string(),
                "/extra".to_string(),
                "/extra".to_string(),
                "--".to_string(),
            ]
        );
    }

    #[test]
    fn read_only_does_not_bind_a_writable_workspace_or_tmp() {
        let args = bwrap_args(&spec(Mode::ReadOnly, false));
        assert!(!args.iter().any(|arg| arg == "--tmpfs"));
        assert!(!args.iter().any(|arg| arg == "--bind"));
        assert!(args.iter().any(|arg| arg == "--unshare-net"));
    }

    #[test]
    fn cgroup_install_writes_limits_and_places_a_child() {
        let limits = crate::ResourceLimits {
            memory_max_bytes: Some(64 * 1024 * 1024),
            pids_max: Some(16),
            cpu_max: None,
        };
        let cgroup = match Cgroup::install(&limits) {
            Ok(cgroup) => cgroup,
            Err(error) => {
                // Unprivileged cgroup delegation is a host policy, not a code
                // failure. The test still exercises the writer when run as root.
                eprintln!("cgroup v2 not delegated on this host: {error}");
                return;
            }
        };
        let mut child = std::process::Command::new("sleep")
            .arg("2")
            .spawn()
            .expect("spawn sleep");
        cgroup
            .place(child.id())
            .expect("place child in the sandbox cgroup");
        let members =
            std::fs::read_to_string(cgroup.path().join("cgroup.procs")).expect("read cgroup.procs");
        assert!(members
            .lines()
            .any(|line| line.trim() == child.id().to_string()));
        let memory = std::fs::read_to_string(cgroup.path().join("memory.max")).expect("memory.max");
        assert_eq!(memory.trim(), (64 * 1024 * 1024).to_string());
        let pids = std::fs::read_to_string(cgroup.path().join("pids.max")).expect("pids.max");
        assert_eq!(pids.trim(), "16");
        let _ = child.kill();
        let _ = child.wait();
        cgroup.close();
    }

    #[test]
    fn allow_net_leaves_the_host_network_shared() {
        let args = bwrap_args(&spec(Mode::WorkspaceWrite, true));
        assert!(!args.iter().any(|arg| arg == "--unshare-net"));
    }

    #[test]
    fn an_allowlist_unshares_network_even_when_allow_net_is_true() {
        let mut spec = spec(Mode::WorkspaceWrite, true);
        spec.net_allowlist = vec!["api.example.com".to_string()];
        let args = bwrap_args(&spec);
        assert!(
            args.iter().any(|arg| arg == "--unshare-net"),
            "strict allowlist must not share the host network namespace: {args:?}"
        );
    }

    #[test]
    fn profile_probe_rejects_a_runner_that_cannot_start() {
        assert!(!probe_bwrap_profile(
            Path::new("/bin/false"),
            &spec(Mode::WorkspaceWrite, true)
        ));
    }

    #[test]
    fn profile_probe_checks_the_real_workspace_profile_not_just_the_binary() {
        let Some(bwrap) = bwrap_path() else {
            return;
        };
        let mut bad = spec(Mode::WorkspaceWrite, true);
        bad.workspace = "/this/path/does/not/exist".to_string();
        assert!(
            !probe_bwrap_profile(&bwrap, &bad),
            "a workspace bind that cannot start must reject the profile instead of \
             falling through to a run that dies at spawn"
        );

        let workspace = format!("/tmp/agent-probe-{}", std::process::id());
        std::fs::create_dir_all(&workspace).expect("create a real workspace for the probe");
        let mut good = spec(Mode::WorkspaceWrite, true);
        good.workspace.clone_from(&workspace);
        let accepted = probe_bwrap_profile(&bwrap, &good);
        let _ = std::fs::remove_dir_all(&workspace);
        assert!(
            accepted,
            "the installed bwrap must accept the same profile the enforcer builds"
        );
    }
}
