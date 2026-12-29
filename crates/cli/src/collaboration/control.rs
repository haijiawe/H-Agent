//! The CLI's half of the subagent and team control panel.
//!
//! Prompting a child and dispatching a team both mean starting `h-agent`
//! again, in the background. Doing it in this process would hold the HTTP
//! handler for the length of a model turn and would put a provider inside the
//! server crate. This module owns the process handles so `POST /api/teams`
//! can answer before the team does, and so `POST .../stop` has something real
//! to stop instead of a pid guessed from a directory name.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use h_agent_plugin::{Host, LoadOptions};
use h_agent_protocol::{
    PluginCatalog, WorkbenchDetail, WorkbenchDraft, WorkbenchInfo, WorkbenchPluginConfig,
    WorkbenchPluginConfigDraft, WorkbenchPluginsConfig, WorkbenchPluginsDraft,
};
use h_agent_server::control_route::{
    Admin, CiActionReply, CiCommentRequest, CiMergeRequest, CiRerunReply, CiRerunRequest,
    CiReviewRequest, CiStatusReply, CiStatusRequest, GithubCredentialStatus, MarketInstallRequest,
    MarketMutationReply, MarketReport, MarketSearchReply, MarketSearchRequest, McpImportReply,
    McpImportRequest, McpImportScan, McpInstallRequest, McpOAuthStatus, McpProbeReply, McpReport,
    McpUpdateRequest, MutationReply, PluginCallReply, PluginCallRequest, PluginCompatibility,
    PluginImportReply, PluginImportRequest, PluginRouteReply, PluginRouteRequest,
    PluginUpdateReply, PrPublishReply, PrPublishRequest, Problem, PromptReply, SkillCreateRequest,
    SkillDetail, SkillInstallRequest, SkillOpenReply, SkillRootsUpdateRequest, SkillUpdateRequest,
    SkillsReport, SubagentSpawnReply, SubagentSpawnRequest, TeamDispatchReply, TeamDispatchRequest,
    TeamEnqueueRequest, TeamRoster, TeamRosterEntry, TeamStopReply, TeamTaskReply,
};

const NOT_FOUND: Problem = Problem::NotFound("no such child or board");

/// Map the team board's typed failure onto the route's problem vocabulary.
/// The board's own message names the task and the reason; the route keeps it.
fn map_team_error(error: h_agent_core::Error) -> Problem {
    match error.kind() {
        h_agent_core::ErrorKind::NotFound => Problem::NotFound("no such board or task"),
        h_agent_core::ErrorKind::Conflict => Problem::Conflict(error.message().to_string()),
        h_agent_core::ErrorKind::Invalid => Problem::Invalid(error.message().to_string()),
        h_agent_core::ErrorKind::Io => Problem::Io(error.message().to_string()),
        _ => Problem::Io(error.message().to_string()),
    }
}

/// Project one board task for the enqueue / retry reply. The waiting-on and
/// missing lists come from the board's own projection, so the browser sees the
/// same blocker view the CLI and tests do.
fn task_reply(board: &str, task: &h_agent_team::Task, root: &Path) -> TeamTaskReply {
    let view = h_agent_team::project(root)
        .ok()
        .and_then(|view| view.tasks.into_iter().find(|row| row.id == task.id));
    let (waiting_on, missing, ready) = match view {
        Some(row) => {
            let ready = row.is_ready();
            (row.waiting_on, row.missing, ready)
        }
        None => (Vec::new(), Vec::new(), false),
    };
    TeamTaskReply {
        board: board.to_string(),
        id: task.id.clone(),
        subject: task.subject.clone(),
        status: task.status.as_str().to_string(),
        owner: task.owner.clone(),
        blocked_by: task.blocked_by.clone(),
        waiting_on,
        missing,
        attempts: task.attempts,
        last_error: task.last_error.clone(),
        max_attempts: task.max_attempts,
        ready,
    }
}

/// One serialized plugin host generation: `(installed_directory_revision, host)`.
type PluginHostGeneration = Option<(String, Host)>;
/// Per-plugin host slot; the outer map lock only finds the slot, while this
/// slot lock serializes calls, replacement and teardown for one plugin.
type PluginHostSlot = Arc<Mutex<PluginHostGeneration>>;

/// The binary to re-enter. `current_exe` is the CLI itself when `h-agent web`
/// is what started this server; a library embedder that points at another
/// binary gets a 500 rather than a silently different program.
pub struct Control {
    data_dir: PathBuf,
    program: PathBuf,
    /// The model this server runs. A spawned child cannot be expected to find a
    /// config file on its own (`h-agent web --model` may be the only place the
    /// model was ever named), and `subagent start` refuses to guess: an empty
    /// model is a hard error inside the child.
    model: String,
    /// The workspace directory this server was started for. A spawned child
    /// would otherwise inherit the server's start-up directory, which is not
    /// the workspace its session belongs to.
    workspace: PathBuf,
    /// The live pack set shared with the web runner. Saving a definition reloads
    /// this set, so the next session can pick it without a process restart.
    packs: Option<Arc<crate::workbenches::Packs>>,
    /// Root the plugin catalog scans for stdio packages. Defaults to
    /// `<dataDir>/plugins`; the web host overrides it with `Config::plugin_root`.
    plugin_root: PathBuf,
    /// The `config.json` the web host loaded. Global plugin switches edit this
    /// file; `None` falls back to `default_path()` (and lets tests omit it).
    config_path: Option<PathBuf>,
    /// Long-lived plugin hosts for calls made by plugin UI panels. Each slot
    /// remembers the installed directory revision it was started from, so an
    /// in-place update replaces the process on the next call instead of serving
    /// from a stale generation. Reusing a matching slot keeps OAuth device-code
    /// flows and in-memory plugin caches alive across start/poll/complete calls.
    plugin_hosts: Mutex<HashMap<String, PluginHostSlot>>,
    /// Whether plugin hosts opened here apply OS confinement. Unit tests clear
    /// it because the libtest harness binary has no sandbox re-exec helper; the
    /// production constructor leaves it true.
    plugin_isolation: bool,
    teams: Mutex<HashMap<String, Child>>,
    prompts: Mutex<Vec<Child>>,
}

