//! The `h-agent` binary: argument parsing, help text, and the doctor command.
//!
//! Layer L3. [`run`] takes the argument list without the program name and
//! writes through caller-supplied streams, so the whole surface is testable
//! without spawning a process. `main.rs` is a two-line adapter around it.
//!
//! The usage text is a frozen contract (`docs/contracts/cli.md` §2.2). It is
//! reproduced byte for byte, including the em dash and the two trailing spaces
//! that align the descriptions, because a test compares the bytes.

// deny, not forbid: two places reach the Windows API. doctor.rs asks for free
// disk space, because the alternative is spawning PowerShell for a number the
// kernel already knows; terminal.rs asks the console for the code page a child
// wrote in and converts it, because the alternative is a browser full of
// replacement characters. Both carry their own #[allow(unsafe_code)] and a
// safety comment; everything else in this crate is safe Rust.
#![deny(unsafe_code)]
#![forbid(unsafe_op_in_unsafe_fn)]

use std::io::Write;
use std::path::PathBuf;

// Module paths stay flat (`crate::chat`, `crate::memorycmd`, ...) because the
// CLI surface, examples and tests already name them. `#[path]` only decides
// which feature folder owns the file; moving a file means updating one path.
//
// chat: one turn, session log, trace, resident drain, prompt instructions
#[path = "chat/chat/mod.rs"]
pub mod chat;
#[path = "chat/instructions.rs"]
pub mod instructions;
#[path = "chat/resident.rs"]
pub mod resident;
#[path = "chat/runtime_host.rs"]
pub mod runtime_host;
#[path = "chat/session_cmd.rs"]
pub mod sessioncmd;
#[path = "chat/trace_cmd.rs"]
pub mod tracecmd;

// memory: notebook retrieval, prompt injection and the memory command
#[path = "memory/local_embedding.rs"]
pub mod local_embedding;
#[path = "memory/memory_ann.rs"]
pub mod memory_ann;
#[path = "memory/memory_extract.rs"]
pub mod memory_extract;
#[path = "memory/memory_prompt.rs"]
pub mod memory_prompt;
#[path = "memory/memory_retriever.rs"]
pub mod memory_retriever;
#[path = "memory/memory_tool.rs"]
pub mod memory_tool;
#[path = "memory/memory_cmd.rs"]
pub mod memorycmd;

// knowledge: project knowledge index tool over workspace docs, skills and sessions
#[path = "knowledge/knowledge_tool.rs"]
pub mod knowledge_tool;

// office: LibreOffice probe, `office` command, and external render/recalculate tools.
// The native DOCX/XLSX/PPTX reader/writer and office_read/write/edit live in
// h-agent-tool so runtime, SDK and every host share one implementation.
#[path = "office/office.rs"]
pub mod office;
#[path = "office/office_cmd.rs"]
pub mod officecmd;
#[path = "office/office_convert.rs"]
pub mod officeconvert;
#[path = "office/office_external.rs"]
pub mod officeexternal;

// collaboration: teams, subagents, experts and their process handles
#[path = "collaboration/control.rs"]
pub mod control;
#[path = "collaboration/expert_cmd.rs"]
pub mod expertcmd;
#[path = "collaboration/subagent_cmd.rs"]
pub mod subagentcmd;
#[path = "collaboration/team_cmd.rs"]
pub mod teamcmd;
#[path = "collaboration/team_json.rs"]
pub(crate) mod teamjson;

// market: plugins, skills, markets and MCP servers
#[path = "shared/capabilities_epoch.rs"]
pub(crate) mod capabilities_epoch;
#[path = "market/config_io.rs"]
pub mod configio;
#[path = "market/market_cmd.rs"]
pub mod marketcmd;
#[path = "market/mcp_import.rs"]
pub mod mcp_import;
#[path = "market/mcp_oauth.rs"]
pub mod mcp_oauth;
#[path = "market/mcp_cmd.rs"]
pub mod mcpcmd;
#[path = "market/plugin_cmd.rs"]
pub mod plugincmd;
#[path = "market/plugin_dev.rs"]
pub mod plugindev;
#[path = "market/plugin_import/mod.rs"]
pub mod pluginimport;
#[path = "market/plugin_provider.rs"]
pub mod pluginprovider;
#[path = "market/plugin_scaffold.rs"]
pub mod pluginscaffold;
#[path = "market/skill_cmd.rs"]
pub mod skillcmd;

// admin: doctor, index, providers, grants, capabilities and telemetry
#[path = "admin/capabilities.rs"]
pub mod capabilities;
#[path = "admin/config_cmd.rs"]
pub mod configcmd;
#[path = "admin/cost_cmd.rs"]
pub mod costcmd;
#[path = "admin/doctor.rs"]
pub mod doctor;
/// The `GET /api/doctor` adapter: the same report `h-agent doctor --json` prints.
#[path = "admin/doctor_admin.rs"]
pub mod doctoradmin;
/// The native folder chooser behind `POST /api/workspaces/pick`: one platform
/// command per OS, checked here because the browser cannot name a directory.
#[path = "admin/folder_dialog.rs"]
pub mod folderdialog;
#[path = "admin/grants.rs"]
pub mod grants;
/// The `GET /api/index` and `POST /api/index/rebuild` adapter: the same totals
/// `h-agent index --json` prints.
#[path = "admin/index_admin.rs"]
pub mod indexadmin;
#[path = "admin/index_cmd.rs"]
pub mod indexcmd;
#[path = "admin/maintenance.rs"]
pub mod maintenance;
#[path = "admin/provider_admin.rs"]
pub mod provideradmin;
#[path = "admin/providers.rs"]
pub mod providers;
#[path = "admin/telemetry.rs"]
pub mod telemetry;
#[path = "admin/update_cmd.rs"]
pub mod updatecmd;
#[path = "admin/update_signature.rs"]
pub(crate) mod updatesignature;

