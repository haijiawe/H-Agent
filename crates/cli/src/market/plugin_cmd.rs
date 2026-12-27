//! `h-agent plugin`: create, list, start, stop and call plugins in
//! `<dataDir>/plugins`.
//!
//! One `Host` per invocation, created and dropped inside this command: a
//! subcommand is a process, so the lifetime is the process. This is deliberately
//! not the object `chat` holds for a turn — `chat` builds its own host and is the
//! only place that keeps children alive between turns.
//!
//! Nothing here spawns a plugin except `start` and `call`. `list` and `doctor`
//! read manifests and report; a listing that started every installed plugin to
//! describe it would be a listing that runs code the operator only wanted to
//! inspect. `new` writes files and starts nothing either.
//!
//! This module owns the whole command vocabulary. `pluginscaffold` owns the
//! bytes `new` writes and knows nothing about flags or exit codes, so there is
//! one flag table for six subcommands rather than one per subcommand.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use crate::flags::FlagParser;
use crate::one_line;

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

pub const USAGE: &str = "usage: h-agent plugin <command> [flags]

Inspect and drive the plugins installed under <dataDir>/plugins. A plugin is a
directory with a plugin.json holding at least name, version, runtime and entry;
this harness speaks one protocol to it over stdin/stdout (see
crates/plugin/PROTOCOL.md). Nothing is started until `start` or `call` is passed:
listing a directory must never run the code in it.

commands:
  new <name>           write a working plugin skeleton under the plugin root
  dev <name>           watch the plugin directory and restart on file changes
  import <path>        import a plugin written for another agent (H-Agent
                       native, Agent Plugins/Codex, Claude Code, Gemini CLI,
                       DSH/Cordis, Cursor, OpenCode, Windsurf, Continue, Roo,
                       Cline, Copilot, Qwen Code, Kimi Code, Kiro, Goose,
                       OpenHands, generic AGENTS.md/SKILL.md/MCP/hooks packages,
                       VS Code extension/.vsix, JetBrains, Dify/Coze)
  list                 show every installed plugin, its runtime and state
  start <name>         start the plugin and print its handshake
  stop <name>          send shutdown to a plugin started in this process
  call <name> <tool>   call one of the plugin's tools with JSON arguments
  providers <name>     list the model providers the plugin contributes
  sync-providers <name> import those providers into config.json customProviders
  auth start <plugin> <provider> [--account <name>]
                       start a plugin-managed sign-in flow
  auth poll <plugin> <provider> <flow-id>
                       poll a sign-in flow once
  auth complete <plugin> <provider> <flow-id> --code <code>
                       submit a manually copied authorization code
  accounts <plugin> <provider>
                       list the accounts a plugin holds for a provider
  accounts select <plugin> <provider> <account>
                       select the active account
  doctor               show the plugin root and which runtimes exist

flags:
  --json               machine-readable output, including tool schemas
  --ui                 let `new` also write a sandboxed sidebar panel
                       (ui/index.html declared in contributes.ui)
  --data-dir <dir>     data directory to read from (default: the h home's
                       configured dataDir)
  --dir <dir>          plugin root (default: <dataDir>/plugins)
  --args <json>        JSON arguments for `call` (default: {})
  --account <name>     account name for `auth start`
  --code <value>       code for `auth complete`
  --timeout <ms>       per-request budget in milliseconds (default: 10000)
  --interval <ms>      poll interval for `dev` (default: 500)
  --once               let `dev` handshake once, print, and exit
  --runtime <name>     runtime for `new`: node (default), ts, python or exec
  --description <text> one-line description for `new`
  --as <name>          install an imported plugin under this H-Agent name
  --dry-run            let `import` report what it would do without writing
  --force              let `new`/`import` replace a directory that already exists
  --trust-native-ui    confirm that an imported plugin's native UI module may
                       run inside the host page (high trust: it is not sandboxed
                       by an iframe); required for real imports of such plugins
  --unsandboxed        load the plugin without the OS sandbox (environment
                       isolation only; start/call/dev/providers/auth are
                       sandboxed according to manifest permissions by default
                       and fail closed when that confinement cannot be installed)
  --sandboxed          accepted for compatibility; OS sandboxing is the default
  -h, --help           this message

`new` writes a plugin that answers the handshake and one tool, so this sequence
works with no edits:

  h-agent plugin new hello
  h-agent plugin call hello hello --args '{\"name\":\"world\"}'
  h-agent plugin dev hello            # edit index.js and it restarts on save

stdout: the listing, the handshake, the tool output, or the doctor report.
Diagnostics go to stderr.

exit codes: 0 ok, 1 failure, 2 usage
";

const VALUE_FLAGS: &[&str] = &[
    "data-dir",
    "dir",
    "args",
    "account",
    "code",
    "timeout",
    "runtime",
    "description",
    "interval",
    "as",
];

#[derive(Debug, Default)]
struct Options {
    json: bool,
    data_dir: String,
    dir: String,
    args: String,
    account: String,
    code: String,
    timeout: u64,
    runtime: String,
    description: String,
    interval: u64,
    rename: String,
    force: bool,
    dry_run: bool,
    trust_native_ui: bool,
    ui: bool,
    once: bool,
    unsandboxed: bool,
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let reordered = crate::reorder_flags(args, VALUE_FLAGS);
    let Some(command) = crate::command_after_flags(&reordered, VALUE_FLAGS) else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    };
    let opt = match parse(&reordered, stderr) {
        Ok(opt) => opt,
        Err(code) => return code,
    };

    match command.as_str() {
        "new" => new_plugin(&opt, &reordered, stdout, stderr),
        "dev" => dev(&opt, &reordered, stdout, stderr),
        "import" => import_plugin(&opt, &reordered, stdout, stderr),
        "list" => list(&opt, stdout, stderr),
        "start" => start(&opt, &reordered, stdout, stderr),
        "stop" => stop(&opt, &reordered, stdout, stderr),
        "call" => call(&opt, &reordered, stdout, stderr),
        "providers" => providers(&opt, &reordered, stdout, stderr),
        "sync-providers" => sync_providers(&opt, &reordered, stdout, stderr),
        "auth" => auth(&opt, &reordered, stdout, stderr),
        "accounts" => accounts(&opt, &reordered, stdout, stderr),
        "doctor" => doctor(&opt, stdout, stderr),
        other => {
            let _ = writeln!(
                stderr,
                "h-agent plugin: unknown command {other:?}\n\n{USAGE}"
            );
            EXIT_USAGE
        }
    }
}

fn parse(args: &[String], stderr: &mut dyn Write) -> std::result::Result<Options, i32> {
    let mut opt = Options::default();
    let mut parser = FlagParser::new(args, "h-agent plugin", stderr);
    while let Some(flag) = parser.next_flag()? {
        match flag.name.as_str() {
            "json" if flag.inline.is_none() => opt.json = true,
            "data-dir" => opt.data_dir = parser.value(&flag)?,
            "dir" => opt.dir = parser.value(&flag)?,
            "args" => opt.args = parser.value(&flag)?,
            "account" => opt.account = parser.value(&flag)?,
            "code" => opt.code = parser.value(&flag)?,
            "runtime" => opt.runtime = parser.value(&flag)?,
            "description" => opt.description = parser.value(&flag)?,
            "as" => opt.rename = parser.value(&flag)?,
            "force" if flag.inline.is_none() => opt.force = true,
            "dry-run" if flag.inline.is_none() => opt.dry_run = true,
            "trust-native-ui" if flag.inline.is_none() => opt.trust_native_ui = true,
            "ui" if flag.inline.is_none() => opt.ui = true,
            "once" if flag.inline.is_none() => opt.once = true,
            "sandboxed" if flag.inline.is_none() => {}
            "unsandboxed" if flag.inline.is_none() => opt.unsandboxed = true,
            "interval" => {
                let raw = parser.value(&flag)?;
                match raw.parse::<u64>() {
                    Ok(value) if value > 0 => opt.interval = value,
                    _ => {
                        parser.error(&format!(
                            "h-agent plugin: --interval wants a positive number of milliseconds, got {raw:?}"
                        ));
                        return Err(EXIT_USAGE);
                    }
                }
            }
            "timeout" => {
                let raw = parser.value(&flag)?;
                match raw.parse::<u64>() {
                    Ok(value) if value > 0 => opt.timeout = value,
                    _ => {
                        parser.error(&format!(
                            "h-agent plugin: --timeout wants a positive number of milliseconds, got {raw:?}"
                        ));
                        return Err(EXIT_USAGE);
                    }
                }
            }
            "" => {}
            other => {
                parser.unknown(other);
                return Err(EXIT_USAGE);
            }
        }
    }
    Ok(opt)
}

/// The data directory these commands read from.
fn data_dir_of(opt: &Options) -> h_agent_core::Result<PathBuf> {
    if opt.data_dir.trim().is_empty() {
        crate::default_data_dir()
    } else {
        Ok(PathBuf::from(opt.data_dir.trim()))
    }
}