fn run_mcp_command(args: Vec<String>) -> Result<String, Problem> {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = crate::mcpcmd::run(&args, &mut out, &mut err);
    if code != 0 {
        return Err(map_capability_error(
            String::from_utf8_lossy(&err).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

fn map_capability_error(message: String) -> Problem {
    let lower = message.to_ascii_lowercase();
    if lower.contains("already exists") || lower.contains("already has") {
        Problem::Conflict(message)
    } else if lower.contains("no such")
        || lower.contains("no enabled skill")
        || lower.contains("no disabled skill")
    {
        NOT_FOUND
    } else if lower.contains("needs")
        || lower.contains("invalid")
        || lower.contains("must")
        || lower.contains("refus")
        || lower.contains("cannot")
        || lower.contains("limited")
    {
        Problem::Invalid(message)
    } else {
        Problem::Io(message)
    }
}

fn plugin_compatibility_reply(
    report: &crate::pluginimport::CompatibilityReport,
) -> PluginCompatibility {
    PluginCompatibility {
        level: report.level.clone(),
        evidence: report.evidence.clone(),
        gaps: report.gaps.clone(),
        version_source: report.version_source.clone(),
        partial: report.partial,
    }
}

fn map_plugin_import_error(message: String) -> Problem {
    let lower = message.to_ascii_lowercase();
    if lower.contains("already exists") || lower.contains("already has") {
        Problem::Conflict(message)
    } else if lower.contains("cannot read")
        || lower.contains("not a directory")
        || lower.contains("invalid")
        || lower.contains("must")
        || lower.contains("needs")
        || lower.contains("unsupported")
        || lower.contains("no ")
    {
        Problem::Invalid(message)
    } else {
        Problem::Io(message)
    }
}

fn map_mode_plugin_error(message: String) -> Problem {
    if message.starts_with("cannot read ")
        || message.starts_with("cannot create ")
        || message.starts_with("cannot write ")
        || message.starts_with("cannot replace ")
        || message.starts_with("cannot remove ")
    {
        Problem::Io(message)
    } else {
        Problem::Invalid(message)
    }
}

fn mode_plugin_entry_is_empty(plugin: &WorkbenchPluginConfigDraft) -> bool {
    let empty_config = plugin.config.is_null()
        || plugin
            .config
            .as_object()
            .is_some_and(|object| object.is_empty());
    let empty_env = plugin.env.is_empty();
    let no_permissions = plugin.permissions.is_none();
    empty_config && empty_env && no_permissions
}

fn map_workbench_error(error: h_agent_workbench::Error) -> Problem {
    let message = error.message().to_string();
    if message.contains("no user pack named") {
        NOT_FOUND
    } else {
        Problem::Invalid(message)
    }
}

/// The market's own error classes, mapped onto the route's `Problem` so a
/// missing bundle is 404 and an edited file is a conflict, not a generic 500.
fn map_market_error(message: String) -> Problem {
    let lower = message.to_ascii_lowercase();
    if lower.contains("no such") || lower.contains("not installed") || lower.contains("no previous")
    {
        NOT_FOUND
    } else if lower.contains("refus")
        || lower.contains("edited")
        || lower.contains("already")
        || lower.contains("modified")
    {
        Problem::Conflict(message)
    } else if lower.contains("needs") || lower.contains("invalid") || lower.contains("must") {
        Problem::Invalid(message)
    } else {
        Problem::Io(message)
    }
}

/// Keep a failure's status but add a sentence, e.g. that a failed replacement
/// left the previously installed version untouched.
fn problem_with_note(problem: Problem, note: &str) -> Problem {
    match problem {
        Problem::Unavailable(message) => Problem::Unavailable(format!("{message}{note}")),
        // NotFound carries a static sentence by design, so a note cannot be
        // appended without changing the shared vocabulary; keep it verbatim.
        Problem::NotFound(message) => Problem::NotFound(message),
        Problem::Conflict(message) => Problem::Conflict(format!("{message}{note}")),
        Problem::Invalid(message) => Problem::Invalid(format!("{message}{note}")),
        Problem::Io(message) => Problem::Io(format!("{message}{note}")),
    }
}

fn credential_status(status: crate::github_credential::Status) -> GithubCredentialStatus {
    GithubCredentialStatus {
        available: status.available,
        saved: status.saved,
        backend: status.backend,
        note: status.note,
    }
}

fn saved_github_token() -> Result<String, Problem> {
    crate::github_credential::load()
        .map_err(Problem::Io)?
        .ok_or_else(|| {
            Problem::Conflict(
                "no GitHub token is saved; save one in the delivery panel or with `h-agent github save --token-stdin`"
                    .into(),
            )
        })
}

fn ci_action_reply(receipt: crate::github_ci::CiActionReceipt) -> CiActionReply {
    CiActionReply {
        action: receipt.action,
        repo: receipt.repo,
        pr: receipt.pr,
        state: receipt.state,
        url: receipt.url,
        sha: receipt.sha,
        message: receipt.message,
    }
}

impl Control {
    pub fn new(
        data_dir: PathBuf,
        packs: Arc<crate::workbenches::Packs>,
        model: String,
        workspace: PathBuf,
    ) -> std::io::Result<Control> {
        let plugin_root = data_dir.join("plugins");
        Ok(Control {
            data_dir,
            program: std::env::current_exe()?,
            model,
            workspace,
            packs: Some(packs),
            plugin_root,
            config_path: None,
            plugin_hosts: Mutex::new(HashMap::new()),
            plugin_isolation: true,
            teams: Mutex::new(HashMap::new()),
            prompts: Mutex::new(Vec::new()),
        })
    }

    /// Point the plugin catalog at the configured plugin root instead of the
    /// default `<dataDir>/plugins`.
    pub fn with_plugin_root(mut self, plugin_root: PathBuf) -> Control {
        self.plugin_root = plugin_root;
        self
    }

    /// Point global plugin switches at the config file the host loaded.
    pub fn with_config_path(mut self, config_path: PathBuf) -> Control {
        self.config_path = Some(config_path);
        self
    }

    fn config_file(&self) -> Result<PathBuf, String> {
        match self.config_path.as_ref() {
            Some(path) => Ok(path.clone()),
            None => crate::configio::config_path(),
        }
    }

    fn globally_enabled_plugins(&self) -> Vec<String> {
        let Ok(path) = self.config_file() else {
            return Vec::new();
        };
        h_agent_config::load(&path)
            .map(|config| config.plugins.enabled)
            .unwrap_or_default()
    }

    fn plugin_catalog(&self) -> PluginCatalog {
        let enabled = self.globally_enabled_plugins();
        crate::plugin_catalog::catalog(&self.data_dir, &self.plugin_root, &enabled)
    }

    fn mode_plugins_view(
        &self,
        pack: &h_agent_workbench::Workbench,
    ) -> Result<WorkbenchPluginsConfig, Problem> {
        let entries =
            h_agent_runtime::wiring::plugin_support::load_mode_config(&self.data_dir, pack)
                .map_err(map_mode_plugin_error)?;
        let catalog = self.plugin_catalog();
        let path =
            h_agent_runtime::wiring::plugin_support::mode_config_path(&self.data_dir, &pack.slug);
        let mut plugins = Vec::new();
        let mut seen: Vec<&str> = Vec::new();
        for id in pack.external_plugins() {
            if seen.contains(&id) {
                continue;
            }
            seen.push(id);
            let entry = entries.get(id);
            let info = catalog.plugins.iter().find(|plugin| plugin.id == id);
            let (name, description, status, version, declared_permissions) = match info {
                Some(info) => (
                    info.name.clone(),
                    info.description.clone(),
                    info.status.clone(),
                    info.version.clone(),
                    info.permissions.clone(),
                ),
                None => (
                    id.to_string(),
                    "模式引用了这个插件，但当前插件目录里没有找到它。".to_string(),
                    "missing".to_string(),
                    String::new(),
                    Vec::new(),
                ),
            };
            plugins.push(WorkbenchPluginConfig {
                id: id.to_string(),
                name,
                description,
                status,
                version,
                declared_permissions,
                permissions: entry.and_then(|entry| entry.permissions.clone()),
                config: entry
                    .map(|entry| entry.config.clone())
                    .filter(|config| !config.is_null())
                    .unwrap_or_else(|| serde_json::json!({})),
                env: entry
                    .map(|entry| entry.env.iter().cloned().collect())
                    .unwrap_or_default(),
            });
        }
        Ok(WorkbenchPluginsConfig {
            slug: pack.slug.clone(),
            path: path.display().to_string(),
            plugins,
        })
    }

    fn log_dir(&self, kind: &str) -> PathBuf {
        self.data_dir.join("reports").join(kind)
    }

    /// A log file per background process. The panel does not read it yet; the
    /// operator can, and a failed dispatch that left no trace would be a lie.
    fn log_file(&self, kind: &str, name: &str) -> Result<(PathBuf, std::fs::File), Problem> {
        let dir = self.log_dir(kind);
        fs::create_dir_all(&dir)
            .map_err(|error| Problem::Io(format!("{}: {error}", dir.display())))?;
        let path = dir.join(format!("{name}.log"));
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| Problem::Io(format!("{}: {error}", path.display())))?;
        Ok((path, file))
    }

    fn spawn(&self, args: &[&str], log: std::fs::File) -> Result<Child, Problem> {
        let mut command = Command::new(&self.program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone().map_err(|error| {
                Problem::Io(format!("cannot duplicate the log handle: {error}"))
            })?))
            .stderr(Stdio::from(log));
        #[cfg(windows)]
        {
            // No console window per background turn: `h-agent web` may be a
            // windowed process, and a flashing terminal is not a feature.
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        command.spawn().map_err(|error| {
            Problem::Io(format!(
                "{} could not start: {error}",
                self.program.display()
            ))
        })
    }

    /// Spawn with one secret line on stdin. The token is not in argv, not in
    /// the environment and not in the log; the child consumes it before any
    /// network call. The pipe is closed right after the line, so a child that
    /// asks for more input gets EOF instead of hanging.
    fn spawn_with_secret(
        &self,
        args: &[&str],
        secret: &str,
        log: std::fs::File,
    ) -> Result<Child, Problem> {
        use std::io::Write as _;
        let mut command = Command::new(&self.program);
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::from(log.try_clone().map_err(|error| {
                Problem::Io(format!("cannot duplicate the log handle: {error}"))
            })?))
            .stderr(Stdio::from(log));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let mut child = command.spawn().map_err(|error| {
            Problem::Io(format!(
                "{} could not start: {error}",
                self.program.display()
            ))
        })?;
        let written = child
            .stdin
            .take()
            .ok_or_else(|| Problem::Io("the publisher has no stdin pipe".to_string()))
            .and_then(|mut pipe| {
                pipe.write_all(secret.as_bytes())
                    .and_then(|_| pipe.write_all(b"\n"))
                    .map_err(|error| Problem::Io(format!("write the GitHub token: {error}")))
            });
        if let Err(error) = written {
            let _ = child.kill();
            return Err(error);
        }
        Ok(child)
    }

    fn workbench_root(&self) -> Result<PathBuf, Problem> {
        let packs = self.packs.as_ref().ok_or_else(|| {
            Problem::Io("agent definitions are not available in this process".to_string())
        })?;
        Ok(packs
            .root()
            .unwrap_or_else(|| h_agent_workbench::default_root(&self.data_dir)))
    }

    /// Run `h-agent market ... --json` in this process and decode the
    /// answer. Keeping market inside the CLI command means the server never
    /// learns the market library or its on-disk record format; it only sees the
    /// wire shape the CLI already publishes.
    fn market_json(&self, args: &[String]) -> Result<serde_json::Value, Problem> {
        let mut full = args.to_vec();
        full.push("--json".to_string());
        full.push("--data-dir".to_string());
        full.push(self.data_dir.to_string_lossy().into_owned());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = crate::marketcmd::run(&full, &mut out, &mut err);
        if code != 0 {
            let message = String::from_utf8_lossy(&err).trim().to_string();
            let message = if message.is_empty() {
                format!("market exited with code {code}")
            } else {
                message
            };
            return Err(if code == 2 {
                Problem::Invalid(message)
            } else {
                map_market_error(message)
            });
        }
        serde_json::from_slice(&out)
            .map_err(|error| Problem::Io(format!("market returned invalid JSON: {error}")))
    }
}

impl Control {
    /// Drop one name from `plugins.enabled` without creating a config file that
    /// was not there. Other keys and other plugin names are left untouched.
    fn forget_enabled_plugin(&self, name: &str) -> Result<(), Problem> {
        let config_path = self.config_file().map_err(Problem::Io)?;
        if !config_path.is_file() {
            return Ok(());
        }
        let target = name.to_string();
        crate::configio::patch_root_at(&config_path, move |root| {
            let Some(root) = root.as_object_mut() else {
                return Err("config.json must be a JSON object".to_string());
            };
            let Some(plugins) = root
                .get_mut("plugins")
                .and_then(|value| value.as_object_mut())
            else {
                return Ok(());
            };
            if let Some(list) = plugins
                .get_mut("enabled")
                .and_then(|value| value.as_array_mut())
            {
                list.retain(|value| value.as_str().map(str::trim) != Some(target.as_str()));
            }
            Ok(())
        })
        .map_err(Problem::Io)
    }

    /// Look up (or create) the independent slot for one plugin. The collection
    /// lock is held only for this map lookup, never across spawning a child or
    /// calling a plugin; two different plugins therefore proceed in parallel
    /// while calls to the same plugin stay serialized by its own slot.
    fn plugin_host_slot(&self, name: &str) -> Result<PluginHostSlot, Problem> {
        let mut hosts = self
            .plugin_hosts
            .lock()
            .map_err(|_| Problem::Io("plugin host lock is poisoned".to_string()))?;
        Ok(Arc::clone(
            hosts
                .entry(name.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(None))),
        ))
    }

    fn ensure_plugin_host(
        &self,
        slot: &mut PluginHostGeneration,
        name: &str,
        revision: &str,
    ) -> Result<(), Problem> {
        if slot.as_ref().is_some_and(|(cached, _)| cached == revision) {
            return Ok(());
        }
        // An install revision changed: stop the previous generation before
        // starting the new one. The old package assets were kept by the import
        // transaction under its rollback path.
        slot.take();
        let mut host = Host::start(&self.plugin_root);
        let bundles = self.data_dir.join("market").join("bundles");
        if bundles.is_dir() {
            host.add_root(&bundles);
        }
        let plugin_data = self.data_dir.join("plugin-data").join(name);
        if self.plugin_isolation {
            h_agent_runtime::wiring::plugin_support::load_isolated(
                &host,
                name,
                "control",
                &plugin_data,
            )
            .map_err(|error| Problem::Io(format!("failed to start plugin {name:?}: {error}")))?;
        } else {
            host.load_with(
                name,
                LoadOptions {
                    data_dir: Some(plugin_data),
                    ..LoadOptions::default()
                },
            )
            .map_err(|error| {
                Problem::Io(format!(
                    "failed to start plugin {name:?}: {}",
                    error.message()
                ))
            })?;
        }
        *slot = Some((revision.to_string(), host));
        Ok(())
    }

    /// Stop the cached host for one plugin without removing its per-plugin
    /// slot, so calls arriving after an update still queue behind in-flight
    /// work for the same plugin instead of starting a second host in parallel.
    fn drop_plugin_host(&self, name: &str) {
        let slot = self
            .plugin_hosts
            .lock()
            .ok()
            .and_then(|hosts| hosts.get(name).cloned());
        if let Some(slot) = slot {
            if let Ok(mut guard) = slot.lock() {
                guard.take();
            }
        }
    }

    /// Installed directory fingerprint used as a process-cache key. It covers
    /// the manifest and every file in the package, so a same-name in-place
    /// update changes the key even when the entry path and version string do not.
    fn plugin_host_revision(path: &str) -> String {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        crate::periphery::ui_plugins::dir_revision(Path::new(trimmed))
    }
}

impl Admin for Control {
    fn spawn_subagent(
        &self,
        parent: &str,
        child: &str,
        name: &str,
        request: &SubagentSpawnRequest,
    ) -> Result<SubagentSpawnReply, Problem> {
        if parent.trim().is_empty() || child.trim().is_empty() {
            return Err(Problem::Invalid(
                "a new subagent needs a parent and a child id".to_string(),
            ));
        }
        let (path, log) = self.log_file("subagents", child)?;
        let data_dir = self.data_dir.to_string_lossy().into_owned();
        let workspace = self.workspace.to_string_lossy().into_owned();
        let mode = request.mode.trim();
        // Read-only by default: the child can look at the session's workspace
        // and cite real files, and cannot write or execute. The spawn route has
        // already validated a caller-chosen spec against the builtin list.
        let tools = match request.tools.trim() {
            "" => "read-only",
            spec => spec,
        };
        let brief = request.brief.trim();
        let mut args: Vec<&str> = vec![
            "subagent",
            "start",
            "--session",
            parent,
            "--child",
            child,
            "--name",
            name,
            "--text",
            &request.prompt,
            // A child started from the board owes a receipt: the parent session
            // can then show `answer` without reading the whole child log.
            "--receipt",
            "--tools",
            tools,
            // Without this the child inherits the server's own start-up
            // directory instead of the workspace its session belongs to.
            "--workspace",
            &workspace,
        ];
        if !mode.is_empty() {
            args.push("--mode");
            args.push(mode);
        }
        if !brief.is_empty() {
            args.push("--brief");
            args.push(brief);
        }
        if !self.model.trim().is_empty() {
            args.push("--model");
            args.push(self.model.trim());
        }
        args.push("--data-dir");
        args.push(&data_dir);
        let child_process = self.spawn(&args, log)?;
        let log_path = path.to_string_lossy().into_owned();
        match self.prompts.lock() {
            Ok(mut prompts) => prompts.push(child_process),
            Err(_) => {
                return Err(Problem::Io(
                    "the subagent process list is poisoned".to_string(),
                ))
            }
        }
        Ok(SubagentSpawnReply {
            session: parent.to_string(),
            child: child.to_string(),
            name: name.to_string(),
            accepted: true,
            log: log_path,
        })
    }

    fn prompt_child(&self, _parent: &str, child: &str, text: &str) -> Result<PromptReply, Problem> {
        let (_path, log) = self.log_file("subagents", child)?;
        let data_dir = self.data_dir.to_string_lossy().into_owned();
        let workspace = self.workspace.to_string_lossy().into_owned();
        let mut args: Vec<&str> = vec![
            "subagent",
            "prompt",
            child,
            "--text",
            text,
            "--receipt",
            // The child's own log carries the workspace it was created in; this
            // is the fallback for a log that predates the field.
            "--workspace",
            &workspace,
        ];
        // Same reason as spawn: a child process has no config to fall back on, and
        // `subagent prompt` refuses to build a runner around an empty model.
        if !self.model.trim().is_empty() {
            args.push("--model");
            args.push(self.model.trim());
        }
        args.push("--data-dir");
        args.push(&data_dir);
        let child_process = self.spawn(&args, log)?;
        // Reap finished prompts without blocking the route: a prompt process
        // can run for minutes, and `try_wait` on each new request is enough.
        if let Ok(mut prompts) = self.prompts.lock() {
            prompts.retain_mut(|process| matches!(process.try_wait(), Ok(None)));
            prompts.push(child_process);
        }
        Ok(PromptReply {
            child: child.to_string(),
            accepted: true,
        })
    }

    fn team_roster(&self) -> Result<TeamRoster, Problem> {
        let mut command = Command::new(&self.program);
        command
            .args([
                "team",
                "list",
                "--json",
                "--data-dir",
                &self.data_dir.to_string_lossy(),
            ])
            .stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let output = command
            .output()
            .map_err(|error| Problem::Io(format!("team list could not run: {error}")))?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr);
            let line = detail.lines().next().unwrap_or("team list failed").trim();
            return Err(Problem::Io(format!("team list failed: {line}")));
        }
        #[derive(serde::Deserialize)]
        struct Raw {
            #[serde(default)]
            roots: Vec<String>,
            #[serde(default)]
            teams: Vec<RawTeam>,
        }
        #[derive(serde::Deserialize)]
        struct RawTeam {
            slug: String,
            #[serde(default)]
            name: String,
            #[serde(default)]
            description: String,
            #[serde(default)]
            members: Vec<RawMember>,
        }
        #[derive(serde::Deserialize)]
        struct RawMember {
            expert: String,
        }
        let raw: Raw = serde_json::from_slice(&output.stdout)
            .map_err(|error| Problem::Io(format!("team list returned bad JSON: {error}")))?;
        Ok(TeamRoster {
            roots: raw.roots,
            teams: raw
                .teams
                .into_iter()
                .map(|team| TeamRosterEntry {
                    slug: team.slug,
                    name: team.name,
                    description: team.description,
                    members: team
                        .members
                        .into_iter()
                        .map(|member| member.expert)
                        .collect(),
                })
                .collect(),
        })
    }

    fn dispatch_team(&self, request: &TeamDispatchRequest) -> Result<TeamDispatchReply, Problem> {
        let team = request.team.trim();
        if team.is_empty() {
            return Err(Problem::Invalid("a dispatch needs a team".into()));
        }
        // A board name is `team-YYYYMMDD-HHMMSS`, because `h-agent team view`
        // and the server's board list read the stamp from that suffix. Two
        // dispatches inside one second wait for the clock instead of inventing
        // a suffix the reader would not understand.
        let mut board = String::new();
        for _ in 0..40 {
            let stamp = crate::epoch_stamp(now_secs());
            let candidate = format!("{team}-{stamp}");
            let known = self
                .teams
                .lock()
                .map(|teams| teams.contains_key(&candidate))
                .unwrap_or(false);
            if !known && !self.data_dir.join("teams").join(&candidate).exists() {
                board = candidate;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if board.is_empty() {
            return Err(Problem::Conflict(
                "could not find a free board name within one second".into(),
            ));
        }
        let (log_path, log) = self.log_file("teams", &board)?;
        self.launch_team(team, &board, request.max_parallel, false, &log_path, log)
    }

    fn retry_team(
        &self,
        board: &str,
        request: &TeamDispatchRequest,
    ) -> Result<TeamDispatchReply, Problem> {
        let team = request.team.trim();
        if team.is_empty() {
            return Err(Problem::Invalid("a retry needs a team".into()));
        }
        if !self.data_dir.join("teams").join(board).is_dir() {
            return Err(NOT_FOUND);
        }
        let (log_path, log) = self.log_file("teams", board)?;
        self.launch_team(team, board, request.max_parallel, true, &log_path, log)
    }

    fn stop_team(&self, board: &str) -> Result<TeamStopReply, Problem> {
        self.stop_team_inner(board)
    }

    fn enqueue_team_task(
        &self,
        board: &str,
        request: &TeamEnqueueRequest,
    ) -> Result<TeamTaskReply, Problem> {
        let root = crate::bridges::team_root(&self.data_dir).join(board);
        if !root.is_dir() {
            return Err(NOT_FOUND);
        }
        let handle = h_agent_team::Board::open(&root)
            .map_err(|error| Problem::Io(format!("open board: {error}")))?;
        // Pre-flight the edge against the tasks already on the board: unknown
        // blockers and cycles are refused before the board file changes.
        h_agent_team::validate_new_edge(&handle.tasks(), "__enqueue__", &request.blocked_by)
            .map_err(|error| Problem::Invalid(error.message().to_string()))?;
        let mut new_task = h_agent_team::NewTask::new(request.subject.trim());
        new_task.description = request.description.trim().to_string();
        new_task.blocked_by = request.blocked_by.clone();
        new_task.max_attempts = request.max_attempts;
        let task = handle.add_task(new_task).map_err(map_team_error)?;
        // Append a fresh journal entry; the existing history is never rewritten.
        if let Ok(journal) = h_agent_team::Journal::open(&root) {
            let _ = journal.record("operator", "enqueue", &task.subject);
        }
        Ok(task_reply(board, &task, &root))
    }

    fn retry_team_task(&self, board: &str, id: &str) -> Result<TeamTaskReply, Problem> {
        let root = crate::bridges::team_root(&self.data_dir).join(board);
        if !root.is_dir() {
            return Err(NOT_FOUND);
        }
        let handle = h_agent_team::Board::open(&root)
            .map_err(|error| Problem::Io(format!("open board: {error}")))?;
        let task = handle.task(id).ok_or(NOT_FOUND)?;
        let revision = task.revision;
        let retried = handle.retry(id, revision).map_err(map_team_error)?;
        if let Ok(journal) = h_agent_team::Journal::open(&root) {
            let _ = journal.record("operator", "retry", &retried.subject);
        }
        Ok(task_reply(board, &retried, &root))
    }

    fn reopen_team_task(&self, board: &str, id: &str) -> Result<TeamTaskReply, Problem> {
        let root = crate::bridges::team_root(&self.data_dir).join(board);
        if !root.is_dir() {
            return Err(NOT_FOUND);
        }
        let handle = h_agent_team::Board::open(&root)
            .map_err(|error| Problem::Io(format!("open board: {error}")))?;
        let task = handle.task(id).ok_or(NOT_FOUND)?;
        if task.status != h_agent_team::Status::InProgress {
            return Err(Problem::Conflict(format!(
                "task {id:?} is {}; only an in_progress task can be reopened",
                task.status.as_str()
            )));
        }
        let revision = task.revision;
        let reopened = handle.reopen(id, revision).map_err(map_team_error)?;
        if let Ok(journal) = h_agent_team::Journal::open(&root) {
            let _ = journal.record("operator", "reopen", &reopened.subject);
        }
        Ok(task_reply(board, &reopened, &root))
    }

    fn workbenches(&self) -> Result<Vec<WorkbenchInfo>, Problem> {
        let packs = self.packs.as_ref().ok_or_else(|| {
            Problem::Io("agent definitions are not available in this process".to_string())
        })?;
        Ok(crate::workbenches::infos(&packs.set()))
    }

    fn workbench_detail(&self, slug: &str) -> Result<WorkbenchDetail, Problem> {
        let packs = self.packs.as_ref().ok_or_else(|| {
            Problem::Io("agent definitions are not available in this process".to_string())
        })?;
        let set = packs.set();
        let pack = set.get(slug).ok_or(NOT_FOUND)?;
        let catalog = self.plugin_catalog();
        Ok(crate::plugin_catalog::detail_with_catalog(
            pack,
            Some(&catalog),
        ))
    }

    fn save_workbench(&self, draft: &WorkbenchDraft) -> Result<WorkbenchDetail, Problem> {
        let root = self.workbench_root()?;
        let draft = h_agent_workbench::Draft {
            slug: draft.slug.trim().to_string(),
            name: draft.name.trim().to_string(),
            description: draft.description.trim().to_string(),
            emoji: draft.emoji.trim().to_string(),
            dock: draft.dock.trim().to_string(),
            tabs: draft.tabs.iter().map(|s| s.trim().to_string()).collect(),
            tools: draft.tools.iter().map(|s| s.trim().to_string()).collect(),
            deny: draft.deny.iter().map(|s| s.trim().to_string()).collect(),
            mcp: draft.mcp.iter().map(|s| s.trim().to_string()).collect(),
            search: draft.search,
            core: draft.core.iter().map(|s| s.trim().to_string()).collect(),
            skills: draft.skills.iter().map(|s| s.trim().to_string()).collect(),
            experts: draft.experts.iter().map(|s| s.trim().to_string()).collect(),
            plugins: draft.plugins.iter().map(|s| s.trim().to_string()).collect(),
            model: draft.model.trim().to_string(),
            prompt: draft.prompt.clone(),
        };
        let saved = h_agent_workbench::save(&root, &draft).map_err(map_workbench_error)?;
        if let Some(packs) = self.packs.as_ref() {
            packs.reload();
        }
        crate::capabilities_epoch::bump();
        let catalog = self.plugin_catalog();
        Ok(crate::plugin_catalog::detail_with_catalog(
            &saved,
            Some(&catalog),
        ))
    }

    fn delete_workbench(&self, slug: &str) -> Result<MutationReply, Problem> {
        let root = self.workbench_root()?;
        h_agent_workbench::remove(&root, slug).map_err(map_workbench_error)?;
        if let Some(packs) = self.packs.as_ref() {
            packs.reload();
        }
        crate::capabilities_epoch::bump();
        Ok(MutationReply {
            name: slug.to_string(),
            enabled: false,
            message: format!("deleted agent definition {slug:?}"),
        })
    }

    fn workbench_plugins(&self, slug: &str) -> Result<WorkbenchPluginsConfig, Problem> {
        let packs = self.packs.as_ref().ok_or_else(|| {
            Problem::Io("mode plugin configuration is not available in this process".to_string())
        })?;
        let set = packs.set();
        let pack = set.get(slug).ok_or(NOT_FOUND)?;
        self.mode_plugins_view(pack)
    }

    fn save_workbench_plugins(
        &self,
        slug: &str,
        draft: &WorkbenchPluginsDraft,
    ) -> Result<WorkbenchPluginsConfig, Problem> {
        let packs = self.packs.as_ref().ok_or_else(|| {
            Problem::Io("mode plugin configuration is not available in this process".to_string())
        })?;
        let set = packs.set();
        let pack = set.get(slug).ok_or(NOT_FOUND)?;
        let mut entries: BTreeMap<
            String,
            h_agent_runtime::wiring::plugin_support::ModePluginEntry,
        > = BTreeMap::new();
        for plugin in &draft.plugins {
            let id = plugin.id.trim();
            if id.is_empty() {
                return Err(Problem::Invalid(
                    "a plugin configuration entry needs a plugin id".to_string(),
                ));
            }
            if entries.contains_key(id) {
                return Err(Problem::Invalid(format!(
                    "plugin configuration lists {id:?} more than once"
                )));
            }
            if mode_plugin_entry_is_empty(plugin) {
                continue;
            }
            entries.insert(
                id.to_string(),
                h_agent_runtime::wiring::plugin_support::ModePluginEntry {
                    config: if plugin.config.is_null() {
                        serde_json::json!({})
                    } else {
                        plugin.config.clone()
                    },
                    env: plugin
                        .env
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect(),
                    permissions: plugin.permissions.clone(),
                },
            );
        }
        h_agent_runtime::wiring::plugin_support::save_mode_config(&self.data_dir, pack, &entries)
            .map_err(map_mode_plugin_error)?;
        crate::capabilities_epoch::bump();
        self.mode_plugins_view(pack)
    }

    fn plugins(&self) -> Result<PluginCatalog, Problem> {
        Ok(self.plugin_catalog())
    }

    fn reload_plugins(&self) -> Result<PluginCatalog, Problem> {
        let mut notes = Vec::new();
        if let Some(packs) = self.packs.as_ref() {
            notes.extend(packs.reload());
        }
        // Bumping the capability epoch makes every live web host rebuild on its
        // next turn, which re-runs manifest discovery and plugin handshakes.
        crate::capabilities_epoch::bump();
        let mut catalog = self.plugin_catalog();
        let builtin = catalog
            .plugins
            .iter()
            .filter(|plugin| plugin.source == "builtin")
            .count();
        let external = catalog.plugins.len().saturating_sub(builtin);
        notes.push(format!(
            "已重新扫描插件：{builtin} 个内置插件，{external} 个外部/界面插件；下一轮对话自动生效"
        ));
        catalog.notes = notes;
        Ok(catalog)
    }

    fn set_plugin_enabled(
        &self,
        name: &str,
        enabled: bool,
        trust_native_ui: bool,
    ) -> Result<MutationReply, Problem> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Problem::Invalid("a plugin name is required".to_string()));
        }
        let catalog = self.plugin_catalog();
        let plugin = catalog
            .plugins
            .iter()
            .find(|plugin| plugin.id == name)
            .ok_or(NOT_FOUND)?;
        match plugin.source.as_str() {
            "process" | "market" => {}
            "builtin" => {
                return Err(Problem::Invalid(format!(
                    "built-in plugin {name:?} is composed by a mode, not by plugins.enabled"
                )));
            }
            "ui" => {
                return Err(Problem::Invalid(format!(
                    "UI plugin {name:?} has no process switch"
                )));
            }
            other => {
                return Err(Problem::Invalid(format!(
                    "plugin {name:?} from source {other:?} cannot be toggled"
                )));
            }
        }
        if enabled && plugin.client.is_some() && !trust_native_ui {
            return Err(Problem::Invalid(
                crate::pluginimport::native_ui_trust_error(name),
            ));
        }
        let config_path = self.config_file().map_err(Problem::Io)?;
        let target = name.to_string();
        let edited = target.clone();
        crate::configio::patch_root_at(&config_path, move |root| {
            let root = root
                .as_object_mut()
                .ok_or_else(|| "config.json must be a JSON object".to_string())?;
            let plugins = root
                .entry("plugins")
                .or_insert_with(|| serde_json::json!({}));
            let plugins = plugins
                .as_object_mut()
                .ok_or_else(|| "plugins must be a JSON object".to_string())?;
            let enabled_list = plugins
                .entry("enabled")
                .or_insert_with(|| serde_json::json!([]));
            let list = enabled_list
                .as_array_mut()
                .ok_or_else(|| "plugins.enabled must be a JSON array".to_string())?;
            if enabled {
                let already = list
                    .iter()
                    .any(|value| value.as_str().map(str::trim) == Some(edited.as_str()));
                if !already {
                    list.push(serde_json::Value::String(edited.clone()));
                }
            } else {
                list.retain(|value| value.as_str().map(str::trim) != Some(edited.as_str()));
            }
            Ok(())
        })
        .map_err(Problem::Io)?;
        crate::capabilities_epoch::bump();
        Ok(MutationReply {
            name: target.clone(),
            enabled,
            message: if enabled {
                format!("已全局启用插件 {target:?}；下一轮对话自动生效")
            } else {
                format!("已停用插件 {target:?}；下一轮对话自动生效")
            },
        })
    }

    fn remove_plugin(&self, name: &str) -> Result<MutationReply, Problem> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Problem::Invalid("a plugin name is required".to_string()));
        }
        // The name becomes a directory component below; refuse anything that
        // could step outside the plugin root before looking at the catalog.
        if name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
            || name.contains(':')
        {
            return Err(Problem::Invalid(format!(
                "plugin name {name:?} must be a single directory name"
            )));
        }
        let catalog = self.plugin_catalog();
        let plugin = catalog
            .plugins
            .iter()
            .find(|plugin| plugin.id == name)
            .ok_or(NOT_FOUND)?;
        let message = match plugin.source.as_str() {
            "market" => {
                // Market bundles are deleted through the market command so the
                // install record's tamper check still guards the files.
                let removed = self.market_remove(name)?;
                removed.message
            }
            "process" => {
                let root = fs::canonicalize(&self.plugin_root).map_err(|error| {
                    Problem::Io(format!(
                        "resolve plugin root {}: {error}",
                        self.plugin_root.display()
                    ))
                })?;
                let listed = plugin.path.trim();
                if listed.is_empty() {
                    return Err(Problem::Io(format!(
                        "plugin {name:?} has no installed directory in the catalog"
                    )));
                }
                let dir = fs::canonicalize(listed).map_err(|error| {
                    Problem::Io(format!("resolve plugin directory {listed}: {error}"))
                })?;
                if dir.parent() != Some(root.as_path()) {
                    return Err(Problem::Invalid(format!(
                        "plugin {name:?} is not a package directly under {}",
                        root.display()
                    )));
                }
                let metadata = fs::symlink_metadata(&dir)
                    .map_err(|error| Problem::Io(format!("inspect {}: {error}", dir.display())))?;
                if !metadata.is_dir() || metadata.file_type().is_symlink() {
                    return Err(Problem::Invalid(format!(
                        "plugin {name:?} at {} is not a regular directory",
                        dir.display()
                    )));
                }
                // Drop the cached host first so its child cannot keep using a
                // directory that is about to disappear.
                self.drop_plugin_host(name);
                let retained_note = crate::pluginimport::retained_assets_note(&dir);
                fs::remove_dir_all(&dir)
                    .map_err(|error| Problem::Io(format!("remove {}: {error}", dir.display())))?;
                match retained_note {
                    Some(note) => format!("已卸载插件 {name:?}；下一轮对话自动生效。{note}"),
                    None => format!("已卸载插件 {name:?}；下一轮对话自动生效"),
                }
            }
            "builtin" => {
                return Err(Problem::Invalid(format!(
                    "built-in plugin {name:?} is composed by a mode and cannot be uninstalled"
                )));
            }
            "ui" => {
                return Err(Problem::Invalid(format!(
                    "UI plugin {name:?} has no installed package for this host to remove"
                )));
            }
            other => {
                return Err(Problem::Invalid(format!(
                    "plugin {name:?} from source {other:?} cannot be removed"
                )));
            }
        };
        self.forget_enabled_plugin(name)?;
        if let Some(packs) = self.packs.as_ref() {
            packs.reload();
        }
        crate::capabilities_epoch::bump();
        Ok(MutationReply {
            name: name.to_string(),
            enabled: false,
            message,
        })
    }

    fn import_plugin(&self, request: &PluginImportRequest) -> Result<PluginImportReply, Problem> {
        let source = request.path.trim();
        if source.is_empty() {
            return Err(Problem::Invalid(
                "a plugin directory is required".to_string(),
            ));
        }
        let config_path = self.config_file().map_err(Problem::Io)?;
        let options = crate::pluginimport::ImportOptions {
            source: PathBuf::from(source),
            plugin_root: self.plugin_root.clone(),
            data_dir: self.data_dir.clone(),
            config_path,
            name_override: request.name.trim().to_string(),
            force: request.force,
            dry_run: request.dry_run,
            trust_native_ui: request.trust_native_ui,
        };
        let report =
            crate::pluginimport::import_plugin(&options).map_err(map_plugin_import_error)?;
        if !report.dry_run {
            // A replace keeps the same name; stop the old generation now so
            // the next tool call cannot keep talking to the previous process.
            self.drop_plugin_host(&report.name);
            if let Some(packs) = self.packs.as_ref() {
                packs.reload();
            }
            crate::capabilities_epoch::bump();
        }
        Ok(PluginImportReply {
            compatibility: Some(plugin_compatibility_reply(&report.compatibility)),
            name: report.name,
            version: report.version,
            description: report.description,
            plugin_dir: report.plugin_dir,
            dry_run: report.dry_run,
            partial: report.partial,
            native_ui: report.native_ui,
            skills: report.skills,
            experts: report.experts,
            mcp_servers: report.mcp_servers,
            warnings: report.warnings,
            skipped: report.skipped,
        })
    }

    fn update_plugin(
        &self,
        name: &str,
        trust_native_ui: bool,
    ) -> Result<PluginUpdateReply, Problem> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Problem::Invalid("a plugin name is required".to_string()));
        }
        let catalog = self.plugin_catalog();
        let plugin = catalog
            .plugins
            .iter()
            .find(|plugin| plugin.id == name)
            .ok_or(NOT_FOUND)?;
        if plugin.source != "process" {
            return Err(Problem::Invalid(format!(
                "plugin {name:?} comes from {:?}; only packages installed by `h-agent plugin import` can be updated from their recorded source",
                plugin.source
            )));
        }
        let dir = PathBuf::from(plugin.path.trim());
        let source = crate::pluginimport::recorded_source(&dir).ok_or_else(|| {
            Problem::Invalid(format!(
                "plugin {name:?} has no import record; rebuild it, reinstall it from the market, or run `h-agent plugin import` again"
            ))
        })?;
        if !crate::pluginimport::is_supported_recorded_source(&source) {
            return Err(Problem::Invalid(format!(
                "recorded source {} for plugin {name:?} is no longer a directory, archive, npm spec, git URL or tarball URL",
                source.display()
            )));
        }
        let config_path = self.config_file().map_err(Problem::Io)?;
        let options = crate::pluginimport::ImportOptions {
            source,
            plugin_root: self.plugin_root.clone(),
            data_dir: self.data_dir.clone(),
            config_path,
            name_override: name.to_string(),
            force: true,
            dry_run: false,
            trust_native_ui,
        };
        let report =
            crate::pluginimport::import_plugin(&options).map_err(map_plugin_import_error)?;
        self.drop_plugin_host(&report.name);
        if let Some(packs) = self.packs.as_ref() {
            packs.reload();
        }
        crate::capabilities_epoch::bump();
        Ok(PluginUpdateReply {
            compatibility: Some(plugin_compatibility_reply(&report.compatibility)),
            name: report.name,
            version: report.version,
            description: report.description,
            partial: report.partial,
            native_ui: report.native_ui,
            warnings: report.warnings,
        })
    }

    fn call_plugin(
        &self,
        name: &str,
        request: &PluginCallRequest,
    ) -> Result<PluginCallReply, Problem> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Problem::Invalid("a plugin name is required".to_string()));
        }
        let tool = request.tool.trim();
        if tool.is_empty() {
            return Err(Problem::Invalid(
                "a plugin tool name is required".to_string(),
            ));
        }
        let slot = self.plugin_host_slot(name)?;
        let mut guard = slot
            .lock()
            .map_err(|_| Problem::Io(format!("plugin {name:?} host lock is poisoned")))?;
        // Resolve the installed package and its revision under the per-plugin
        // slot lock so a same-name update cannot pair an old lookup with a new
        // generation, or restart an old generation after it was dropped.
        let catalog = self.plugin_catalog();
        let plugin = catalog
            .plugins
            .iter()
            .find(|plugin| plugin.id == name)
            .ok_or(NOT_FOUND)?;
        if !matches!(plugin.source.as_str(), "process" | "market") {
            return Err(Problem::Invalid(format!(
                "plugin {name:?} is a {} plugin and has no process to call",
                plugin.source
            )));
        }
        let revision = Self::plugin_host_revision(&plugin.path);
        self.ensure_plugin_host(&mut guard, name, &revision)?;
        let result = match guard.as_ref() {
            Some((_, host)) => host.call_tool(name, tool, request.arguments.clone()),
            None => return Err(Problem::Io("plugin host vanished after start".to_string())),
        };
        match result {
            Ok(output) => Ok(PluginCallReply {
                output: output.output,
                is_error: output.is_error,
            }),
            Err(error) => {
                guard.take();
                Err(Problem::Io(format!(
                    "plugin {name:?} tool call failed: {}",
                    error.message()
                )))
            }
        }
    }

    fn plugin_route(
        &self,
        name: &str,
        request: &PluginRouteRequest,
    ) -> Result<PluginRouteReply, Problem> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Problem::Invalid("a plugin name is required".to_string()));
        }
        let slot = self.plugin_host_slot(name)?;
        let mut guard = slot
            .lock()
            .map_err(|_| Problem::Io(format!("plugin {name:?} host lock is poisoned")))?;
        let catalog = self.plugin_catalog();
        let plugin = catalog
            .plugins
            .iter()
            .find(|plugin| plugin.id == name)
            .ok_or(NOT_FOUND)?;
        if !plugin.enabled {
            return Err(Problem::Conflict(format!("plugin {name:?} is disabled")));
        }
        if !matches!(plugin.source.as_str(), "process" | "market") {
            return Err(Problem::Invalid(format!(
                "plugin {name:?} is a {} plugin and has no process for HTTP routes",
                plugin.source
            )));
        }
        let revision = Self::plugin_host_revision(&plugin.path);
        self.ensure_plugin_host(&mut guard, name, &revision)?;
        let outgoing = h_agent_plugin::PluginHttpRequest {
            method: request.method.clone(),
            path: request.path.clone(),
            query: request.query.clone(),
            headers: request.headers.clone(),
            body: request.body.clone(),
        };
        let result = match guard.as_ref() {
            Some((_, host)) => host.plugin_http(name, &outgoing),
            None => return Err(Problem::Io("plugin host vanished after start".to_string())),
        };
        match result {
            Ok(response) => Ok(PluginRouteReply {
                status: response.status,
                headers: response.headers,
                body: response.body,
            }),
            Err(error) => {
                guard.take();
                Err(Problem::Io(format!(
                    "plugin {name:?} HTTP route failed: {}",
                    error.message()
                )))
            }
        }
    }

    fn skills(&self) -> Result<SkillsReport, Problem> {
        crate::skillcmd::catalog().map_err(Problem::Io)
    }

    fn skill_detail(&self, name: &str) -> Result<SkillDetail, Problem> {
        crate::skillcmd::detail(name).map_err(map_capability_error)
    }

    fn set_skill_roots(&self, request: &SkillRootsUpdateRequest) -> Result<SkillsReport, Problem> {
        let report = crate::skillcmd::set_roots(request).map_err(map_capability_error)?;
        crate::capabilities_epoch::bump();
        Ok(report)
    }

    fn set_skill_enabled(&self, name: &str, enabled: bool) -> Result<MutationReply, Problem> {
        let reply = crate::skillcmd::set_enabled(name, enabled).map_err(map_capability_error)?;
        crate::capabilities_epoch::bump();
        Ok(reply)
    }

    fn update_skill(
        &self,
        name: &str,
        request: &SkillUpdateRequest,
    ) -> Result<MutationReply, Problem> {
        let reply = crate::skillcmd::update(name, request).map_err(map_capability_error)?;
        crate::capabilities_epoch::bump();
        Ok(reply)
    }

    fn install_skill(&self, request: &SkillInstallRequest) -> Result<MutationReply, Problem> {
        if request.from.trim().is_empty() {
            return Err(Problem::Invalid(
                "install needs a source directory".to_string(),
            ));
        }
        let reply = crate::skillcmd::install_dir(&request.from, &request.rename, request.force)
            .map_err(map_capability_error)?;
        crate::capabilities_epoch::bump();
        Ok(reply)
    }

    fn create_skill(&self, request: &SkillCreateRequest) -> Result<MutationReply, Problem> {
        let reply = crate::skillcmd::create(request).map_err(map_capability_error)?;
        crate::capabilities_epoch::bump();
        Ok(reply)
    }

    fn delete_skill(&self, name: &str) -> Result<MutationReply, Problem> {
        let reply = crate::skillcmd::delete(name).map_err(map_capability_error)?;
        crate::capabilities_epoch::bump();
        Ok(reply)
    }

    fn open_skill(&self, name: &str, target: &str) -> Result<SkillOpenReply, Problem> {
        crate::skillcmd::open(name, target).map_err(map_capability_error)
    }

    fn mcp(&self) -> Result<McpReport, Problem> {
        crate::mcpcmd::catalog().map_err(Problem::Io)
    }

    fn set_mcp_enabled(&self, name: &str, enabled: bool) -> Result<MutationReply, Problem> {
        let command = if enabled { "enable" } else { "disable" };
        let message = run_mcp_command(vec![command.to_string(), name.to_string()])?;
        crate::capabilities_epoch::bump();
        Ok(MutationReply {
            name: name.to_string(),
            enabled,
            message,
        })
    }

    fn install_mcp(&self, request: &McpInstallRequest) -> Result<MutationReply, Problem> {
        if request.name.trim().is_empty() {
            return Err(Problem::Invalid("an MCP server needs a name".to_string()));
        }
        let mut args = vec![
            "install".to_string(),
            "--name".to_string(),
            request.name.clone(),
        ];
        if !request.transport.trim().is_empty() {
            args.extend(["--transport".to_string(), request.transport.clone()]);
        }
        for (index, part) in request.command.iter().enumerate() {
            if index == 0 {
                args.extend(["--command".to_string(), part.clone()]);
            } else {
                args.extend(["--arg".to_string(), part.clone()]);
            }
        }
        if !request.url.trim().is_empty() {
            args.extend(["--url".to_string(), request.url.clone()]);
        }
        for pair in &request.env {
            args.extend(["--env".to_string(), pair.clone()]);
        }
        for (key, value) in &request.headers {
            args.extend(["--header".to_string(), format!("{key}={value}")]);
        }
        if request.timeout_ms > 0 {
            args.extend(["--timeout-ms".to_string(), request.timeout_ms.to_string()]);
        }
        for tool in &request.allowed_tools {
            args.extend(["--allow-tool".to_string(), tool.clone()]);
        }
        for tool in &request.denied_tools {
            args.extend(["--deny-tool".to_string(), tool.clone()]);
        }
        let message = run_mcp_command(args)?;
        crate::mcpcmd::catalog().map_err(Problem::Io)?;
        crate::capabilities_epoch::bump();
        Ok(MutationReply {
            name: request.name.clone(),
            enabled: true,
            message,
        })
    }

    fn update_mcp(&self, request: &McpUpdateRequest) -> Result<MutationReply, Problem> {
        let reply = crate::mcpcmd::update(request).map_err(map_capability_error)?;
        crate::capabilities_epoch::bump();
        Ok(reply)
    }

    fn remove_mcp(&self, name: &str) -> Result<MutationReply, Problem> {
        let message = run_mcp_command(vec!["remove".to_string(), name.to_string()])?;
        crate::capabilities_epoch::bump();
        Ok(MutationReply {
            name: name.to_string(),
            enabled: false,
            message,
        })
    }

    fn probe_mcp(&self, name: &str) -> Result<McpProbeReply, Problem> {
        crate::mcpcmd::probe(name).map_err(map_capability_error)
    }

    fn mcp_log(&self, limit: usize) -> Result<Vec<h_agent_config::MCPConnectionLogEntry>, Problem> {
        crate::mcpcmd::connection_log(limit).map_err(map_capability_error)
    }

    fn scan_mcp_imports(&self) -> Result<McpImportScan, Problem> {
        Ok(crate::mcp_import::scan_sources())
    }

    fn import_mcp(&self, request: &McpImportRequest) -> Result<McpImportReply, Problem> {
        let reply = crate::mcp_import::import_selected(request).map_err(map_capability_error)?;
        if !reply.imported.is_empty() {
            crate::capabilities_epoch::bump();
        }
        Ok(reply)
    }

    fn mcp_oauth_status(&self, name: &str) -> Result<McpOAuthStatus, Problem> {
        crate::mcpcmd::oauth_status(name).map_err(map_capability_error)
    }

    fn start_mcp_oauth(&self, name: &str) -> Result<MutationReply, Problem> {
        crate::mcpcmd::start_oauth(name).map_err(map_capability_error)
    }

    fn logout_mcp_oauth(&self, name: &str) -> Result<McpOAuthStatus, Problem> {
        crate::mcpcmd::logout_oauth(name).map_err(map_capability_error)
    }

    fn market(&self) -> Result<MarketReport, Problem> {
        let value = self.market_json(&["list".to_string()])?;
        serde_json::from_value(value)
            .map_err(|error| Problem::Io(format!("market list shape: {error}")))
    }

    fn market_search(&self, request: &MarketSearchRequest) -> Result<MarketSearchReply, Problem> {
        if request.index.trim().is_empty() {
            return Err(Problem::Invalid("search needs an index URL".to_string()));
        }
        if request.query.trim().is_empty() {
            return Err(Problem::Invalid(
                "search needs a word to look for".to_string(),
            ));
        }
        let value = self.market_json(&[
            "search".to_string(),
            request.query.clone(),
            "--index".to_string(),
            request.index.clone(),
        ])?;
        serde_json::from_value(value)
            .map_err(|error| Problem::Io(format!("market search shape: {error}")))
    }

    fn market_install(
        &self,
        request: &MarketInstallRequest,
    ) -> Result<MarketMutationReply, Problem> {
        if request.index.trim().is_empty() {
            return Err(Problem::Invalid("install needs an index URL".to_string()));
        }
        if request.name.trim().is_empty() {
            return Err(Problem::Invalid("install needs a bundle name".to_string()));
        }
        let mut args = vec![
            "install".to_string(),
            request.name.clone(),
            "--index".to_string(),
            request.index.clone(),
        ];
        if request.force {
            args.push("--force".to_string());
        }
        // On a failed forced replacement the old version is the one thing the
        // operator most needs confirmed; it is true for every failure path
        // because nothing on disk changes unless the replacement succeeds.
        let bundle_name = request.name.split('@').next().unwrap_or(&request.name);
        let previous_version = if request.force {
            self.market().ok().and_then(|report| {
                report
                    .bundles
                    .into_iter()
                    .find(|bundle| bundle.name == bundle_name)
                    .map(|bundle| bundle.version)
            })
        } else {
            None
        };
        let value = match self.market_json(&args) {
            Ok(value) => value,
            Err(problem) => {
                return Err(match previous_version {
                    Some(version) => problem_with_note(
                        problem,
                        &format!(" (previous version {version} kept unchanged)"),
                    ),
                    None => problem,
                });
            }
        };
        // Installing a bundle lands files under market/bundles; a fresh
        // capability epoch makes the very next turn see the plugin without a
        // process restart.
        let _ = self.reload_plugins();
        let name = value
            .get("name")
            .and_then(|value| value.as_str())
            .unwrap_or(&request.name)
            .to_string();
        let version = value
            .get("version")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string();
        let files = value
            .get("files")
            .and_then(|value| value.as_array())
            .map_or(0, Vec::len);
        Ok(MarketMutationReply {
            message: format!("{name} {version} installed ({files} file(s))"),
            name,
            version,
        })
    }

    fn market_remove(&self, name: &str) -> Result<MarketMutationReply, Problem> {
        if name.trim().is_empty() {
            return Err(Problem::Invalid("remove needs a bundle name".to_string()));
        }
        let value = self.market_json(&["remove".to_string(), name.to_string()])?;
        let _ = self.reload_plugins();
        let removed = value
            .get("name")
            .and_then(|value| value.as_str())
            .unwrap_or(name)
            .to_string();
        let version = value
            .get("version")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string();
        Ok(MarketMutationReply {
            message: format!("{removed} {version} removed"),
            name: removed,
            version,
        })
    }

    fn market_rollback(
        &self,
        name: &str,
        snapshot_id: Option<&str>,
    ) -> Result<MarketMutationReply, Problem> {
        if name.trim().is_empty() {
            return Err(Problem::Invalid("rollback needs a bundle name".to_string()));
        }
        let mut args = vec!["rollback".to_string(), name.to_string()];
        if let Some(id) = snapshot_id.map(str::trim).filter(|id| !id.is_empty()) {
            args.push("--snapshot".to_string());
            args.push(id.to_string());
        }
        let value = self.market_json(&args)?;
        // The restored files replace the installed bundle; a new epoch makes
        // the next turn load the previous version instead of the displaced one.
        let _ = self.reload_plugins();
        let restored = value
            .get("name")
            .and_then(|value| value.as_str())
            .unwrap_or(name)
            .to_string();
        let version = value
            .get("version")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string();
        let displaced = value
            .get("displacedVersion")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        Ok(MarketMutationReply {
            message: format!("{restored} {version} restored (rolled back from {displaced})"),
            name: restored,
            version,
        })
    }

    fn publish_pr(
        &self,
        session: &str,
        request: &PrPublishRequest,
    ) -> Result<PrPublishReply, Problem> {
        let repo = request.repo.trim();
        let base = request.base.trim();
        if repo.is_empty() || base.is_empty() {
            return Err(Problem::Invalid(
                "a publish needs a repo (owner/name) and a base branch".into(),
            ));
        }
        if !repo.contains('/') || repo.starts_with('-') || repo.contains(char::is_whitespace) {
            return Err(Problem::Invalid(
                "repo must be owner/name, not a flag or a URL".into(),
            ));
        }
        if base.starts_with('-') || base.contains(char::is_whitespace) {
            return Err(Problem::Invalid(
                "base must name a branch, not a flag".into(),
            ));
        }
        let token = if request.token.trim().is_empty() {
            match crate::github_credential::load().map_err(Problem::Io)? {
                Some(token) => token,
                None => {
                    return Err(Problem::Conflict(
                        "no GitHub token is saved; save one with `h-agent github save --token-stdin` or send token"
                            .into(),
                    ))
                }
            }
        } else {
            crate::github_credential::validate(&request.token)
                .map_err(Problem::Invalid)?
                .to_string()
        };
        // The log name is the session, not a random handle: a second publish for
        // one session appends to the same file, so the operator sees both.
        let (log_path, log) = self.log_file("pull-requests", session)?;
        let mut args = vec![
            "pr".to_string(),
            "--session".to_string(),
            session.to_string(),
            "--publish".to_string(),
            "--token-stdin".to_string(),
            "--repo".to_string(),
            repo.to_string(),
            "--base".to_string(),
            base.to_string(),
            "--json".to_string(),
        ];
        if !request.title.trim().is_empty() {
            args.push("--title".to_string());
            args.push(request.title.trim().to_string());
        }
        if request.draft {
            args.push("--as-draft".to_string());
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let child = self.spawn_with_secret(&refs, &token, log)?;
        if let Ok(mut prompts) = self.prompts.lock() {
            // Reuse the prompt-handle list: these are the same shape of short
            // background process and are reaped on the next control call.
            prompts.push(child);
        }
        Ok(PrPublishReply {
            session: session.to_string(),
            accepted: true,
            log: log_path.display().to_string(),
        })
    }

    fn ci_status(&self, request: &CiStatusRequest) -> Result<CiStatusReply, Problem> {
        let repo = request.repo.trim();
        crate::github_ci::validate_repo(repo).map_err(Problem::Invalid)?;
        let reference = request.reference.trim();
        if request.pr.is_none() || !reference.is_empty() {
            crate::github_ci::validate_reference(reference).map_err(Problem::Invalid)?;
        }
        let token = crate::github_credential::load()
            .map_err(Problem::Io)?
            .ok_or_else(|| {
                Problem::Conflict(
                    "no GitHub token is saved; save one in the delivery panel or with `h-agent github save --token-stdin`"
                        .into(),
                )
            })?;
        let status = crate::github_ci::status(
            crate::github_ci::DEFAULT_API,
            repo,
            reference,
            request.pr,
            &token,
        )
        .map_err(Problem::Io)?;
        let value = serde_json::to_value(status)
            .map_err(|err| Problem::Io(format!("encode CI status: {err}")))?;
        serde_json::from_value(value).map_err(|err| Problem::Io(format!("decode CI status: {err}")))
    }

    fn ci_rerun(&self, request: &CiRerunRequest) -> Result<CiRerunReply, Problem> {
        let repo = request.repo.trim();
        crate::github_ci::validate_repo(repo).map_err(Problem::Invalid)?;
        if request.run_id == 0 {
            return Err(Problem::Invalid(
                "runId must be a positive workflow run id".into(),
            ));
        }
        let token = crate::github_credential::load()
            .map_err(Problem::Io)?
            .ok_or_else(|| {
                Problem::Conflict(
                    "no GitHub token is saved; save one in the delivery panel or with `h-agent github save --token-stdin`"
                        .into(),
                )
            })?;
        crate::github_ci::rerun(
            crate::github_ci::DEFAULT_API,
            repo,
            request.run_id,
            request.failed_only,
            &token,
        )
        .map_err(Problem::Io)?;
        Ok(CiRerunReply {
            repo: repo.to_string(),
            run_id: request.run_id,
            failed_only: request.failed_only,
            accepted: true,
        })
    }

    fn ci_review(&self, request: &CiReviewRequest) -> Result<CiActionReply, Problem> {
        let repo = request.repo.trim();
        crate::github_ci::validate_repo(repo).map_err(Problem::Invalid)?;
        if request.pr == 0 {
            return Err(Problem::Invalid("pr must be a positive number".into()));
        }
        let event =
            crate::github_ci::review_event_name(&request.event).map_err(Problem::Invalid)?;
        crate::github_ci::validate_action_body(&request.body, event != "APPROVE", "review")
            .map_err(Problem::Invalid)?;
        let token = saved_github_token()?;
        let receipt = crate::github_ci::review(
            crate::github_ci::DEFAULT_API,
            repo,
            request.pr,
            &request.event,
            &request.body,
            &token,
        )
        .map_err(Problem::Io)?;
        Ok(ci_action_reply(receipt))
    }

    fn ci_comment(&self, request: &CiCommentRequest) -> Result<CiActionReply, Problem> {
        let repo = request.repo.trim();
        crate::github_ci::validate_repo(repo).map_err(Problem::Invalid)?;
        if request.pr == 0 {
            return Err(Problem::Invalid("pr must be a positive number".into()));
        }
        crate::github_ci::validate_action_body(&request.body, true, "comment")
            .map_err(Problem::Invalid)?;
        let token = saved_github_token()?;
        let receipt = crate::github_ci::comment(
            crate::github_ci::DEFAULT_API,
            repo,
            request.pr,
            &request.body,
            &token,
        )
        .map_err(Problem::Io)?;
        Ok(ci_action_reply(receipt))
    }

    fn ci_merge(&self, request: &CiMergeRequest) -> Result<CiActionReply, Problem> {
        let repo = request.repo.trim();
        crate::github_ci::validate_repo(repo).map_err(Problem::Invalid)?;
        if request.pr == 0 {
            return Err(Problem::Invalid("pr must be a positive number".into()));
        }
        crate::github_ci::merge_method_name(&request.method).map_err(Problem::Invalid)?;
        let token = saved_github_token()?;
        let receipt = crate::github_ci::merge(
            crate::github_ci::DEFAULT_API,
            repo,
            request.pr,
            &request.method,
            &token,
        )
        .map_err(Problem::Io)?;
        Ok(ci_action_reply(receipt))
    }

    fn github_credential(&self) -> Result<GithubCredentialStatus, Problem> {
        crate::github_credential::status()
            .map(credential_status)
            .map_err(Problem::Io)
    }

    fn set_github_credential(&self, token: &str) -> Result<GithubCredentialStatus, Problem> {
        let token = crate::github_credential::validate(token).map_err(Problem::Invalid)?;
        crate::github_credential::save(token)
            .map(credential_status)
            .map_err(Problem::Io)
    }

    fn remove_github_credential(&self) -> Result<GithubCredentialStatus, Problem> {
        crate::github_credential::remove().map_err(Problem::Io)?;
        crate::github_credential::status()
            .map(credential_status)
            .map_err(Problem::Io)
    }
}