// delivery: verify reports, PR drafts, GitHub credentials and publish
#[path = "delivery/delivery.rs"]
pub mod delivery;
#[path = "delivery/github_ci.rs"]
pub mod github_ci;
#[path = "delivery/github_ci_cmd.rs"]
pub mod github_ci_cmd;
#[path = "delivery/github_credential.rs"]
pub mod github_credential;
#[path = "delivery/github_cmd.rs"]
pub mod githubcmd;
#[path = "delivery/pr_cmd.rs"]
pub mod prcmd;

// periphery: operator-configured bridges (connectors, webhooks, IM, shares,
// voice input and dynamic UI plugins)
#[path = "periphery/mod.rs"]
pub mod periphery;
// sdk: stdio JSON-RPC 2.0 server for embedding the kernel in another program
#[path = "sdk/mod.rs"]
pub mod sdk;
#[path = "delivery/verify_cmd.rs"]
pub mod verifycmd;

// eval: deterministic loop eval, general eval and cache probing
#[path = "eval/cache_probe.rs"]
pub mod cacheprobe;
#[path = "eval/cache_wire.rs"]
pub mod cachewire;
#[path = "eval/eval_cmd.rs"]
pub mod evalcmd;
#[path = "eval/generaleval/mod.rs"]
pub mod generaleval;

// remote: SSH shell flags, remote filesystem and terminal
#[path = "remote/exec_sandbox.rs"]
pub mod exec_sandbox;
#[path = "remote/remote.rs"]
pub mod remote;
#[path = "remote/remote_workspace.rs"]
pub mod remote_workspace;
#[path = "remote/terminal.rs"]
pub mod terminal;

// goal: goals, goal fences, background jobs and schedules
#[path = "goal/goal_cmd.rs"]
pub mod goalcmd;
#[path = "goal/goal_fence.rs"]
pub mod goalfence;
#[path = "goal/job_cmd.rs"]
pub mod jobcmd;
#[path = "goal/schedule_cmd.rs"]
pub mod schedulecmd;

// daemon: lifecycle of the resident web host
#[path = "web/daemon_cmd.rs"]
pub mod daemoncmd;

// shared: cross-command adapters and parsers
#[path = "shared/attachments.rs"]
pub mod attachments;
#[path = "shared/context_wire.rs"]
pub mod contextwire;
#[path = "shared/flags.rs"]
mod flags;
#[path = "shared/paths.rs"]
mod paths;
#[path = "shared/positional.rs"]
mod positional;
#[path = "shared/roots.rs"]
mod roots;
#[path = "shared/session_refs.rs"]
pub mod sessionrefs;

// auth: OAuth provider login and token resolution
#[path = "auth/mod.rs"]
pub mod auth;
pub use auth::oauth;

// workspace: capability-pack resolution and workbench switches
#[path = "workspace/plugin_catalog.rs"]
pub mod plugin_catalog;
#[path = "workspace/source_cmd.rs"]
pub mod sourcecmd;
#[path = "workspace/workbenches.rs"]
pub mod workbenches;

// web: the browser server command
pub mod web;

pub use h_agent_runtime::bridges;
pub use h_agent_runtime::context_tools;
pub use h_agent_runtime::wiring;
pub mod habit;
#[path = "self_cmd/mod.rs"]
pub mod selfcmd;

/// The four exit codes of the frozen contract (`docs/contracts/cli.md` §2.1):
/// success, runtime failure, usage mistake, and interrupted.
pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILURE: i32 = 1;
pub const EXIT_USAGE: i32 = 2;

/// Prints `value` as one JSON document with two-space indent and a trailing
/// newline, the shape `docs/contracts/cli.md` §4.2 fixes for `--json`.
///
/// `command` names the subcommand in the diagnostic, so every command shares one
/// writer instead of inventing its own indentation.
pub fn write_json<T: serde::Serialize>(
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    command: &str,
    value: &T,
) -> i32 {
    match serde_json::to_string_pretty(value) {
        Ok(text) => {
            let _ = writeln!(stdout, "{text}");
            0
        }
        Err(err) => {
            let _ = writeln!(
                stderr,
                "h-agent {command}: write json: {}",
                one_line(&err.to_string())
            );
            1
        }
    }
}

/// Collapses a value that may contain newlines into one line, so a diagnostic or
/// a table row stays one row. Tabs become spaces for the same reason.
pub fn one_line(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\n' | '\r' | '\t' => out.push(' '),
            other => out.push(other),
        }
    }
    out.trim().to_string()
}

/// Reports whether the caller asked for help before any parsing happens, so
/// `-h`/`--help` prints usage to stdout and exits 0 while a usage *mistake*
/// prints the same text to stderr and exits 2. Everything after a bare `--` is
/// positional and never a help request.
pub fn wants_help(args: &[String]) -> bool {
    for arg in args {
        match arg.as_str() {
            "--" => return false,
            "-h" | "-help" | "--help" => return true,
            _ => {}
        }
    }
    false
}

/// The configured data directory, without requiring a valid sandbox mode:
/// `import` and `index` need a place to write and nothing else from the config,
/// so a sandbox typo must not stop them.
pub fn default_data_dir() -> h_agent_core::Result<PathBuf> {
    let path = h_agent_config::default_path()?;
    let cfg = h_agent_config::Config::load(&path)?;
    // Every command that resolves a data directory may open a session log, and
    // this is the only config read most of them do. Adopting here is what makes
    // `store.fsync` reach `import`, `index` and the session subcommands without
    // each of them loading the file a second time.
    adopt_store_policy(&cfg);
    if cfg.data_dir.trim().is_empty() {
        return Err(h_agent_core::Error::new(
            h_agent_core::ErrorKind::Invalid,
            "no data directory resolved; pass --data-dir",
        ));
    }
    Ok(PathBuf::from(cfg.data_dir.trim()))
}

