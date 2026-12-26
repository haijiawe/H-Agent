//! Containment for the processes the harness starts: Windows job objects,
//! Linux Landlock, macOS `sandbox-exec`.
//!
//! Layer L1. This crate knows about the operating system and nothing about
//! sessions, tools or models. Its job is to answer one question honestly: what
//! can this host actually enforce, and did we install it?
//!
//! The fail-closed rule is the reason the crate exists. `full-access` returns a
//! no-op enforcer that says it enforces nothing; every other mode either
//! installs a real restriction or returns an error. A mode name must never
//! describe a guarantee the kernel was not given.

#![forbid(unsafe_op_in_unsafe_fn)]

use std::fmt;
use std::path::{Component, Path, PathBuf};

use h_agent_core::Result as CoreResult;
pub use h_agent_core::{Error, ErrorKind};

#[path = "platform/noop.rs"]
mod noop;
#[path = "policy/resolve.rs"]
mod resolve;

#[cfg(target_os = "windows")]
#[path = "platform/appcontainer.rs"]
mod appcontainer;
#[cfg(target_os = "windows")]
#[path = "platform/job_windows.rs"]
mod job_windows;
#[cfg(target_os = "linux")]
#[path = "platform/linux.rs"]
mod linux;
#[cfg(target_os = "windows")]
#[path = "platform/windows.rs"]
mod windows;
#[cfg(target_os = "windows")]
#[path = "platform/windows_acl.rs"]
mod windows_acl;
#[cfg(target_os = "windows")]
#[path = "platform/windows_ffi.rs"]
mod windows_ffi;

#[cfg(target_os = "macos")]
#[path = "platform/darwin.rs"]
mod darwin;
#[cfg(target_os = "macos")]
#[path = "platform/proxy.rs"]
mod proxy;

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
#[path = "platform/unsupported.rs"]
mod unsupported;

/// Stable text for an invalid [`Spec`].
pub const ERR_INVALID_SPEC: &str = "sandbox: invalid spec";
/// Stable text for a host that cannot enforce the requested mode.
pub const ERR_UNAVAILABLE: &str = "sandbox: restrictions unavailable on this host";
/// Stable text for use of an enforcer after [`Enforcer::close`].
pub const ERR_CLOSED: &str = "sandbox: enforcer is closed";

/// Name of the variable that carries a raw Windows command line into the
/// wrapper this crate inserts.
///
/// The exec runner sets it before asking for a command to be wrapped, because
/// `raw_arg` text is invisible to `Command::get_args` and a rebuild from program
/// and args would re-quote it. The wrapper reads it, appends it verbatim to the
/// child's line and removes it before starting the child. The literal is
/// declared a second time in `h-agent-exec` (the two crates sit side by side and
/// neither may depend on the other); `crates/cli` has a test that they agree.
pub const RAW_CMDLINE_ENV: &str = "H_AGENT_EXEC_RAW_CMDLINE";

/// Name of the variable that tells a wrapper the original command asked for
/// an empty environment plus only the entries it names.
///
/// `std::process::Command` exposes `env_clear` by clearing inherited state but
/// offers no way to read that flag back; `get_envs` only lists explicit entries.
/// The exec runner therefore sets this marker after its env policy is applied,
/// and `wrap_command` consumes it and calls `env_clear` on the wrapper. Direct
/// `Command` callers that never clear their environment do not set it, so
/// `wrap_command` preserves their normal inheritance instead of dropping
/// `SystemRoot` and failing every spawn.
///
/// The literal is declared a second time in `h-agent-exec`, and a test in
/// `crates/runtime` checks both spellings agree.
pub const ENV_ISOLATED_ENV: &str = "H_AGENT_EXEC_ENV_ISOLATED";

/// The three policy names from the config file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// No writes at all.
    ReadOnly,
    /// Writes only below the workspace (plus explicitly named extra paths).
    WorkspaceWrite,
    /// No restrictions; the child has the harness's own privileges.
    FullAccess,
}

