//! Windows containment: a write-restricted token inside a job object.
//!
//! Two rings, and each answers a question the other cannot.
//!
//! * The **job object** (`job_windows.rs`) owns lifetime and resources: the kernel
//!   kills every process in the job when its last handle closes
//!   (KILL_ON_JOB_CLOSE), and it caps commit memory per process, commit memory for
//!   the whole job, and the number of live processes.
//! * The **restricted token** (`windows_acl.rs`) owns writes: a
//!   `WRITE_RESTRICTED` token intersects the child's write access with the
//!   workspace and private-temp capability SIDs. Reads, network and process
//!   visibility are not restricted; `support()` says so instead of claiming a
//!   boundary the kernel was not given.
//!
//! Because a primary token cannot be lowered in place, the restriction is installed
//! by re-executing the harness as a wrapper and letting *it* start the real command
//! with the restricted token — the same shape `linux.rs` uses for Landlock. The
//! wrapper is adopted into this execution's job before it runs, so the restricted
//! child is born inside the job.

use std::collections::{HashSet, VecDeque};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use h_agent_core::{Error, ErrorKind, Result as CoreResult};

use crate::appcontainer;
use crate::job_windows::{
    self, close_handle, create_job, empty_limits_error, format_bytes, set_limits, Limits,
    CREATE_SUSPENDED, DEFAULT_LIMITS,
};
use crate::windows_acl::{self, WrapperSpec, HELPER_ENV};
use crate::{Enforcement, Enforcer, Spec, Support, ERR_CLOSED, ERR_UNAVAILABLE};

/// `CommandLineToArgvW`'s inverse, for the subset that matters: a quote when the
/// argument is empty or holds a space, a tab or a quote; backslashes are doubled
/// only when they precede a quote. Getting this wrong silently changes the tool's
/// argv, so it is a function with a test rather than an inline `format!`.
/// Normalize only the spelling Windows treats as equivalent: slashes, case,
/// and trailing separators. Do not canonicalize paths that may not exist yet.
pub(crate) fn normalize_path(path: &str) -> String {
    let mut normalized = path.replace('/', "\\").to_ascii_lowercase();
    while normalized.len() > 3 && normalized.ends_with('\\') {
        normalized.pop();
    }
    normalized
}

pub(super) fn quote_argument(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '\n', '\x0b', '"']) {
        return argument.to_string();
    }
    let mut out = String::with_capacity(argument.len() + 2);
    out.push('"');
    let mut backslashes = 0;
    for character in argument.chars() {
        match character {
            // Counted, not emitted: a run of backslashes only means something when a
            // quote follows it, so the run is flushed by whichever arm comes next.
            '\\' => {
                backslashes += 1;
                continue;
            }
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                backslashes = 0;
                out.push('"');
                continue;
            }
            _ => {}
        }
        out.extend(std::iter::repeat_n('\\', backslashes));
        backslashes = 0;
        out.push(character);
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// The child's command line: the program quoted, then either the raw line the
/// runner supplied (verbatim — its quotes are the shell's grammar, not ours) or
/// each argument quoted for `CommandLineToArgvW`.
///
/// The two forms are exclusive. Passing a raw line through the argument quoting
/// would turn `/c echo "a&b|c"` into `/c echo a&b|c`, and a shell would then
/// read the pipe as a pipe.
pub(super) fn child_command_line(program: &OsStr, args: &[String], raw: Option<&str>) -> String {
    let mut command_line = quote_argument(&program.to_string_lossy());
    match raw {
        Some(raw) => {
            if !raw.is_empty() {
                command_line.push(' ');
                command_line.push_str(raw);
            }
        }
        None => {
            for argument in args {
                command_line.push(' ');
                command_line.push_str(&quote_argument(argument));
            }
        }
    }
    command_line
}

