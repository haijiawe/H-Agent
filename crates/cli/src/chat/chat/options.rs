//! Flags, defaults and the config lookups shared by the chat command.

use super::*;
pub(super) const EXIT_OK: i32 = 0;
pub(super) const EXIT_FAILURE: i32 = 1;
pub(super) const EXIT_USAGE: i32 = 2;
pub(super) const EXIT_INTERRUPTED: i32 = 130;

/// Below this many log records, compaction is not attempted: the planner keeps the
/// recent turns verbatim, so a short session would lose a turn or two while paying
/// for a provider call and appending a record that can never be removed. The same
/// floor the Go original uses.
pub(super) const COMPACT_MESSAGE_EVENTS: u64 = 200;

pub(super) const CHAT_USAGE: &str = "usage: agent-evolution chat [flags] [prompt]\n\n\
Run one agent turn and stream the answer to stdout. With no prompt argument the prompt is read from stdin until EOF, so `echo hi | agent-evolution chat` works.\n\n\
  --model <name>     model to use (otherwise config.json's \"model\")\n\
  --session <id>     session id to use (generated if absent)\n\
  --resume <id>      resume an existing session, adopting its open turn\n\
  --continue         resume the newest session that ran in this workspace\n\
  --retry-last       re-run the last turn if it ended in error or was cancelled; requires --resume or --continue and takes no prompt\n\
  --quote <seq>      answer an earlier event by its seq; its text is quoted into the prompt and recorded as quoteSeq\n\
  --fork <id>        fork a session at its last completed turn\n\
  --system <text>    override the system prompt\n\
  --workbench <slug> capability pack to run under (default general; the session log wins once it records one)\n\
  --approve <mode>   never, always or prompt (default never)\n\
  --no-tools         run with no tools\n\
  --sandbox <mode>   read-only, workspace-write or full-access\n\
  --ssh <target>     run shell commands on an OpenSSH host (requires --sandbox full-access and --ssh-workspace)\n\
  --ssh-workspace <dir> absolute remote directory commands run in; must be the same writable tree as the local workspace\n\
  --ssh-port <n>     non-default OpenSSH port (with --ssh; otherwise uses ~/.ssh/config)\n\
  --ssh-identity <path> identity file passed to OpenSSH as -i (with --ssh)\n\
  --ssh-fs           run fs_*, read_image, environment, present and worktree against the remote workspace\n\
  --ssh-sandbox      confine remote shell commands with bubblewrap on the SSH host (workspace-write only)\n\
  --json             emit one JSON report instead of the answer\n\
  --no-compact       do not compact the log at 200 events\n\
  --cache-friendly   skip the compaction pass and report whether the system/\n\
                       tool prefix moved before this request is sent\n\
  --goal <text>      pursue a goal: keep opening turns until it ends\n\
  --max-rounds <n>   how many turns a goal may spend (default 10)\n\
  --max-steps <n>    step budget for one turn; 0 means no step cap (default 64)\n\
  --daemon <url>     run this turn on a running `agent-evolution web` host (url or `auto`)\n\n\
exit: 0 turn completed, 1 error, 2 usage error, 130 cancelled\n";

pub(super) const CHAT_STDIN_HINT: &str =
    "reading prompt from stdin; end with Ctrl+Z then Enter (Windows) or Ctrl+D\n";
pub(super) const NO_APPROVER_HINT: &str = "agent-evolution chat: a tool call was denied because --approve=never: rerun with --approve=always to allow every call, or --approve=prompt to answer each one (the turn itself succeeded)\n";

pub(super) const CHAT_VALUE_FLAGS: &[&str] = &[
    "model",
    "session",
    "resume",
    "fork",
    "system",
    "workbench",
    "approve",
    "sandbox",
    "ssh",
    "ssh-workspace",
    "ssh-port",
    "ssh-identity",
    "goal",
    "max-rounds",
    "max-steps",
    "daemon",
    "quote",
];

/// Whether bare `agent-evolution` arguments are a prompt (contract §2.5).
pub fn is_prompt_invocation(args: &[String]) -> bool {
    let Some(first) = args.first() else {
        return false;
    };
    if args.len() > 1 {
        return true;
    }
    if first.starts_with('-') || first.chars().any(|c| c.is_whitespace()) {
        return true;
    }
    !is_ascii_word(first)
}

pub(super) fn is_ascii_word(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii() && c >= '!' && !c.is_whitespace())
}