/// Adopt the operator's `store.fsync` choice for this process.
///
/// Every entry point that loads a configuration and may open a session log
/// calls this: `chat`, `web`, `verify`, `subagent`, `team`, `doctor`. The store
/// open sites themselves are spread over a dozen functions with no `Config` in
/// hand, so the choice is resolved once here and read back through
/// [`h_agent_session::configured`].
///
/// First call wins inside the session crate, which is what makes a command that
/// loads the config twice (`chat --resume`) harmless.
/// The store policy a configuration names.
///
/// Split from [`adopt_store_policy`] so the mapping from the file's string to
/// the store's numbers can be tested without setting the process-wide policy.
pub fn store_policy(cfg: &h_agent_config::Config) -> h_agent_session::Options {
    h_agent_session::policy_for_fsync(cfg.store.fsync == h_agent_config::FSYNC_EVERY)
}

pub fn adopt_store_policy(cfg: &h_agent_config::Config) {
    h_agent_session::set_policy(store_policy(cfg));
}

/// Explodes a Unix timestamp into UTC civil fields: `(year, month, day, hour,
/// minute, second)`.
///
/// One implementation, because a session id, a table cell and a log line must
/// agree about what "now" looks like, and three copies of the civil-from-days
/// algorithm would eventually disagree by a day.
pub fn civil_from_epoch(secs: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    (year, month, day, rem / 3600, (rem % 3600) / 60, rem % 60)
}

/// `YYYYMMDD-HHMMSS` in UTC: the sortable stamp a new session id starts with.
pub fn epoch_stamp(secs: i64) -> String {
    let (year, month, day, hour, minute, second) = civil_from_epoch(secs);
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

/// A fresh session id: a timestamped stamp plus three random bytes.
///
/// Lives here rather than in one command because `chat`, `session fork` and
/// `import` all mint ids, and two generators would eventually disagree about the
/// format `h_agent_core::SessionId::parse` accepts.
pub fn new_session_id() -> h_agent_core::Result<String> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let stamp = epoch_stamp(secs);
    let mut bytes = [0u8; 3];
    getrandom::fill(&mut bytes).map_err(|err| {
        h_agent_core::Error::new(h_agent_core::ErrorKind::Io, format!("random: {err}"))
    })?;
    Ok(format!(
        "{stamp}-{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2]
    ))
}

/// Civil date from a count of days since the Unix epoch (Howard Hinnant's
/// algorithm), UTC only: no timezone database is worth a dependency here.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m, d)
}

/// Build identity: the workspace package version is the source of truth, so
/// the release tag and `--version` cannot drift apart silently.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Commit hash injected by the release workflow; `unknown` for a working-tree
/// build. `build.rs` shortens a full SHA to twelve hex characters.
pub const COMMIT: &str = match option_env!("H_AGENT_BUILD_COMMIT") {
    Some(commit) => commit,
    None => "unknown",
};

/// The frozen `h-agent help` text from `docs/contracts/cli.md` §2.2.
pub const USAGE: &str = "h-agent — an agent harness

usage:
  h-agent --version              print version (fast path, no config)
  h-agent chat [flags] [prompt]  run one turn and stream the answer to stdout
  h-agent \"<prompt>\"             shorthand for h-agent chat
  h-agent web [flags]            serve the browser UI on loopback
  h-agent daemon <command>       start, stop or inspect a resident host
  h-agent session <command>      operate on a session log without running a turn
  h-agent config <command>       read or write one config key
  h-agent trace <sessionId>      summarize one session log for debugging
  h-agent cost [flags]           aggregate tokens and optional cost across sessions
  h-agent cache probe [flags]    measure the prompt-cache TTL of a line (spends tokens)
  h-agent auth <command>         log in via OAuth or save a browser/email login (login|status|logout|browser|email)
  h-agent mcp <command>          log in to an HTTP MCP server (login|status|logout)
  h-agent eval [flags]           run the deterministic agent-loop eval
  h-agent verify [flags]         run the repository's declared verify commands
  h-agent pr [flags]             render a PR draft from a session log
  h-agent github <command>       save, remove or inspect a GitHub token; read CI/PR state and rerun a workflow
  h-agent index [flags]          rebuild or query the search index
  h-agent memory <command>       list, forget, compact, or purge the memory notebook
  h-agent goal <command>         record, inspect or close a goal
  h-agent schedule <command>     record recurring prompts and run the ones due
  h-agent job daemon [flags]     run the background-job host for a workspace
  h-agent job ensure [flags]     start or reuse the background-job host for a workspace
  h-agent job rerun <id> [flags] rerun a terminal or orphaned job as a new job
  h-agent job kill <id> [flags]  ask the owner or daemon to cancel one job
  h-agent job stop [flags]       ask that host to stop and wait for it
  h-agent job prune [flags]      remove terminal or orphaned job records
  h-agent plugin <command>       inspect the installed plugin set
  h-agent source <command>       stage, verify, promote or roll back source edits
  h-agent expert <command>       list or show the expert roster
  h-agent skill <command>        list or show the skills the model was offered
  h-agent self <command>         repair an eval failure in an isolated worktree
  h-agent subagent <command>     list, walk, resume, stop, or run a child
  h-agent team <command>         list teams, or run one over a shared board
  h-agent market <command>       install or remove plugin bundles
  h-agent office <command>       read or write Office documents natively
  h-agent connector <command>    install, inspect or run third-party CLI connectors
  h-agent share <command>        create, list or revoke share links (view or chat)
  h-agent forge <command>        bind and refresh GitHub/GitLab PR and MR state
  h-agent voice <command> [flags]  transcribe, inspect or synthesize speech
  h-agent sdk [flags]            serve the stdio JSON-RPC 2.0 embedding API
  h-agent doctor [flags]         check the environment
  h-agent update [flags]         check, install or roll back a release
  h-agent help                   this message