impl Mode {
    /// The config spelling. This exact string is what appears in config files
    /// and in `h-agent doctor` output, so it is part of the contract.
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::ReadOnly => "read-only",
            Mode::WorkspaceWrite => "workspace-write",
            Mode::FullAccess => "full-access",
        }
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Parse a config spelling. Returns `None` for anything else: a typo must be an
/// invalid spec, not silently the most permissive mode.
pub fn mode_from_str(raw: &str) -> Option<Mode> {
    match raw {
        "read-only" => Some(Mode::ReadOnly),
        "workspace-write" => Some(Mode::WorkspaceWrite),
        "full-access" => Some(Mode::FullAccess),
        _ => None,
    }
}

/// Kernel resource ceilings applied to a sandboxed child. They are separate
/// from file and network policy: a command can be perfectly confined on disk
/// and still exhaust the host's memory or process table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceLimits {
    /// `memory.max`, in bytes. `None` leaves memory uncapped.
    pub memory_max_bytes: Option<u64>,
    /// `pids.max`. `None` leaves the process count uncapped.
    pub pids_max: Option<u32>,
    /// `cpu.max`, in the kernel's `"quota period"` spelling (for example
    /// `"400000 100000"` for four CPUs). `None` leaves CPU uncapped.
    pub cpu_max: Option<String>,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            // Enough for a browser build or a test shard, low enough that a
            // runaway program cannot take the machine down before the timeout.
            memory_max_bytes: Some(4 * 1024 * 1024 * 1024),
            pids_max: Some(512),
            // CPU is not delegated on every host (WSL's default hierarchy
            // exposes memory and pids but not cpu), so a default here would
            // turn a working memory cap into a refused sandbox. Operators who
            // need it can set the field explicitly.
            cpu_max: None,
        }
    }
}

impl ResourceLimits {
    pub fn is_empty(&self) -> bool {
        self.memory_max_bytes.is_none() && self.pids_max.is_none() && self.cpu_max.is_none()
    }
}

/// One execution's requested guarantee.
///
/// `workspace` must be absolute; it is resolved (symlinks included) by [`new`],
/// because a rule attached to a symlink applies to its target and the target is
/// normally the broader thing. Guessing in the other direction would be a
/// sandbox that is quietly wider than the caller asked for.
#[derive(Debug, Clone)]
pub struct Spec {
    pub mode: Mode,
    pub workspace: String,
    pub allow_net: bool,
    pub extra_write: Vec<String>,
    /// Directories and files the child may read even though they sit outside the
    /// workspace. Only platforms that deny reads by default need this: on Windows
    /// an AppContainer starts with nothing readable, so a tool that wants its own
    /// configuration (`~/.gitconfig`, `%APPDATA%`) would otherwise fail. On Linux the
    /// Landlock policy here grants writes only — reads are never restricted — so this
    /// list is a no-op there; on macOS it becomes `file-read*` rules.
    pub extra_read: Vec<String>,
    /// cgroup v2 ceilings when the host can create a delegated cgroup. The
    /// platform reports an unavailable cgroup in [`Support::detail`] instead of
    /// pretending the ceilings exist.
    pub resources: ResourceLimits,
    /// Hostnames a `shell` child may reach through the sandbox's outbound
    /// proxy. Empty plus `allow_net` means the whole network; empty plus
    /// `!allow_net` means none. Entries are exact hosts or `*.suffix` wildcards.
    pub net_allowlist: Vec<String>,
    /// Whether the confined process may create further processes. `true` is the
    /// historical behaviour (shell commands can run subprocesses). A plugin
    /// manifest without the `spawn` permission sets this to `false`; backends
    /// that can enforce it (Windows job objects) cap the process tree after the
    /// wrapper and the plugin itself. Ask [`Enforcer::can_deny_spawn`] before
    /// promising the caller that process creation is blocked.
    pub allow_spawn: bool,
    /// The executable that hosts the re-exec wrapper, when that is not this
    /// process. The wrapper must call [`maybe_exec_helper`] as its first
    /// statement; `h-agent` does, and so does the sandbox's own test child. A
    /// host library that embeds this crate points it at itself.
    pub wrapper: Option<String>,
}

