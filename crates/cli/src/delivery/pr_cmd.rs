//! `h-agent pr` — render, and on request publish, a pull-request draft from one
//! session.
//!
//! Without `--publish` this is deliberately a **draft** command: it reads one
//! session log, asks `git` for the workspace changes, and optionally runs the
//! repository's declared verification commands. It does not create a branch, a
//! commit, or a pull request, and it does not talk to GitHub.
//!
//! `--publish` is the explicit write path. It refuses a dirty working tree,
//! optionally refuses to continue when `--verify` failed, pushes the branch at
//! HEAD (creating it first when `--branch` names one), then asks the GitHub REST
//! API to open the pull request. It never commits and never forces a push.
//!
//! The session log is read through the same strict reader as `h-agent trace`;
//! the log is not opened for writing, so a torn tail is reported and ignored
//! rather than repaired. Git is asked for read-only facts with
//! `--no-optional-locks`, so a draft does not refresh the index behind the
//! operator's back.
//!
//! `--verify` is the only flag that starts local processes. Without it the
//! command is read-only; with it the commands are exactly the ones `h
//! verify` would have run, through the same sandbox and danger check.

use std::fmt::Write as _;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use h_agent_core::truncate_utf8;
use h_agent_goal::Goal;
use h_agent_net::{Client, ClientOptions, Url};
use h_agent_sandbox::mode_from_str;
use h_agent_session::{Projection, SessionView, Snapshot};
use h_agent_tool::{truncate, Limits};
use serde::Serialize;
use serde_json::{json, Value};