docs: docs/README.md
";

/// The compiler that built this binary, captured by `build.rs`.
pub fn rust_version() -> &'static str {
    option_env!("H_AGENT_RUSTC_VERSION").unwrap_or("unknown")
}

/// The platform name used on the wire: Go spelled macOS `darwin`, and the
/// version line is a contract, so the translation lives here.
pub fn os_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

/// The architecture name used on the wire: Go spelled x86-64 `amd64`.
pub fn arch_name() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// The one-line version string printed by `--version`, `-v`, and `version`.
pub fn version_line() -> String {
    format!(
        "h-agent {} ({}) {}/{} {}",
        VERSION,
        COMMIT,
        os_name(),
        arch_name(),
        rust_version()
    )
}

fn write_usage(out: &mut dyn Write) {
    // A closed stdout is not an error worth reporting to a closed stdout; the
    // exit code already says whether the command succeeded.
    let _ = out.write_all(USAGE.as_bytes());
}

/// Runs the CLI. `args` excludes the program name, as `std::env::args` hands
/// it over after `skip(1)`. Returns the process exit code: 0 ok, 1 a check
/// failed, 2 usage.
pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(first) = args.first().map(String::as_str) else {
        write_usage(stdout);
        return 0;
    };

    match first {
        // Fast path: must not read the config file, because a broken config
        // must not make `h-agent --version` fail.
        "--version" | "-v" | "version" => {
            let _ = writeln!(stdout, "{}", version_line());
            0
        }
        "help" | "-h" | "--help" => {
            write_usage(stdout);
            0
        }
        "doctor" => doctor::run(&args[1..], stdout, stderr),
        "update" => updatecmd::run(&args[1..], stdout, stderr),
        "office" => officecmd::run(&args[1..], stdout, stderr),
        "chat" => chat::run(&args[1..], stdout, stderr),
        "web" => web::run(&args[1..], stdout, stderr),
        "sdk" => sdk::run(&args[1..], stdout, stderr),
        "daemon" => daemoncmd::run(&args[1..], stdout, stderr),
        "index" => indexcmd::run(&args[1..], stdout, stderr),
        "memory" => memorycmd::run(&args[1..], stdout, stderr),
        "goal" => goalcmd::run(&args[1..], stdout, stderr),
        "schedule" => schedulecmd::run(&args[1..], stdout, stderr),
        "job" => jobcmd::run(&args[1..], stdout, stderr),
        "plugin" => plugincmd::run(&args[1..], stdout, stderr),
        "source" => sourcecmd::run(&args[1..], stdout, stderr),
        "expert" => expertcmd::run(&args[1..], stdout, stderr),
        "skill" => skillcmd::run(&args[1..], stdout, stderr),
        "self" => selfcmd::run(&args[1..], stdout, stderr),
        "subagent" => subagentcmd::run(&args[1..], stdout, stderr),
        "team" => teamcmd::run(&args[1..], stdout, stderr),
        "market" => marketcmd::run(&args[1..], stdout, stderr),
        "connector" => periphery::connector::run_cli(&args[1..], stdout, stderr),
        "share" => periphery::share::run_cli(&args[1..], stdout, stderr),
        "forge" => periphery::forge::run_cli(&args[1..], stdout, stderr),
        "voice" => periphery::voice::run_cli(&args[1..], stdout, stderr),
        "session" => sessioncmd::run(&args[1..], stdout, stderr),
        "trace" => tracecmd::run(&args[1..], stdout, stderr),
        "cost" => costcmd::run(&args[1..], stdout, stderr),
        "cache" => cacheprobe::run(&args[1..], stdout, stderr),
        "auth" => {
            if args.get(1).map(String::as_str) == Some("browser") {
                auth::browser::run(&args[2..], stdout, stderr)
            } else if args.get(1).map(String::as_str) == Some("email") {
                auth::email::run(&args[2..], stdout, stderr)
            } else {
                oauth::run(&args[1..], stdout, stderr)
            }
        }
        "mcp" => {
            // `login`/`status`/`logout` have belonged to the OAuth helper since
            // before the roster existed; `list`/`enable`/`disable`/`install`
            // belong to the server roster. One command, two owners, dispatched
            // by the first bare word so neither spelling moves.
            let oauth = args
                .iter()
                .skip(1)
                .find(|arg| !arg.starts_with('-'))
                .map(|arg| matches!(arg.as_str(), "login" | "status" | "logout"))
                .unwrap_or(false);
            if oauth {
                mcp_oauth::run(&args[1..], stdout, stderr)
            } else {
                mcpcmd::run(&args[1..], stdout, stderr)
            }
        }
        "eval" => evalcmd::run(&args[1..], stdout, stderr),
        "verify" => verifycmd::run(&args[1..], stdout, stderr),
        "pr" => prcmd::run(&args[1..], stdout, stderr),
        "github" => githubcmd::run(&args[1..], stdout, stderr),
        "config" => configcmd::run(&args[1..], stdout, stderr),
        other => {
            // Bare `agent "问题"` is shorthand for `h-agent chat`. A lone ASCII
            // word stays an unknown command so a typo fails fast instead of
            // spending a model call (contract §2.5, main.go isPromptInvocation).
            if chat::is_prompt_invocation(args) {
                return chat::run(args, stdout, stderr);
            }
            // `%q` in the Go build: a quoted, escaped command name.
            let _ = writeln!(stderr, "h-agent: unknown command {other:?}\n");
            let _ = stderr.write_all(USAGE.as_bytes());
            2
        }
    }
}