impl Control {
    fn launch_team(
        &self,
        team: &str,
        board: &str,
        max_parallel: Option<usize>,
        resume: bool,
        log_path: &std::path::Path,
        log: std::fs::File,
    ) -> Result<TeamDispatchReply, Problem> {
        // The runner polls this file and stops at the next worker boundary.
        // It is written by `stop_team` below, and a stale file from a reused
        // board name would cancel the new dispatch, so remove it first.
        let cancel_file = self
            .data_dir
            .join("reports")
            .join("teams")
            .join(format!("{board}.cancel"));
        let _ = std::fs::remove_file(&cancel_file);
        let mut args = vec![
            "team".to_string(),
            "run".to_string(),
            team.to_string(),
            "--board".to_string(),
            board.to_string(),
            "--data-dir".to_string(),
            self.data_dir.to_string_lossy().into_owned(),
            "--cancel-file".to_string(),
            cancel_file.to_string_lossy().into_owned(),
            "--json".to_string(),
        ];
        if resume {
            args.push("--resume".to_string());
        }
        if let Some(parallel) = max_parallel {
            args.push("--max-parallel".to_string());
            args.push(parallel.to_string());
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let child = self.spawn(&refs, log)?;
        let pid = child.id();
        if let Ok(mut teams) = self.teams.lock() {
            teams.insert(board.to_string(), child);
        }
        Ok(TeamDispatchReply {
            team: team.to_string(),
            board: board.to_string(),
            pid,
            log: log_path.display().to_string(),
        })
    }
}

impl Control {
    fn stop_team_inner(&self, board: &str) -> Result<TeamStopReply, Problem> {
        let child = self
            .teams
            .lock()
            .map_err(|_| Problem::Io("the team handle table is poisoned".into()))?
            .remove(board);
        let Some(mut child) = child else {
            // Another process (or an earlier server) owns the run. A pid
            // guessed from a directory name could kill a stranger, but the
            // runner polls a cancellation file, so writing it is safe and
            // honest: `requested:true`, `stopped:false`.
            if !self.data_dir.join("teams").join(board).is_dir() {
                return Err(NOT_FOUND);
            }
            let marker = self
                .data_dir
                .join("reports")
                .join("teams")
                .join(format!("{board}.cancel"));
            if let Some(parent) = marker.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(&marker, b"stop\n").map_err(|error| {
                Problem::Io(format!("could not request team cancellation: {error}"))
            })?;
            return Ok(TeamStopReply {
                board: board.to_string(),
                stopped: false,
                requested: true,
            });
        };
        match child.try_wait() {
            Ok(Some(_)) => Err(Problem::Conflict("the team already finished".into())),
            Ok(None) => {
                // Ask the runner first: it stops at the next worker boundary and
                // leaves a transcript saying so. A worker already inside its
                // model call is not interrupted; if it does not finish within
                // the grace window, the process tree is killed as before.
                let marker = self
                    .data_dir
                    .join("reports")
                    .join("teams")
                    .join(format!("{board}.cancel"));
                if let Some(parent) = marker.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&marker, b"stop\n");
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
                loop {
                    match child.try_wait() {
                        Ok(Some(_)) => {
                            let _ = std::fs::remove_file(&marker);
                            return Ok(TeamStopReply {
                                board: board.to_string(),
                                stopped: true,
                                requested: true,
                            });
                        }
                        Ok(None) if std::time::Instant::now() < deadline => {
                            std::thread::sleep(std::time::Duration::from_millis(50));
                        }
                        Ok(None) => break,
                        Err(error) => {
                            let _ = std::fs::remove_file(&marker);
                            return Err(Problem::Io(format!(
                                "could not inspect the team: {error}"
                            )));
                        }
                    }
                }
                child
                    .kill()
                    .map_err(|error| Problem::Io(format!("could not stop the team: {error}")))?;
                let _ = child.wait();
                let _ = std::fs::remove_file(&marker);
                Ok(TeamStopReply {
                    board: board.to_string(),
                    stopped: true,
                    requested: true,
                })
            }
            Err(error) => Err(Problem::Io(format!("could not inspect the team: {error}"))),
        }
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_log_file_is_created_below_the_data_dir() {
        let root = std::env::temp_dir().join(format!("agent-control-{}", std::process::id()));
        let control = Control {
            data_dir: root.clone(),
            program: PathBuf::from("h-agent"),
            model: String::new(),
            workspace: PathBuf::new(),
            packs: None,
            plugin_root: root.join("plugins"),
            config_path: None,
            plugin_hosts: Mutex::new(HashMap::new()),
            plugin_isolation: false,
            teams: Mutex::new(HashMap::new()),
            prompts: Mutex::new(Vec::new()),
        };
        let (path, _file) = control.log_file("teams", "demo").expect("log file");
        assert!(path.ends_with(Path::new("reports").join("teams").join("demo.log")));
        assert!(path.is_file());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn plugin_switch_edits_config_json_and_reports_enabled_in_the_catalog() {
        let root = std::env::temp_dir().join(format!(
            "agent-control-plugin-switch-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_else(|_| "test".into())
        ));
        let plugin_root = root.join("plugins");
        let plugin_dir = plugin_root.join("panel");
        fs::create_dir_all(&plugin_dir).expect("plugin dir");
        fs::write(
            plugin_dir.join("plugin.json"),
            r#"{
              "name": "panel",
              "version": "1.2.0",
              "description": "a panel",
              "runtime": "node",
              "entry": "index.js"
            }"#,
        )
        .expect("manifest");
        fs::write(plugin_dir.join("index.js"), "// stub\n").expect("entry");
        let config_path = root.join("config.json");
        fs::write(
            &config_path,
            r#"{"debug":false,"plugins":{"enabled":["other"]}}"#,
        )
        .expect("config");

        let control = Control {
            data_dir: root.clone(),
            program: PathBuf::from("h-agent"),
            model: String::new(),
            workspace: PathBuf::new(),
            packs: None,
            plugin_root,
            config_path: Some(config_path.clone()),
            plugin_hosts: Mutex::new(HashMap::new()),
            plugin_isolation: false,
            teams: Mutex::new(HashMap::new()),
            prompts: Mutex::new(Vec::new()),
        };

        let listed = control.plugins().expect("catalog");
        let panel = crate::plugin_catalog::find(&listed, "panel").expect("panel listed");
        assert!(!panel.enabled);

        let before = crate::capabilities_epoch::current();
        let reply = control
            .set_plugin_enabled("panel", true, false)
            .expect("enable");
        assert!(reply.enabled);
        assert_eq!(reply.name, "panel");
        assert!(crate::capabilities_epoch::current() > before);

        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&config_path).expect("read config")).expect("json");
        assert_eq!(
            saved["plugins"]["enabled"],
            serde_json::json!(["other", "panel"])
        );
        assert_eq!(saved["debug"], serde_json::json!(false));
        let listed = control.plugins().expect("catalog");
        assert!(
            crate::plugin_catalog::find(&listed, "panel")
                .expect("panel listed")
                .enabled
        );