#[derive(Debug, Default)]
pub(super) struct ChatOptions {
    pub(super) model: String,
    pub(super) session: String,
    pub(super) resume: String,
    pub(super) fork: String,
    pub(super) system: String,
    pub(super) workbench: String,
    pub(super) approve: String,
    pub(super) sandbox: String,
    pub(super) ssh: String,
    pub(super) ssh_workspace: String,
    pub(super) ssh_port: Option<u16>,
    pub(super) ssh_identity: String,
    pub(super) ssh_fs: bool,
    pub(super) ssh_sandbox: bool,
    pub(super) goal: String,
    pub(super) max_rounds: String,
    /// `--max-steps`: absent keeps the agent's 64-step default; `0` is the
    /// explicit no-cap spelling and is widened to `usize::MAX` at the agent
    /// boundary. This is a budget for one turn, not for a whole goal.
    pub(super) max_steps: String,
    /// Parsed once in `run_inner`, before any session or provider work, so a
    /// typo is a usage error rather than a turn that dies halfway through.
    pub(super) max_steps_cap: Option<usize>,
    pub(super) no_tools: bool,
    pub(super) json: bool,
    pub(super) no_compact: bool,
    /// `--continue`: resume the newest session whose `session/start` names this
    /// workspace. The log already keys sessions by workspace; this only saves the
    /// operator from copying an id between two invocations.
    pub(super) continue_latest: bool,
    /// `--retry-last`: re-run the last turn when it ended in error or was
    /// cancelled. The new turn gets a later attempt number and names the turn
    /// it retries; a completed turn is refused rather than duplicated.
    pub(super) retry_last: bool,
    /// `--quote`: the seq of an earlier row this prompt answers. The raw text is
    /// parsed once in `run_inner`, so a typo is a usage error before any work.
    pub(super) quote: String,
    /// The parsed `--quote`, kept so the agent options and the prompt quoting
    /// read one number instead of parsing twice.
    pub(super) quote_seq: Option<u64>,
    /// `--cache-friendly`: the cache-preserving bundle — skip the compaction
    /// pass that rewrites history, and print prefix drift instead of leaving it
    /// to the trace. It does not choose a session; pair it with `--continue` or
    /// `--resume` when the same conversation is wanted.
    pub(super) cache_friendly: bool,
    /// `--daemon`: run on an existing `agent-evolution web` process instead of
    /// building a local host. `auto` means the default loopback address.
    pub(super) daemon: String,
    pub(super) positionals: Vec<String>,
}

/// `--quote` as a seq. Absent is `None`; anything that is not a positive number
/// is a usage error, because a seq that cannot name a row cannot be a reference.
pub(super) fn parse_quote(raw: &str) -> std::result::Result<Option<u64>, i32> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<u64>() {
        Ok(0) => Err(usage_error_msg("--quote needs a seq of 1 or more")),
        Ok(seq) => Ok(Some(seq)),
        Err(_) => Err(usage_error_msg(
            "--quote takes the seq number of an event, for example --quote 42",
        )),
    }
}

pub(super) fn usage_error(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = write!(stderr, "{message}");
    let _ = write!(stderr, "{CHAT_USAGE}");
    EXIT_USAGE
}