/// The plugin root, plus the data directory it was derived from.
fn root_of(opt: &Options) -> h_agent_core::Result<PathBuf> {
    if !opt.dir.trim().is_empty() {
        return Ok(PathBuf::from(opt.dir.trim()));
    }
    Ok(data_dir_of(opt)?.join("plugins"))
}

/// Where `h-agent market install` unpacks bundles. A plugin reaches the machine
/// either by hand into `plugins/` or through the market into `market/bundles/`;
/// the host must read both or the market's install promise ends at a directory
/// nothing loads.
fn market_bundles_root(opt: &Options) -> h_agent_core::Result<PathBuf> {
    Ok(data_dir_of(opt)?.join("market").join("bundles"))
}

fn host_of(opt: &Options) -> h_agent_core::Result<Arc<h_agent_plugin::Host>> {
    let root = root_of(opt)?;
    let mut host = h_agent_plugin::Host::start(&root);
    // A missing market directory is the normal case (nothing installed yet), so
    // a failure to derive it must not sink the whole command.
    if let Ok(bundles) = market_bundles_root(opt) {
        host.add_root(bundles);
    }
    if opt.timeout > 0 {
        host.set_timeout(std::time::Duration::from_millis(opt.timeout));
    }
    Ok(Arc::new(host))
}

/// Load a plugin for the CLI. OS isolation from `load_options_for` is the
/// default; `--unsandboxed` is the explicit opt-out for environments where the
/// host's OS sandbox cannot be used. When the default path cannot install OS
/// confinement the command fails closed instead of starting an unconfined
/// child.
fn load_plugin(
    host: &h_agent_plugin::Host,
    opt: &Options,
    name: &str,
    stderr: &mut dyn Write,
) -> std::result::Result<h_agent_plugin::Loaded, String> {
    let plugin_data = data_dir_of(opt)
        .map_err(|error| error.message().to_string())?
        .join("plugin-data")
        .join(name);
    if opt.unsandboxed {
        // Pass the persistent plugin data directory even without OS sandboxing;
        // otherwise plugin-managed auth/account state lands in a temp directory
        // and disappears between CLI calls.
        return host
            .load_with(
                name,
                h_agent_plugin::LoadOptions {
                    data_dir: Some(plugin_data),
                    ..h_agent_plugin::LoadOptions::default()
                },
            )
            .map_err(|error| error.message().to_string());
    }
    let (manifests, _) = host.discover();
    let manifest = manifests
        .into_iter()
        .find(|manifest| manifest.name == name)
        .ok_or_else(|| format!("unknown plugin {name:?}"))?;
    let mut notes = Vec::new();
    let options = h_agent_runtime::wiring::plugin_support::load_options_for(
        None,
        "cli",
        &plugin_data,
        Some(&manifest),
        h_agent_runtime::wiring::plugin_support::os_sandbox_available(),
        &mut notes,
    )
    .map_err(|refusal| format!("{refusal} (pass --unsandboxed to opt out)"))?;
    for note in &notes {
        let _ = writeln!(stderr, "h-agent plugin: {note}");
    }
    host.load_with(name, options)
        .map_err(|error| error.message().to_string())
}

/// `import`: bring a plugin written for another agent into H-Agent's native
/// plugin, skill and MCP directories.
fn import_plugin(
    opt: &Options,
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(path) = crate::positional::positional(args, "import", VALUE_FLAGS)
        .first()
        .map(|value| (*value).to_string())
    else {
        return usage_error(
            stderr,
            "import needs a plugin directory, export file or archive",
        );
    };
    let plugin_root = match root_of(opt) {
        Ok(root) => root,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {}", err.message())),
    };
    let data_dir = match data_dir_of(opt) {
        Ok(dir) => dir,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {}", err.message())),
    };
    let config_path = match crate::configio::config_path() {
        Ok(path) => path,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {err}")),
    };
    let options = crate::pluginimport::ImportOptions {
        source: PathBuf::from(&path),
        plugin_root,
        data_dir,
        config_path,
        name_override: opt.rename.clone(),
        force: opt.force,
        dry_run: opt.dry_run,
        trust_native_ui: opt.trust_native_ui,
    };
    let report = match crate::pluginimport::import_plugin(&options) {
        Ok(report) => report,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {err}")),
    };
    if opt.json {
        return crate::write_json(stdout, stderr, "plugin import", &report);
    }
    let verb = if report.dry_run {
        "would import"
    } else {
        "imported"
    };
    let _ = writeln!(
        stdout,
        "{verb} {} plugin {:?} {} into {}",
        report.source, report.name, report.version, report.plugin_dir
    );
    if report.native_ui {
        let action = if report.dry_run {
            "contains"
        } else {
            "installed with"
        };
        let _ = writeln!(
            stderr,
            "h-agent plugin import: warning: this plugin {action} a native UI module \
             (contributes.client) that runs inside the host page realm with built-in UI \
             privileges, not in an iframe sandbox; enable it only after the explicit \
             high-trust confirmation"
        );
    }
    if !report.skills.is_empty() {
        let _ = writeln!(stdout, "  skills: {}", report.skills.join(", "));
    }
    if !report.experts.is_empty() {
        let _ = writeln!(stdout, "  experts: {}", report.experts.join(", "));
    }
    if !report.mcp_servers.is_empty() {
        let _ = writeln!(stdout, "  mcp: {}", report.mcp_servers.join(", "));
    }
    if !report.hooks.is_empty() {
        let _ = writeln!(stdout, "  hooks: {}", report.hooks.join(", "));
    }
    if let Some(context) = &report.context {
        let _ = writeln!(stdout, "  context: {context}");
    }
    let compatibility = &report.compatibility;
    let _ = writeln!(
        stdout,
        "  compatibility: {} (version from: {})",
        compatibility.level, compatibility.version_source
    );
    if !compatibility.evidence.is_empty() {
        let _ = writeln!(stdout, "  detection: {}", compatibility.evidence.join(", "));
    }
    for warning in &report.warnings {
        let _ = writeln!(stderr, "h-agent plugin import: warning: {warning}");
    }
    for skipped in &report.skipped {
        let _ = writeln!(stderr, "h-agent plugin import: skipped: {skipped}");
    }
    if report.dry_run {
        let _ = writeln!(stdout, "dry run: nothing was written");
    } else {
        let _ = writeln!(
            stdout,
            "next: restart `h-agent web` or start a new session, then check `h-agent plugin list`, \
             `h-agent skill list`, `h-agent expert list` and `h-agent mcp list`"
        );
    }
    EXIT_OK
}

/// `new`: write a plugin, then say what to do with it.
///
/// The next-step lines are part of the output on purpose. A generated directory
/// that nobody knows how to run is not a working starting point, and the two
/// facts a first-time author needs — that `call` works immediately, and that
/// `chat` needs `plugins.enabled` — are exactly the two that are not obvious
/// from the files.
fn new_plugin(
    opt: &Options,
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(name) = crate::positional::positional(args, "new", VALUE_FLAGS)
        .first()
        .map(|name| (**name).to_string())
    else {
        return usage_error(stderr, "new needs a plugin name");
    };
    let kind = match crate::pluginscaffold::kind_of(&opt.runtime) {
        Ok(kind) => kind,
        Err(crate::pluginscaffold::Reject::Usage(message)) => return usage_error(stderr, &message),
        Err(crate::pluginscaffold::Reject::Failed(message)) => {
            return fail(stderr, &format!("h-agent plugin: {message}"))
        }
    };
    let root = match root_of(opt) {
        Ok(root) => root,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {}", err.message())),
    };
    let outcome = match crate::pluginscaffold::generate_with_ui(
        &root,
        &name,
        &kind,
        &opt.description,
        opt.force,
        opt.ui,
    ) {
        Ok(outcome) => outcome,
        Err(crate::pluginscaffold::Reject::Usage(message)) => return usage_error(stderr, &message),
        Err(crate::pluginscaffold::Reject::Failed(message)) => {
            return fail(stderr, &format!("h-agent plugin: {message}"))
        }
    };
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "plugin new",
            &serde_json::json!({
                "name": name,
                "runtime": outcome.runtime,
                "directory": outcome.directory.to_string_lossy(),
                "files": outcome.files,
                "ui": opt.ui,
            }),
        );
    }
    let _ = writeln!(
        stdout,
        "created {} plugin {} in {}",
        outcome.runtime,
        name,
        outcome.directory.display()
    );
    for file in &outcome.files {
        let _ = writeln!(stdout, "  {file}");
    }
    let _ = writeln!(stdout);
    let _ = writeln!(
        stdout,
        "next: h-agent plugin dev {name}        # edit files and restart on save"
    );
    let _ = writeln!(
        stdout,
        "      h-agent plugin call {name} hello --args '{{\"name\":\"world\"}}'"
    );
    let _ = writeln!(
        stdout,
        "      add {name:?} to plugins.enabled in config.json, or list it under plugins: in a mode's WORKBENCH.md"
    );
    if opt.ui {
        let _ = writeln!(
            stdout,
            "      panel: edit ui/index.html under `plugin dev`; an open panel refreshes when its assets change"
        );
    }
    EXIT_OK
}