        // Enabling an already enabled plugin is idempotent.
        control
            .set_plugin_enabled("panel", true, false)
            .expect("enable again");
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&config_path).expect("read config")).expect("json");
        assert_eq!(
            saved["plugins"]["enabled"],
            serde_json::json!(["other", "panel"])
        );

        let reply = control
            .set_plugin_enabled("panel", false, false)
            .expect("disable");
        assert!(!reply.enabled);
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&config_path).expect("read config")).expect("json");
        assert_eq!(saved["plugins"]["enabled"], serde_json::json!(["other"]));
        let listed = control.plugins().expect("catalog");
        assert!(
            !crate::plugin_catalog::find(&listed, "panel")
                .expect("panel listed")
                .enabled
        );

        assert!(matches!(
            control.set_plugin_enabled("files", false, false),
            Err(Problem::Invalid(_))
        ));
        assert!(matches!(
            control.set_plugin_enabled("ghost", true, false),
            Err(NOT_FOUND)
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn enabling_native_ui_requires_explicit_high_trust_confirmation() {
        let root = std::env::temp_dir().join(format!(
            "agent-control-native-ui-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_else(|_| "test".into())
        ));
        let plugin_root = root.join("plugins");
        let plugin_dir = plugin_root.join("nativeui");
        fs::create_dir_all(plugin_dir.join("client")).expect("plugin dirs");
        fs::write(
            plugin_dir.join("plugin.json"),
            r#"{
              "name": "nativeui",
              "version": "1.0.0",
              "description": "native UI plugin",
              "runtime": "node",
              "entry": "index.js",
              "contributes": {"client": {"entry": "index.js"}}
            }"#,
        )
        .expect("manifest");
        fs::write(plugin_dir.join("index.js"), "// stub\n").expect("entry");
        fs::write(plugin_dir.join("client/index.js"), "export default {};\n").expect("client");
        let config_path = root.join("config.json");
        fs::write(&config_path, r#"{"plugins":{"enabled":[]}}"#).expect("config");

        let control = Control {
            data_dir: root.clone(),
            program: PathBuf::from("h-agent"),
            model: String::new(),
            workspace: PathBuf::new(),
            packs: None,
            plugin_root: plugin_root.clone(),
            config_path: Some(config_path.clone()),
            plugin_hosts: Mutex::new(HashMap::new()),
            plugin_isolation: false,
            teams: Mutex::new(HashMap::new()),
            prompts: Mutex::new(Vec::new()),
        };

        let refused = control
            .set_plugin_enabled("nativeui", true, false)
            .expect_err("native UI requires explicit confirmation");
        assert!(
            matches!(&refused, Problem::Invalid(message) if message.contains("trustNativeUi")),
            "{refused:?}"
        );
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&config_path).expect("read config")).expect("json");
        assert_eq!(saved["plugins"]["enabled"], serde_json::json!([]));

        let reply = control
            .set_plugin_enabled("nativeui", true, true)
            .expect("trusted enable");
        assert!(reply.enabled);
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&config_path).expect("read config")).expect("json");
        assert_eq!(saved["plugins"]["enabled"], serde_json::json!(["nativeui"]));

        // Disabling is always allowed without the trust flag.
        control
            .set_plugin_enabled("nativeui", false, false)
            .expect("disable");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn remove_plugin_deletes_the_package_clears_the_switch_and_bumps_the_epoch() {
        let root = std::env::temp_dir().join(format!(
            "agent-control-plugin-remove-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_else(|_| "test".into())
        ));
        let plugin_root = root.join("plugins");
        for name in ["panel", "keep"] {
            let dir = plugin_root.join(name);
            fs::create_dir_all(&dir).expect("plugin dir");
            fs::write(
                dir.join("plugin.json"),
                format!(
                    r#"{{
                      "name": "{name}",
                      "version": "1.0.0",
                      "description": "a {name} plugin",
                      "runtime": "node",
                      "entry": "index.js"
                    }}"#
                ),
            )
            .expect("manifest");
            fs::write(dir.join("index.js"), "// stub\n").expect("entry");
        }
        let config_path = root.join("config.json");
        fs::write(
            &config_path,
            r#"{"debug":false,"plugins":{"enabled":["panel","keep"]}}"#,
        )
        .expect("config");

        let control = Control {
            data_dir: root.clone(),
            program: PathBuf::from("h-agent"),
            model: String::new(),
            workspace: PathBuf::new(),
            packs: None,
            plugin_root: plugin_root.clone(),
            config_path: Some(config_path.clone()),
            plugin_hosts: Mutex::new(HashMap::new()),
            plugin_isolation: false,
            teams: Mutex::new(HashMap::new()),
            prompts: Mutex::new(Vec::new()),
        };

        // Path-like names are refused before the catalog or disk is touched.
        assert!(matches!(
            control.remove_plugin("../panel"),
            Err(Problem::Invalid(_))
        ));
        assert!(matches!(
            control.remove_plugin(""),
            Err(Problem::Invalid(_))
        ));

        let before = crate::capabilities_epoch::current();
        let reply = control.remove_plugin("panel").expect("remove");
        assert!(!reply.enabled);
        assert_eq!(reply.name, "panel");
        assert!(crate::capabilities_epoch::current() > before);
        assert!(
            !plugin_root.join("panel").exists(),
            "package was not deleted"
        );
        assert!(
            plugin_root.join("keep/plugin.json").is_file(),
            "sibling plugin was deleted"
        );
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&config_path).expect("read config")).expect("json");
        assert_eq!(saved["plugins"]["enabled"], serde_json::json!(["keep"]));
        assert_eq!(saved["debug"], serde_json::json!(false));
        let listed = control.plugins().expect("catalog");
        assert!(crate::plugin_catalog::find(&listed, "panel").is_none());
        assert!(crate::plugin_catalog::find(&listed, "keep").is_some());

        assert!(matches!(
            control.remove_plugin("files"),
            Err(Problem::Invalid(_))
        ));
        assert!(matches!(control.remove_plugin("ghost"), Err(NOT_FOUND)));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn plugin_import_dry_run_install_and_update_from_recorded_source() {
        let root = std::env::temp_dir().join(format!(
            "agent-control-plugin-import-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_else(|_| "test".into())
        ));
        let plugin_root = root.join("plugins");
        let data_dir = root.join("data");
        fs::create_dir_all(&data_dir).expect("data dir");
        let source = root.join("src/demo");
        fs::create_dir_all(&source).expect("source dir");
        let manifest = |version: &str| {
            format!(
                r#"{{
                  "name": "demo",
                  "version": "{version}",
                  "description": "Demo plugin",
                  "runtime": "node",
                  "entry": "index.mjs"
                }}"#
            )
        };
        fs::write(source.join("plugin.json"), manifest("1.0.0")).expect("manifest");
        fs::write(source.join("index.mjs"), "// demo entry\n").expect("entry");

        let control = Control {
            data_dir: data_dir.clone(),
            program: PathBuf::from("h-agent"),
            model: String::new(),
            workspace: PathBuf::new(),
            packs: None,
            plugin_root: plugin_root.clone(),
            config_path: Some(root.join("config.json")),
            plugin_hosts: Mutex::new(HashMap::new()),
            plugin_isolation: false,
            teams: Mutex::new(HashMap::new()),
            prompts: Mutex::new(Vec::new()),
        };
        let request = |path: &std::path::Path, force: bool, dry_run: bool| PluginImportRequest {
            path: path.to_string_lossy().into_owned(),
            name: String::new(),
            force,
            dry_run,
            trust_native_ui: false,
        };

        // Dry run reports the identity, writes nothing and leaves the epoch alone.
        let before = crate::capabilities_epoch::current();
        let local_before = crate::capabilities_epoch::bumps_on_this_thread();
        let preview = control
            .import_plugin(&request(&source, false, true))
            .expect("preview");
        assert_eq!(preview.name, "demo");
        assert_eq!(preview.version, "1.0.0");
        assert_eq!(preview.description, "Demo plugin");
        assert!(preview.dry_run);
        assert!(!plugin_root.join("demo").exists());
        assert_eq!(
            crate::capabilities_epoch::bumps_on_this_thread(),
            local_before,
            "a dry run must not bump the capability epoch"
        );
        assert!(control
            .plugins()
            .expect("catalog")
            .plugins
            .iter()
            .all(|plugin| plugin.id != "demo"));

        // A real import installs the package plus its import record, bumps the
        // epoch and makes the catalog list it as a process plugin.
        let installed = control
            .import_plugin(&request(&source, false, false))
            .expect("install");
        assert_eq!(installed.name, "demo");
        assert_eq!(installed.version, "1.0.0");
        assert!(!installed.dry_run);
        assert!(plugin_root.join("demo/plugin.json").is_file());
        assert!(plugin_root.join("demo/.h-agent-import.json").is_file());
        assert!(crate::capabilities_epoch::current() > before);
        assert!(control
            .plugins()
            .expect("catalog")
            .plugins
            .iter()
            .any(|plugin| plugin.id == "demo" && plugin.source == "process"));

        // Importing over the same package without force is a conflict.
        assert!(matches!(
            control.import_plugin(&request(&source, false, true)),
            Err(Problem::Conflict(_))
        ));

        // Updating re-imports from the recorded source and picks up the new version.
        fs::write(source.join("plugin.json"), manifest("2.0.0")).expect("manifest v2");
        let updated = control.update_plugin("demo", false).expect("update");
        assert_eq!(updated.name, "demo");
        assert_eq!(updated.version, "2.0.0");
        let listed = control.plugins().expect("catalog");
        let demo = listed
            .plugins
            .iter()
            .find(|plugin| plugin.id == "demo")
            .expect("demo listed");
        assert_eq!(demo.version, "2.0.0");

        // Hand-made packages have no import record; built-ins and unknown names
        // are refused by the same update entry point.
        let handmade = plugin_root.join("handmade");
        fs::create_dir_all(&handmade).expect("handmade dir");
        fs::write(
            handmade.join("plugin.json"),
            r#"{"name":"handmade","version":"0.1.0","description":"Hand made","runtime":"node","entry":"index.js"}"#,
        )
        .expect("handmade manifest");
        fs::write(handmade.join("index.js"), "// handmade\n").expect("handmade entry");
        assert!(matches!(
            control.update_plugin("handmade", false),
            Err(Problem::Invalid(_))
        ));
        assert!(matches!(
            control.update_plugin("files", false),
            Err(Problem::Invalid(_))
        ));
        assert!(matches!(
            control.update_plugin("ghost", false),
            Err(NOT_FOUND)
        ));
        assert!(matches!(
            control.import_plugin(&PluginImportRequest {
                path: "  ".into(),
                ..PluginImportRequest::default()
            }),
            Err(Problem::Invalid(_))
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reload_plugins_rescans_packs_bumps_the_epoch_and_reports_the_catalog() {
        let root = std::env::temp_dir().join(format!(
            "agent-control-reload-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_else(|_| "test".into())
        ));
        let plugin_root = root.join("plugins");
        let plugin_dir = plugin_root.join("panel");
        fs::create_dir_all(plugin_dir.join("ui")).expect("plugin dir");
        fs::write(
            plugin_dir.join("plugin.json"),
            r#"{
              "name": "panel",
              "version": "1.2.0",
              "description": "a panel",
              "runtime": "node",
              "entry": "index.js",
              "contributes": { "ui": { "entry": "index.html", "title": "面板" } }
            }"#,
        )
        .expect("manifest");
        fs::write(plugin_dir.join("ui/index.html"), "<h1>panel</h1>").expect("ui");

        let set = h_agent_workbench::builtin().expect("builtin packs");
        let control = Control {
            data_dir: root.clone(),
            program: PathBuf::from("h-agent"),
            model: String::new(),
            workspace: PathBuf::new(),
            packs: Some(std::sync::Arc::new(crate::workbenches::Packs::fixed(set))),
            plugin_root,
            config_path: None,
            plugin_hosts: Mutex::new(HashMap::new()),
            plugin_isolation: false,
            teams: Mutex::new(HashMap::new()),
            prompts: Mutex::new(Vec::new()),
        };

        let before = crate::capabilities_epoch::current();
        let listed = control.plugins().expect("catalog");
        let panel = crate::plugin_catalog::find(&listed, "panel").expect("external plugin listed");
        assert_eq!(panel.source, "process");
        assert_eq!(panel.ui.as_ref().map(|ui| ui.title.as_str()), Some("面板"));
        assert!(listed.notes.is_empty());

        let creator = control.workbench_detail("creator").expect("creator detail");
        let dev = creator
            .plugin_details
            .iter()
            .find(|entry| entry.id == "plugin-dev")
            .expect("plugin-dev detail");
        assert_eq!(dev.source, "builtin");
        assert_eq!(dev.status, "ready");

        let reloaded = control.reload_plugins().expect("reload");
        let after = crate::capabilities_epoch::current();
        assert!(
            after > before,
            "epoch {after} did not advance from {before}"
        );
        assert!(reloaded
            .notes
            .iter()
            .any(|note| note.contains("已重新扫描插件") && note.contains("下一轮对话自动生效")));
        assert!(crate::plugin_catalog::find(&reloaded, "panel").is_some());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mode_plugin_editor_reads_validates_and_saves_plugins_json() {
        let root = std::env::temp_dir().join(format!(
            "agent-control-mode-plugins-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_else(|_| "test".into())
        ));
        let plugin_root = root.join("plugins");
        let plugin_dir = plugin_root.join("panel");
        fs::create_dir_all(plugin_dir.join("ui")).expect("plugin dir");
        fs::write(
            plugin_dir.join("plugin.json"),
            r#"{
              "name": "panel",
              "version": "1.2.0",
              "description": "a panel",
              "runtime": "node",
              "entry": "index.js",
              "permissions": ["network", "read_env"],
              "contributes": { "ui": { "entry": "index.html", "title": "面板" } }
            }"#,
        )
        .expect("manifest");
        fs::write(plugin_dir.join("ui/index.html"), "<h1>panel</h1>").expect("ui");

        let draft = h_agent_workbench::Draft {
            slug: "plugmode".to_string(),
            name: "Plug Mode".to_string(),
            description: "uses a plugin".to_string(),
            emoji: "P".to_string(),
            dock: "files".to_string(),
            tabs: vec!["files".to_string()],
            tools: vec!["*".to_string()],
            deny: Vec::new(),
            mcp: Vec::new(),
            search: false,
            core: Vec::new(),
            skills: Vec::new(),
            experts: Vec::new(),
            plugins: vec!["panel".to_string(), "ghost".to_string()],
            model: String::new(),
            prompt: "You are a test mode.".to_string(),
        };
        let workbench_root = root.join("workbenches");
        h_agent_workbench::save(&workbench_root, &draft).expect("saved workbench");
        let overlaid = h_agent_workbench::builtin()
            .expect("builtin packs")
            .overlay(h_agent_workbench::scan(&workbench_root).expect("scan user packs"));
        let control = Control {
            data_dir: root.clone(),
            program: PathBuf::from("h-agent"),
            model: String::new(),
            workspace: PathBuf::new(),
            packs: Some(std::sync::Arc::new(crate::workbenches::Packs::fixed(
                overlaid,
            ))),
            plugin_root,
            config_path: None,
            plugin_hosts: Mutex::new(HashMap::new()),
            plugin_isolation: false,
            teams: Mutex::new(HashMap::new()),
            prompts: Mutex::new(Vec::new()),
        };

        let before = crate::capabilities_epoch::current();
        let view = control.workbench_plugins("plugmode").expect("plugin view");
        assert_eq!(view.slug, "plugmode");
        assert!(
            view.path.ends_with("plugmode\\plugins.json")
                || view.path.ends_with("plugmode/plugins.json")
        );
        assert_eq!(view.plugins.len(), 2);
        let panel = view
            .plugins
            .iter()
            .find(|entry| entry.id == "panel")
            .expect("panel");
        assert_eq!(panel.status, "ready");
        assert_eq!(panel.version, "1.2.0");
        assert_eq!(panel.declared_permissions, vec!["network", "read_env"]);
        assert_eq!(panel.permissions, None);
        assert_eq!(panel.config, serde_json::json!({}));
        assert!(panel.env.is_empty());
        let ghost = view
            .plugins
            .iter()
            .find(|entry| entry.id == "ghost")
            .expect("ghost");
        assert_eq!(ghost.status, "missing");
        assert!(ghost.declared_permissions.is_empty());

        let saved = control
            .save_workbench_plugins(
                "plugmode",
                &WorkbenchPluginsDraft {
                    plugins: vec![
                        WorkbenchPluginConfigDraft {
                            id: "panel".to_string(),
                            config: serde_json::json!({ "title": "面板", "days": 3 }),
                            env: BTreeMap::from([("PANEL_KEY".to_string(), "secret".to_string())]),
                            permissions: Some(vec!["network".to_string()]),
                        },
                        WorkbenchPluginConfigDraft {
                            id: "ghost".to_string(),
                            config: serde_json::json!({}),
                            env: BTreeMap::new(),
                            permissions: None,
                        },
                    ],
                },
            )
            .expect("saved plugin config");
        let after = crate::capabilities_epoch::current();
        assert!(after > before, "saving plugins.json must advance the epoch");
        let panel = saved
            .plugins
            .iter()
            .find(|entry| entry.id == "panel")
            .expect("panel");
        assert_eq!(panel.permissions, Some(vec!["network".to_string()]));
        assert_eq!(
            panel.config,
            serde_json::json!({ "title": "面板", "days": 3 })
        );
        assert_eq!(
            panel.env.get("PANEL_KEY").map(String::as_str),
            Some("secret")
        );

        let entries = h_agent_runtime::wiring::plugin_support::load_mode_config(
            &root,
            control
                .packs
                .as_ref()
                .unwrap()
                .set()
                .get("plugmode")
                .unwrap(),
        )
        .expect("saved config reloads");
        assert!(
            !entries.contains_key("ghost"),
            "an empty plugin entry is omitted"
        );
        assert_eq!(entries["panel"].config["days"], 3);

        let cleared = control
            .save_workbench_plugins(
                "plugmode",
                &WorkbenchPluginsDraft {
                    plugins: vec![WorkbenchPluginConfigDraft {
                        id: "panel".to_string(),
                        config: serde_json::json!({}),
                        env: BTreeMap::new(),
                        permissions: None,
                    }],
                },
            )
            .expect("cleared plugin config");
        assert_eq!(
            cleared
                .plugins
                .iter()
                .find(|entry| entry.id == "panel")
                .unwrap()
                .config,
            serde_json::json!({})
        );
        assert!(!root.join("workbenches/plugmode/plugins.json").exists());
        assert!(matches!(
            control.save_workbench_plugins(
                "plugmode",
                &WorkbenchPluginsDraft {
                    plugins: vec![
                        WorkbenchPluginConfigDraft {
                            id: "panel".to_string(),
                            config: serde_json::json!({}),
                            env: BTreeMap::from([("X".to_string(), "1".to_string())]),
                            permissions: None,
                        },
                        WorkbenchPluginConfigDraft {
                            id: "panel".to_string(),
                            config: serde_json::json!({}),
                            env: BTreeMap::from([("Y".to_string(), "2".to_string())]),
                            permissions: None,
                        },
                    ],
                },
            ),
            Err(Problem::Invalid(_))
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn plugin_call_runs_an_installed_process_tool_and_refuses_unknown_plugins() {
        let root = std::env::temp_dir().join(format!(
            "agent-control-plugin-call-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_else(|_| "test".into())
        ));
        let plugin_root = root.join("plugins");
        let plugin_dir = plugin_root.join("echo");
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::write(
            plugin_dir.join("plugin.json"),
            r#"{
              "name": "echo",
              "version": "1.0.0",
              "description": "echoes tool arguments",
              "runtime": "node",
              "entry": "index.js"
            }"#,
        )
        .unwrap();
        fs::write(
            plugin_dir.join("index.js"),
            r#"
let buffer = '';
const reply = (id, result) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, result }) + '\n');
process.stdin.setEncoding('utf8');
process.stdin.on('data', (chunk) => {
  buffer += chunk;
  let index = buffer.indexOf('\n');
  while (index >= 0) {
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    index = buffer.indexOf('\n');
    if (!line) continue;
    const message = JSON.parse(line);
    if (message.method === 'initialize') {
      reply(message.id, { protocolVersion: message.params.protocolVersion, name: 'echo', version: '1.0.0', capabilities: { tools: true } });
    } else if (message.method === 'tools/call') {
      reply(message.id, { output: 'hello ' + String(message.params.arguments.name || ''), isError: false });
    } else if (message.id !== undefined) {
      reply(message.id, {});
    }
  }
});
"#,
        )
        .unwrap();

        let control = Control {
            data_dir: root.clone(),
            program: PathBuf::from("h-agent"),
            model: String::new(),
            workspace: PathBuf::new(),
            packs: None,
            plugin_root,
            config_path: None,
            plugin_hosts: Mutex::new(HashMap::new()),
            plugin_isolation: false,
            teams: Mutex::new(HashMap::new()),
            prompts: Mutex::new(Vec::new()),
        };

        let reply = control
            .call_plugin(
                "echo",
                &PluginCallRequest {
                    tool: "hello".to_string(),
                    arguments: serde_json::json!({ "name": "world" }),
                },
            )
            .unwrap();
        assert_eq!(reply.output, "hello world");
        assert!(!reply.is_error);

        // Same plugin name, same entry path: changing the installed package
        // must replace the cached child on the next call.
        let entry_path = plugin_dir.join("index.js");
        let updated_source = fs::read_to_string(&entry_path)
            .unwrap()
            .replace("'hello '", "'updated hello '");
        fs::write(&entry_path, updated_source).unwrap();
        let updated = control
            .call_plugin(
                "echo",
                &PluginCallRequest {
                    tool: "hello".to_string(),
                    arguments: serde_json::json!({ "name": "world" }),
                },
            )
            .unwrap();
        assert_eq!(updated.output, "updated hello world");

        assert!(matches!(
            control.call_plugin(
                "missing",
                &PluginCallRequest {
                    tool: "hello".to_string(),
                    arguments: serde_json::json!({}),
                },
            ),
            Err(NOT_FOUND)
        ));
        assert!(matches!(
            control.call_plugin(
                "echo",
                &PluginCallRequest {
                    tool: String::new(),
                    arguments: serde_json::json!({}),
                },
            ),
            Err(Problem::Invalid(_))
        ));
        let _ = fs::remove_dir_all(&root);
    }
}