/// Moves flags ahead of positionals so a flag written after a prompt is still
/// seen by the command's parser.
///
/// This exists once, here, because the Go build had a separate parser in each
/// command and `h-agent chat "hi" --model x` silently ignored `--model`. Value
/// flags consume the following token (unless written `--name=value`), and a
/// bare `--` keeps everything after it positional.
pub fn reorder_flags(args: &[String], value_flags: &[&str]) -> Vec<String> {
    let mut flags: Vec<String> = Vec::new();
    let mut positional: Vec<String> = Vec::new();
    let mut saw_terminator = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            positional.extend(args[i + 1..].iter().cloned());
            saw_terminator = true;
            break;
        }
        // A single dash is a positional (stdin convention), not a flag.
        if arg.len() < 2 || !arg.starts_with('-') {
            positional.push(arg.clone());
            i += 1;
            continue;
        }
        flags.push(arg.clone());
        let name = arg.trim_start_matches('-');
        if !name.contains('=') && value_flags.contains(&name) && i + 1 < args.len() {
            // The next token is this flag's value even if it starts with `-`:
            // `--model -o` is a model named `-o`, not a missing value.
            flags.push(args[i + 1].clone());
            i += 1;
        }
        i += 1;
    }

    if saw_terminator {
        flags.push("--".to_string());
    }
    flags.extend(positional);
    flags
}

/// One flag token from [`FlagParser`]: `raw` is the original argument, `name`
/// is the part before `=`, and `inline` is the value after `=` if present.
pub(crate) struct FlagToken {
    pub(crate) raw: String,
    pub(crate) name: String,
    pub(crate) inline: Option<String>,
}

/// Walks `args` in the order [`reorder_flags`] produces, collecting positionals
/// separately so every command's parser only has to handle its own flags.
pub(crate) struct FlagParser {
    ordered: Vec<String>,
    index: usize,
}

impl FlagParser {
    pub(crate) fn new(args: &[String], value_flags: &[&str]) -> Self {
        Self {
            ordered: reorder_flags(args, value_flags),
            index: 0,
        }
    }

    /// The next flag, pushing positionals and anything after `--` into `rest`.
    pub(crate) fn next(&mut self, rest: &mut Vec<String>) -> Option<FlagToken> {
        while self.index < self.ordered.len() {
            let arg = self.ordered[self.index].clone();
            self.index += 1;
            if arg == "--" {
                rest.extend(self.ordered[self.index..].iter().cloned());
                self.index = self.ordered.len();
                return None;
            }
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) => (name.to_string(), Some(value.to_string())),
                None => (arg.clone(), None),
            };
            // Anything that is not a flag is a positional argument. Matching flags
            // by name alone would report every positional as an unknown flag.
            if !name.starts_with('-') {
                rest.push(arg);
                continue;
            }
            return Some(FlagToken {
                raw: arg,
                name,
                inline,
            });
        }
        None
    }

    /// The value of the flag just returned: inline, or the following token.
    pub(crate) fn value(&mut self, inline: Option<String>) -> Option<String> {
        match inline {
            Some(value) => Some(value),
            None => {
                let next = self.ordered.get(self.index)?.clone();
                self.index += 1;
                Some(next)
            }
        }
    }
}

/// The first token that is a positional rather than a flag *or a flag's value*.
///
/// `reorder_flags` moves flags to the front, so the first token without a dash
/// in the reordered list is usually the value of `--root`/`--dir`, not the
/// subcommand. Reading the subcommand with a bare `!arg.starts_with('-')` test
/// turns `h-agent plugin list --dir /plugins` into a call whose subcommand is
/// `/plugins`, which then fails as an unknown command — a usage exit for a
/// correct invocation.
pub fn command_after_flags(args: &[String], value_flags: &[&str]) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            return args.get(i + 1).cloned();
        }
        if arg.len() >= 2 && arg.starts_with('-') {
            let name = arg.trim_start_matches('-');
            if !name.contains('=') && value_flags.contains(&name) {
                // The next token is this flag's value even if it starts with
                // `-`, exactly as in `reorder_flags`.
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        return Some(arg.clone());
    }
    None
}

fn llm_api(api: h_agent_config::subscription::WireApi) -> h_agent_llm::Api {
    match api {
        h_agent_config::subscription::WireApi::OpenAi => h_agent_llm::Api::OpenAi,
        h_agent_config::subscription::WireApi::Responses => h_agent_llm::Api::Responses,
        h_agent_config::subscription::WireApi::Codex => h_agent_llm::Api::Codex,
        h_agent_config::subscription::WireApi::Anthropic => h_agent_llm::Api::Anthropic,
    }
}

/// Build LLM client options from the operator config.
///
/// `provider` selects the wire dialect; an empty value keeps the historical
/// `H_AGENT_PROVIDER` fallback inside `h-agent-llm`. `caFile` is passed here and
/// nowhere else: the tool HTTP client already honoured it, but the LLM client
/// used to be built with `Options::default()` and silently ignored a private CA.
/// Whether the configured OAuth section belongs to the provider this process
/// will actually call. A config that names `openai` while `oauth.preset` still
/// says `anthropic` is asking for two different hosts; attaching the Anthropic
/// token to the OpenAI request would send one provider's bearer to another.
pub(crate) fn oauth_applies(cfg: &h_agent_config::Config) -> bool {
    if !cfg.oauth.is_configured() {
        return false;
    }
    let provider = cfg.provider.trim();
    if provider.is_empty() {
        return true;
    }
    let preset = cfg.oauth.resolved().preset_name();
    h_agent_config::subscription::canonical_alias(&provider.to_ascii_lowercase())
        == h_agent_config::subscription::canonical_alias(&preset.to_ascii_lowercase())
}

/// Map a custom platform's stored dialect to the client's enum. Unknown values
/// are rejected by config validation; returning `None` here keeps an old or
/// hand-edited file on the historical OpenAI-compatible path instead of
/// inventing a protocol.
fn custom_llm_api(api: &str) -> Option<h_agent_llm::Api> {
    match api.trim().to_ascii_lowercase().as_str() {
        "openai" => Some(h_agent_llm::Api::OpenAi),
        "responses" => Some(h_agent_llm::Api::Responses),
        "anthropic" => Some(h_agent_llm::Api::Anthropic),
        _ => None,
    }
}