impl Spec {
    /// A spec with no workspace and no extra paths. Callers fill in what the
    /// mode needs; `full-access` deliberately ignores both.
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            workspace: String::new(),
            allow_net: false,
            extra_write: Vec::new(),
            extra_read: Vec::new(),
            resources: ResourceLimits::default(),
            net_allowlist: Vec::new(),
            allow_spawn: true,
            wrapper: None,
        }
    }
}

/// How completely the selected backend enforces the requested policy.
///
/// This is separate from [`Support`]: support describes what the mechanism
/// can do on this host, while enforcement describes what this backend actually
/// applies to the current process. Windows reports `Partial` because its
/// restricted token confines writes only; full-access reports `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enforcement {
    /// Every promised file effect is confined.
    Full,
    /// A real restriction is installed, but it covers only a subset of the
    /// dimensions the mode name suggests.
    Partial,
    /// No restriction is installed.
    None,
}

impl Enforcement {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Partial => "partial",
            Self::None => "none",
        }
    }
}

/// What a host can guarantee. The zero value guarantees nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Support {
    /// Can restrict write paths.
    pub filesystem: bool,
    /// Can restrict network sockets.
    pub network: bool,
    /// Can guarantee descendants die with the parent.
    pub process_tree: bool,
    /// Whether a restriction is actually installed right now. `false` from
    /// [`available`] is a statement about that call, not about the machine.
    pub enforced: bool,
    /// Human-readable explanation, used by `h-agent doctor` and error messages.
    pub detail: String,
}

/// The logger the sandbox uses for the two decisions an operator must see:
/// "workspace-write is partially enforced" and "no restrictions installed".
pub trait Logger: Send + Sync {
    fn debug(&self, message: &str);
    fn warn(&self, message: &str);
}

/// A logger that discards everything, for callers that do not configure one.
#[derive(Debug, Default)]
pub struct NoopLogger;

impl Logger for NoopLogger {
    fn debug(&self, _message: &str) {}
    fn warn(&self, _message: &str) {}
}

/// One installed restriction, reusable across many executions.
///
/// Implementations must be idempotent and safe to call from several threads:
/// the tool layer can run concurrent commands under one enforcer.
pub trait Enforcer: Send + Sync {
    /// Stable name used in errors and `h-agent doctor`.
    fn name(&self) -> &str;

    /// What this enforcer actually installed.
    fn support(&self) -> Support;

    /// How completely this enforcer applies the mode it was installed for.
    /// Defaults to `Full` because every non-noop backend in this crate either
    /// installs a real restriction or refuses; Windows overrides it.
    fn enforcement(&self) -> Enforcement {
        Enforcement::Full
    }

    /// Whether this installed backend can enforce `allow_spawn == false`.
    /// Only Windows job objects can cap the tree at wrapper + plugin; Landlock,
    /// Seatbelt and bwrap policies here do not reliably deny exec/fork.
    fn can_deny_spawn(&self) -> bool {
        false
    }

    /// Install the restriction on a command that is about to be spawned.
    /// Returning `Err` means the caller must not start the process.
    fn apply(&self, command: &mut std::process::Command) -> CoreResult<()>;

    /// Release anything [`apply`](Enforcer::apply) prepared for a command that
    /// never started. Called exactly once on spawn failure, never after success.
    fn abort_apply(&self) {}

    /// The second half of the Windows handshake: adopt the just-spawned child
    /// into its job and resume it. Implementations that do not suspend the
    /// child leave this as the default no-op.
    fn after_start(&self, _pid: u32) -> CoreResult<()> {
        Ok(())
    }