/// Locate an installed plugin directory from the same roots `start` uses.
fn plugin_directory(opt: &Options, name: &str) -> std::result::Result<PathBuf, String> {
    if !h_agent_plugin::is_valid_name(name) {
        return Err(format!("{name:?} is not a legal plugin name"));
    }
    let host = host_of(opt).map_err(|error| error.message().to_string())?;
    let (found, _) = host.discover();
    if let Some(manifest) = found.into_iter().find(|manifest| manifest.name == name) {
        return Ok(manifest.directory);
    }
    let root = root_of(opt).map_err(|error| error.message().to_string())?;
    let directory = root.join(name);
    if directory.is_dir() {
        return Ok(directory);
    }
    Err(format!(
        "unknown plugin {name:?} under {} (run `h-agent plugin new {name}` first)",
        root.display()
    ))
}

type DevStarted = (
    Arc<h_agent_plugin::Host>,
    h_agent_plugin::Loaded,
    Vec<h_agent_plugin::ToolSpec>,
);

/// Start one generation in a fresh host so a manifest/entry edit is re-read.
/// The host stays in the tuple so `dev` keeps the child alive until the next
/// edit; dropping it sends shutdown to the child.
fn dev_attempt(
    opt: &Options,
    name: &str,
    stderr: &mut dyn Write,
) -> std::result::Result<DevStarted, String> {
    let host = host_of(opt).map_err(|error| error.message().to_string())?;
    let loaded = load_plugin(&host, opt, name, stderr)?;
    let specs = host
        .tools(&loaded.manifest.name)
        .map_err(|error| error.message().to_string())?;
    Ok((host, loaded, specs))
}

/// Print one `plugin dev` event. Returns whether the generation started.
fn dev_report(
    opt: &Options,
    name: &str,
    event: &str,
    generation: u32,
    attempt: &std::result::Result<DevStarted, String>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> bool {
    match attempt {
        Ok((_host, loaded, specs)) => {
            if opt.json {
                let mut report = start_report(loaded, specs);
                if let serde_json::Value::Object(ref mut object) = report {
                    object.insert(
                        "event".to_string(),
                        serde_json::Value::String(event.to_string()),
                    );
                    object.insert(
                        "generation".to_string(),
                        serde_json::Value::from(generation),
                    );
                }
                if let Ok(line) = serde_json::to_string(&report) {
                    let _ = writeln!(stdout, "{line}");
                }
            } else if event == "reloaded" {
                let _ = writeln!(
                    stdout,
                    "reloaded #{generation}: {} {} speaks protocol {}",
                    loaded.manifest.name,
                    loaded.manifest.version,
                    loaded.handshake.protocol_version
                );
                for tool in specs {
                    let _ = writeln!(stdout, "  - {}", tool.name);
                }
            } else {
                let _ = writeln!(
                    stdout,
                    "ready: {} {} speaks protocol {}",
                    loaded.manifest.name,
                    loaded.manifest.version,
                    loaded.handshake.protocol_version
                );
                for tool in specs {
                    let _ = writeln!(stdout, "  - {}", tool.name);
                }
            }
            true
        }
        Err(message) => {
            if opt.json {
                let line = serde_json::json!({
                    "event": "error",
                    "generation": generation,
                    "name": name,
                    "message": message,
                });
                if let Ok(line) = serde_json::to_string(&line) {
                    let _ = writeln!(stdout, "{line}");
                }
            } else {
                let _ = writeln!(stderr, "h-agent plugin: dev {name:?}: {message}");
            }
            false
        }
    }
}

/// `dev`: hold a handshaken plugin while watching its directory; restart on save.
fn dev(opt: &Options, args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(name) = crate::positional::positional(args, "dev", VALUE_FLAGS)
        .first()
        .map(|name| (**name).to_string())
    else {
        return usage_error(stderr, "dev needs a plugin name");
    };
    let directory = match plugin_directory(opt, &name) {
        Ok(directory) => directory,
        Err(message) => return fail(stderr, &format!("h-agent plugin: {message}")),
    };
    let interval = if opt.interval == 0 { 500 } else { opt.interval };
    if opt.once {
        let attempt = dev_attempt(opt, &name, stderr);
        return if dev_report(opt, &name, "ready", 1, &attempt, stdout, stderr) {
            EXIT_OK
        } else {
            EXIT_FAILURE
        };
    }
    if !opt.json {
        let _ = writeln!(
            stdout,
            "watching {} (poll {interval} ms; Ctrl+C to stop)",
            directory.display()
        );
    }
    let mut last = crate::plugindev::directory_fingerprint(&directory);
    let mut generation = 1u32;
    let mut active = dev_attempt(opt, &name, stderr);
    dev_report(opt, &name, "ready", generation, &active, stdout, stderr);
    loop {
        std::thread::sleep(std::time::Duration::from_millis(interval));
        let current = crate::plugindev::directory_fingerprint(&directory);
        if current == last {
            continue;
        }
        // Wait for a quiet interval so an editor's multi-file save settles into
        // one restart rather than one process per written file.
        let mut pending = current;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(interval));
            let next = crate::plugindev::directory_fingerprint(&directory);
            if next == pending {
                break;
            }
            pending = next;
        }
        last = pending;
        generation = generation.saturating_add(1);
        // Stop the previous generation before starting the replacement so a
        // plugin that owns a port or file lock can release it on shutdown.
        drop(std::mem::replace(&mut active, Err("reloading".to_string())));
        let next = dev_attempt(opt, &name, stderr);
        dev_report(opt, &name, "reloaded", generation, &next, stdout, stderr);
        if next.is_ok() {
            active = next;
        }
    }
}

fn list(opt: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let host = match host_of(opt) {
        Ok(host) => host,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {}", err.message())),
    };
    let root = host.root().to_path_buf();
    let (found, broken) = host.discover();
    if opt.json {
        let plugins: Vec<serde_json::Value> = found
            .iter()
            .map(|manifest| {
                serde_json::json!({
                    "name": manifest.name,
                    "version": manifest.version,
                    "description": manifest.description,
                    "runtime": manifest.runtime.as_str(),
                    "entry": manifest.entry,
                    "directory": manifest.directory.to_string_lossy(),
                })
            })
            .collect();
        let broken_entries: Vec<serde_json::Value> = broken
            .iter()
            .map(|(path, error)| {
                serde_json::json!({
                    "directory": path.to_string_lossy(),
                    "code": error.code(),
                    "error": error.message(),
                })
            })
            .collect();
        return crate::write_json(
            stdout,
            stderr,
            "plugin list",
            &serde_json::json!({
                "root": root.to_string_lossy(),
                "plugins": plugins,
                "broken": broken_entries,
            }),
        );
    }
    if found.is_empty() && broken.is_empty() {
        let _ = writeln!(stdout, "no plugins installed under {}", root.display());
        return EXIT_OK;
    }
    if !found.is_empty() {
        let _ = writeln!(
            stdout,
            "{:<20} {:<10} {:<8} description",
            "name", "version", "runtime"
        );
        for manifest in &found {
            let _ = writeln!(
                stdout,
                "{:<20} {:<10} {:<8} {}",
                manifest.name,
                manifest.version,
                manifest.runtime.as_str(),
                one_line(&manifest.description)
            );
        }
    }
    for (path, error) in &broken {
        // Never silently skipped: a plugin that stopped parsing is the reason
        // its tools are missing, and that has to be visible.
        let _ = writeln!(
            stderr,
            "h-agent plugin: {}: {} ({})",
            path.display(),
            error.message(),
            error.code()
        );
    }
    if found.is_empty() {
        let _ = writeln!(
            stderr,
            "h-agent plugin: no readable plugin under {}",
            root.display()
        );
        return EXIT_FAILURE;
    }
    EXIT_OK
}