pub fn llm_options(cfg: &h_agent_config::Config) -> h_agent_llm::Options {
    let oauth_applies = oauth_applies(cfg);
    let preset = if oauth_applies {
        cfg.oauth.resolved()
    } else {
        h_agent_config::OAuthConfig::default()
    };
    let preset_name = preset.preset_name();
    let provider_name = cfg.provider.trim().to_ascii_lowercase();
    let preset_line = h_agent_config::subscription::find(&preset_name);
    let provider_line = h_agent_config::subscription::find(&provider_name);
    let custom = cfg.custom_provider(&provider_name);
    let preset_api = preset_line.map(|line| llm_api(line.api));
    let custom_api = custom.and_then(|provider| custom_llm_api(&provider.api));
    let explicit_api = provider_line
        .map(|line| llm_api(line.api))
        .or(custom_api)
        .or(match provider_name.as_str() {
            "anthropic" | "claude" => Some(h_agent_llm::Api::Anthropic),
            "gemini" | "google" => Some(h_agent_llm::Api::Gemini),
            "responses" | "openai-responses" => Some(h_agent_llm::Api::Responses),
            "codex" | "openai-codex" => Some(h_agent_llm::Api::Codex),
            "openai" | "openai-compatible" => Some(h_agent_llm::Api::OpenAi),
            _ => None,
        });
    let effective_api = explicit_api.or(preset_api);
    let env_base = std::env::var("H_AGENT_BASE_URL").unwrap_or_default();
    let preset_base = if explicit_api.is_some() && explicit_api != preset_api {
        ""
    } else {
        preset_line.map(|line| line.base_url).unwrap_or("")
    };
    let provider_base = custom
        .map(|provider| provider.base_url.as_str())
        .or_else(|| provider_line.map(|line| line.base_url))
        .unwrap_or("");
    let base_url = if !cfg.base_url.trim().is_empty() {
        cfg.base_url.trim().to_string()
    } else if !env_base.trim().is_empty() {
        // The client reads H_AGENT_BASE_URL itself; keeping this empty preserves
        // the documented env-over-preset order.
        String::new()
    } else if !provider_base.is_empty() {
        provider_base.to_string()
    } else {
        preset_base.to_string()
    };
    let mut extra_headers = Vec::new();
    let mut system_prefix = String::new();
    if effective_api == Some(h_agent_llm::Api::Anthropic)
        && oauth_applies
        && custom.is_none()
        && preset_name != "claude-api"
        && !preset_name.starts_with("minimax-code")
    {
        system_prefix = "You are Claude Code, Anthropic's official CLI for Claude.".to_string();
        extra_headers.push((
            "anthropic-beta".to_string(),
            "claude-code-20250219,oauth-2025-04-20".to_string(),
        ));
        extra_headers.push(("user-agent".to_string(), "claude-cli/2.1.280".to_string()));
        extra_headers.push(("x-app".to_string(), "cli".to_string()));
    }
    if preset_name.starts_with("minimax-code") {
        // MiniMax Code's Messages surface identifies the official agent and
        // enables interleaved thinking. Neither header is a secret; the OAuth
        // bearer token remains the only credential.
        extra_headers.push((
            "anthropic-beta".to_string(),
            "interleaved-thinking-2025-05-14".to_string(),
        ));
        extra_headers.push(("user-agent".to_string(), "MiniMaxAgent".to_string()));
    }
    if preset_name == "github-copilot" {
        // Copilot's gateway identifies the editor and integration before it
        // will route a chat request. The values mirror the published client;
        // the short-lived token is still the only credential.
        extra_headers.extend([
            (
                "User-Agent".to_string(),
                "GitHubCopilotChat/0.35.0".to_string(),
            ),
            ("Editor-Version".to_string(), "vscode/1.107.0".to_string()),
            (
                "Editor-Plugin-Version".to_string(),
                "copilot-chat/0.35.0".to_string(),
            ),
            (
                "Copilot-Integration-Id".to_string(),
                "vscode-chat".to_string(),
            ),
            (
                "Openai-Intent".to_string(),
                "conversation-edits".to_string(),
            ),
            ("X-Initiator".to_string(), "user".to_string()),
        ]);
    }
    if preset_name == "workbuddy" {
        // WorkBuddy's gateway identifies the CodeBuddy client before it routes
        // a subscription request. The bearer token is still the only
        // credential; international deployments additionally require one
        // conversation-id group, which is not a secret.
        extra_headers.extend(crate::oauth::workbuddy_chat_headers(&preset.region));
    }
    let dynamic_base = cfg.base_url.trim().is_empty()
        && env_base.trim().is_empty()
        && matches!(preset_name.as_str(), "github-copilot" | "workbuddy");
    // The provider client owns the wire shape, so it needs the same resolved
    // policy `cachewire::apply` gives the loop. Resolve it from the URL the
    // client will actually call; an empty dynamic base keeps UNKNOWN, which
    // sends no breakpoints.
    let cache_target = if !base_url.trim().is_empty() {
        base_url.as_str()
    } else if !env_base.trim().is_empty() {
        env_base.as_str()
    } else if effective_api == Some(h_agent_llm::Api::Anthropic) {
        "https://api.anthropic.com"
    } else {
        ""
    };
    let cache = crate::cachewire::policy(cfg, cache_target);
    let custom_key_env = custom
        .map(|provider| provider.api_key_env.trim().to_string())
        .filter(|name| !name.is_empty());
    let plugin_managed = custom.is_some_and(|provider| provider.auth.trim() == "plugin");
    let failure_provider = if plugin_managed {
        custom
            .map(|provider| provider.id.clone())
            .unwrap_or_default()
    } else if !provider_name.is_empty() {
        provider_name.clone()
    } else if oauth_applies {
        preset_name.clone()
    } else {
        "openai".to_string()
    };
    let mut plugin_error_advisor: Option<h_agent_llm::ProviderErrorAdvisor> = None;
    let plugin_preparer: Option<h_agent_llm::RequestPreparer> = match custom {
        Some(provider) if plugin_managed => {
            match crate::pluginprovider::PluginProviderRuntime::new(cfg, provider) {
                Ok(runtime) => {
                    plugin_error_advisor = Some(runtime.error_advisor());
                    Some(runtime.preparer())
                }
                Err(message) => Some(std::sync::Arc::new(
                    move |_: &h_agent_llm::RequestPrepContext| Err(message.clone()),
                )),
            }
        }
        _ => {
            plugin_error_advisor = Some(
                crate::pluginprovider::PluginFailureAdvisor::new(cfg, &failure_provider)
                    .error_advisor(),
            );
            None
        }
    };
    let token_source = if plugin_managed {
        None
    } else if oauth_applies {
        crate::oauth::token_source(cfg)
    } else {
        None
    };
    h_agent_llm::Options {
        api: effective_api,
        base_url,
        system_prefix,
        extra_headers,
        ca_file: cfg.ca_file.as_deref().map(PathBuf::from),
        cache,
        request_preparer: plugin_preparer,
        error_advisor: plugin_error_advisor,
        api_key_provider: if plugin_managed {
            None
        } else if let Some(name) = custom_key_env {
            // A custom platform may point at a dedicated variable instead of
            // the process-wide H_AGENT_API_KEY. The variable wins, but
            // a stored token is still the fallback so rotating by environment
            // does not strand an existing installation when the variable is
            // temporarily absent.
            let fallback = token_source.clone();
            Some(std::sync::Arc::new(move || {
                if let Ok(value) = std::env::var(&name) {
                    if !value.trim().is_empty() {
                        return Ok(value);
                    }
                }
                if let Some(source) = &fallback {
                    return source();
                }
                if let Ok(value) = std::env::var("H_AGENT_API_KEY") {
                    if !value.trim().is_empty() {
                        return Ok(value);
                    }
                }
                Err(format!(
                    "{name} is not set and no token file or global API key was found"
                ))
            }))
        } else {
            token_source
        },
        base_url_provider: if !plugin_managed && oauth_applies && dynamic_base {
            crate::oauth::base_url_source(cfg)
        } else {
            None
        },
        ..h_agent_llm::Options::default()
    }
}