    /// Lowercase stderr signatures that mean this backend denied a file effect
    /// after the command ran. DSH keeps this dialect per runner: `bwrap` uses
    /// EROFS text, Landlock uses EACCES, Seatbelt uses EPERM. Consumers must
    /// match case-insensitively and must not union signatures across backends.
    fn denial_signatures(&self) -> &'static [&'static str] {
        &[]
    }

    /// Lowercase stderr signatures that identify the runner itself failing
    /// before the wrapped command executed. A runner failure is different from
    /// a denial: the command never ran, so retrying the command cannot help.
    fn runner_failure_signatures(&self) -> &'static [&'static str] {
        &[]
    }

    /// Exit codes that a runner-failure signature is allowed to match. Empty
    /// means any nonzero exit. Landlock uses its dedicated 125, and the
    /// Windows restricted-token wrapper exits 1 before the child starts.
    fn runner_failure_exit_codes(&self) -> &'static [i32] {
        &[]
    }

    /// Benign stderr lines excluded before runner-failure matching. DSH keeps
    /// this per rule so a launcher's "partial enforcement" notice is never
    /// classified as a fatal runner failure.
    fn runner_failure_informational_lines(&self) -> &'static [&'static str] {
        &[]
    }

    /// Release handles. Must be safe to call more than once.
    fn close(&self) -> CoreResult<()>;
}

/// The concrete fail-closed error. It carries the host's [`Support`] so a
/// caller can print the same sentence the kernel would have said, instead of
/// inventing a reason.
#[derive(Debug, Clone)]
pub struct UnavailableError {
    pub mode: Mode,
    pub support: Support,
}

impl fmt::Display for UnavailableError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let detail = if self.support.detail.is_empty() {
            "this host reports no sandbox capability"
        } else {
            self.support.detail.as_str()
        };
        write!(
            formatter,
            "sandbox: mode {:?} cannot be enforced on this host: {}",
            self.mode.as_str(),
            detail
        )
    }
}

impl std::error::Error for UnavailableError {}

fn unavailable(mode: Mode, support: Support) -> Error {
    let concrete = UnavailableError {
        mode,
        support: support.clone(),
    };
    Error::new(ErrorKind::Refused, concrete.to_string()).with_source(concrete)
}

/// Select and install an enforcer for `spec`.
///
/// Returns `Err` whenever the caller must not run the command. The rulebook is:
///
/// 1. `full-access` returns the no-op enforcer (`enforced == false`); that is a
///    decision stated out loud, not an accident.
/// 2. `read-only` requires filesystem confinement. A process-tree or memory cap
///    cannot stop `echo x > C:\Windows\foo`, so refusing is the only honest
///    answer where paths cannot be confined.
/// 3. `workspace-write` may be partially enforced when at least one real
///    dimension exists, but [`Support::filesystem`] must stay `false` and the
///    detail must name the missing dimension. The operator's next move after a
///    refusal is `full-access`, which is strictly less restricted; hiding a
///    partial guarantee is worse than reporting it.
/// 4. A platform that claims a capability and then fails to install it is an
///    error, never a silent downgrade.
pub fn new(spec: Spec, logger: Option<&dyn Logger>) -> CoreResult<Box<dyn Enforcer>> {
    new_with(spec, logger, current_platform())
}

/// [`new`] with the platform injected, so the fail-closed branches are testable
/// on every host instead of only on a machine that happens to lack a sandbox.
fn new_with(
    spec: Spec,
    logger: Option<&dyn Logger>,
    platform: &dyn Platform,
) -> CoreResult<Box<dyn Enforcer>> {
    let logger: &dyn Logger = logger.unwrap_or(&NoopLogger);
    let resolved = resolve::resolve_spec(spec)?;

    if resolved.mode == Mode::FullAccess {
        logger.debug("sandbox: no restrictions installed");
        return Ok(Box::new(noop::NoopEnforcer::new()));
    }

    let support = platform.support();
    if !enforceable(resolved.mode, &support) {
        logger.warn(&format!(
            "sandbox: requested mode is not enforceable on this host (mode: {}, detail: {})",
            resolved.mode, support.detail
        ));
        return Err(unavailable(resolved.mode, support));
    }
    if resolved.mode == Mode::WorkspaceWrite && !support.filesystem {
        logger.warn(&format!(
            "sandbox: workspace-write is partially enforced on this host (unenforced: filesystem, detail: {})",
            support.detail
        ));
    }

    let enforcer = match platform.install(&resolved, logger) {
        Ok(enforcer) => enforcer,
        Err(error) => {
            return Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "sandbox: install for mode {:?}: {}: {}",
                    resolved.mode.as_str(),
                    error.message(),
                    ERR_UNAVAILABLE
                ),
            )
            .with_source(error))
        }
    };
    let got = enforcer.support();
    if !got.enforced {
        return Err(Error::new(
            ErrorKind::Refused,
            format!(
                "sandbox: install for mode {:?}: enforcer {:?} reports no enforcement (detail: {}): {}",
                resolved.mode.as_str(),
                enforcer.name(),
                got.detail,
                ERR_UNAVAILABLE
            ),
        ));
    }
    logger.debug(&format!(
        "sandbox: restrictions installed (mode: {}, enforcer: {}, detail: {})",
        resolved.mode,
        enforcer.name(),
        got.detail
    ));
    Ok(enforcer)
}