/// The `start --json` body. Kept separate from the spawn so the schema shape is
/// testable without a child process: `tools` stays the names a caller already
/// consumes, while `toolSpecs` carries the full protocol `ToolSpec` (name,
/// description, input schema) the server deliberately does not serve over HTTP.
fn start_report(
    loaded: &h_agent_plugin::Loaded,
    specs: &[h_agent_plugin::ToolSpec],
) -> serde_json::Value {
    let tools: Vec<&str> = specs.iter().map(|spec| spec.name.as_str()).collect();
    serde_json::json!({
        "name": loaded.manifest.name.clone(),
        "version": loaded.manifest.version.clone(),
        "protocolVersion": loaded.handshake.protocol_version,
        "capabilities": {
            "tools": loaded.handshake.capabilities.tools,
            "prompts": loaded.handshake.capabilities.prompts,
            "hooks": loaded.handshake.capabilities.hooks.clone(),
            "providers": loaded.handshake.capabilities.providers,
            "providerAuth": loaded.handshake.capabilities.provider_auth,
            "providerMiddleware": loaded.handshake.capabilities.provider_middleware,
            "providerModels": loaded.handshake.capabilities.provider_models,
            "providerRetry": loaded.handshake.capabilities.provider_retry,
            "providerStatus": loaded.handshake.capabilities.provider_status,
        },
        "tools": tools,
        "toolSpecs": specs,
    })
}

fn start(opt: &Options, args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(name) = crate::positional::positional(args, "start", VALUE_FLAGS)
        .first()
        .map(|name| (**name).to_string())
    else {
        return usage_error(stderr, "start needs a plugin name");
    };
    let host = match host_of(opt) {
        Ok(host) => host,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {}", err.message())),
    };
    match load_plugin(&host, opt, &name, stderr) {
        Ok(loaded) => {
            let specs = host.tools(&loaded.manifest.name).unwrap_or_default();
            let tools: Vec<String> = specs.iter().map(|spec| spec.name.clone()).collect();
            if opt.json {
                return crate::write_json(
                    stdout,
                    stderr,
                    "plugin start",
                    &start_report(&loaded, &specs),
                );
            }
            let _ = writeln!(
                stdout,
                "{} {} speaks protocol {}",
                loaded.manifest.name, loaded.manifest.version, loaded.handshake.protocol_version
            );
            let _ = writeln!(
                stdout,
                "  tools:{}  prompts:{}  hooks:{}  providers:{}  providerAuth:{}  providerMiddleware:{}  providerModels:{}  providerRetry:{}  providerStatus:{}",
                if loaded.handshake.capabilities.tools {
                    String::new()
                } else {
                    " (none)".to_string()
                },
                if loaded.handshake.capabilities.prompts {
                    ""
                } else {
                    " (none)"
                },
                if loaded.handshake.capabilities.hooks.is_empty() {
                    " (none)".to_string()
                } else {
                    format!(" {}", loaded.handshake.capabilities.hooks.join(", "))
                },
                if loaded.handshake.capabilities.providers {
                    ""
                } else {
                    " (none)"
                },
                if loaded.handshake.capabilities.provider_auth {
                    ""
                } else {
                    " (none)"
                },
                if loaded.handshake.capabilities.provider_middleware {
                    ""
                } else {
                    " (none)"
                },
                if loaded.handshake.capabilities.provider_models {
                    ""
                } else {
                    " (none)"
                },
                if loaded.handshake.capabilities.provider_retry {
                    ""
                } else {
                    " (none)"
                },
                if loaded.handshake.capabilities.provider_status {
                    ""
                } else {
                    " (none)"
                }
            );
            for tool in tools {
                let _ = writeln!(stdout, "  - {tool}");
            }
            EXIT_OK
        }
        Err(err) => {
            let _ = writeln!(stderr, "h-agent plugin: start {name:?}: {}", err);
            EXIT_FAILURE
        }
    }
}

fn stop(opt: &Options, args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(name) = crate::positional::positional(args, "stop", VALUE_FLAGS)
        .first()
        .map(|name| (**name).to_string())
    else {
        return usage_error(stderr, "stop needs a plugin name");
    };
    let host = match host_of(opt) {
        Ok(host) => host,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {}", err.message())),
    };
    // `stop` runs in a fresh process, so in practice nothing is loaded: it says
    // that plainly rather than pretending the plugin had been running.
    match host.unload(&name) {
        Ok(Some(stopped)) => {
            let _ = writeln!(
                stdout,
                "{} stopped (clean: {}, exited: {}){}",
                name,
                stopped.clean,
                stopped.exited,
                if stopped.detail.trim().is_empty() {
                    String::new()
                } else {
                    format!(": {}", one_line(&stopped.detail))
                }
            );
            EXIT_OK
        }
        Ok(None) => {
            let _ = writeln!(stdout, "{name} is not running in this process");
            EXIT_OK
        }
        Err(err) => {
            let _ = writeln!(
                stderr,
                "h-agent plugin: stop {name:?}: {} ({})",
                err.message(),
                err.code()
            );
            EXIT_FAILURE
        }
    }
}

fn call(opt: &Options, args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let positionals = crate::positional::positional(args, "call", VALUE_FLAGS);
    let (Some(plugin), Some(tool)) = (
        positionals.first().map(|name| (**name).to_string()),
        positionals.get(1).map(|name| (**name).to_string()),
    ) else {
        return usage_error(stderr, "call needs a plugin name and a tool name");
    };
    let arguments: serde_json::Value = if opt.args.trim().is_empty() {
        serde_json::json!({})
    } else {
        match serde_json::from_str(opt.args.trim()) {
            Ok(value) => value,
            Err(err) => {
                let _ = writeln!(stderr, "h-agent plugin: --args is not JSON: {err}");
                return EXIT_USAGE;
            }
        }
    };
    let host = match host_of(opt) {
        Ok(host) => host,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {}", err.message())),
    };
    // Every CLI invocation is a fresh process, so nothing is loaded yet: the call
    // has to load its own plugin. Without this, `call` always failed with
    // "not_initialized" — a command whose only possible outcome is an error is not
    // a command, it is a trap.
    if let Err(err) = load_plugin(&host, opt, &plugin, stderr) {
        let _ = writeln!(stderr, "h-agent plugin: load {plugin:?}: {err}");
        return EXIT_FAILURE;
    }
    let outcome = match host.call_tool(&plugin, &tool, arguments) {
        Ok(outcome) => outcome,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "h-agent plugin: call {plugin}.{tool}: {} ({})",
                err.message(),
                err.code()
            );
            return EXIT_FAILURE;
        }
    };
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "plugin call",
            &serde_json::json!({
                "plugin": plugin,
                "tool": tool,
                "output": outcome.output,
                "isError": outcome.is_error,
            }),
        );
    }
    let _ = writeln!(stdout, "{}", outcome.output);
    if outcome.is_error {
        // The host answered; the tool said no. stdout still carries the tool's
        // own text, because that text is usually the only explanation.
        let _ = writeln!(stderr, "h-agent plugin: the tool itself reported a failure");
        return EXIT_FAILURE;
    }
    EXIT_OK
}

/// Fetch a plugin's provider specs and, when the plugin advertises live model
/// catalogs, fill each provider's model list from the host.
fn provider_specs(
    host: &h_agent_plugin::Host,
    name: &str,
    loaded: &h_agent_plugin::Loaded,
    stderr: &mut dyn Write,
) -> std::result::Result<Vec<h_agent_plugin::ProviderSpec>, i32> {
    let mut specs = match host.providers(name) {
        Ok(specs) => specs,
        Err(err) => {
            return Err(fail(
                stderr,
                &format!(
                    "h-agent plugin: providers {name:?}: {} ({})",
                    err.message(),
                    err.code()
                ),
            ))
        }
    };
    if loaded.handshake.capabilities.provider_models {
        for spec in &mut specs {
            match host.provider_models(name, &spec.id) {
                Ok(catalog) => spec.models = catalog.models,
                Err(err) => {
                    return Err(fail(
                        stderr,
                        &format!(
                            "h-agent plugin: models {name:?} {}: {} ({})",
                            spec.id,
                            err.message(),
                            err.code()
                        ),
                    ))
                }
            }
        }
    }
    Ok(specs)
}

fn providers(
    opt: &Options,
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(name) = crate::positional::positional(args, "providers", VALUE_FLAGS)
        .first()
        .map(|name| (**name).to_string())
    else {
        return usage_error(stderr, "providers needs a plugin name");
    };
    let host = match host_of(opt) {
        Ok(host) => host,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {}", err.message())),
    };
    let loaded = match load_plugin(&host, opt, &name, stderr) {
        Ok(loaded) => loaded,
        Err(err) => return fail(stderr, &format!("h-agent plugin: load {name:?}: {err}")),
    };
    let specs = match provider_specs(&host, &name, &loaded, stderr) {
        Ok(specs) => specs,
        Err(code) => return code,
    };
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "plugin providers",
            &serde_json::json!({
                "plugin": name,
                "declared": loaded.handshake.capabilities.providers,
                "providers": specs,
            }),
        );
    }
    if !loaded.handshake.capabilities.providers {
        let _ = writeln!(stdout, "{name} does not declare the providers capability");
        return EXIT_OK;
    }
    if specs.is_empty() {
        let _ = writeln!(stdout, "{name} contributes no model providers");
        return EXIT_OK;
    }
    let _ = writeln!(stdout, "{name} contributes {} provider(s):", specs.len());
    for spec in &specs {
        let models: Vec<&str> = spec.models.iter().map(|model| model.id.as_str()).collect();
        let _ = writeln!(
            stdout,
            "  {}  {}  [{}] {}  models: {}",
            spec.id,
            spec.label,
            spec.api,
            spec.base_url,
            models.join(", ")
        );
    }
    EXIT_OK
}