use crate::{one_line, write_json, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

pub const USAGE: &str = "usage: h-agent pr --session <id> [flags]

Render a pull-request draft from one session log, the workspace diff and, with
--verify, the repository's declared verification commands. The draft is
read-only unless --publish is given: --publish pushes the branch at HEAD and
opens a pull request (GitHub) or merge request (GitLab); it never commits or
force-pushes. --verify is the only flag that starts local processes.

Flags:
  --session <id>    session to describe (required)
  --data-dir <dir>  read sessions from <dir> instead of config.json's dataDir
  --workspace <dir> workspace root (default: the session's recorded workspace)
  --base <ref>      commit-ish to diff against; for --publish, the base branch
                    (required, and it must not be HEAD)
  --title <text>    override the title folded from the session
  --verify          run verify.test, verify.lint and verify.build
  --sandbox <mode>  read-only, workspace-write or full-access (with --verify)
  --ssh <target>    run the verify commands on an OpenSSH host (with --verify;
                    requires --sandbox full-access and --ssh-workspace)
  --ssh-workspace <dir> absolute remote directory for --ssh; must be the same writable tree as --workspace
  --ssh-port <n>    non-default OpenSSH port (with --ssh)
  --ssh-identity <path> identity file passed to OpenSSH as -i (with --ssh)
  --timeout-ms <n>  per-command timeout, 1..600000 (with --verify)
  --diff            include a unified diff excerpt
  --publish         push the branch at HEAD and open a GitHub pull request
  --repo <owner/name>  repository for --publish (default: from the remote URL)
  --remote <name>   git remote to push to (default: origin)
  --branch <name>   branch to create at HEAD and push (default: current branch)
  --api <url>       code-host API base (defaults: https://api.github.com or
                    https://gitlab.com/api/v4)
  --provider <name> github, gitlab or auto (default: auto from remote/API URL)
  --as-draft        create the pull/merge request as a draft
  --token-stdin     read one provider token line from stdin (never argv/env)
  --json            print one JSON object instead of the Markdown draft
  -h, --help        print this message

exit: 0 draft written and, with --publish, the pull request created;
      1 the session, git, verification or publish failed;
      2 usage error
";

const GITHUB_API: &str = "https://api.github.com";
const GITLAB_API: &str = "https://gitlab.com/api/v4";
const API_TIMEOUT: Duration = Duration::from_secs(30);
const API_MAX_BYTES: usize = 1 << 20;
/// GitHub rejects a pull-request body above 65536 bytes. Leave a little room
/// for the JSON envelope and fail before pushing rather than discover it after.
const PR_BODY_BYTES: usize = 65_000;

const STATUS_BYTES: usize = 8_192;
const STAT_BYTES: usize = 8_192;
const DIFF_BYTES: usize = 32_768;
const SESSION_TEXT_CHARS: usize = 240;
const TITLE_CHARS: usize = 120;
const HUMAN_OUTPUT_BYTES: i64 = 4096;
const HUMAN_OUTPUT_LINES: i64 = 80;

#[derive(Debug)]
struct Options {
    session: String,
    data_dir: Option<PathBuf>,
    workspace: Option<String>,
    base: String,
    title: Option<String>,
    verify: bool,
    sandbox: Option<String>,
    ssh: String,
    ssh_workspace: String,
    ssh_port: Option<u16>,
    ssh_identity: String,
    timeout_ms: Option<i64>,
    diff: bool,
    publish: bool,
    repo: Option<String>,
    remote: String,
    branch: Option<String>,
    api: String,
    provider: String,
    as_draft: bool,
    /// Read one provider token line from stdin instead of environment/files.
    token_stdin: bool,
    json: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PrReport {
    title: String,
    session: Option<SessionInfo>,
    git: Option<GitInfo>,
    verify: Option<VerifyInfo>,
    publish: Option<PublishInfo>,
    markdown: String,
    error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionInfo {
    id: String,
    title: String,
    status: String,
    model: String,
    workspace: String,
    turns: u32,
    steps: usize,
    messages: usize,
    tool_calls: usize,
    events: usize,
    first_seq: Option<u64>,
    last_seq: Option<u64>,
    partial_tail: bool,
    archived: bool,
    goal: Option<GoalInfo>,
    request: String,
    outcome: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GoalInfo {
    id: String,
    text: String,
    status: String,
    rounds: u32,
    max_rounds: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GitInfo {
    repo: String,
    branch: String,
    head: String,
    base: String,
    status: String,
    stat: String,
    diff: Option<String>,
    clean: bool,
    changed_files: usize,
    status_truncated: bool,
    stat_truncated: bool,
    diff_truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct VerifyInfo {
    ran: bool,
    sandbox: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote: Option<VerifyRemote>,
    passed: usize,
    total: usize,
    error: Option<String>,
    commands: Vec<VerifyCommand>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct VerifyRemote {
    target: String,
    workspace: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct VerifyCommand {
    kind: String,
    command: String,
    status: String,
    exit_code: Option<i64>,
    code: String,
    duration_ms: i64,
    output: String,
    truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PublishInfo {
    requested: bool,
    attempted: bool,
    pushed: bool,
    provider: String,
    remote: String,
    branch: String,
    repo: String,
    api: String,
    pull_request: Option<PullRequestInfo>,
    error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PullRequestInfo {
    number: u64,
    url: String,
    state: String,
    draft: bool,
    title: String,
}

struct PublishContext {
    provider: String,
    token: String,
    api: String,
    repo: String,
    remote: String,
    remote_url: String,
    branch: String,
    base: String,
}

struct SessionData {
    info: SessionInfo,
}

fn parse(args: &[String], stderr: &mut dyn Write) -> Result<Options, i32> {
    let mut session = String::new();
    let mut data_dir: Option<PathBuf> = None;
    let mut workspace: Option<String> = None;
    let mut base = "HEAD".to_string();
    let mut title: Option<String> = None;
    let mut verify = false;
    let mut sandbox: Option<String> = None;
    let mut ssh = String::new();
    let mut ssh_workspace = String::new();
    let mut ssh_port: Option<u16> = None;
    let mut ssh_identity = String::new();
    let mut timeout_ms: Option<i64> = None;
    let mut diff = false;
    let mut publish = false;
    let mut repo: Option<String> = None;
    let mut remote = "origin".to_string();
    let mut branch: Option<String> = None;
    let mut api = String::new();
    let mut provider = "auto".to_string();
    let mut as_draft = false;
    let mut token_stdin = false;
    let mut publish_only = false;
    let mut json = false;

    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        let Some(raw) = arg.strip_prefix("--") else {
            let _ = writeln!(
                stderr,
                "h-agent pr: unexpected argument {:?}\n\n{USAGE}",
                one_line(arg)
            );
            return Err(EXIT_USAGE);
        };
        let (name, inline) = match raw.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (raw, None),
        };

        match name {
            "verify" | "diff" | "json" | "publish" | "as-draft" | "token-stdin" => {
                if inline.is_some() {
                    let _ = writeln!(stderr, "h-agent pr: --{name} takes no value\n\n{USAGE}");
                    return Err(EXIT_USAGE);
                }
                match name {
                    "verify" => verify = true,
                    "diff" => diff = true,
                    "json" => json = true,
                    "publish" => publish = true,
                    "token-stdin" => {
                        token_stdin = true;
                        publish_only = true;
                    }
                    "as-draft" => {
                        as_draft = true;
                        publish_only = true;
                    }
                    _ => unreachable!(),
                }
            }
            "session" => session = value(name, inline, args, &mut index, stderr)?,
            "data-dir" => {
                data_dir = Some(PathBuf::from(value(
                    name, inline, args, &mut index, stderr,
                )?))
            }
            "workspace" => workspace = Some(value(name, inline, args, &mut index, stderr)?),
            "base" => {
                let raw = value(name, inline, args, &mut index, stderr)?;
                if raw.starts_with('-') {
                    let _ = writeln!(
                        stderr,
                        "h-agent pr: --base must name a ref, not an option\n\n{USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                base = raw;
            }
            "title" => title = Some(value(name, inline, args, &mut index, stderr)?),
            "repo" => {
                let raw = value(name, inline, args, &mut index, stderr)?;
                if !valid_repo(&raw) {
                    let _ = writeln!(
                        stderr,
                        "h-agent pr: --repo must be owner/name, not {:?}\n\n{USAGE}",
                        one_line(&raw)
                    );
                    return Err(EXIT_USAGE);
                }
                repo = Some(raw);
                publish_only = true;
            }
            "remote" => {
                let raw = value(name, inline, args, &mut index, stderr)?;
                if raw.starts_with('-') || raw.chars().any(char::is_whitespace) {
                    let _ = writeln!(
                        stderr,
                        "h-agent pr: --remote must name a git remote, not {:?}\n\n{USAGE}",
                        one_line(&raw)
                    );
                    return Err(EXIT_USAGE);
                }
                remote = raw;
                publish_only = true;
            }
            "branch" => {
                let raw = value(name, inline, args, &mut index, stderr)?;
                if raw.starts_with('-') || raw == "HEAD" {
                    let _ = writeln!(
                        stderr,
                        "h-agent pr: --branch must name a branch, not {:?}\n\n{USAGE}",
                        one_line(&raw)
                    );
                    return Err(EXIT_USAGE);
                }
                branch = Some(raw);
                publish_only = true;
            }
            "api" => {
                let raw = value(name, inline, args, &mut index, stderr)?;
                api = normalize_api(&raw).map_err(|message| {
                    let _ = writeln!(stderr, "h-agent pr: --api {message}\n\n{USAGE}");
                    EXIT_USAGE
                })?;
                publish_only = true;
            }
            "provider" => {
                let raw = value(name, inline, args, &mut index, stderr)?;
                let normalized = raw.trim().to_ascii_lowercase();
                if !matches!(normalized.as_str(), "github" | "gitlab" | "auto") {
                    let _ = writeln!(
                        stderr,
                        "h-agent pr: --provider must be github, gitlab or auto, not {:?}\n\n{USAGE}",
                        one_line(&raw)
                    );
                    return Err(EXIT_USAGE);
                }
                provider = normalized;
                publish_only = true;
            }
            "sandbox" => {
                let raw = value(name, inline, args, &mut index, stderr)?;
                if mode_from_str(&raw).is_none() {
                    let _ = writeln!(
                        stderr,
                        "h-agent pr: --sandbox must be read-only, workspace-write or full-access, not {:?}\n\n{USAGE}",
                        one_line(&raw)
                    );
                    return Err(EXIT_USAGE);
                }
                sandbox = Some(raw);
            }
            "ssh" => ssh = value(name, inline, args, &mut index, stderr)?,
            "ssh-workspace" => ssh_workspace = value(name, inline, args, &mut index, stderr)?,
            "ssh-identity" => ssh_identity = value(name, inline, args, &mut index, stderr)?,
            "ssh-port" => {
                let raw = value(name, inline, args, &mut index, stderr)?;
                ssh_port = Some(crate::remote::parse_port(&raw).map_err(|err| {
                    let _ = writeln!(stderr, "h-agent pr: {err}\n\n{USAGE}");
                    EXIT_USAGE
                })?);
            }
            "timeout-ms" => {
                let raw = value(name, inline, args, &mut index, stderr)?;
                let parsed: i64 = raw.parse().map_err(|_| {
                    let _ = writeln!(
                        stderr,
                        "h-agent pr: --timeout-ms must be an integer, not {:?}\n\n{USAGE}",
                        one_line(&raw)
                    );
                    EXIT_USAGE
                })?;
                if !(1..=600_000).contains(&parsed) {
                    let _ = writeln!(
                        stderr,
                        "h-agent pr: --timeout-ms must be 1..600000, not {parsed}\n\n{USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                timeout_ms = Some(parsed);
            }
            "help" => {
                let _ = writeln!(stderr, "h-agent pr: use --help for usage");
                return Err(EXIT_USAGE);
            }
            other => {
                let _ = writeln!(stderr, "h-agent pr: unknown flag --{other}\n\n{USAGE}");
                return Err(EXIT_USAGE);
            }
        }
    }

    if session.is_empty() {
        let _ = writeln!(stderr, "h-agent pr: --session is required\n\n{USAGE}");
        return Err(EXIT_USAGE);
    }
    if session == "." || session == ".." || session.contains('/') || session.contains('\\') {
        let _ = writeln!(
            stderr,
            "h-agent pr: invalid session id {:?}\n\n{USAGE}",
            one_line(&session)
        );
        return Err(EXIT_USAGE);
    }
    if publish_only && !publish {
        let _ = writeln!(
            stderr,
            "h-agent pr: --repo, --remote, --branch, --api, --token-stdin and --as-draft require --publish\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    }
    let ssh_given = !ssh.trim().is_empty()
        || !ssh_workspace.trim().is_empty()
        || ssh_port.is_some()
        || !ssh_identity.trim().is_empty();
    if ssh_given && !verify {
        let _ = writeln!(
            stderr,
            "h-agent pr: --ssh, --ssh-workspace, --ssh-port and --ssh-identity only apply with --verify\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    }
    if ssh.trim().is_empty() != ssh_workspace.trim().is_empty() {
        let _ = writeln!(
            stderr,
            "h-agent pr: --ssh and --ssh-workspace must be given together\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    }
    if (ssh_port.is_some() || !ssh_identity.trim().is_empty()) && ssh.trim().is_empty() {
        let _ = writeln!(
            stderr,
            "h-agent pr: --ssh-port and --ssh-identity require --ssh and --ssh-workspace\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    }
    if publish && base == "HEAD" {
        let _ = writeln!(
            stderr,
            "h-agent pr: --publish requires --base <branch>; HEAD is the current commit, not a base branch\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    }

    Ok(Options {
        session,
        data_dir,
        workspace,
        base,
        title,
        verify,
        sandbox,
        ssh,
        ssh_workspace,
        ssh_port,
        ssh_identity,
        timeout_ms,
        diff,
        publish,
        repo,
        remote,
        branch,
        api,
        provider,
        as_draft,
        token_stdin,
        json,
    })
}

fn normalize_api(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("needs a URL".to_string());
    }
    if trimmed.contains('#') {
        return Err("must not carry a fragment".to_string());
    }
    let without_slash = trimmed.trim_end_matches('/');
    let parsed = Url::parse(without_slash).map_err(|err| one_line(err.message()))?;
    if parsed.scheme != "https" && !loopback_host(&parsed.host) {
        return Err(format!(
            "must use https unless the host is loopback, not {:?}",
            parsed.scheme
        ));
    }
    if parsed.path.contains('?') {
        return Err("must not carry a query".to_string());
    }
    Ok(without_slash.to_string())
}

fn loopback_host(host: &str) -> bool {
    host == "127.0.0.1" || host == "localhost" || host == "[::1]"
}

fn valid_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return false;
    }
    let safe = |part: &str| {
        !part.contains("..")
            && part
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    };
    safe(owner) && safe(name)
}

fn value(
    name: &str,
    inline: Option<&str>,
    args: &[String],
    index: &mut usize,
    stderr: &mut dyn Write,
) -> Result<String, i32> {
    crate::flags::non_empty_value("h-agent pr", USAGE, name, inline, args, index, stderr)
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let options = match parse(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };

    let data_dir = match &options.data_dir {
        Some(dir) => dir.clone(),
        None => match crate::default_data_dir() {
            Ok(dir) => dir,
            Err(err) => {
                return fail(
                    &options,
                    None,
                    format!("read config: {}", one_line(err.message())),
                    stdout,
                    stderr,
                )
            }
        },
    };
    let path = data_dir
        .join("sessions")
        .join(format!("{}.jsonl", options.session));
    if !path.is_file() {
        return fail(
            &options,
            None,
            format!("no such session log: {}", path.display()),
            stdout,
            stderr,
        );
    }
    let data = match read_session(&path, &options.session) {
        Ok(data) => data,
        Err(message) => return fail(&options, None, message, stdout, stderr),
    };

    let workspace = match resolve_workspace(options.workspace.as_deref(), &data.info.workspace) {
        Ok(workspace) => workspace,
        Err(message) => {
            return fail(
                &options,
                Some(data.info),
                format!("workspace: {message}"),
                stdout,
                stderr,
            )
        }
    };

    let git = match collect_git(&workspace, &options.base, options.diff) {
        Ok(git) => git,
        Err(message) => {
            return fail(
                &options,
                Some(data.info),
                format!("git: {message}"),
                stdout,
                stderr,
            )
        }
    };

    let verify = if options.verify {
        match run_verify(
            &workspace,
            options.sandbox.as_deref(),
            options.timeout_ms,
            &options.ssh,
            &options.ssh_workspace,
            options.ssh_port,
            &options.ssh_identity,
        ) {
            Ok((verify, code)) => {
                if code == EXIT_USAGE {
                    return fail(
                        &options,
                        Some(data.info),
                        "verify rejected the arguments".to_string(),
                        stdout,
                        stderr,
                    );
                }
                Some(verify)
            }
            Err(message) => {
                return fail(
                    &options,
                    Some(data.info),
                    format!("verify: {message}"),
                    stdout,
                    stderr,
                )
            }
        }
    } else {
        None
    };

    let title = choose_title(options.title.as_deref(), &data.info);
    let markdown = render_markdown(&title, &data.info, &git, verify.as_ref(), options.publish);
    let verify_failed = verify
        .as_ref()
        .map(|report| report.error.is_some() || report.passed != report.total)
        .unwrap_or(false);
    let mut publish = if options.publish {
        Some(initial_publish(&options, &git))
    } else {
        None
    };
    let mut publish_failed = false;
    if let Some(info) = publish.as_mut() {
        if verify_failed {
            info.error =
                Some("verification did not pass; nothing was pushed or created".to_string());
            publish_failed = true;
        } else {
            publish_attempt(&options, &git, &title, &markdown, info);
            publish_failed = info.error.is_some();
        }
    }
    let report = PrReport {
        title: title.clone(),
        session: Some(data.info),
        git: Some(git),
        verify,
        publish,
        markdown,
        error: None,
    };
    let failed = verify_failed || publish_failed;

    record_report(&options, &report, stderr);

    if options.json {
        let write = write_json(stdout, stderr, "pr", &report);
        return if write == EXIT_OK {
            if failed {
                EXIT_FAILURE
            } else {
                EXIT_OK
            }
        } else {
            write
        };
    }
    let _ = stdout.write_all(report.markdown.as_bytes());
    if let Some(info) = report.publish.as_ref() {
        if let Some(pull) = info.pull_request.as_ref() {
            let _ = writeln!(
                stderr,
                "h-agent pr: published #{} {}",
                pull.number, pull.url
            );
        }
        if let Some(error) = info.error.as_deref() {
            let _ = writeln!(stderr, "h-agent pr: publish: {error}");
        }
    }
    if failed {
        EXIT_FAILURE
    } else {
        EXIT_OK
    }
}

fn record_report(options: &Options, report: &PrReport, stderr: &mut dyn Write) {
    let dir = match &options.data_dir {
        Some(dir) => dir.clone(),
        None => match crate::default_data_dir() {
            Ok(dir) => dir,
            Err(error) => {
                let _ = writeln!(
                    stderr,
                    "h-agent pr: report not recorded: {}",
                    one_line(error.message())
                );
                return;
            }
        },
    };
    if let Err(error) = crate::delivery::record(&dir, &options.session, "pr", report) {
        let _ = writeln!(stderr, "h-agent pr: report not recorded: {error}");
    }
}

fn fail(
    options: &Options,
    session: Option<SessionInfo>,
    message: String,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let title = session
        .as_ref()
        .map(|session| session.title.clone())
        .unwrap_or_default();
    let report = PrReport {
        title,
        session,
        git: None,
        verify: None,
        publish: None,
        markdown: String::new(),
        error: Some(message.clone()),
    };
    record_report(options, &report, stderr);
    if options.json {
        let write = write_json(stdout, stderr, "pr", &report);
        return if write == EXIT_OK {
            EXIT_FAILURE
        } else {
            write
        };
    }
    let _ = writeln!(stderr, "h-agent pr: {message}");
    EXIT_FAILURE
}

fn initial_publish(options: &Options, git: &GitInfo) -> PublishInfo {
    let detected_provider = if options.provider == "auto" {
        if options.api.is_empty() {
            "auto"
        } else {
            options.provider.as_str()
        }
    } else {
        options.provider.as_str()
    };
    PublishInfo {
        requested: true,
        attempted: false,
        pushed: false,
        provider: detected_provider.to_string(),
        remote: options.remote.clone(),
        branch: options.branch.clone().unwrap_or_else(|| git.branch.clone()),
        repo: options.repo.clone().unwrap_or_default(),
        api: options.api.clone(),
        pull_request: None,
        error: None,
    }
}

fn publish_attempt(
    options: &Options,
    git: &GitInfo,
    title: &str,
    markdown: &str,
    info: &mut PublishInfo,
) {
    let context = match prepare_context(options, git) {
        Ok(context) => context,
        Err(message) => {
            info.error = Some(message);
            return;
        }
    };
    info.repo = context.repo.clone();
    info.branch = context.branch.clone();
    info.api = context.api.clone();
    info.provider = context.provider.clone();
    info.remote = context.remote.clone();

    if markdown.len() > PR_BODY_BYTES {
        info.error = Some(format!(
            "pull request body is {} bytes; the code host caps it near 65536 (try without --diff or with shorter verification output)",
            markdown.len()
        ));
        return;
    }

    info.attempted = true;
    let head = match run_git(Path::new(&git.repo), &["rev-parse", "HEAD"]) {
        Ok(head) => head.trim().to_string(),
        Err(message) => {
            info.error = Some(message);
            return;
        }
    };
    if let Err(message) = ensure_branch(Path::new(&git.repo), &context.branch, &head) {
        info.error = Some(message);
        return;
    }
    if let Err(message) = push_branch(
        Path::new(&git.repo),
        &context.remote,
        &context.branch,
        &context.token,
        &context.remote_url,
        &context.provider,
    ) {
        info.error = Some(message);
        return;
    }
    info.pushed = true;
    match create_pull(&context, title, markdown, options.as_draft) {
        Ok(pull) => info.pull_request = Some(pull),
        Err(message) => info.error = Some(message),
    }
}

fn prepare_context(options: &Options, git: &GitInfo) -> Result<PublishContext, String> {
    if !git.clean {
        return Err(
            "working tree is not clean; commit or stash before --publish (h-agent pr never commits)"
                .to_string(),
        );
    }
    if options.base == "HEAD" {
        return Err("--publish requires --base <branch>".to_string());
    }
    let repo = Path::new(&git.repo);
    check_branch(repo, &options.base)?;

    let remote = options.remote.trim();
    if remote.is_empty() || remote.starts_with('-') || remote.chars().any(char::is_whitespace) {
        return Err("--remote must name a git remote".to_string());
    }
    let remote_url = run_git(repo, &["remote", "get-url", remote])?;
    let repo_slug = match &options.repo {
        Some(repo) => {
            if !valid_repo(repo) {
                return Err(format!("invalid --repo {:?}", one_line(repo)));
            }
            repo.clone()
        }
        None => repo_from_remote(remote_url.trim()).ok_or_else(|| {
            format!(
                "cannot derive owner/name from remote {:?}; pass --repo <owner/name>",
                one_line(&redact_remote_url(remote_url.trim()))
            )
        })?,
    };

    let provider = resolve_provider(&options.provider, remote_url.trim(), &options.api)?;
    let api = if options.api.trim().is_empty() {
        if provider == "gitlab" {
            GITLAB_API.to_string()
        } else {
            GITHUB_API.to_string()
        }
    } else {
        normalize_api(&options.api)?
    };
    let token = if provider == "gitlab" {
        gitlab_token(options.token_stdin)?
    } else {
        github_token(options.token_stdin)?
    };

    let branch = match &options.branch {
        Some(branch) => branch.clone(),
        None => {
            let current = run_git(repo, &["rev-parse", "--abbrev-ref", "HEAD"])?;
            let current = current.trim();
            if current == "HEAD" {
                return Err("detached HEAD; pass --branch <name>".to_string());
            }
            current.to_string()
        }
    };
    check_branch(repo, &branch)?;
    if branch == options.base {
        return Err(format!(
            "head branch {:?} is also the base; a pull request needs a different head",
            one_line(&branch)
        ));
    }

    Ok(PublishContext {
        provider,
        token,
        api,
        repo: repo_slug,
        remote: remote.to_string(),
        remote_url: remote_url.trim().to_string(),
        branch,
        base: options.base.clone(),
    })
}

fn check_branch(repo: &Path, branch: &str) -> Result<(), String> {
    if branch.is_empty() {
        return Err("branch name is empty".to_string());
    }
    run_git(repo, &["check-ref-format", "--branch", branch])?;
    Ok(())
}

fn branch_head(repo: &Path, branch: &str) -> Result<Option<String>, String> {
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .args(["show-ref", "--verify", "--quiet"])
        .arg(format!("refs/heads/{branch}"))
        .current_dir(repo)
        .output()
        .map_err(|err| format!("git: {err}"))?;
    if output.status.success() {
        let commit = run_git(repo, &["rev-parse", &format!("refs/heads/{branch}")])?;
        return Ok(Some(commit.trim().to_string()));
    }
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if stderr.is_empty() {
        Err(format!("git show-ref failed for {:?}", one_line(branch)))
    } else {
        Err(clip_chars(&one_line(stderr), SESSION_TEXT_CHARS))
    }
}

fn ensure_branch(repo: &Path, branch: &str, head: &str) -> Result<(), String> {
    if let Some(existing) = branch_head(repo, branch)? {
        if existing != head {
            return Err(format!(
                "branch {:?} already exists at {}, not HEAD {}; check it out or choose another name",
                one_line(branch),
                &existing[..existing.len().min(12)],
                &head[..head.len().min(12)]
            ));
        }
        return Ok(());
    }
    run_git(repo, &["branch", branch])?;
    Ok(())
}

fn push_branch(
    repo: &Path,
    remote: &str,
    branch: &str,
    token: &str,
    remote_url: &str,
    provider: &str,
) -> Result<(), String> {
    let auth_key = http_auth_key(remote_url);
    let mut command = Command::new("git");
    command
        .arg("--no-optional-locks")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(repo);
    if auth_key.is_some() {
        command.args(["-c", "credential.helper="]);
    }
    command.args(["push", "--porcelain", "--set-upstream", remote, branch]);
    if let Some(key) = auth_key {
        // Use the same token for an HTTPS push. Git reads this as an extra
        // header, so the token never enters argv. Disabling the credential
        // helper keeps a stale stored credential from taking over.
        let username = if provider == "gitlab" {
            "oauth2"
        } else {
            "x-access-token"
        };
        let value = format!(
            "Authorization: Basic {}",
            base64_encode(format!("{username}:{token}").as_bytes())
        );
        command
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", key)
            .env("GIT_CONFIG_VALUE_0", value);
    }
    let output = command.output().map_err(|err| format!("git: {err}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let diagnostic = if !stderr.trim().is_empty() {
        stderr.trim()
    } else {
        stdout.trim()
    };
    if diagnostic.is_empty() {
        Err(format!("git push --set-upstream {remote} {branch} failed"))
    } else {
        Err(clip_chars(&one_line(diagnostic), SESSION_TEXT_CHARS))
    }
}

/// The git config key that scopes an extra header to the remote's HTTP host.
/// SSH and local remotes need no header, and never see the token.
fn http_auth_key(remote: &str) -> Option<String> {
    let (scheme, rest) = remote
        .strip_prefix("https://")
        .map(|rest| ("https", rest))
        .or_else(|| remote.strip_prefix("http://").map(|rest| ("http", rest)))?;
    let authority = rest.split('/').next()?.trim();
    let host = authority.rsplit('@').next()?.trim();
    if host.is_empty() {
        return None;
    }
    Some(format!("http.{scheme}://{host}/.extraheader"))
}

fn base64_encode(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        out.push(ALPHABET[(a >> 2) as usize] as char);
        out.push(ALPHABET[(((a & 0b11) << 4) | (b >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(((b & 0b1111) << 2) | (c >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(c & 0b111111) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn resolve_provider(raw: &str, remote_url: &str, api: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "github" => Ok("github".to_string()),
        "gitlab" => Ok("gitlab".to_string()),
        "auto" | "" => {
            let remote = remote_url.to_ascii_lowercase();
            let api = api.to_ascii_lowercase();
            if remote.contains("gitlab") || api.contains("gitlab") {
                Ok("gitlab".to_string())
            } else {
                Ok("github".to_string())
            }
        }
        other => Err(format!(
            "unsupported code host provider {other:?}; use github or gitlab"
        )),
    }
}

fn gitlab_project_id(repo: &str) -> String {
    repo.replace('/', "%2F")
}

fn create_pull(
    context: &PublishContext,
    title: &str,
    markdown: &str,
    as_draft: bool,
) -> Result<PullRequestInfo, String> {
    if context.provider == "gitlab" {
        create_gitlab_merge_request(context, title, markdown, as_draft)
    } else {
        create_github_pull(context, title, markdown, as_draft)
    }
}

fn create_gitlab_merge_request(
    context: &PublishContext,
    title: &str,
    markdown: &str,
    as_draft: bool,
) -> Result<PullRequestInfo, String> {
    let endpoint = format!(
        "{}/projects/{}/merge_requests",
        context.api.trim_end_matches('/'),
        gitlab_project_id(&context.repo)
    );
    if markdown.len() > PR_BODY_BYTES {
        return Err(format!(
            "merge request body is {} bytes; the cap is 65000 (try without --diff or with shorter verification output)",
            markdown.len()
        ));
    }
    let effective_title = if as_draft {
        format!("Draft: {title}")
    } else {
        title.to_string()
    };
    let payload = serde_json::to_vec(&json!({
        "source_branch": context.branch,
        "target_branch": context.base,
        "title": effective_title,
        "description": markdown,
    }))
    .map_err(|err| format!("encode GitLab request: {err}"))?;
    let client = Client::new(ClientOptions {
        timeout: API_TIMEOUT,
        max_bytes: API_MAX_BYTES,
        ..Default::default()
    })
    .map_err(|err| format!("GitLab client: {}", one_line(err.message())))?;
    let headers = vec![("PRIVATE-TOKEN".to_string(), context.token.clone())];
    let response = client
        .post_json_with_headers(&endpoint, &headers, &payload)
        .map_err(|err| format!("GitLab API: {}", one_line(err.message())))?;
    if !response.is_success() {
        return Err(gitlab_error(&response));
    }
    let value: Value = serde_json::from_slice(&response.body)
        .map_err(|err| format!("GitLab API returned invalid JSON: {err}"))?;
    let number = value
        .get("iid")
        .and_then(Value::as_u64)
        .or_else(|| value.get("id").and_then(Value::as_u64))
        .ok_or_else(|| "GitLab API response has no merge request iid".to_string())?;
    let url = value
        .get("web_url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| "GitLab API response has no web_url".to_string())?
        .to_string();
    let state = match value
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("opened")
    {
        "opened" => "open",
        other => other,
    };
    Ok(PullRequestInfo {
        number,
        url,
        state: state.to_string(),
        draft: as_draft,
        title: value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(&effective_title)
            .to_string(),
    })
}

fn create_github_pull(
    context: &PublishContext,
    title: &str,
    markdown: &str,
    as_draft: bool,
) -> Result<PullRequestInfo, String> {
    let endpoint = format!("{}/repos/{}/pulls", context.api, context.repo);
    if markdown.len() > PR_BODY_BYTES {
        return Err(format!(
            "pull request body is {} bytes; GitHub caps it at 65536 (try without --diff or with shorter verification output)",
            markdown.len()
        ));
    }
    let payload = serde_json::to_vec(&json!({
        "title": title,
        "head": context.branch,
        "base": context.base,
        "body": markdown,
        "draft": as_draft,
    }))
    .map_err(|err| format!("encode GitHub request: {err}"))?;
    let client = Client::new(ClientOptions {
        timeout: API_TIMEOUT,
        max_bytes: API_MAX_BYTES,
        ..Default::default()
    })
    .map_err(|err| format!("GitHub client: {}", one_line(err.message())))?;
    let headers = vec![
        (
            "Authorization".to_string(),
            format!("Bearer {}", context.token),
        ),
        (
            "Accept".to_string(),
            "application/vnd.github+json".to_string(),
        ),
        ("X-GitHub-Api-Version".to_string(), "2022-11-28".to_string()),
    ];
    let response = client
        .post_json_with_headers(&endpoint, &headers, &payload)
        .map_err(|err| format!("GitHub API: {}", one_line(err.message())))?;
    if !response.is_success() {
        return Err(github_error(&response));
    }
    let value: Value = serde_json::from_slice(&response.body)
        .map_err(|err| format!("GitHub API returned invalid JSON: {err}"))?;
    let number = value
        .get("number")
        .and_then(Value::as_u64)
        .ok_or_else(|| "GitHub API response has no pull request number".to_string())?;
    let url = value
        .get("html_url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| "GitHub API response has no html_url".to_string())?
        .to_string();
    Ok(PullRequestInfo {
        number,
        url,
        state: value
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("open")
            .to_string(),
        draft: value.get("draft").and_then(Value::as_bool).unwrap_or(false),
        title: value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(title)
            .to_string(),
    })
}

fn gitlab_error(response: &h_agent_net::Response) -> String {
    let body = response.text();
    let message = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| {
            for key in ["message", "error", "error_description"] {
                if let Some(text) = value.get(key).and_then(Value::as_str) {
                    let text = text.trim();
                    if !text.is_empty() {
                        return Some(text.to_string());
                    }
                }
            }
            value
                .get("message")
                .and_then(Value::as_object)
                .map(|fields| {
                    fields
                        .iter()
                        .map(|(key, value)| format!("{key}: {value}"))
                        .collect::<Vec<_>>()
                        .join("; ")
                })
        })
        .unwrap_or_else(|| clip_chars(&one_line(&body), SESSION_TEXT_CHARS));
    if message.is_empty() {
        response.error_summary()
    } else {
        format!("{}: {message}", response.error_summary())
    }
}

fn gitlab_token(from_stdin: bool) -> Result<String, String> {
    if from_stdin {
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line)
            .map_err(|err| format!("read the GitLab token from stdin: {err}"))?;
        let token = line.trim();
        if token.is_empty() {
            return Err("--token-stdin received an empty token".to_string());
        }
        return Ok(token.to_string());
    }
    for name in ["GITLAB_TOKEN", "GL_TOKEN"] {
        let Ok(value) = std::env::var(name) else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if value.contains(['\r', '\n']) {
            return Err(format!("{name} contains a line break"));
        }
        return Ok(value.to_string());
    }
    if let Ok(path) = std::env::var("H_AGENT_CREDENTIALS") {
        let path = PathBuf::from(path);
        let text = fs::read_to_string(&path)
            .map_err(|err| format!("read credentials {}: {err}", path.display()))?;
        for line in text.lines() {
            let line = line.trim();
            for key in ["GITLAB_TOKEN:", "GL_TOKEN:"] {
                let Some(rest) = line.strip_prefix(key) else {
                    continue;
                };
                let token = rest.trim().trim_matches('"').trim_matches('\'');
                if token.is_empty() {
                    continue;
                }
                if token.contains(['\r', '\n']) {
                    return Err(format!("{} contains a line break", path.display()));
                }
                return Ok(token.to_string());
            }
        }
        return Err(format!("no GitLab token in {}", path.display()));
    }
    Err(
        "no GitLab token; set GITLAB_TOKEN or GL_TOKEN, pass --token-stdin, or point H_AGENT_CREDENTIALS at a credentials file"
            .to_string(),
    )
}

fn github_error(response: &h_agent_net::Response) -> String {
    let body = response.text();
    let message = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|message| !message.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| clip_chars(&one_line(&body), SESSION_TEXT_CHARS));
    if message.is_empty() {
        response.error_summary()
    } else {
        format!("{}: {message}", response.error_summary())
    }
}

fn stored_github_token() -> Result<String, String> {
    match crate::github_credential::load() {
        Ok(Some(token)) => crate::github_credential::validate(&token).map(str::to_string),
        Ok(None) => Err(
            "no GitHub token; run `h-agent github save --token-stdin`, set GITHUB_PAT, GITHUB_TOKEN or GH_TOKEN, or point H_AGENT_CREDENTIALS at a credentials file"
                .to_string(),
        ),
        Err(error) => Err(error),
    }
}

fn github_token(from_stdin: bool) -> Result<String, String> {
    if from_stdin {
        // One line, then EOF. The token never appears in argv or the environment,
        // which is the point: a process listing is readable by every same-user
        // process on this machine.
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line)
            .map_err(|err| format!("read the GitHub token from stdin: {err}"))?;
        let token = line.trim();
        if token.is_empty() {
            return Err("--token-stdin received an empty token".to_string());
        }
        return Ok(token.to_string());
    }
    for name in ["GITHUB_PAT", "GITHUB_TOKEN", "GH_TOKEN"] {
        let Ok(value) = std::env::var(name) else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if value.contains(['\r', '\n']) {
            return Err(format!("{name} contains a line break"));
        }
        return Ok(value.to_string());
    }
    let Ok(path) = std::env::var("H_AGENT_CREDENTIALS") else {
        // Last resort: the one token saved in the OS credential store. An
        // explicit environment variable or credentials file still wins, so a
        // script that sets a token for one run is not silently overridden.
        return stored_github_token();
    };
    let path = PathBuf::from(path);
    let text = fs::read_to_string(&path)
        .map_err(|err| format!("read credentials {}: {err}", path.display()))?;
    for line in text.lines() {
        let line = line.trim();
        for key in ["GITHUB_PAT:", "GITHUB_TOKEN:", "GH_TOKEN:"] {
            let Some(rest) = line.strip_prefix(key) else {
                continue;
            };
            let token = rest.trim().trim_matches('"').trim_matches('\'');
            if token.is_empty() {
                continue;
            }
            if token.contains(['\r', '\n']) {
                return Err(format!("{} contains a line break", path.display()));
            }
            return Ok(token.to_string());
        }
    }
    stored_github_token().map_err(|error| format!("no GitHub token in {}; {error}", path.display()))
}

/// Drop `user:password@` from a URL before putting it in an error message.
/// A remote can legitimately carry a token in its userinfo; the operator needs
/// the host and path to fix `--repo`, not the credential that was rejected.
fn redact_remote_url(remote: &str) -> String {
    let remote = remote.trim();
    let Some((scheme, after_scheme)) = remote.split_once("://") else {
        return remote.to_string();
    };
    let authority_end = after_scheme.find('/').unwrap_or(after_scheme.len());
    let Some(at) = after_scheme[..authority_end].rfind('@') else {
        return remote.to_string();
    };
    format!("{scheme}://{}", &after_scheme[at + 1..])
}

fn repo_from_remote(remote: &str) -> Option<String> {
    let mut rest = remote.trim();
    if let Some((_, after_scheme)) = rest.split_once("://") {
        rest = after_scheme;
        rest = rest.split_once('/').map(|(_, path)| path)?;
    } else if rest.contains('@') {
        rest = rest.split_once(':').map(|(_, path)| path)?;
    }
    let path = rest.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    if parts.len() < 2 {
        return None;
    }
    let repo = format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1]);
    valid_repo(&repo).then_some(repo)
}

fn read_session(path: &Path, expected_session: &str) -> Result<SessionData, String> {
    let mut stream = crate::tracecmd::RecordStream::open(path, expected_session)?;
    let mut projection = Projection::new();
    let mut goal = h_agent_goal::GoalFold::new();
    let mut count = 0usize;
    let mut first_seq = None;
    let mut last_seq = None;
    let mut first_ts = 0i64;
    let mut last_ts = 0i64;
    let mut archived = false;
    while let Some(event) = stream.next()? {
        if count == 0 {
            first_seq = Some(event.seq);
            first_ts = event.ts;
        }
        last_seq = Some(event.seq);
        last_ts = event.ts;
        count += 1;
        archived |= event.typ == h_agent_core::EventType::SESSION_ARCHIVED.as_str();
        projection
            .apply(&event)
            .map_err(|err| one_line(err.message()))?;
        goal.push(&event);
    }
    if count == 0 {
        return Err(format!(
            "session {expected_session} has an empty log; nothing to describe"
        ));
    }
    let partial_tail = stream.partial_tail();
    let snapshot = projection.snapshot();
    let view = SessionView::from_snapshot(&snapshot, first_ts, last_ts, archived);
    let goal = goal.finish().map(goal_info);
    let request = first_user_text(&snapshot);
    let outcome = last_assistant_text(&snapshot);
    let mut title = view.title.trim().to_string();
    if title.is_empty() {
        if let Some(goal) = &goal {
            title = clip_chars(&goal.text, TITLE_CHARS);
        }
    }
    if title.is_empty() {
        title = format!("H session {expected_session}");
    }

    let info = SessionInfo {
        id: expected_session.to_string(),
        title,
        status: view.status,
        model: snapshot.model.clone(),
        workspace: snapshot.cwd.clone(),
        turns: view.turns,
        steps: snapshot.counters.steps,
        messages: snapshot.counters.messages,
        tool_calls: snapshot.counters.tool_calls,
        events: count,
        first_seq,
        last_seq,
        partial_tail,
        archived,
        goal,
        request,
        outcome,
    };
    Ok(SessionData { info })
}

fn goal_info(goal: Goal) -> GoalInfo {
    GoalInfo {
        id: goal.id,
        text: goal.text,
        status: goal.status.as_str().to_string(),
        rounds: goal.rounds,
        max_rounds: goal.max_rounds,
    }
}

fn first_user_text(snapshot: &Snapshot) -> String {
    snapshot
        .messages
        .iter()
        .find(|message| message.kind == h_agent_session::projection::MESSAGE_USER)
        .map(|message| clip_chars(&message.text, SESSION_TEXT_CHARS))
        .unwrap_or_default()
}

fn last_assistant_text(snapshot: &Snapshot) -> String {
    snapshot
        .messages
        .iter()
        .rev()
        .find(|message| {
            message.kind == h_agent_session::projection::MESSAGE_ASSISTANT
                && !message.text.trim().is_empty()
        })
        .map(|message| clip_chars(&message.text, SESSION_TEXT_CHARS))
        .unwrap_or_default()
}

fn choose_title(override_title: Option<&str>, session: &SessionInfo) -> String {
    if let Some(title) = override_title
        .map(str::trim)
        .filter(|title| !title.is_empty())
    {
        return clip_chars(&one_line(title), TITLE_CHARS);
    }
    if !session.title.trim().is_empty() {
        return clip_chars(&one_line(&session.title), TITLE_CHARS);
    }
    format!("H session {}", session.id)
}

fn resolve_workspace(raw: Option<&str>, session_workspace: &str) -> Result<String, String> {
    let candidate = if let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) {
        PathBuf::from(raw)
    } else if !session_workspace.trim().is_empty() {
        PathBuf::from(session_workspace.trim())
    } else {
        std::env::current_dir().map_err(|err| format!("current directory: {err}"))?
    };
    let metadata =
        fs::metadata(&candidate).map_err(|err| format!("{}: {err}", candidate.display()))?;
    if !metadata.is_dir() {
        return Err(format!("{} is not a directory", candidate.display()));
    }
    let canonical =
        fs::canonicalize(&candidate).map_err(|err| format!("{}: {err}", candidate.display()))?;
    Ok(display_path(&canonical))
}

fn display_path(path: &Path) -> String {
    let display = path.to_string_lossy();
    let display = display.strip_prefix(r"\\?\").unwrap_or(&display);
    if cfg!(windows) {
        display.replace('/', "\\")
    } else {
        display.to_string()
    }
}

fn collect_git(workspace: &str, base: &str, include_diff: bool) -> Result<GitInfo, String> {
    let top = run_git(Path::new(workspace), &["rev-parse", "--show-toplevel"])?;
    let repo = PathBuf::from(top.trim());
    if !repo.is_dir() {
        return Err(format!(
            "git returned a non-directory root: {}",
            repo.display()
        ));
    }
    run_git(
        &repo,
        &["rev-parse", "--verify", &format!("{base}^{{commit}}")],
    )?;

    let branch = run_git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    let head = run_git(&repo, &["rev-parse", "--short", "HEAD"])?;
    let status_raw = run_git(
        &repo,
        &["status", "--porcelain=v1", "--untracked-files=all"],
    )?;
    let stat_raw = run_git(
        &repo,
        &[
            "diff",
            "--stat",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            base,
        ],
    )?;
    let (status, status_truncated) = cap_text(&status_raw, STATUS_BYTES);
    let (stat, stat_truncated) = cap_text(&stat_raw, STAT_BYTES);
    let (diff, diff_truncated) = if include_diff {
        let raw = run_git(
            &repo,
            &["diff", "--no-ext-diff", "--no-textconv", "--no-color", base],
        )?;
        let (text, truncated) = cap_text(&raw, DIFF_BYTES);
        (Some(text), truncated)
    } else {
        (None, false)
    };
    let changed_files = status_raw
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count();
    let repo_display = fs::canonicalize(&repo).unwrap_or_else(|_| repo.clone());
    Ok(GitInfo {
        repo: display_path(&repo_display),
        branch: branch.trim().to_string(),
        head: head.trim().to_string(),
        base: base.to_string(),
        clean: status_raw.trim().is_empty(),
        status,
        stat,
        diff,
        changed_files,
        status_truncated,
        stat_truncated,
        diff_truncated,
    })
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .current_dir(cwd)
        .output()
        .map_err(|err| format!("git: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        if stderr.is_empty() {
            return Err(format!("git {} failed", args.join(" ")));
        }
        return Err(clip_chars(&one_line(stderr), 240));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_verify(
    workspace: &str,
    sandbox: Option<&str>,
    timeout_ms: Option<i64>,
    ssh: &str,
    ssh_workspace: &str,
    ssh_port: Option<u16>,
    ssh_identity: &str,
) -> Result<(VerifyInfo, i32), String> {
    let mut args = vec![
        "--workspace".to_string(),
        workspace.to_string(),
        "--json".to_string(),
    ];
    if let Some(sandbox) = sandbox {
        args.push("--sandbox".to_string());
        args.push(sandbox.to_string());
    }
    if !ssh.trim().is_empty() {
        args.push("--ssh".to_string());
        args.push(ssh.trim().to_string());
        args.push("--ssh-workspace".to_string());
        args.push(ssh_workspace.trim().to_string());
        if let Some(port) = ssh_port {
            args.push("--ssh-port".to_string());
            args.push(port.to_string());
        }
        if !ssh_identity.trim().is_empty() {
            args.push("--ssh-identity".to_string());
            args.push(ssh_identity.trim().to_string());
        }
    }
    if let Some(timeout_ms) = timeout_ms {
        args.push("--timeout-ms".to_string());
        args.push(timeout_ms.to_string());
    }
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = crate::verifycmd::run(&args, &mut stdout, &mut stderr);
    let text = String::from_utf8(stdout).map_err(|err| format!("verify stdout: {err}"))?;
    let value: Value = serde_json::from_str(&text).map_err(|err| {
        let diagnostic = String::from_utf8_lossy(&stderr);
        let diagnostic = diagnostic.trim();
        if diagnostic.is_empty() {
            format!("verify produced no JSON (exit {code}): {err}")
        } else {
            format!(
                "verify produced no JSON (exit {code}): {}",
                clip_chars(&one_line(diagnostic), 240)
            )
        }
    })?;
    if code != EXIT_OK && code != EXIT_FAILURE {
        return Err(format!("verify exited {code} without a usable report"));
    }
    let error = value
        .get("error")
        .and_then(Value::as_str)
        .filter(|error| !error.is_empty())
        .map(str::to_string);
    let commands = value
        .get("commands")
        .and_then(Value::as_array)
        .map(|commands| commands.iter().map(verify_command).collect())
        .unwrap_or_default();
    let remote = value
        .get("remote")
        .and_then(Value::as_object)
        .map(|remote| VerifyRemote {
            target: remote
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_string(),
            workspace: remote
                .get("workspace")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_string(),
            port: remote.get("port").and_then(Value::as_u64).map(|p| p as u16),
        });
    let info = VerifyInfo {
        ran: true,
        sandbox: value
            .get("sandbox")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_string(),
        remote,
        passed: value.get("passed").and_then(Value::as_u64).unwrap_or(0) as usize,
        total: value.get("total").and_then(Value::as_u64).unwrap_or(0) as usize,
        error,
        commands,
    };
    Ok((info, code))
}

fn verify_command(value: &Value) -> VerifyCommand {
    VerifyCommand {
        kind: value
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_string(),
        command: value
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        status: value
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("fail")
            .to_string(),
        exit_code: value.get("exitCode").and_then(Value::as_i64),
        code: value
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        duration_ms: value.get("durationMs").and_then(Value::as_i64).unwrap_or(0),
        output: value
            .get("output")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        truncated: value
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

fn render_markdown(
    title: &str,
    session: &SessionInfo,
    git: &GitInfo,
    verify: Option<&VerifyInfo>,
    publish: bool,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {}", one_line(title));
    out.push('\n');
    out.push_str("## Summary\n\n");

    let mut flags = vec![format!("status: {}", session.status)];
    if session.archived {
        flags.push("archived".to_string());
    }
    if session.partial_tail {
        flags.push("partial tail ignored".to_string());
    }
    let _ = writeln!(
        out,
        "- Session: `{}` — turns: {}, steps: {}, tool calls: {}, events: {} ({})",
        session.id,
        session.turns,
        session.steps,
        session.tool_calls,
        session.events,
        flags.join(", ")
    );
    let _ = writeln!(out, "- Session workspace: `{}`", session.workspace);
    let _ = writeln!(out, "- Git root: `{}`", git.repo);
    match &session.goal {
        Some(goal) => {
            let _ = writeln!(
                out,
                "- Goal: {} ({}, round {}/{})",
                clip_chars(&goal.text, SESSION_TEXT_CHARS),
                goal.status,
                goal.rounds,
                goal.max_rounds
            );
        }
        None => out.push_str("- Goal: none recorded\n"),
    }
    if !session.request.is_empty() {
        let _ = writeln!(out, "- Request: {}", one_line(&session.request));
    }
    if session.outcome.is_empty() {
        out.push_str("- Last answer: (no assistant message)\n");
    } else {
        let _ = writeln!(out, "- Last answer: {}", one_line(&session.outcome));
    }

    out.push_str("\n## Changes\n\n");
    let _ = writeln!(
        out,
        "Base: `{}`  Branch: `{}`  Head: `{}`",
        git.base, git.branch, git.head
    );
    if git.clean {
        out.push_str("\nThe working tree is clean.\n");
    } else {
        out.push_str("\nWorking tree status:\n\n");
        out.push_str(&code_block(&git.status));
    }
    if git.stat.trim().is_empty() {
        let _ = writeln!(out, "\nNo tracked diff against `{}`.", git.base);
    } else {
        let _ = writeln!(out, "\nDiff stat against `{}`:\n", git.base);
        out.push_str(&code_block(&git.stat));
    }
    if let Some(diff) = &git.diff {
        out.push_str("\nUnified diff excerpt:\n\n");
        if diff.trim().is_empty() {
            out.push_str("No unified diff.\n");
        } else {
            out.push_str(&code_block(diff));
        }
    }
    if !git.clean || !git.stat.trim().is_empty() {
        out.push_str("\nUntracked files appear in the status list but not in the diff stat.\n");
    }

    out.push_str("\n## Verification\n\n");
    match verify {
        None => {
            let _ = writeln!(
                out,
                "Verification was not run. Use `h-agent pr --session {} --verify` to execute the repository's declared commands.",
                session.id
            );
        }
        Some(verify) => {
            if let Some(error) = &verify.error {
                let _ = writeln!(out, "Verification FAILED: {}", one_line(error));
            } else {
                let remote = verify
                    .remote
                    .as_ref()
                    .map(|remote| {
                        let port = remote
                            .port
                            .map(|port| format!(":{port}"))
                            .unwrap_or_default();
                        format!(", remote={} at {}{}", remote.target, remote.workspace, port)
                    })
                    .unwrap_or_default();
                let _ = writeln!(
                    out,
                    "Verification: {}/{} passed (sandbox={}{})",
                    verify.passed, verify.total, verify.sandbox, remote
                );
            }
            for command in &verify.commands {
                let exit = command
                    .exit_code
                    .map(|exit| exit.to_string())
                    .unwrap_or_else(|| "-".to_string());
                let code = if command.code.is_empty() {
                    String::new()
                } else {
                    format!(", code={}", command.code)
                };
                let _ = writeln!(
                    out,
                    "- `{}`: {} (exit {}{}, {}ms) — {}",
                    command.kind,
                    command.status.to_uppercase(),
                    exit,
                    code,
                    command.duration_ms,
                    one_line(&command.command)
                );
                if command.status == "fail" {
                    let (excerpt, cut) = truncate(
                        &command.output,
                        Limits {
                            max_bytes: HUMAN_OUTPUT_BYTES,
                            max_lines: HUMAN_OUTPUT_LINES,
                        },
                    );
                    if excerpt.trim().is_empty() {
                        out.push_str("  > (empty output)\n");
                    } else {
                        for line in excerpt.lines() {
                            let _ = writeln!(out, "  > {line}");
                        }
                        if cut {
                            out.push_str("  > [truncated from the draft]\n");
                        }
                    }
                    if command.truncated {
                        out.push_str("  > [the shell capped this output]\n");
                    }
                }
            }
        }
    }

    out.push_str("\n## Notes\n\n");
    if publish {
        out.push_str(
            "This is the body `h-agent pr --publish` sends to GitHub after pushing the branch at HEAD. It never commits and never force-pushes; the working tree must be clean before publishing. The diff is read at generation time.\n",
        );
    } else {
        out.push_str(
            "Draft only: `h-agent pr` did not create a branch, commit or pull request. The diff is read from the workspace at generation time. Use `--publish` to push and open a pull request.\n",
        );
    }
    if verify.is_some() {
        out.push_str(
            "Verification commands were executed because `--verify` was given; they went through the same shell sandbox and danger check as `h-agent verify`.\n",
        );
    } else {
        out.push_str("No verification commands were executed.\n");
    }
    out
}

fn code_block(text: &str) -> String {
    let body = text.trim_end_matches('\n');
    if body.is_empty() {
        return String::new();
    }
    let fence = fence_for(body);
    format!("{fence}text\n{body}\n{fence}\n")
}

fn fence_for(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat(longest.max(2) + 1)
}

fn cap_text(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_string(), false);
    }
    let head = truncate_utf8(text, max_bytes);
    let mut out = String::with_capacity(head.len() + 32);
    out.push_str(head);
    out.push_str(&format!("\n[truncated at {max_bytes} bytes]"));
    (out, true)
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> SessionInfo {
        SessionInfo {
            id: "s1".to_string(),
            title: "Add a greeting".to_string(),
            status: "ended".to_string(),
            model: "test".to_string(),
            workspace: "/work".to_string(),
            turns: 1,
            steps: 2,
            messages: 3,
            tool_calls: 1,
            events: 7,
            first_seq: Some(1),
            last_seq: Some(7),
            partial_tail: false,
            archived: false,
            goal: Some(GoalInfo {
                id: "g1".to_string(),
                text: "ship the greeting".to_string(),
                status: "active".to_string(),
                rounds: 0,
                max_rounds: 3,
            }),
            request: "Add a greeting".to_string(),
            outcome: "Implemented it.".to_string(),
        }
    }

    fn git() -> GitInfo {
        GitInfo {
            repo: "/work".to_string(),
            branch: "master".to_string(),
            head: "abc1234".to_string(),
            base: "HEAD".to_string(),
            status: " M file.txt\n?? new.txt\n".to_string(),
            stat: " file.txt | 2 +-\n 1 file changed, 1 insertion(+), 1 deletion(-)\n".to_string(),
            diff: None,
            clean: false,
            changed_files: 2,
            status_truncated: false,
            stat_truncated: false,
            diff_truncated: false,
        }
    }

    fn verify_fail() -> VerifyInfo {
        VerifyInfo {
            ran: true,
            sandbox: "full-access".to_string(),
            remote: None,
            passed: 1,
            total: 2,
            error: None,
            commands: vec![
                VerifyCommand {
                    kind: "test".to_string(),
                    command: "echo test".to_string(),
                    status: "pass".to_string(),
                    exit_code: Some(0),
                    code: String::new(),
                    duration_ms: 3,
                    output: "test\n".to_string(),
                    truncated: false,
                },
                VerifyCommand {
                    kind: "lint".to_string(),
                    command: "exit 3".to_string(),
                    status: "fail".to_string(),
                    exit_code: Some(3),
                    code: "exit_3".to_string(),
                    duration_ms: 4,
                    output: "lint failed\n".to_string(),
                    truncated: false,
                },
            ],
        }
    }

    #[test]
    fn ssh_flags_parse_only_with_verify() {
        let mut err = Vec::new();
        let opts = parse(
            &[
                "--session".to_string(),
                "s1".to_string(),
                "--verify".to_string(),
                "--sandbox".to_string(),
                "full-access".to_string(),
                "--ssh".to_string(),
                "deploy@host".to_string(),
                "--ssh-workspace".to_string(),
                "/srv/repo".to_string(),
                "--ssh-port".to_string(),
                "2222".to_string(),
                "--ssh-identity".to_string(),
                "/home/me/.ssh/id_ed25519".to_string(),
            ],
            &mut err,
        )
        .expect("ssh verify flags parse");
        assert_eq!(opts.ssh, "deploy@host");
        assert_eq!(opts.ssh_workspace, "/srv/repo");
        assert_eq!(opts.ssh_port, Some(2222));
        assert_eq!(opts.ssh_identity, "/home/me/.ssh/id_ed25519");
        assert!(err.is_empty());

        let mut err = Vec::new();
        let code = parse(
            &[
                "--session".to_string(),
                "s1".to_string(),
                "--ssh".to_string(),
                "deploy@host".to_string(),
                "--ssh-workspace".to_string(),
                "/srv/repo".to_string(),
            ],
            &mut err,
        )
        .expect_err("ssh without verify");
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("only apply with --verify"));

        let mut err = Vec::new();
        let code = parse(
            &[
                "--session".to_string(),
                "s1".to_string(),
                "--verify".to_string(),
                "--ssh".to_string(),
                "deploy@host".to_string(),
            ],
            &mut err,
        )
        .expect_err("missing workspace");
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("given together"));
    }

    #[test]
    fn markdown_names_the_remote_endpoint() {
        let mut verify = verify_fail();
        verify.remote = Some(VerifyRemote {
            target: "deploy@host".to_string(),
            workspace: "/srv/repo".to_string(),
            port: Some(2222),
        });
        let text = render_markdown("Add a greeting", &session(), &git(), Some(&verify), false);
        assert!(
            text.contains("remote=deploy@host at /srv/repo:2222"),
            "{text}"
        );
    }

    #[test]
    fn markdown_says_when_verification_was_not_run() {
        let text = render_markdown("Add a greeting", &session(), &git(), None, false);
        assert!(text.contains("## Verification"));
        assert!(text.contains("Verification was not run"));
        assert!(text.contains("No verification commands were executed"));
        assert!(!text.contains("PASS"));
    }

    #[test]
    fn markdown_surfaces_a_failed_command_and_its_output() {
        let text = render_markdown(
            "Add a greeting",
            &session(),
            &git(),
            Some(&verify_fail()),
            false,
        );
        assert!(text.contains("Verification: 1/2 passed"));
        assert!(text.contains("lint`: FAIL"));
        assert!(text.contains("> lint failed"));
        assert!(!text.contains("Verification FAILED"));
    }

    #[test]
    fn a_code_fence_wider_than_the_body_is_chosen() {
        assert_eq!(fence_for("plain"), "```");
        assert_eq!(fence_for("a ``` b"), "````");
        assert_eq!(fence_for("a ```` b"), "`````");
    }

    #[test]
    fn clip_counts_characters_not_bytes() {
        assert_eq!(clip_chars("界".repeat(3).as_str(), 2), "界界…");
        assert_eq!(clip_chars("a  b\nc", 10), "a b c");
    }

    #[test]
    fn base64_matches_the_standard_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode("你好".as_bytes()), "5L2g5aW9");
    }

    #[test]
    fn only_http_remotes_get_an_auth_header() {
        assert_eq!(
            http_auth_key("https://github.com/owner/repo.git").as_deref(),
            Some("http.https://github.com/.extraheader")
        );
        assert_eq!(
            http_auth_key("http://user@127.0.0.1:8573/owner/repo").as_deref(),
            Some("http.http://127.0.0.1:8573/.extraheader")
        );
        assert_eq!(http_auth_key("git@github.com:owner/repo.git"), None);
        assert_eq!(http_auth_key("file:///tmp/repo.git"), None);
    }

    #[test]
    fn a_remote_error_never_prints_the_credential() {
        assert_eq!(
            redact_remote_url("https://x-access-token:ghp_secret@github.com/owner/repo.git"),
            "https://github.com/owner/repo.git"
        );
        assert_eq!(
            redact_remote_url("https://user@example.com/owner/repo"),
            "https://example.com/owner/repo"
        );
        assert_eq!(
            redact_remote_url("git@github.com:owner/repo.git"),
            "git@github.com:owner/repo.git"
        );
    }

    #[test]
    fn provider_auto_detects_gitlab_from_remote_or_api() {
        assert_eq!(
            resolve_provider("auto", "https://gitlab.com/group/app.git", "").expect("provider"),
            "gitlab"
        );
        assert_eq!(
            resolve_provider(
                "auto",
                "https://example.com/group/app.git",
                "https://gitlab.example.com/api/v4"
            )
            .expect("provider"),
            "gitlab"
        );
        assert_eq!(
            resolve_provider("auto", "https://github.com/owner/repo.git", "").expect("provider"),
            "github"
        );
        assert_eq!(
            resolve_provider("gitlab", "https://github.com/owner/repo.git", "").expect("explicit"),
            "gitlab"
        );
        assert!(resolve_provider("bitbucket", "", "").is_err());
    }

    #[test]
    fn gitlab_project_ids_encode_the_namespace_separator() {
        assert_eq!(gitlab_project_id("group/sub/app"), "group%2Fsub%2Fapp");
        assert_eq!(gitlab_project_id("owner/repo"), "owner%2Frepo");
    }
}