/// Report what this host can enforce without installing anything. Used by
/// `h-agent doctor`; `enforced` is always `false` here because nothing was
/// installed by this call.
pub fn available() -> Support {
    current_platform().support()
}

/// The mode-dependent part of the fail-closed matrix. See [`new`] rule 2/3.
fn enforceable(mode: Mode, support: &Support) -> bool {
    match mode {
        Mode::ReadOnly => support.filesystem,
        Mode::WorkspaceWrite => support.filesystem || support.process_tree,
        Mode::FullAccess => false,
    }
}

/// One host's capability, sealed behind a build target. It is a trait so the
/// fail-closed branches can be tested with a fake host.
trait Platform: Sync {
    fn support(&self) -> Support;
    fn install(&self, spec: &Spec, logger: &dyn Logger) -> CoreResult<Box<dyn Enforcer>>;
}

#[cfg(target_os = "windows")]
fn current_platform() -> &'static dyn Platform {
    &windows::PLATFORM
}

#[cfg(target_os = "linux")]
fn current_platform() -> &'static dyn Platform {
    &linux::PLATFORM
}

#[cfg(target_os = "macos")]
fn current_platform() -> &'static dyn Platform {
    &darwin::PLATFORM
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn current_platform() -> &'static dyn Platform {
    &unsupported::PLATFORM
}

/// The child side of the Landlock enforcer and of the Windows restricted-token
/// enforcer, and a no-op everywhere else.
///
/// The harness's `main` must call this as its first statement. When the process
/// was started as a wrapper, this does not return: on Linux it restricts the
/// current thread and replaces the process image with the real command; on
/// Windows it creates the write-restricted token, starts the real command with
/// `CreateProcessAsUserW`, waits for it, and exits with its status (a primary
/// token cannot be lowered in place, so there is no exec that could carry it).
pub fn maybe_exec_helper() {
    #[cfg(target_os = "linux")]
    linux::maybe_exec_helper();
    #[cfg(target_os = "windows")]
    if let Some(code) = appcontainer::helper_code() {
        std::process::exit(code);
    }
    #[cfg(target_os = "windows")]
    if let Some(code) = windows_acl::helper_code() {
        std::process::exit(code);
    }
}

/// Whether this host can create the Windows write-restricted token. Consulted by
/// the Windows enforcer so `support()` describes the machine, not a constant, and
/// by `h-agent doctor`.
#[cfg(target_os = "windows")]
pub fn windows_acl_available() -> bool {
    windows_acl::available()
}

/// Whether this host can create an AppContainer profile. The Windows enforcer
/// prefers AppContainer when this returns true and the policy has no host
/// allowlist; the cleanup command also uses it to remove profiles left by
/// older builds.
#[cfg(target_os = "windows")]
pub fn appcontainer_available() -> bool {
    appcontainer::available()
}

/// Delete the package profiles this crate created for this user, and report what
/// happened. Windows only: the other platforms do not leave identities behind.
///
/// See `appcontainer::prune` for why this is maintenance rather than tidiness.
#[cfg(target_os = "windows")]
pub fn prune_appcontainer_profiles() -> h_agent_core::Result<appcontainer::PruneReport> {
    appcontainer::prune()
}