fn sync_providers(
    opt: &Options,
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(name) = crate::positional::positional(args, "sync-providers", VALUE_FLAGS)
        .first()
        .map(|name| (**name).to_string())
    else {
        return usage_error(stderr, "sync-providers needs a plugin name");
    };
    let host = match host_of(opt) {
        Ok(host) => host,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {}", err.message())),
    };
    let loaded = match load_plugin(&host, opt, &name, stderr) {
        Ok(loaded) => loaded,
        Err(err) => return fail(stderr, &format!("h-agent plugin: load {name:?}: {err}")),
    };
    if !loaded.handshake.capabilities.providers {
        return fail(
            stderr,
            &format!("h-agent plugin: {name:?} does not declare the providers capability"),
        );
    }
    let specs = match provider_specs(&host, &name, &loaded, stderr) {
        Ok(specs) => specs,
        Err(code) => return code,
    };
    if specs.is_empty() {
        let _ = writeln!(
            stdout,
            "{name} currently contributes no model providers; nothing to sync"
        );
        return EXIT_OK;
    }
    let path = match h_agent_config::default_path() {
        Ok(path) => path,
        Err(err) => {
            return fail(
                stderr,
                &format!(
                    "h-agent plugin: resolve config path: {}",
                    one_line(err.message())
                ),
            )
        }
    };
    let mut written = Vec::new();
    for spec in &specs {
        let custom = h_agent_config::CustomProviderConfig {
            id: spec.id.clone(),
            label: spec.label.clone(),
            api: spec.api.clone(),
            base_url: spec.base_url.clone(),
            // Plugin descriptors never carry credentials or env references:
            // keys stay host-owned and are entered in the provider panel.
            api_key_env: String::new(),
            models: spec
                .models
                .iter()
                .map(|model| h_agent_config::CustomModelConfig {
                    id: model.id.clone(),
                    name: model.name.clone(),
                })
                .collect(),
            auth: if spec.plugin_managed_auth() {
                "plugin".to_string()
            } else {
                String::new()
            },
            plugin: if spec.plugin_managed_auth() {
                name.clone()
            } else {
                String::new()
            },
        };
        if let Err(message) = crate::provideradmin::write_custom_provider(&path, &custom) {
            return fail(
                stderr,
                &format!("h-agent plugin: write {} for {name}: {message}", spec.id),
            );
        }
        written.push(spec.id.clone());
    }
    if opt.json {
        return crate::write_json(
            stdout,
            stderr,
            "plugin sync-providers",
            &serde_json::json!({
                "plugin": name,
                "config": path.to_string_lossy(),
                "providers": written,
            }),
        );
    }
    let _ = writeln!(
        stdout,
        "synced {} provider(s) from {name} into {}",
        written.len(),
        path.display()
    );
    for id in &written {
        let _ = writeln!(stdout, "  - {id}");
    }
    let _ = writeln!(
        stdout,
        "next: {}",
        if specs.iter().any(|spec| spec.plugin_managed_auth()) {
            "these providers are plugin-managed; start a sign-in flow with `h-agent plugin auth start <plugin> <provider>` (or use the plugin panel/tools), then restart h-agent web"
        } else {
            "open the provider panel (自定义平台) to enter the API key and pick a model; existing web sessions need a restart to use it"
        }
    );
    EXIT_OK
}

/// `auth start|poll|complete`: drive the plugin's own sign-in machine through
/// the generic providerAuth methods. Tokens stay in the plugin's data dir.
fn auth(opt: &Options, args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let tokens: Vec<&str> = crate::positional::positional(args, "auth", VALUE_FLAGS).to_vec();
    let Some(sub) = tokens.first().copied() else {
        return usage_error(stderr, "auth needs start, poll or complete");
    };
    let Some(plugin) = tokens.get(1).copied() else {
        return usage_error(stderr, "auth needs a plugin name");
    };
    let Some(provider) = tokens.get(2).copied() else {
        return usage_error(stderr, "auth needs a provider id");
    };
    let host = match host_of(opt) {
        Ok(host) => host,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {}", err.message())),
    };
    let loaded = match load_plugin(&host, opt, plugin, stderr) {
        Ok(loaded) => loaded,
        Err(err) => return fail(stderr, &format!("h-agent plugin: load {plugin:?}: {err}")),
    };
    if !loaded.handshake.capabilities.provider_auth {
        return fail(
            stderr,
            &format!("h-agent plugin: {plugin:?} does not declare the providerAuth capability"),
        );
    }
    let result = match sub {
        "start" => host.provider_auth_start(
            plugin,
            provider,
            (!opt.account.trim().is_empty()).then_some(opt.account.trim()),
        ),
        "poll" => {
            let Some(flow_id) = tokens.get(3).copied() else {
                return usage_error(stderr, "auth poll needs a flow id");
            };
            host.provider_auth_poll(plugin, provider, flow_id)
        }
        "complete" => {
            let Some(flow_id) = tokens.get(3).copied() else {
                return usage_error(stderr, "auth complete needs a flow id");
            };
            if opt.code.trim().is_empty() {
                return usage_error(stderr, "auth complete needs --code <value>");
            }
            host.provider_auth_complete(plugin, provider, flow_id, opt.code.trim())
        }
        other => {
            return usage_error(
                stderr,
                &format!("auth expects start, poll or complete, got {other:?}"),
            )
        }
    };
    match result {
        Ok(state) => {
            if opt.json {
                return crate::write_json(
                    stdout,
                    stderr,
                    "plugin auth",
                    &serde_json::json!({
                        "plugin": plugin,
                        "provider": provider,
                        "state": state,
                    }),
                );
            }
            let _ = writeln!(
                stdout,
                "{} {}: flow {} {}",
                plugin, provider, state.flow_id, state.state
            );
            if !state.verification_url.is_empty() {
                let _ = writeln!(stdout, "open: {}", state.verification_url);
            }
            if !state.url.is_empty() {
                let _ = writeln!(stdout, "url:  {}", state.url);
            }
            if !state.user_code.is_empty() {
                let _ = writeln!(stdout, "code: {}", state.user_code);
            }
            if !state.account.is_empty() {
                let _ = writeln!(stdout, "account: {}", state.account);
            }
            if !state.message.is_empty() {
                let _ = writeln!(stdout, "message: {}", state.message);
            }
            EXIT_OK
        }
        Err(err) => fail(
            stderr,
            &format!(
                "h-agent plugin: auth {plugin} {provider}: {} ({})",
                err.message(),
                err.code()
            ),
        ),
    }
}

/// `accounts <plugin> <provider>` or `accounts select <plugin> <provider> <account>`.
fn accounts(opt: &Options, args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let tokens: Vec<&str> = crate::positional::positional(args, "accounts", VALUE_FLAGS).to_vec();
    let selecting = tokens.first().copied() == Some("select");
    let offset = usize::from(selecting);
    let Some(plugin) = tokens.get(offset).copied() else {
        return usage_error(stderr, "accounts needs a plugin name");
    };
    let Some(provider) = tokens.get(offset + 1).copied() else {
        return usage_error(stderr, "accounts needs a provider id");
    };
    let host = match host_of(opt) {
        Ok(host) => host,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {}", err.message())),
    };
    let loaded = match load_plugin(&host, opt, plugin, stderr) {
        Ok(loaded) => loaded,
        Err(err) => return fail(stderr, &format!("h-agent plugin: load {plugin:?}: {err}")),
    };
    if !loaded.handshake.capabilities.provider_auth {
        return fail(
            stderr,
            &format!("h-agent plugin: {plugin:?} does not declare the providerAuth capability"),
        );
    }
    if selecting {
        let Some(account) = tokens.get(offset + 2).copied() else {
            return usage_error(stderr, "accounts select needs an account id");
        };
        return match host.provider_account_select(plugin, provider, account) {
            Ok(selection) => {
                if opt.json {
                    crate::write_json(
                        stdout,
                        stderr,
                        "plugin accounts",
                        &serde_json::json!({
                            "plugin": plugin,
                            "provider": provider,
                            "activeAccount": selection.active_account,
                        }),
                    )
                } else {
                    let _ = writeln!(
                        stdout,
                        "{} {}: active account {}",
                        plugin, provider, selection.active_account
                    );
                    EXIT_OK
                }
            }
            Err(err) => fail(
                stderr,
                &format!(
                    "h-agent plugin: accounts {plugin} {provider}: {} ({})",
                    err.message(),
                    err.code()
                ),
            ),
        };
    }
    match host.provider_accounts(plugin, provider) {
        Ok(report) => {
            if opt.json {
                return crate::write_json(
                    stdout,
                    stderr,
                    "plugin accounts",
                    &serde_json::json!({
                        "plugin": plugin,
                        "provider": provider,
                        "accounts": report,
                    }),
                );
            }
            let _ = writeln!(
                stdout,
                "{} {}: {} account(s), active {}, rotation {}",
                plugin,
                provider,
                report.accounts.len(),
                if report.active_account.is_empty() {
                    "(none)"
                } else {
                    report.active_account.as_str()
                },
                if report.rotation_strategy.is_empty() {
                    "manual"
                } else {
                    report.rotation_strategy.as_str()
                }
            );
            for account in &report.accounts {
                let _ = writeln!(
                    stdout,
                    "  {}{}  {}{}",
                    account.id,
                    if account.active { " *" } else { "" },
                    account.label,
                    if account.note.is_empty() {
                        String::new()
                    } else {
                        format!("  ({})", account.note)
                    }
                );
            }
            EXIT_OK
        }
        Err(err) => fail(
            stderr,
            &format!(
                "h-agent plugin: accounts {plugin} {provider}: {} ({})",
                err.message(),
                err.code()
            ),
        ),
    }
}