/// The host a request will go to, as a label for `request/context`.
///
/// The loop talks to a `Provider` and cannot see an endpoint through it, so the
/// caller says where it points. Only the authority is kept: a base URL can carry
/// a path, a trailing slash and a query string, and none of those help a reader
/// tell two requests apart. An unparseable URL yields an empty label, which the
/// event omits rather than reporting something wrong.
pub fn provider_label(base_url: &str) -> String {
    let rest = match base_url.split_once("://") {
        Some((_scheme, rest)) => rest,
        None => base_url,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
    if authority.is_empty() || authority.contains('@') {
        return String::new();
    }
    authority.to_string()
}

/// Build the provider stack: the configured primary plus any ordered fallback
/// routes. The returned label still describes the primary endpoint; the loop's
/// `provider_name` is the line the turn normally speaks to, not every backup.
///
/// A fallback route is operator-declared configuration, so a route that cannot
/// be built (missing env key, bad endpoint) stops the start with its name. A
/// silent skip would leave an operator believing a backup exists that does not.
fn fallback_config(
    cfg: &h_agent_config::Config,
    route: &h_agent_config::FallbackRouteConfig,
) -> h_agent_config::Config {
    let mut options = cfg.clone();
    let route_provider = route.provider.trim();
    let provider_changed =
        !route_provider.is_empty() && !route_provider.eq_ignore_ascii_case(cfg.provider.trim());
    if !route_provider.is_empty() {
        options.provider = route.provider.clone();
    }
    if !route.base_url.trim().is_empty() {
        options.base_url = route.base_url.clone();
    } else if provider_changed {
        // A route that changes the wire dialect but not the endpoint would
        // otherwise inherit the primary's base URL and send, say, Anthropic
        // Messages to an OpenAI-compatible gateway. Let the new provider's
        // default endpoint apply instead.
        options.base_url.clear();
    }
    if !route.base_url.trim().is_empty() || provider_changed {
        // A route with its own endpoint or provider is not the OAuth
        // subscription the primary may be logged into. Keeping the primary's
        // token source would send one provider's bearer to another provider's
        // host.
        options.oauth = h_agent_config::OAuthConfig::default();
    }
    options
}

/// Put the prefix gate around a route only when that route has declared a
/// reusable opening. A route whose policy is unknown keeps its old behaviour:
/// an unproven cache is not worth a two-and-a-half second delay.
fn gated_route(
    provider: std::sync::Arc<dyn h_agent_llm::Provider>,
    label: &str,
    cfg: &h_agent_config::Config,
) -> std::sync::Arc<dyn h_agent_llm::Provider> {
    let policy = crate::cachewire::policy(cfg, label);
    if policy.static_prefix && policy.mode != h_agent_llm::CacheMode::Unknown {
        std::sync::Arc::new(h_agent_llm::GatedProvider::new(
            provider,
            label.to_string(),
            policy,
        ))
    } else {
        provider
    }
}

pub fn build_provider(
    cfg: &h_agent_config::Config,
) -> h_agent_core::Result<(std::sync::Arc<dyn h_agent_llm::Provider>, String)> {
    let primary = h_agent_llm::Client::new(llm_options(cfg))?;
    let label = provider_label(primary.base_url());
    let primary = gated_route(std::sync::Arc::new(primary), &label, cfg);
    if cfg.fallback.is_empty() {
        return Ok((primary, label));
    }

    let mut routes: Vec<h_agent_llm::Route> = Vec::new();
    routes.push(h_agent_llm::Route::new("primary", primary));
    for (index, route) in cfg.fallback.iter().enumerate() {
        let options = fallback_config(cfg, route);
        let mut llm = llm_options(&options);
        if !route.api_key_env.trim().is_empty() {
            let key = std::env::var(route.api_key_env.trim())
                .ok()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    h_agent_core::Error::new(
                        h_agent_core::ErrorKind::Invalid,
                        format!(
                            "config: fallback[{index}] {:?} names env {} but it is not set",
                            route.name, route.api_key_env
                        ),
                    )
                })?;
            llm.api_key = key;
            llm.api_key_provider = None;
        }
        let client = h_agent_llm::Client::new(llm).map_err(|err| {
            h_agent_core::Error::new(
                h_agent_core::ErrorKind::Invalid,
                format!(
                    "config: fallback[{index}] {:?}: {}",
                    route.name,
                    err.message()
                ),
            )
        })?;
        let route_label = provider_label(client.base_url());
        let client = gated_route(std::sync::Arc::new(client), &route_label, &options);
        let mut built = h_agent_llm::Route::new(route.name.clone(), client);
        if !route.model.trim().is_empty() {
            built = built.with_model(route.model.clone());
        }
        routes.push(built);
    }
    Ok((
        std::sync::Arc::new(h_agent_llm::Fallback::new(routes)),
        label,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_provider_selects_the_wire_dialect() {
        let mut cfg = h_agent_config::Config::defaults();
        cfg.provider = "anthropic".into();
        assert_eq!(llm_options(&cfg).api, Some(h_agent_llm::Api::Anthropic));
        cfg.provider = "gemini".into();
        assert_eq!(llm_options(&cfg).api, Some(h_agent_llm::Api::Gemini));
        cfg.provider = "responses".into();
        assert_eq!(llm_options(&cfg).api, Some(h_agent_llm::Api::Responses));
        cfg.provider = "openai".into();
        assert_eq!(llm_options(&cfg).api, Some(h_agent_llm::Api::OpenAi));
        cfg.provider.clear();
        assert_eq!(llm_options(&cfg).api, None);
    }

    #[test]
    fn a_route_that_changes_provider_does_not_inherit_primary_oauth_or_endpoint() {
        let mut cfg = h_agent_config::Config::defaults();
        cfg.provider = "openai".into();
        cfg.base_url = "https://primary.example/v1".into();
        cfg.oauth = h_agent_config::OAuthConfig {
            preset: "github-copilot".into(),
            ..h_agent_config::OAuthConfig::default()
        };

        let changed = h_agent_config::FallbackRouteConfig {
            name: "backup".into(),
            provider: "anthropic".into(),
            ..h_agent_config::FallbackRouteConfig::default()
        };
        let route = fallback_config(&cfg, &changed);
        assert_eq!(route.provider, "anthropic");
        assert!(route.base_url.is_empty(), "primary endpoint must not leak");
        assert!(
            !route.oauth.is_configured(),
            "primary OAuth must not leak to another provider"
        );

        let same = h_agent_config::FallbackRouteConfig {
            name: "same-host".into(),
            provider: "openai".into(),
            ..h_agent_config::FallbackRouteConfig::default()
        };
        let route = fallback_config(&cfg, &same);
        assert_eq!(route.base_url, "https://primary.example/v1");
        assert!(route.oauth.is_configured());
    }

    #[test]
    fn a_mismatched_provider_does_not_receive_the_oauth_token() {
        let mut cfg = h_agent_config::Config::defaults();
        cfg.provider = "openai".into();
        cfg.oauth.preset = "anthropic".into();
        let mismatched = llm_options(&cfg);
        assert!(mismatched.api_key_provider.is_none());
        assert!(mismatched.base_url_provider.is_none());
        assert!(mismatched.system_prefix.is_empty());

        cfg.provider.clear();
        let same_line = llm_options(&cfg);
        assert!(
            same_line.api_key_provider.is_some(),
            "an empty provider keeps the configured preset"
        );
    }

    #[test]
    fn config_ca_file_reaches_the_llm_client() {
        let mut cfg = h_agent_config::Config::defaults();
        cfg.ca_file = Some("private-ca.pem".into());
        assert_eq!(
            llm_options(&cfg).ca_file.as_deref(),
            Some(std::path::Path::new("private-ca.pem"))
        );
    }

    #[test]
    fn only_a_declared_static_prefix_is_gated() {
        struct Probe;
        impl h_agent_llm::Provider for Probe {
            fn stream(
                &self,
                _request: &h_agent_llm::Request,
            ) -> h_agent_core::Result<Box<dyn h_agent_llm::Stream>> {
                Err(h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Invalid,
                    "probe",
                ))
            }
        }

        let probe: std::sync::Arc<dyn h_agent_llm::Provider> = std::sync::Arc::new(Probe);
        let plain = h_agent_config::Config::defaults();
        let same = gated_route(std::sync::Arc::clone(&probe), "127.0.0.1:3425", &plain);
        assert!(std::sync::Arc::ptr_eq(&same, &probe));

        let mut declared = plain;
        declared
            .cache
            .providers
            .push(h_agent_config::CacheProviderConfig {
                host: "127.0.0.1:3425".into(),
                mode: h_agent_config::CACHE_MODE_AUTOMATIC.into(),
                scope: h_agent_config::CACHE_SCOPE_SHARED.into(),
                ttl_ms: Some(35 * 60 * 1000),
                static_prefix: true,
                allows_history_rewrite: false,
            });
        let wrapped = gated_route(std::sync::Arc::clone(&probe), "127.0.0.1:3425", &declared);
        assert!(!std::sync::Arc::ptr_eq(&wrapped, &probe));
    }
}