/// Whether a path is a filesystem root. `workspace-write` at `/` (or `C:\`) is
/// `full-access` with extra steps, so it must be requested by name instead.
pub(crate) fn is_filesystem_root(path: &Path) -> bool {
    let mut components = path.components();
    match components.next() {
        Some(Component::Prefix(_)) => {
            matches!(components.next(), Some(Component::RootDir)) && components.next().is_none()
        }
        Some(Component::RootDir) => components.next().is_none(),
        _ => false,
    }
}

/// Canonicalize and strip the Windows verbatim prefix. The prefix is correct for
/// the kernel but makes every human-facing `Detail` string unreadable.
pub(crate) fn canonical_path(path: &Path) -> std::io::Result<PathBuf> {
    let resolved = std::fs::canonicalize(path)?;
    #[cfg(target_os = "windows")]
    {
        let text = resolved.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(rest));
        }
    }
    Ok(resolved)
}

/// Rewrite a command to start `program` with `prefix` arguments followed by the
/// original argv. Used by enforcers that must insert a wrapper executable — the
/// Unix ones for Landlock and `sandbox-exec`, and Windows for AppContainer, where
/// the container can only be handed to a child at `CreateProcessW`.
///
/// The environment is replayed explicitly: the exec runner has already applied
/// its env policy with `env_clear`, and a naive `Command::new` would inherit the
/// harness's whole environment and silently widen the child's view.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub(crate) fn wrap_command(
    command: &mut std::process::Command,
    program: &Path,
    prefix: &[&str],
) -> CoreResult<()> {
    let original_program = command.get_program().to_os_string();
    let original_args: Vec<std::ffi::OsString> =
        command.get_args().map(|arg| arg.to_os_string()).collect();
    let dir = command.get_current_dir().map(Path::to_path_buf);
    let mut envs: Vec<(std::ffi::OsString, Option<std::ffi::OsString>)> = command
        .get_envs()
        .map(|(key, value)| (key.to_os_string(), value.map(|v| v.to_os_string())))
        .collect();
    let isolated = envs.iter().any(|(key, value)| {
        key.as_os_str() == std::ffi::OsStr::new(ENV_ISOLATED_ENV) && value.is_some()
    });
    envs.retain(|(key, _)| key.as_os_str() != std::ffi::OsStr::new(ENV_ISOLATED_ENV));

    let mut wrapped = std::process::Command::new(program);
    wrapped.args(prefix.iter().map(std::ffi::OsString::from));
    wrapped.arg(original_program);
    wrapped.args(original_args);
    if let Some(dir) = dir {
        wrapped.current_dir(dir);
    }
    // Only clear when the original command had been isolated. Without the
    // marker the caller expects normal inheritance, and clearing would drop
    // SystemRoot on Windows and break CreateProcess. When isolated, clear first
    // and replay exactly what the original command carried: the exec runner
    // already added the platform loader variables it needs (see
    // `exec::process::env`), so the wrapper starts with the same environment as
    // the child it is about to launch — not the harness's full environment,
    // which can hold API keys. Inheriting here silently bypassed that policy.
    if isolated {
        wrapped.env_clear();
    }
    for (key, value) in envs {
        match value {
            Some(value) => {
                wrapped.env(key, value);
            }
            None => {
                wrapped.env_remove(key);
            }
        }
    }
    *command = wrapped;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeEnforcer {
        support: Support,
    }

    impl Enforcer for FakeEnforcer {
        fn name(&self) -> &str {
            "fake"
        }

        fn support(&self) -> Support {
            self.support.clone()
        }

        fn apply(&self, _command: &mut std::process::Command) -> CoreResult<()> {
            Ok(())
        }

        fn close(&self) -> CoreResult<()> {
            Ok(())
        }
    }

    struct FakePlatform {
        support: Support,
        install_support: Support,
        install_error: bool,
    }

    impl Platform for FakePlatform {
        fn support(&self) -> Support {
            self.support.clone()
        }

        fn install(&self, _spec: &Spec, _logger: &dyn Logger) -> CoreResult<Box<dyn Enforcer>> {
            if self.install_error {
                return Err(Error::new(ErrorKind::Refused, "boom"));
            }
            Ok(Box::new(FakeEnforcer {
                support: self.install_support.clone(),
            }))
        }
    }

    fn temp_workspace() -> String {
        let path = std::env::temp_dir().join(format!(
            "agent-sandbox-unit-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&path).expect("create temp workspace");
        canonical_path(&path)
            .expect("canonical temp workspace")
            .display()
            .to_string()
    }

    fn partial_support() -> Support {
        Support {
            filesystem: false,
            network: false,
            process_tree: true,
            enforced: false,
            detail: "process tree only; filesystem is NOT confined".to_string(),
        }
    }

    fn enforced_partial_support() -> Support {
        Support {
            filesystem: false,
            network: false,
            process_tree: true,
            enforced: true,
            detail: "process tree only; filesystem is NOT confined".to_string(),
        }
    }

    #[test]
    fn mode_spellings_are_stable() {
        assert_eq!(Mode::ReadOnly.as_str(), "read-only");
        assert_eq!(Mode::WorkspaceWrite.as_str(), "workspace-write");
        assert_eq!(Mode::FullAccess.as_str(), "full-access");
        assert_eq!(mode_from_str("read-only"), Some(Mode::ReadOnly));
        assert_eq!(mode_from_str("workspace-write"), Some(Mode::WorkspaceWrite));
        assert_eq!(mode_from_str("full-access"), Some(Mode::FullAccess));
        assert_eq!(mode_from_str("readonly"), None);
        assert_eq!(mode_from_str(""), None);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn wrap_command_does_not_inherit_harness_environment() {
        let secret = "H_AGENT_WRAP_LEAK_SENTINEL";
        let allowed = "H_AGENT_WRAP_ALLOWED_TEST";
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var(secret, "must-not-leak") };

        let mut command = std::process::Command::new("unused");
        command.env_clear();
        command.env(ENV_ISOLATED_ENV, "1");
        command.env(allowed, "yes");
        #[cfg(windows)]
        for name in ["SystemRoot", "SystemDrive", "windir", "COMSPEC", "PATHEXT"] {
            if let Ok(value) = std::env::var(name) {
                command.env(name, value);
            }
        }

        #[cfg(unix)]
        let (program, prefix): (std::path::PathBuf, Vec<&str>) =
            ("/bin/sh".into(), vec!["-c", "env; true"]);
        #[cfg(windows)]
        let (program, prefix): (std::path::PathBuf, Vec<&str>) = (
            std::env::var("COMSPEC")
                .unwrap_or_else(|_| "C:\\Windows\\System32\\cmd.exe".to_string())
                .into(),
            vec!["/S", "/C", "set & rem"],
        );

        wrap_command(&mut command, &program, &prefix).expect("wrap command");
        let output = command.output().expect("spawn wrapped command");
        let text = String::from_utf8_lossy(&output.stdout);
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::remove_var(secret) };

        assert!(
            text.contains(allowed),
            "the explicitly allowed variable must reach the child: {text}"
        );
        assert!(
            !text
                .to_ascii_lowercase()
                .contains(&ENV_ISOLATED_ENV.to_ascii_lowercase()),
            "the isolation marker reached the child: {text}"
        );
        assert!(
            !text
                .to_ascii_lowercase()
                .contains(&secret.to_ascii_lowercase()),
            "the wrapper inherited the harness environment: {text}"
        );
    }

    #[test]
    fn full_access_is_a_stated_noop() {
        let enforcer = new(Spec::new(Mode::FullAccess), None).expect("full access always installs");
        assert_eq!(enforcer.name(), "none");
        let support = enforcer.support();
        assert!(!support.filesystem);
        assert!(!support.network);
        assert!(!support.process_tree);
        assert!(!support.enforced);
        let mut command = std::process::Command::new("unused");
        assert!(enforcer.apply(&mut command).is_ok());
        assert!(enforcer.close().is_ok());
        assert!(enforcer.close().is_ok());
        assert_eq!(
            enforcer.apply(&mut command).unwrap_err().kind(),
            ErrorKind::Conflict
        );
    }

    #[test]
    fn invalid_workspace_is_a_spec_error() {
        let mut spec = Spec::new(Mode::ReadOnly);
        spec.workspace = "relative/path".to_string();
        let error = new(spec, None).err().expect("invalid spec must fail");
        assert_eq!(error.kind(), ErrorKind::Invalid);
        assert!(error.message().contains(ERR_INVALID_SPEC));
    }

    #[test]
    fn read_only_refused_when_filesystem_cannot_be_confined() {
        let platform = FakePlatform {
            support: partial_support(),
            install_support: enforced_partial_support(),
            install_error: false,
        };
        let mut spec = Spec::new(Mode::ReadOnly);
        spec.workspace = temp_workspace();
        let error = new_with(spec, None, &platform).err().expect("must refuse");
        assert_eq!(error.kind(), ErrorKind::Refused);
        assert!(error.message().contains("filesystem"));
    }

    #[test]
    fn workspace_write_refused_when_no_dimension_exists() {
        let platform = FakePlatform {
            support: Support::default(),
            install_support: Support::default(),
            install_error: false,
        };
        let mut spec = Spec::new(Mode::WorkspaceWrite);
        spec.workspace = temp_workspace();
        let error = new_with(spec, None, &platform).err().expect("must refuse");
        assert_eq!(error.kind(), ErrorKind::Refused);
        assert!(error.message().contains("cannot be enforced on this host"));
    }

    #[test]
    fn workspace_write_accepts_partial_enforcement_but_reports_filesystem_false() {
        let platform = FakePlatform {
            support: partial_support(),
            install_support: enforced_partial_support(),
            install_error: false,
        };
        let mut spec = Spec::new(Mode::WorkspaceWrite);
        spec.workspace = temp_workspace();
        let enforcer = new_with(spec, None, &platform).expect("partial enforcement is accepted");
        let support = enforcer.support();
        assert!(support.enforced);
        assert!(!support.filesystem);
        assert!(support.detail.contains("filesystem"));
    }

    #[test]
    fn install_error_is_reported_as_unavailable() {
        let platform = FakePlatform {
            support: partial_support(),
            install_support: enforced_partial_support(),
            install_error: true,
        };
        let mut spec = Spec::new(Mode::WorkspaceWrite);
        spec.workspace = temp_workspace();
        let error = new_with(spec, None, &platform).err().expect("must refuse");
        assert_eq!(error.kind(), ErrorKind::Refused);
        assert!(error.message().contains(ERR_UNAVAILABLE));
        assert!(error.message().contains("boom"));
    }

    #[test]
    fn enforcer_that_enforces_nothing_is_rejected() {
        let platform = FakePlatform {
            support: partial_support(),
            install_support: Support {
                detail: "nothing installed".to_string(),
                ..Support::default()
            },
            install_error: false,
        };
        let mut spec = Spec::new(Mode::WorkspaceWrite);
        spec.workspace = temp_workspace();
        let error = new_with(spec, None, &platform).err().expect("must refuse");
        assert_eq!(error.kind(), ErrorKind::Refused);
        assert!(error.message().contains("reports no enforcement"));
    }

    /// Enforcement may be claimed only when the mechanism behind it exists on this
    /// host. On Windows the mechanism is the write-restricted token.
    #[test]
    fn enforcement_is_claimed_only_when_the_mechanism_exists() {
        let support = available();
        #[cfg(target_os = "windows")]
        assert_eq!(
            support.enforced,
            windows_acl_available(),
            "windows must claim enforcement exactly when a restricted token can be built"
        );
        // Whatever the host, a claim of enforcement that contains nothing would be
        // the kind of lie a fail-closed sandbox exists to avoid.
        if support.enforced {
            assert!(
                support.filesystem || support.network,
                "enforcement was claimed with nothing contained: {support:?}"
            );
        }
    }
}