fn doctor(opt: &Options, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let host = match host_of(opt) {
        Ok(host) => host,
        Err(err) => return fail(stderr, &format!("h-agent plugin: {}", err.message())),
    };
    let root = host.root().to_path_buf();
    let (found, broken) = host.discover();
    let probes = runtime_probes(&found);
    let entries = exec_entries(&found);
    // Exit 1 when something installed cannot start. A report that counted three
    // problems and exited 0 would be read as "all good" by every script that
    // only looks at the status. Both the JSON and text forms use this predicate,
    // so `--json` cannot disagree with the human report.
    let unhealthy = !broken.is_empty()
        || probes.iter().any(|probe| !probe.available)
        || entries.iter().any(|entry| !entry.exists);
    if opt.json {
        let wrote = crate::write_json(
            stdout,
            stderr,
            "plugin doctor",
            &serde_json::json!({
                "root": root.to_string_lossy(),
                "exists": root.is_dir(),
                "plugins": found.len(),
                "broken": broken.len(),
                "runtimes": probes
                    .iter()
                    .map(|probe| serde_json::json!({
                        "runtime": probe.runtime,
                        "available": probe.available,
                        "plugins": probe.plugins,
                    }))
                    .collect::<Vec<_>>(),
                "entries": entries
                    .iter()
                    .map(|entry| serde_json::json!({
                        "plugin": entry.plugin,
                        "entry": entry.entry,
                        "exists": entry.exists,
                    }))
                    .collect::<Vec<_>>(),
            }),
        );
        return if unhealthy || wrote != EXIT_OK {
            EXIT_FAILURE
        } else {
            EXIT_OK
        };
    }
    let _ = writeln!(stdout, "root:      {}", root.display());
    let _ = writeln!(
        stdout,
        "exists:    {}",
        if root.is_dir() {
            "yes"
        } else {
            "no (nothing installed yet)"
        }
    );
    let _ = writeln!(stdout, "plugins:   {}", found.len());
    let _ = writeln!(stdout, "broken:    {}", broken.len());
    if probes.is_empty() && entries.is_empty() {
        let _ = writeln!(stdout, "runtimes:  none needed (nothing installed)");
    }
    for probe in &probes {
        let _ = writeln!(
            stdout,
            "runtime:   {:<8} {}",
            probe.runtime,
            if probe.available {
                "found".to_string()
            } else {
                format!(
                    "missing ({}) cannot start",
                    one_line(&probe.plugins.join(", "))
                )
            }
        );
    }
    for entry in &entries {
        let _ = writeln!(
            stdout,
            "entry:     {:<8} {} {}",
            entry.plugin,
            entry.entry,
            if entry.exists {
                "found"
            } else {
                "MISSING (this plugin cannot start)"
            }
        );
    }
    let _ = writeln!(
        stdout,
        "note:      this command starts nothing; `h-agent plugin start <name>` does."
    );
    if unhealthy {
        return EXIT_FAILURE;
    }
    EXIT_OK
}

/// One interpreter runtime the installed plugins ask for.
struct RuntimeProbe {
    runtime: &'static str,
    available: bool,
    /// Which plugins need it, so a missing interpreter names its victims.
    plugins: Vec<String>,
}

/// The interpreters to probe, derived from the manifests actually installed.
///
/// Hardcoding `node` and `python` was wrong in both directions: on a machine with
/// only native plugins it printed two runtimes nothing needed, and on a machine
/// without them it reported two failures while saying nothing about the binaries
/// the install really depends on. `exec` is absent here on purpose — it has no
/// interpreter, and its risk is a missing entry, which `exec_entries` checks.
fn runtime_probes(found: &[h_agent_plugin::Manifest]) -> Vec<RuntimeProbe> {
    let mut probes: Vec<RuntimeProbe> = Vec::new();
    for manifest in found {
        let program = manifest.runtime.command();
        if program.is_empty() {
            continue;
        }
        if let Some(probe) = probes
            .iter_mut()
            .find(|probe| probe.runtime == manifest.runtime.as_str())
        {
            probe.plugins.push(manifest.name.clone());
            continue;
        }
        probes.push(RuntimeProbe {
            runtime: manifest.runtime.as_str(),
            available: interpreter_available(program),
            plugins: vec![manifest.name.clone()],
        });
    }
    probes.sort_by(|left, right| left.runtime.cmp(right.runtime));
    for probe in &mut probes {
        probe.plugins.sort();
    }
    probes
}

/// One `exec` plugin's entry, and whether the file is there.
struct ExecEntry {
    plugin: String,
    entry: String,
    exists: bool,
}

/// Existence, not a spawn.
///
/// `--version` is not part of the plugin protocol: a native plugin reads frames
/// from stdin and would treat that argument as nothing at all, so probing it
/// would either hang or measure something unrelated. The failure this can
/// actually catch is an entry that was never copied in, or was deleted.
fn exec_entries(found: &[h_agent_plugin::Manifest]) -> Vec<ExecEntry> {
    let mut entries: Vec<ExecEntry> = found
        .iter()
        .filter(|manifest| manifest.runtime == h_agent_plugin::Runtime::Exec)
        .map(|manifest| ExecEntry {
            plugin: manifest.name.clone(),
            entry: manifest.entry.clone(),
            exists: manifest.directory.join(&manifest.entry).is_file(),
        })
        .collect();
    entries.sort_by(|left, right| left.plugin.cmp(&right.plugin));
    entries
}