pub(super) fn parse_chat_flags(
    args: &[String],
    stderr: &mut dyn Write,
) -> std::result::Result<ChatOptions, i32> {
    let reordered = reorder_flags(args, CHAT_VALUE_FLAGS);
    let mut opts = ChatOptions::default();
    let mut i = 0;
    let mut end_flags = false;
    while i < reordered.len() {
        let arg = &reordered[i];
        if end_flags {
            opts.positionals.push(arg.clone());
            i += 1;
            continue;
        }
        if arg == "--" {
            end_flags = true;
            i += 1;
            continue;
        }
        if arg == "-h" || arg == "--help" {
            let _ = write!(stderr, "{CHAT_USAGE}");
            return Err(EXIT_OK);
        }
        if !arg.starts_with('-') || arg == "-" {
            opts.positionals.push(arg.clone());
            i += 1;
            continue;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) => (n.trim_start_matches('-'), Some(v.to_string())),
            None => (arg.trim_start_matches('-'), None),
        };
        let value_flag = CHAT_VALUE_FLAGS.contains(&name);
        let value = if let Some(v) = inline {
            Some(v)
        } else if value_flag && i + 1 < reordered.len() {
            i += 1;
            Some(reordered[i].clone())
        } else {
            None
        };
        match name {
            "model" | "session" | "resume" | "fork" | "system" | "workbench" | "approve"
            | "sandbox" | "ssh" | "ssh-workspace" | "ssh-port" | "ssh-identity" | "goal"
            | "max-rounds" | "max-steps" | "daemon" | "quote" => {
                let val = value.ok_or_else(|| {
                    usage_error(
                        stderr,
                        &format!("agent-evolution chat: flag needs an argument: -{name}\n"),
                    )
                })?;
                match name {
                    "model" => opts.model = val,
                    "session" => opts.session = val,
                    "resume" => opts.resume = val,
                    "fork" => opts.fork = val,
                    "system" => opts.system = val,
                    "workbench" => opts.workbench = val,
                    "approve" => opts.approve = val,
                    "sandbox" => opts.sandbox = val,
                    "ssh" => opts.ssh = val,
                    "ssh-workspace" => opts.ssh_workspace = val,
                    "ssh-port" => {
                        opts.ssh_port = Some(crate::remote::parse_port(&val).map_err(|err| {
                            usage_error(stderr, &format!("agent-evolution chat: {err}\n"))
                        })?)
                    }
                    "ssh-identity" => opts.ssh_identity = val,
                    "goal" => opts.goal = val,
                    "max-rounds" => opts.max_rounds = val,
                    "max-steps" => opts.max_steps = val,
                    "daemon" => opts.daemon = val,
                    "quote" => opts.quote = val,
                    _ => unreachable!(),
                }
            }
            "no-tools" => opts.no_tools = true,
            "ssh-fs" => opts.ssh_fs = true,
            "ssh-sandbox" => opts.ssh_sandbox = true,
            "json" => opts.json = true,
            "no-compact" => opts.no_compact = true,
            "continue" => opts.continue_latest = true,
            "retry-last" => opts.retry_last = true,
            "cache-friendly" => opts.cache_friendly = true,
            _ => {
                return Err(usage_error(
                    stderr,
                    &format!("agent-evolution chat: unknown flag -{name}\n"),
                ));
            }
        }
        i += 1;
    }
    Ok(opts)
}

pub(super) fn valid_session_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    let first = bytes[0];
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(super) fn new_session_id() -> Result<String> {
    crate::new_session_id()
}

pub(super) fn resolve_model(flag: &str, cfg: &Config) -> std::result::Result<String, i32> {
    let model = if flag.is_empty() {
        cfg.model.trim()
    } else {
        flag.trim()
    };
    if model.is_empty() {
        Err(runtime_error_msg(
            "no model configured: pass --model <name> or set \"model\" in config.json",
        ))
    } else {
        Ok(model.to_string())
    }
}

pub(super) fn runtime_error_msg(message: &str) -> i32 {
    eprintln!("agent-evolution chat: {message}");
    EXIT_FAILURE
}

pub(super) fn load_config() -> std::result::Result<Config, i32> {
    let path = agent_evolution_config::default_path()
        .map_err(|e| runtime_error_msg(&format!("config: {e}")))?;
    let cfg = Config::load(&path).map_err(|e| runtime_error_msg(&format!("config: {e}")))?;
    if let Err(err) = cfg.validate() {
        if !err.message().contains("mcp") {
            return Err(runtime_error_msg(&format!("config: {err}")));
        }
        eprintln!("agent-evolution: {err} (continuing without those servers)");
    }
    crate::adopt_store_policy(&cfg);
    Ok(cfg)
}

pub(super) fn resolve_sandbox(flag: &str, cfg: &Config) -> std::result::Result<SandboxMode, i32> {
    let raw = if flag.is_empty() {
        cfg.sandbox.as_str()
    } else {
        flag
    };
    mode_from_str(raw).ok_or_else(|| {
        usage_error_msg(&format!(
            "invalid --sandbox {raw:?}: use read-only, workspace-write or full-access"
        ))
    })
}

pub(super) fn usage_error_msg(message: &str) -> i32 {
    eprintln!("agent-evolution chat: {message}");
    let _ = std::io::stderr().write_all(CHAT_USAGE.as_bytes());
    EXIT_USAGE
}

pub(super) fn workspace_dir() -> std::result::Result<PathBuf, i32> {
    std::env::current_dir().map_err(|e| runtime_error_msg(&format!("workspace: {e}")))
}

pub(super) fn approval_mode(raw: &str) -> std::result::Result<ApproveMode, i32> {
    match raw {
        "" | "never" => Ok(ApproveMode::Never),
        "always" => Ok(ApproveMode::Always),
        "prompt" => Ok(ApproveMode::Prompt),
        other => Err(usage_error_msg(&format!(
            "invalid --approve {other:?}: use never, always or prompt"
        ))),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ApproveMode {
    Never,
    Always,
    Prompt,
}