pub(super) fn is_temp_dir(path: &Path) -> bool {
    let Some(temp) = std::env::var_os("TEMP")
        .or_else(|| std::env::var_os("TMP"))
        .map(PathBuf::from)
        .or_else(|| Some(std::env::temp_dir()))
    else {
        return false;
    };
    match (std::fs::canonicalize(path), std::fs::canonicalize(temp)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

pub(crate) static PLATFORM: WindowsPlatform = WindowsPlatform;

pub(crate) struct WindowsPlatform;

impl crate::Platform for WindowsPlatform {
    fn support(&self) -> Support {
        if !windows_acl::available() && !appcontainer::available() {
            return Support {
                filesystem: false,
                network: false,
                process_tree: true,
                enforced: false,
                detail: format!(
                    "windows: neither an AppContainer profile nor a restricted-token backend is available for this process, so only \
                     the job object applies — process tree, per-process and per-job commit memory \
                     and a process-count cap. Filesystem and network are NOT confined, so \
                     read-only is refused and workspace-write reports filesystem=false rather \
                     than silently downgrading to 'process limits only'{}",
                    appcontainer::unavailable_hint()
                ),
            };
        }
        if appcontainer::available() {
            return Support {
                filesystem: true,
                network: true,
                process_tree: true,
                enforced: true,
                detail: "windows: AppContainer package SID with per-path read/write grants and a \
                         job object that owns lifetime and memory; network is all-or-nothing \
                         (internetClient when allowed, no socket otherwise)"
                    .to_string(),
            };
        }
        Support {
            filesystem: true,
            // `WRITE_RESTRICTED` intersects writes only. There is no package
            // capability and no network namespace here; claiming network confinement
            // would be a lie.
            network: false,
            process_tree: true,
            enforced: true,
            detail: "windows: write-restricted token (workspace and private temp only; reads, \
                     network and process visibility are NOT confined) inside a job object that \
                     owns lifetime and memory"
                .to_string(),
        }
    }

    fn install(&self, spec: &Spec, _logger: &dyn crate::Logger) -> CoreResult<Box<dyn Enforcer>> {
        // AppContainer is the stronger backend: it confines reads as well as
        // writes and can deny the network by omitting `internetClient`. It is
        // preferred when available. The restricted-token backend remains the
        // fallback because some hosts cannot create an AppContainer profile.
        // A host allowlist needs host-level mediation; neither Windows backend
        // has it, so an allowlist stays on the partial backend rather than
        // pretending the AppContainer's all-or-nothing network is a target list.
        let use_appcontainer = appcontainer::available() && spec.net_allowlist.is_empty();
        if !use_appcontainer && !windows_acl::available() {
            return Err(Error::new(
                ErrorKind::Refused,
                "sandbox: windows: this host cannot create an AppContainer or a restricted token, so the requested mode cannot be enforced",
            ));
        }
        let self_path = match spec.wrapper.as_deref() {
            Some(path) => PathBuf::from(path),
            None => std::env::current_exe().map_err(|error| {
                Error::new(
                    ErrorKind::Io,
                    format!("sandbox: windows: cannot find the harness executable: {error}"),
                )
            })?,
        };
        let app_spec = use_appcontainer.then(|| appcontainer::WrapperSpec {
            mode: spec.mode.as_str().to_string(),
            workspace: spec.workspace.clone(),
            extra_write: spec.extra_write.clone(),
            extra_read: spec.extra_read.clone(),
            allow_net: spec.allow_net,
            raw_cmd_line: None,
        });
        Ok(Box::new(JobEnforcer::new(
            job_limits_for(spec),
            self_path,
            spec,
            app_spec,
        )?))
    }
}

/// Map the frozen [`Spec`] to job limits.
///
/// The Windows wrapper is one process and the command it starts is a second;
/// `allow_spawn == false` caps the job at exactly those two. A third process
/// creation (`cmd.exe`, `node` running a helper) is refused by the kernel with
/// `JOB_OBJECT_LIMIT_ACTIVE_PROCESS`. Calls that keep the default `true` retain
/// the historical resource ceiling.
fn job_limits_for(spec: &Spec) -> Limits {
    let mut limits = DEFAULT_LIMITS;
    if !spec.allow_spawn {
        limits.active_processes = limits.active_processes.min(2);
    }
    limits
}

struct JobState {
    /// Apply'd, awaiting AfterStart, in call order.
    pending: VecDeque<job_windows::Handle>,
    /// Every job handle not yet closed.
    live: HashSet<job_windows::Handle>,
    closed: bool,
}

pub(crate) struct JobEnforcer {
    state: Mutex<JobState>,
    limits: Limits,
    /// The harness binary, re-executed as the container wrapper.
    self_path: PathBuf,
    /// The ACL-token confinement, used when no AppContainer was requested.
    acl_spec: WrapperSpec,
    /// The AppContainer confinement; `Some` selects that backend.
    app_spec: Option<appcontainer::WrapperSpec>,
    /// Hosts the caller asked to allow, retained only to explain why a
    /// host-allowlist request fell back to the write-only backend.
    net_allowlist: Vec<String>,
}

impl JobEnforcer {
    pub(crate) fn new(
        limits: Limits,
        self_path: PathBuf,
        spec: &Spec,
        app_spec: Option<appcontainer::WrapperSpec>,
    ) -> CoreResult<Self> {
        if limits.process_memory_bytes == 0
            && limits.job_memory_bytes == 0
            && limits.active_processes == 0
        {
            return Err(empty_limits_error());
        }
        let acl_spec = WrapperSpec {
            mode: spec.mode.as_str().to_string(),
            workspace: spec.workspace.clone(),
            extra_write: spec.extra_write.clone(),
            extra_read: spec.extra_read.clone(),
            allow_net: spec.allow_net,
            raw_cmd_line: None,
        };
        // Probe the host now: a machine that cannot create or configure a job
        // object must fail at New, not at the first command.
        let probe = create_job()?;
        if let Err(error) = set_limits(probe, limits) {
            let _ = close_handle(probe);
            return Err(error);
        }
        close_handle(probe)?;
        Ok(Self {
            state: Mutex::new(JobState {
                pending: VecDeque::new(),
                live: HashSet::new(),
                closed: false,
            }),
            limits,
            self_path,
            acl_spec,
            app_spec,
            net_allowlist: spec.net_allowlist.clone(),
        })
    }
}

impl Enforcer for JobEnforcer {
    fn name(&self) -> &str {
        if self.app_spec.is_some() {
            "windows-job-object+appcontainer"
        } else {
            "windows-job-object+acl-restricted-token"
        }
    }

    fn support(&self) -> Support {
        if self.app_spec.is_some() {
            return Support {
                filesystem: true,
                network: true,
                process_tree: true,
                enforced: true,
                detail: format!(
                    "windows: AppContainer package SID (reads and writes only by named grants; workspace is the write root; {} extra write paths, {} extra read paths), network {}, inside a job object (process tree via KILL_ON_JOB_CLOSE, process memory {}, job memory {}, active processes {})",
                    self.acl_spec.extra_write.len(),
                    self.acl_spec.extra_read.len(),
                    if self.acl_spec.allow_net {
                        "allows internetClient"
                    } else {
                        "has no outbound socket capability"
                    },
                    format_bytes(self.limits.process_memory_bytes),
                    format_bytes(self.limits.job_memory_bytes),
                    self.limits.active_processes
                ),
            };
        }
        let allowlist_note = if self.net_allowlist.is_empty() {
            "extra_read is ignored because reads are unrestricted".to_string()
        } else {
            format!(
                "{} host allowlist entries were requested, but this backend has no \
                 host-level filter, so network is NOT confined; extra_read is ignored \
                 because reads are unrestricted",
                self.net_allowlist.len()
            )
        };
        Support {
            filesystem: true,
            network: false,
            process_tree: true,
            enforced: true,
            detail: format!(
                "windows: write-restricted token ({} write to the workspace; reads, network and \
                 process visibility are NOT confined; {} extra write paths; {}) inside a job \
                 object (process tree via KILL_ON_JOB_CLOSE, process memory {}, job memory {}, \
                 active processes {})",
                if self.acl_spec.mode == "workspace-write" {
                    "read and"
                } else {
                    "no"
                },
                self.acl_spec.extra_write.len(),
                allowlist_note,
                format_bytes(self.limits.process_memory_bytes),
                format_bytes(self.limits.job_memory_bytes),
                self.limits.active_processes
            ),
        }
    }

    fn enforcement(&self) -> Enforcement {
        if self.app_spec.is_some() {
            // The AppContainer grants reads and writes only by name and the
            // capability list decides whether a socket can leave the process.
            Enforcement::Full
        } else {
            // Write-only confinement is a real restriction, but it is not the
            // full file/network boundary the mode name can suggest.
            Enforcement::Partial
        }
    }

    fn can_deny_spawn(&self) -> bool {
        true
    }

    fn apply(&self, command: &mut std::process::Command) -> CoreResult<()> {
        use std::os::windows::process::CommandExt;

        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.closed {
            return Err(Error::new(
                ErrorKind::Conflict,
                format!("sandbox: apply on \"{}\": {}", self.name(), ERR_CLOSED),
            ));
        }

        let job = create_job()?;
        if let Err(error) = set_limits(job, self.limits) {
            let _ = close_handle(job);
            return Err(error);
        }

        // A raw command line cannot ride on the command itself: `raw_arg` text is
        // invisible to `Command::get_args`, and the wrapper below rebuilds the line
        // from program and args. The runner therefore leaves it in
        // `RAW_CMDLINE_ENV`; taking it here — into the payload, out of the
        // environment — is also the signal that it was taken at all: a runner that
        // comes back to this variable still set knows the enforcer did not wrap.
        let raw = command
            .get_envs()
            .find(|(key, _)| *key == std::ffi::OsStr::new(crate::RAW_CMDLINE_ENV))
            .and_then(|(_, value)| value.map(|value| value.to_string_lossy().into_owned()));
        command.env_remove(crate::RAW_CMDLINE_ENV);

        // The confinement is installed by the wrapper, which is why the command is
        // rewritten here rather than merely flagged: neither a restricted token nor
        // an AppContainer attribute list can be attached to an already-running
        // process. The wrapper is what lands in the job and is resumed above; its
        // child inherits the job, so the tree still dies whole.
        if let Some(app) = &self.app_spec {
            let mut spec = app.clone();
            spec.raw_cmd_line = raw;
            let payload = serde_json::to_string(&spec).map_err(|error| {
                let _ = close_handle(job);
                Error::new(
                    ErrorKind::Invalid,
                    format!("sandbox: windows: cannot encode the AppContainer spec: {error}"),
                )
            })?;
            command.env(appcontainer::HELPER_ENV, payload);
        } else {
            let mut spec = self.acl_spec.clone();
            spec.raw_cmd_line = raw;
            let payload = serde_json::to_string(&spec).map_err(|error| {
                let _ = close_handle(job);
                Error::new(
                    ErrorKind::Invalid,
                    format!("sandbox: windows: cannot encode the ACL spec: {error}"),
                )
            })?;
            command.env(HELPER_ENV, payload);
        }
        if let Err(error) = crate::wrap_command(command, &self.self_path, &[]) {
            let _ = close_handle(job);
            return Err(error);
        }

        // And the flag has to be set *after* the rewrite: `wrap_command` replaces the
        // command whole, so a flag set before it is simply gone.
        command.creation_flags(CREATE_SUSPENDED);

        state.pending.push_back(job);
        state.live.insert(job);
        Ok(())
    }

    fn after_start(&self, pid: u32) -> CoreResult<()> {
        let job = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.closed {
                return Err(Error::new(
                    ErrorKind::Conflict,
                    format!("sandbox: after start pid {}: {}", pid, ERR_CLOSED),
                ));
            }
            match state.pending.pop_front() {
                Some(job) => job,
                None => {
                    return Err(Error::new(
                        ErrorKind::Refused,
                        format!(
                            "sandbox: after start pid {} without a preceding Apply: {}",
                            pid, ERR_UNAVAILABLE
                        ),
                    ))
                }
            }
        };

        let fail = |error: Error| -> CoreResult<()> {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.live.remove(&job);
            let _ = job_windows::terminate_job(job, 1);
            let _ = close_handle(job);
            Err(Error::new(
                ErrorKind::Refused,
                format!("sandbox: adopt pid {}: {}", pid, error.message()),
            ))
        };

        let process = match job_windows::process_handle_for(pid) {
            Ok(handle) => handle,
            Err(error) => return fail(error),
        };
        let assigned = job_windows::assign_to_job(job, process);
        let _ = close_handle(process);
        if let Err(error) = assigned {
            return fail(error);
        }
        if let Err(error) = job_windows::resume_process(pid) {
            return fail(error);
        }
        Ok(())
    }

    fn abort_apply(&self) {
        let job = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.closed {
                return;
            }
            match state.pending.pop_front() {
                Some(job) => {
                    state.live.remove(&job);
                    job
                }
                None => return,
            }
        };
        let _ = close_handle(job);
    }

    fn denial_signatures(&self) -> &'static [&'static str] {
        // The ACL backend denies a write with ERROR_ACCESS_DENIED; Windows
        // localizes the text, so both the English and Chinese forms are kept.
        &["access is denied", "access to the path", "拒绝访问"]
    }

    fn runner_failure_signatures(&self) -> &'static [&'static str] {
        // The restricted-token wrapper prints this before it fails to start
        // the child; the command never ran when this line is present.
        &["h-agent: sandbox:", "h-agent: sandbox wrapper:"]
    }

    fn runner_failure_exit_codes(&self) -> &'static [i32] {
        // helper_code returns 1 on every wrapper-side failure.
        &[1]
    }

    fn close(&self) -> CoreResult<()> {
        let jobs = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.closed {
                return Ok(());
            }
            state.closed = true;
            let jobs: Vec<_> = state.live.drain().collect();
            state.pending.clear();
            jobs
        };
        let mut first_error = None;
        for job in jobs {
            if let Err(error) = close_handle(job) {
                first_error.get_or_insert(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}