/// Whether `program --version` runs at all.
///
/// The probe is a spawn, not a lookup on PATH: an interpreter found on PATH but
/// broken by a missing DLL looks identical in a listing and fails only when a
/// plugin tries to start, which is the wrong moment to learn it.
fn interpreter_available(program: &str) -> bool {
    std::process::Command::new(program)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn usage_error(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(stderr, "h-agent plugin: {message}\n\n{USAGE}");
    EXIT_USAGE
}

fn fail(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(stderr, "{}", one_line(message));
    EXIT_FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn plugin_commands_are_sandboxed_by_default_and_can_opt_out() {
        let mut err = Vec::new();
        let opt = parse(&args(&["call", "reference", "echo"]), &mut err).expect("default parse");
        assert!(
            !opt.unsandboxed,
            "OS sandboxing must be the default: {err:?}"
        );
        let mut err = Vec::new();
        let opt = parse(
            &args(&["call", "--unsandboxed", "reference", "echo"]),
            &mut err,
        )
        .expect("parse");
        assert!(opt.unsandboxed, "explicit opt-out must be honored");
        let mut err = Vec::new();
        let opt =
            parse(&args(&["start", "--sandboxed", "reference"]), &mut err).expect("legacy flag");
        assert!(
            !opt.unsandboxed,
            "--sandboxed stays accepted as the default behavior"
        );
    }

    #[test]
    fn positionals_skip_flag_values() {
        // `--dir X` must not make X look like the plugin name.
        let source = args(&["start", "--dir", "/plugins", "alpha"]);
        assert_eq!(
            crate::positional::positional(&source, "start", VALUE_FLAGS),
            vec!["alpha"]
        );
        let source = args(&["call", "--args", "{}", "alpha", "echo"]);
        assert_eq!(
            crate::positional::positional(&source, "call", VALUE_FLAGS),
            vec!["alpha", "echo"]
        );
        let source = args(&["start", "--dir=/plugins", "alpha"]);
        assert_eq!(
            crate::positional::positional(&source, "start", VALUE_FLAGS),
            vec!["alpha"]
        );
        let source = args(&["list", "--json"]);
        assert!(crate::positional::positional(&source, "list", VALUE_FLAGS).is_empty());
    }

    #[test]
    fn a_plugin_name_is_not_a_flag() {
        // The real invocation is `h-agent plugin start reference`: the plugin name is
        // a bare word. Reading it as a flag made every concrete command a usage
        // error, so this asserts the parser only looks at things that start with
        // `-`.
        let mut err = Vec::new();
        let outcome = parse(&args(&["start", "reference"]), &mut err);
        assert!(outcome.is_ok(), "stderr: {}", String::from_utf8_lossy(&err));
        let mut err = Vec::new();
        let outcome = parse(
            &args(&["call", "reference", "echo", "--args", "{}"]),
            &mut err,
        );
        let opt = outcome.expect("positionals parse");
        assert_eq!(opt.args, "{}");
        assert!(err.is_empty());
    }

    #[test]
    fn a_negative_or_broken_timeout_is_a_usage_error() {
        let mut err = Vec::new();
        let outcome = parse(&args(&["list", "--timeout", "0"]), &mut err);
        assert!(
            outcome.is_err(),
            "zero must be refused, not treated as default"
        );
        let mut err = Vec::new();
        let outcome = parse(&args(&["list", "--timeout", "soon"]), &mut err);
        assert!(outcome.is_err());
        let mut err = Vec::new();
        let outcome = parse(&args(&["list", "--timeout", "250"]), &mut err);
        assert_eq!(outcome.expect("a number parses").timeout, 250);
        let mut err = Vec::new();
        let outcome = parse(&args(&["dev", "hello", "--interval", "0"]), &mut err);
        assert!(outcome.is_err(), "zero interval must be refused");
        let mut err = Vec::new();
        let outcome = parse(
            &args(&["dev", "hello", "--interval", "250", "--once"]),
            &mut err,
        );
        let opt = outcome.expect("interval and once parse");
        assert_eq!(opt.interval, 250);
        assert!(opt.once);
    }

    #[test]
    fn the_usage_names_every_command() {
        for command in [
            "new", "dev", "import", "list", "start", "stop", "call", "doctor",
        ] {
            assert!(USAGE.contains(command), "usage must name {command}");
        }
        for flag in [
            "--runtime",
            "--description",
            "--as",
            "--dry-run",
            "--force",
            "--interval",
            "--once",
        ] {
            assert!(USAGE.contains(flag), "usage must name {flag}");
        }
    }

    #[test]
    fn start_json_carries_the_tool_schema_as_well_as_the_name() {
        let loaded = h_agent_plugin::Loaded {
            manifest: h_agent_plugin::Manifest {
                name: "hello".to_string(),
                version: "1.0.0".to_string(),
                description: "a fixture".to_string(),
                homepage: String::new(),
                runtime: h_agent_plugin::Runtime::Node,
                entry: "index.js".to_string(),
                command: Vec::new(),
                permissions: Vec::new(),
                directory: std::path::PathBuf::from("/plugins/hello"),
            },
            handshake: h_agent_plugin::Handshake {
                protocol_version: 1,
                name: "hello".to_string(),
                version: "1.0.0".to_string(),
                capabilities: h_agent_plugin::Capabilities {
                    tools: true,
                    prompts: false,
                    hooks: Vec::new(),
                    providers: false,
                    provider_auth: false,
                    provider_middleware: false,
                    provider_models: false,
                    provider_retry: false,
                    provider_status: false,
                    http_routes: false,
                },
            },
        };
        let specs = vec![h_agent_plugin::ToolSpec {
            name: "hello".to_string(),
            description: "greets a caller".to_string(),
            presentation: None,
            schema: serde_json::json!({
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"]
            }),
        }];

        let report = start_report(&loaded, &specs);
        // Existing consumers keep the names-only list.
        assert_eq!(report["tools"], serde_json::json!(["hello"]));
        // New consumers can see the schema without a plugin protocol round trip.
        assert_eq!(report["toolSpecs"][0]["description"], "greets a caller");
        assert_eq!(
            report["toolSpecs"][0]["schema"]["properties"]["name"]["type"],
            "string"
        );
        assert_eq!(report["toolSpecs"][0]["schema"]["required"][0], "name");
        assert_eq!(report["capabilities"]["tools"], true);
    }

    /// A scratch plugin root that no other test shares.
    fn scratch(label: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("agent-plugin-new-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn new_writes_a_plugin_the_same_command_can_then_list() {
        // The point of folding `new` into this command rather than giving it its
        // own: the root it writes to is the root `list` reads, resolved by the
        // same `root_of`. Two resolvers would eventually disagree.
        let root = scratch("roundtrip");
        let root_text = root.to_string_lossy().to_string();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&["new", "hello", "--dir", &root_text]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, EXIT_OK, "{}", String::from_utf8_lossy(&err));
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("created node plugin hello"), "{text}");
        assert!(text.contains("plugins.enabled"), "{text}");

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args(&["list", "--dir", &root_text]), &mut out, &mut err);
        assert_eq!(code, EXIT_OK, "{}", String::from_utf8_lossy(&err));
        assert!(String::from_utf8_lossy(&out).contains("hello"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn new_accepts_json_like_every_other_subcommand() {
        // This is what the duplicated flag table could not do: `--json` belonged
        // to `plugincmd` and the scaffold's own parser rejected it.
        let root = scratch("json");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&["new", "jsonly", "--json", "--dir", &root.to_string_lossy()]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, EXIT_OK, "{}", String::from_utf8_lossy(&err));
        let parsed: serde_json::Value =
            serde_json::from_slice(&out).expect("new --json must emit JSON");
        assert_eq!(parsed["name"], "jsonly");
        assert_eq!(parsed["runtime"], "node");
        assert_eq!(parsed["files"][0], "README.md");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dev_once_starts_a_generated_plugin_and_reports_ready() {
        let root = scratch("dev-once");
        let data = scratch("dev-once-data");
        let root_text = root.to_string_lossy().to_string();
        let data_text = data.to_string_lossy().to_string();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let created = run(
            &args(&[
                "new",
                "hello",
                "--dir",
                &root_text,
                "--data-dir",
                &data_text,
            ]),
            &mut out,
            &mut err,
        );
        assert_eq!(created, EXIT_OK, "{}", String::from_utf8_lossy(&err));

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&[
                "dev",
                "--unsandboxed",
                "hello",
                "--once",
                "--json",
                "--dir",
                &root_text,
                "--data-dir",
                &data_text,
            ]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, EXIT_OK, "{}", String::from_utf8_lossy(&err));
        let text = String::from_utf8_lossy(&out);
        let line = text.lines().next().expect("one JSON line");
        let parsed: serde_json::Value = serde_json::from_str(line).expect("dev --json line");
        assert_eq!(parsed["event"], "ready");
        assert_eq!(parsed["generation"], 1);
        assert_eq!(parsed["name"], "hello");
        assert_eq!(parsed["tools"], serde_json::json!(["hello"]));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn generated_plugins_in_every_template_runtime_handshake_and_call() {
        let root = scratch("dev-runtimes");
        let data = scratch("dev-runtimes-data");
        let root_text = root.to_string_lossy().to_string();
        let data_text = data.to_string_lossy().to_string();
        for (runtime, name) in [("node", "nodeplug"), ("ts", "tsplug"), ("python", "pyplug")] {
            let mut out = Vec::new();
            let mut err = Vec::new();
            let created = run(
                &args(&[
                    "new",
                    name,
                    "--runtime",
                    runtime,
                    "--dir",
                    &root_text,
                    "--data-dir",
                    &data_text,
                ]),
                &mut out,
                &mut err,
            );
            assert_eq!(
                created,
                EXIT_OK,
                "{runtime} scaffold: {}",
                String::from_utf8_lossy(&err)
            );

            let mut out = Vec::new();
            let mut err = Vec::new();
            let handshake = run(
                &args(&[
                    "dev",
                    "--unsandboxed",
                    name,
                    "--once",
                    "--json",
                    "--dir",
                    &root_text,
                    "--data-dir",
                    &data_text,
                ]),
                &mut out,
                &mut err,
            );
            let stdout = String::from_utf8_lossy(&out);
            let line = stdout.lines().next().unwrap_or("");
            let parsed: serde_json::Value =
                serde_json::from_str(line).unwrap_or(serde_json::Value::Null);
            assert_eq!(
                handshake,
                EXIT_OK,
                "{runtime} dev --once: err={} out={stdout}",
                String::from_utf8_lossy(&err)
            );
            assert_eq!(parsed["event"], "ready", "{runtime}: {stdout}");
            assert_eq!(
                parsed["tools"],
                serde_json::json!(["hello"]),
                "{runtime}: {stdout}"
            );

            let mut out = Vec::new();
            let mut err = Vec::new();
            let called = run(
                &args(&[
                    "call",
                    "--unsandboxed",
                    name,
                    "hello",
                    "--args",
                    "{\"name\":\"world\"}",
                    "--dir",
                    &root_text,
                    "--data-dir",
                    &data_text,
                ]),
                &mut out,
                &mut err,
            );
            let called_out = String::from_utf8_lossy(&out);
            assert_eq!(
                called,
                EXIT_OK,
                "{runtime} call: err={} out={called_out}",
                String::from_utf8_lossy(&err)
            );
            assert!(
                called_out.contains("hello, world"),
                "{runtime}: {called_out}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn dev_once_fails_for_an_unknown_plugin() {
        let root = scratch("dev-missing");
        let data = scratch("dev-missing-data");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&[
                "dev",
                "ghost",
                "--once",
                "--dir",
                &root.to_string_lossy(),
                "--data-dir",
                &data.to_string_lossy(),
            ]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, EXIT_FAILURE);
        assert!(
            String::from_utf8_lossy(&err).contains("unknown plugin"),
            "{}",
            String::from_utf8_lossy(&err)
        );
        assert!(!root.exists(), "dev must not create the plugin root");
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn new_with_ui_writes_a_panel_and_mentions_it_in_usage() {
        assert!(USAGE.contains("--ui"));
        assert!(USAGE.contains("contributes.ui"));
        let root = scratch("ui");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&[
                "new",
                "panely",
                "--ui",
                "--json",
                "--dir",
                &root.to_string_lossy(),
            ]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, EXIT_OK, "{}", String::from_utf8_lossy(&err));
        let parsed: serde_json::Value =
            serde_json::from_slice(&out).expect("new --ui --json must emit JSON");
        assert_eq!(parsed["ui"], true);
        let files = parsed["files"].as_array().expect("files");
        assert!(
            files.iter().any(|file| file == "ui/index.html"),
            "{files:?}"
        );
        assert!(root.join("panely/ui/index.html").is_file());
        let manifest = std::fs::read_to_string(root.join("panely/plugin.json")).expect("manifest");
        assert!(manifest.contains("contributes"), "{manifest}");
        assert!(manifest.contains("index.html"), "{manifest}");
        assert!(!manifest.contains("contributes") || manifest.contains("\"ui\""));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn new_reads_its_name_past_flags_and_accepts_python() {
        let root = scratch("flags");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&[
                "--dir",
                &root.to_string_lossy(),
                "new",
                "--runtime",
                "python",
                "flagless",
            ]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, EXIT_OK, "{}", String::from_utf8_lossy(&err));
        assert!(root.join("flagless/main.py").is_file());
        assert!(String::from_utf8_lossy(&out).contains("created python plugin flagless"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn new_without_a_name_is_a_usage_error_that_writes_nothing() {
        let root = scratch("noname");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&["new", "--dir", &root.to_string_lossy()]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("needs a plugin name"));
        assert!(!root.exists());
    }

    #[test]
    fn an_illegal_name_from_the_command_line_creates_nothing() {
        let root = scratch("illegal");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&["new", "Bad Name", "--dir", &root.to_string_lossy()]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, EXIT_USAGE);
        assert!(!root.exists());
    }

    #[test]
    fn a_second_new_without_force_fails_and_keeps_the_first() {
        let root = scratch("twice");
        let root_text = root.to_string_lossy().to_string();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let path = args(&["new", "twice", "--dir", &root_text]);
        assert_eq!(run(&path, &mut out, &mut err), EXIT_OK);
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run(&path, &mut out, &mut err), EXIT_FAILURE);
        assert!(String::from_utf8_lossy(&err).contains("--force"));
        assert!(root.join("twice/index.js").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unknown_command_is_a_usage_error_and_prints_the_usage() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args(&["nope"]), &mut out, &mut err);
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("unknown command"));
        assert!(out.is_empty());
    }

    #[test]
    fn listing_an_empty_root_is_success_and_says_so() {
        let dir = std::env::temp_dir().join(format!(
            "agent-plugin-cmd-{}-{}",
            std::process::id(),
            h_agent_core::new_id().unwrap_or_default()
        ));
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&["list", "--dir", &dir.to_string_lossy()]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, EXIT_OK);
        assert!(String::from_utf8_lossy(&out).contains("no plugins installed"));
        assert!(!dir.exists(), "listing must not create the plugin root");
    }

    /// Write a plugin directory with an explicit runtime and entry.
    fn install(root: &std::path::Path, name: &str, runtime: &str, entry: &str, body: Option<&str>) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).expect("plugin dir");
        let manifest = serde_json::json!({
            "name": name,
            "version": "0.1.0",
            "description": "a doctor fixture",
            "runtime": runtime,
            "entry": entry,
        });
        std::fs::write(
            dir.join("plugin.json"),
            serde_json::to_vec(&manifest).expect("manifest"),
        )
        .expect("manifest write");
        if let Some(body) = body {
            std::fs::write(dir.join(entry), body).expect("entry write");
        }
    }

    #[test]
    fn doctor_probes_only_the_runtimes_the_installed_plugins_ask_for() {
        // A native-only install has no use for a Node probe. Printing "node
        // missing" here would name a problem that does not exist, and on a
        // machine without Node it would do that while saying nothing about the
        // binary the install actually depends on.
        let root = scratch("doctor-exec");
        install(
            &root,
            "native",
            "exec",
            "native.exe",
            Some("not really a binary"),
        );
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&["doctor", "--dir", &root.to_string_lossy()]),
            &mut out,
            &mut err,
        );
        let text = String::from_utf8_lossy(&out).to_string();
        assert_eq!(code, EXIT_OK, "{text}");
        assert!(!text.contains("runtime:   node"), "{text}");
        assert!(!text.contains("runtime:   python"), "{text}");
        assert!(text.contains("entry:     native"), "{text}");
        // The entry is a text file, and doctor still calls it found: it checks
        // presence, never runs it. Spawning it would execute code the operator
        // only asked to inspect.
        assert!(text.contains("native.exe found"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn doctor_names_a_missing_exec_entry_and_exits_one() {
        let root = scratch("doctor-missing-entry");
        install(&root, "ghost", "exec", "absent.exe", None);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&["doctor", "--dir", &root.to_string_lossy()]),
            &mut out,
            &mut err,
        );
        let text = String::from_utf8_lossy(&out).to_string();
        assert_eq!(
            code, EXIT_FAILURE,
            "a plugin that cannot start is a failure"
        );
        assert!(text.contains("absent.exe MISSING"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn doctor_needs_no_runtime_when_nothing_is_installed() {
        let root = scratch("doctor-empty");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&["doctor", "--dir", &root.to_string_lossy()]),
            &mut out,
            &mut err,
        );
        let text = String::from_utf8_lossy(&out).to_string();
        assert_eq!(code, EXIT_OK, "{text}");
        assert!(text.contains("none needed (nothing installed)"), "{text}");
        assert!(!text.contains("runtime:   node"), "{text}");
        assert!(!root.exists(), "doctor must not create the plugin root");
    }

    #[test]
    fn doctor_lists_an_interpreter_once_with_every_plugin_that_needs_it() {
        let root = scratch("doctor-shared-runtime");
        install(&root, "alpha", "node", "index.js", Some("// alpha"));
        install(&root, "beta", "node", "index.js", Some("// beta"));
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&["doctor", "--dir", &root.to_string_lossy(), "--json"]),
            &mut out,
            &mut err,
        );
        let value: serde_json::Value =
            serde_json::from_slice(&out).expect("doctor --json is one JSON value");
        let runtimes = value["runtimes"].as_array().expect("runtimes array");
        assert_eq!(runtimes.len(), 1, "one probe per runtime, not per plugin");
        assert_eq!(runtimes[0]["runtime"], "node");
        assert_eq!(
            runtimes[0]["plugins"],
            serde_json::json!(["alpha", "beta"]),
            "a missing interpreter has to name its victims"
        );
        assert_eq!(value["entries"], serde_json::json!([]));
        // Whether Node exists is a property of the machine, not of this code, so
        // the exit code is asserted against the probe rather than assumed.
        let available = runtimes[0]["available"].as_bool().expect("available bool");
        assert_eq!(code, if available { EXIT_OK } else { EXIT_FAILURE });
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn doctor_json_exits_nonzero_when_a_plugin_entry_is_missing() {
        let root = scratch("doctor-json-entry-missing");
        install(&root, "missing", "exec", "run.exe", None);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &args(&["doctor", "--dir", &root.to_string_lossy(), "--json"]),
            &mut out,
            &mut err,
        );
        assert_eq!(
            code, EXIT_FAILURE,
            "doctor --json must not report a missing entry as success"
        );
        let value: serde_json::Value =
            serde_json::from_slice(&out).expect("doctor --json is one JSON value");
        assert_eq!(value["entries"][0]["exists"], false);
        assert!(err.is_empty(), "{}", String::from_utf8_lossy(&err));
        let _ = std::fs::remove_dir_all(&root);
    }
}
