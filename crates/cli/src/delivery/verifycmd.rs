//! `haijiawe verify` — run the commands a repository declares.
//!
//! This is the executing counterpart of the `environment` tool. The tool
//! reports `.haijiawe/environment.json` as data and never starts a process; this
//! command is the operator's explicit request to run the `verify.test`,
//! `verify.lint` and `verify.build` sections, in that order.
//!
//! The distinction is the whole safety story: a manifest is not executable
//! configuration until a person types `haijiawe verify`. The command still
//! submits every process to the same sandbox and danger check as `shell`; it
//! adds no approval prompt and no escalation, because there is no model asking.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use haijiawe_config::Config;
use haijiawe_sandbox::{mode_from_str, Mode, Spec as SandboxSpec};
use haijiawe_tool::{
    truncate, Call, DefaultLimits, EnvironmentLoad, EnvironmentManifest, Limits, ShellTool, Tool,
};
use serde::Serialize;
use serde_json::json;

use crate::{one_line, write_json, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

pub const USAGE: &str = "usage: haijiawe verify [flags]

Reads .haijiawe/environment.json in the workspace and runs its verify.test,
verify.lint and verify.build commands in order, inside the sandbox. A missing
manifest, or a section with no commands, is a failure: \"nothing to run\" is not
\"verified\".

Flags:
  --workspace <dir>   workspace root (default: the current directory)
  --session <id>      record the report for this session, for the browser panel
  --data-dir <dir>    data directory used by --session (default: config.json's dataDir)
  --sandbox <mode>    read-only, workspace-write or full-access (default: config)
  --ssh <target>      run each command on an OpenSSH host (requires --sandbox full-access and --ssh-workspace)
  --ssh-workspace <dir> absolute remote directory; must be the same writable tree as --workspace
  --ssh-port <n>      non-default OpenSSH port (with --ssh; otherwise uses ~/.ssh/config)
  --ssh-identity <path> identity file passed to OpenSSH as -i (with --ssh)
  --only <kind>       run only one section: test, lint or build
  --timeout-ms <n>    per-command timeout, 1..600000 (default: shell's 120000)
  --dry-run           print the commands without running them
  --remote-check      check the SSH shared-tree contract and exit; no manifest needed
  --json              print one JSON object instead of the human report
  -h, --help          print this message

exit: 0 every selected command passed, 1 a command failed or nothing could be
      run, 2 usage error
";

const MANIFEST: &str = ".haijiawe/environment.json";
const HUMAN_OUTPUT_BYTES: i64 = 4096;
const HUMAN_OUTPUT_LINES: i64 = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Test,
    Lint,
    Build,
}

impl Section {
    fn as_str(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Lint => "lint",
            Self::Build => "build",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "test" => Some(Self::Test),
            "lint" => Some(Self::Lint),
            "build" => Some(Self::Build),
            _ => None,
        }
    }
}

struct Options {
    json: bool,
    dry_run: bool,
    remote_check: bool,
    workspace: String,
    session: String,
    data_dir: Option<PathBuf>,
    sandbox: String,
    ssh: String,
    ssh_workspace: String,
    ssh_port: Option<u16>,
    ssh_identity: String,
    only: Option<Section>,
    timeout_ms: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VerifyReport {
    workspace: String,
    manifest: String,
    sandbox: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote: Option<RemoteReport>,
    dry_run: bool,
    passed: usize,
    total: usize,
    commands: Vec<CommandReport>,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RemoteReport {
    target: String,
    workspace: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
}

/// The wire shape of `--remote-check`: one fact (did the two directories
/// resolve to the same live tree?), not a verify report with zero commands.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RemoteCheckReport {
    ok: bool,
    workspace: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote: Option<RemoteReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CommandReport {
    kind: String,
    command: String,
    status: String,
    exit_code: Option<i64>,
    code: String,
    duration_ms: i64,
    output: String,
    truncated: bool,
}

fn parse(args: &[String], stderr: &mut dyn Write) -> Result<Options, i32> {
    let mut json = false;
    let mut dry_run = false;
    let mut remote_check = false;
    let mut workspace = String::new();
    let mut session = String::new();
    let mut data_dir: Option<PathBuf> = None;
    let mut sandbox = String::new();
    let mut ssh = String::new();
    let mut ssh_workspace = String::new();
    let mut ssh_port: Option<u16> = None;
    let mut ssh_identity = String::new();
    let mut only: Option<Section> = None;
    let mut timeout_ms: Option<i64> = None;

    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        let Some(raw) = arg.strip_prefix("--") else {
            if arg == "-h" || arg == "-help" || arg == "-?" {
                let _ = writeln!(stderr, "haijiawe verify: use -h or --help\n\n{USAGE}");
                return Err(EXIT_USAGE);
            }
            let _ = writeln!(
                stderr,
                "haijiawe verify: unexpected argument {:?}\n\n{USAGE}",
                one_line(arg)
            );
            return Err(EXIT_USAGE);
        };
        let (name, inline) = match raw.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (raw, None),
        };

        match name {
            "json" | "dry-run" | "remote-check" => {
                if inline.is_some() {
                    let _ = writeln!(
                        stderr,
                        "haijiawe verify: --{name} takes no value\n\n{USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                match name {
                    "json" => json = true,
                    "dry-run" => dry_run = true,
                    _ => remote_check = true,
                }
            }
            "workspace" => {
                workspace = value(name, inline, args, &mut index, stderr)?;
            }
            "session" => {
                session = value(name, inline, args, &mut index, stderr)?;
            }
            "data-dir" => {
                data_dir = Some(PathBuf::from(value(
                    name, inline, args, &mut index, stderr,
                )?));
            }
            "sandbox" => {
                sandbox = value(name, inline, args, &mut index, stderr)?;
            }
            "ssh" => {
                ssh = value(name, inline, args, &mut index, stderr)?;
            }
            "ssh-workspace" => {
                ssh_workspace = value(name, inline, args, &mut index, stderr)?;
            }
            "ssh-port" => {
                let raw = value(name, inline, args, &mut index, stderr)?;
                ssh_port = Some(crate::remote::parse_port(&raw).map_err(|err| {
                    let _ = writeln!(stderr, "haijiawe verify: {err}\n\n{USAGE}");
                    EXIT_USAGE
                })?);
            }
            "ssh-identity" => {
                ssh_identity = value(name, inline, args, &mut index, stderr)?;
            }
            "only" => {
                if only.is_some() {
                    let _ = writeln!(
                        stderr,
                        "haijiawe verify: only one --only may be given\n\n{USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                let raw = value(name, inline, args, &mut index, stderr)?;
                only = Some(Section::parse(&raw).ok_or_else(|| {
                    let _ = writeln!(
                        stderr,
                        "haijiawe verify: --only must be test, lint or build, not {:?}\n\n{USAGE}",
                        one_line(&raw)
                    );
                    EXIT_USAGE
                })?);
            }
            "timeout-ms" => {
                let raw = value(name, inline, args, &mut index, stderr)?;
                let parsed: i64 = raw.parse().map_err(|_| {
                    let _ = writeln!(
                        stderr,
                        "haijiawe verify: --timeout-ms must be an integer, not {:?}\n\n{USAGE}",
                        one_line(&raw)
                    );
                    EXIT_USAGE
                })?;
                if !(1..=600_000).contains(&parsed) {
                    let _ = writeln!(
                        stderr,
                        "haijiawe verify: --timeout-ms must be 1..600000, not {parsed}\n\n{USAGE}"
                    );
                    return Err(EXIT_USAGE);
                }
                timeout_ms = Some(parsed);
            }
            "help" => {
                let _ = writeln!(stderr, "haijiawe verify: use --help for usage");
                return Err(EXIT_USAGE);
            }
            other => {
                let _ = writeln!(stderr, "haijiawe verify: unknown flag --{other}\n\n{USAGE}");
                return Err(EXIT_USAGE);
            }
        }
    }

    if remote_check && dry_run {
        let _ = writeln!(
            stderr,
            "haijiawe verify: --remote-check and --dry-run cannot be combined\n\n{USAGE}"
        );
        return Err(EXIT_USAGE);
    }

    Ok(Options {
        json,
        dry_run,
        remote_check,
        workspace,
        session,
        data_dir,
        sandbox,
        ssh,
        ssh_workspace,
        ssh_port,
        ssh_identity,
        only,
        timeout_ms,
    })
}

/// Read a flag's value, either from `--name=value` or the next token.
fn value(
    name: &str,
    inline: Option<&str>,
    args: &[String],
    index: &mut usize,
    stderr: &mut dyn Write,
) -> Result<String, i32> {
    if let Some(value) = inline {
        if value.is_empty() {
            let _ = writeln!(
                stderr,
                "haijiawe verify: --{name} needs a non-empty value\n\n{USAGE}"
            );
            return Err(EXIT_USAGE);
        }
        return Ok(value.to_string());
    }
    match args.get(*index) {
        Some(value) if !value.is_empty() => {
            *index += 1;
            Ok(value.clone())
        }
        Some(_) => {
            let _ = writeln!(
                stderr,
                "haijiawe verify: --{name} needs a non-empty value\n\n{USAGE}"
            );
            Err(EXIT_USAGE)
        }
        None => {
            let _ = writeln!(stderr, "haijiawe verify: --{name} needs a value\n\n{USAGE}");
            Err(EXIT_USAGE)
        }
    }
}

fn load_config(stderr: &mut dyn Write) -> Result<Config, i32> {
    let path = haijiawe_config::default_path().map_err(|err| {
        let _ = writeln!(stderr, "haijiawe verify: config: {err}");
        EXIT_FAILURE
    })?;
    let cfg = Config::load(&path).map_err(|err| {
        let _ = writeln!(stderr, "haijiawe verify: config: {err}");
        EXIT_FAILURE
    })?;
    if let Err(err) = cfg.validate() {
        // A stale MCP block is the one validation error `chat` deliberately
        // tolerates so an old config cannot make every command unusable. The
        // same tolerance here keeps `verify` from becoming the exception.
        if !err.message().contains("mcp") {
            let _ = writeln!(stderr, "haijiawe verify: config: {err}");
            return Err(EXIT_FAILURE);
        }
    }
    crate::adopt_store_policy(&cfg);
    Ok(cfg)
}

fn resolve_workspace(raw: &str) -> Result<String, String> {
    let path = if raw.trim().is_empty() {
        std::env::current_dir().map_err(|err| format!("workspace: {err}"))?
    } else {
        PathBuf::from(raw.trim())
    };
    let metadata =
        fs::metadata(&path).map_err(|err| format!("workspace {}: {err}", path.display()))?;
    if !metadata.is_dir() {
        return Err(format!("workspace {} is not a directory", path.display()));
    }
    let canonical =
        fs::canonicalize(&path).map_err(|err| format!("workspace {}: {err}", path.display()))?;
    let display = canonical.to_string_lossy();
    // Windows canonicalisation adds a verbatim prefix. The sandbox and the
    // shell both accept the ordinary spelling, and a `\\?\` path in a report is
    // noise a person cannot compare with the path they typed.
    let display = display.strip_prefix(r"\\?\").unwrap_or(&display);
    Ok(display.to_string())
}

fn resolve_sandbox(raw: &str, cfg: &Config) -> Result<Mode, String> {
    let chosen = if raw.trim().is_empty() {
        cfg.sandbox.as_str()
    } else {
        raw.trim()
    };
    mode_from_str(chosen).ok_or_else(|| {
        format!("invalid --sandbox {chosen:?}: use read-only, workspace-write or full-access")
    })
}

fn build_shell(
    cfg: &Config,
    workspace: &str,
    mode: Mode,
    remote: Option<&haijiawe_tool::RemoteShell>,
) -> Result<ShellTool, String> {
    let mut spec = SandboxSpec::new(mode);
    spec.workspace = workspace.to_string();
    let grants = crate::grants::effective(cfg);
    crate::grants::apply_to_spec(&mut spec, &grants);
    let enforcer: Arc<dyn haijiawe_sandbox::Enforcer> = Arc::from(
        haijiawe_sandbox::new(spec.clone(), None)
            .map_err(|err| format!("sandbox: {}", err.message()))?,
    );
    let mut shell = ShellTool::new(DefaultLimits)
        .with_sandbox(crate::exec_sandbox::tool_sandbox_with_spec(enforcer, spec));
    if let Some(remote) = remote {
        shell = shell.with_remote(remote.clone());
    }
    Ok(shell)
}

fn selected_commands(
    manifest: &EnvironmentManifest,
    only: Option<Section>,
) -> Vec<(Section, String)> {
    let mut out = Vec::new();
    for (section, commands) in [
        (Section::Test, &manifest.verify.test),
        (Section::Lint, &manifest.verify.lint),
        (Section::Build, &manifest.verify.build),
    ] {
        if only.is_some() && only != Some(section) {
            continue;
        }
        for command in commands {
            out.push((section, command.clone()));
        }
    }
    out
}

fn run_command(
    tool: &ShellTool,
    workspace: &str,
    section: Section,
    command: &str,
    timeout_ms: Option<i64>,
    index: usize,
) -> CommandReport {
    let mut args = json!({
        "command": command,
        "description": format!("verify.{}", section.as_str()),
    });
    if let Some(ms) = timeout_ms {
        args["timeout_ms"] = json!(ms);
    }
    let call = Call::new(
        format!("verify-{index}-{}", section.as_str()),
        "shell",
        args,
        workspace,
    );
    let result = tool.call(call);
    let exit_code = result.meta.get("exitCode").and_then(|value| value.as_i64());
    let duration_ms = result
        .meta
        .get("durationMs")
        .and_then(|value| value.as_i64())
        .unwrap_or(0);
    let passed = !result.is_error && exit_code == Some(0);
    CommandReport {
        kind: section.as_str().to_string(),
        command: command.to_string(),
        status: if passed { "pass" } else { "fail" }.to_string(),
        exit_code,
        code: result.code,
        duration_ms,
        output: result.output,
        truncated: result.truncated,
    }
}

fn remote_report(remote: Option<&haijiawe_tool::RemoteShell>) -> Option<RemoteReport> {
    remote.map(|remote| RemoteReport {
        target: remote.target().to_string(),
        workspace: remote.workspace().to_string(),
        port: remote.port(),
    })
}

fn error_report(
    workspace: String,
    sandbox: String,
    dry_run: bool,
    error: String,
    remote: Option<&haijiawe_tool::RemoteShell>,
) -> VerifyReport {
    VerifyReport {
        workspace,
        manifest: MANIFEST.to_string(),
        sandbox,
        remote: remote_report(remote),
        dry_run,
        passed: 0,
        total: 0,
        commands: Vec::new(),
        error: Some(error),
    }
}

fn finish_remote_check(
    workspace: &str,
    remote: Option<&haijiawe_tool::RemoteShell>,
    result: Result<(), String>,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let ok = result.is_ok();
    let error = result
        .err()
        .map(|detail| format!("remote workspace check: {detail}"));
    let report = RemoteCheckReport {
        ok,
        workspace: workspace.to_string(),
        remote: remote_report(remote),
        error,
    };

    if json {
        let write = write_json(stdout, stderr, "verify", &report);
        if write != EXIT_OK {
            return write;
        }
        return if ok { EXIT_OK } else { EXIT_FAILURE };
    }

    if let Some(error) = &report.error {
        let _ = writeln!(stderr, "haijiawe verify: {error}");
        return EXIT_FAILURE;
    }
    match remote {
        Some(remote) => {
            let _ = writeln!(
                stdout,
                "remote workspace check: ok (target={}, workspace={}, local={})",
                remote.target(),
                remote.workspace(),
                workspace
            );
        }
        None => {
            let _ = writeln!(stdout, "remote workspace check: ok (local={workspace})");
        }
    }
    EXIT_OK
}

fn finish(
    report: VerifyReport,
    options: &Options,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    code: i32,
) -> i32 {
    // The cache is a convenience for the browser panel; a disk that refuses it
    // must not turn a passing verification into a failure. Say so once and keep
    // the command's verdict.
    if !options.session.is_empty() {
        if let Some(dir) = &options.data_dir {
            if let Err(error) = crate::delivery::record(dir, &options.session, "verify", &report) {
                let _ = writeln!(stderr, "haijiawe verify: report not recorded: {error}");
            }
        }
    }
    if options.json {
        let write = write_json(stdout, stderr, "verify", &report);
        return if write == EXIT_OK { code } else { write };
    }
    if let Some(error) = &report.error {
        let _ = writeln!(stderr, "haijiawe verify: {error}");
        return code;
    }

    for command in &report.commands {
        let command_line = one_line(&command.command);
        match command.status.as_str() {
            "planned" => {
                let _ = writeln!(stdout, "DRY   [{:4}] {}", command.kind, command_line);
            }
            "pass" => {
                let _ = writeln!(
                    stdout,
                    "PASS  [{:4}] {} ({}ms)",
                    command.kind, command_line, command.duration_ms
                );
            }
            _ => {
                let exit = command
                    .exit_code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "-".to_string());
                let _ = writeln!(
                    stdout,
                    "FAIL  [{:4}] {} (exit {}, {}ms)",
                    command.kind, command_line, exit, command.duration_ms
                );
                if !command.code.is_empty() {
                    let _ = writeln!(stdout, "  code: {}", command.code);
                }
                if command.output.trim().is_empty() {
                    let _ = writeln!(stdout, "  output: (empty)");
                } else {
                    let (excerpt, cut) = truncate(
                        &command.output,
                        Limits {
                            max_bytes: HUMAN_OUTPUT_BYTES,
                            max_lines: HUMAN_OUTPUT_LINES,
                        },
                    );
                    let _ = writeln!(stdout, "  output:");
                    for line in excerpt.lines() {
                        let _ = writeln!(stdout, "    {line}");
                    }
                    if cut {
                        let _ = writeln!(
                            stdout,
                            "    [truncated here; --json has the full shell-capped output]"
                        );
                    }
                }
                if command.truncated {
                    let _ = writeln!(
                        stdout,
                        "  [the shell capped this output; --json marks it truncated]"
                    );
                }
            }
        }
    }

    if report.dry_run {
        let _ = writeln!(
            stdout,
            "verify: {} command(s) planned; none run (sandbox={})",
            report.total, report.sandbox
        );
    } else {
        let _ = writeln!(
            stdout,
            "verify: {}/{} passed (sandbox={})",
            report.passed, report.total, report.sandbox
        );
    }
    code
}

fn execute(
    mut options: Options,
    cfg: &Config,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    if !options.session.is_empty() && options.data_dir.is_none() {
        match crate::delivery::data_dir("", &cfg.data_dir) {
            Ok(dir) => options.data_dir = Some(dir),
            Err(error) => {
                let _ = writeln!(
                    stderr,
                    "haijiawe verify: cannot resolve the data directory: {error}"
                );
                return EXIT_FAILURE;
            }
        }
    }
    let mode = match resolve_sandbox(&options.sandbox, cfg) {
        Ok(mode) => mode,
        Err(error) => {
            let _ = writeln!(stderr, "haijiawe verify: {error}\n\n{USAGE}");
            return EXIT_USAGE;
        }
    };
    let workspace = match resolve_workspace(&options.workspace) {
        Ok(workspace) => workspace,
        Err(error) => {
            let _ = writeln!(stderr, "haijiawe verify: {error}");
            return EXIT_FAILURE;
        }
    };
    let remote = match crate::remote::resolve(
        crate::remote::Flags {
            target: &options.ssh,
            workspace: &options.ssh_workspace,
            port: options.ssh_port,
            identity: &options.ssh_identity,
        },
        mode,
    ) {
        Ok(remote) => remote,
        Err(error) => {
            let _ = writeln!(stderr, "haijiawe verify: {error}\n\n{USAGE}");
            return EXIT_USAGE;
        }
    };
    if options.remote_check {
        let Some(remote) = remote.as_ref() else {
            let _ = writeln!(
                stderr,
                "haijiawe verify: --remote-check needs --ssh and --ssh-workspace\n\n{USAGE}"
            );
            return EXIT_USAGE;
        };
        let result =
            crate::remote::check_shared_workspace(remote, std::path::Path::new(&workspace));
        return finish_remote_check(
            &workspace,
            Some(remote),
            result,
            options.json,
            stdout,
            stderr,
        );
    }

    if let Some(remote) = &remote {
        let _ = writeln!(
            stderr,
            "haijiawe verify: remote shell on {} at {}; the local workspace is only where the manifest was read",
            remote.target(),
            remote.workspace()
        );
    }

    if !options.dry_run {
        if let Some(remote) = &remote {
            if let Err(error) =
                crate::remote::check_shared_workspace(remote, std::path::Path::new(&workspace))
            {
                let report = error_report(
                    workspace.clone(),
                    mode.as_str().to_string(),
                    false,
                    format!("remote workspace check: {error}"),
                    Some(remote),
                );
                return finish(report, &options, stdout, stderr, EXIT_FAILURE);
            }
        }
    }

    let manifest = match EnvironmentManifest::load(&workspace) {
        Ok(EnvironmentLoad::Present(manifest)) => manifest,
        Ok(EnvironmentLoad::Missing) => {
            let report = error_report(
                workspace,
                mode.as_str().to_string(),
                options.dry_run,
                format!("no environment manifest at {MANIFEST}; nothing to verify"),
                remote.as_ref(),
            );
            return finish(report, &options, stdout, stderr, EXIT_FAILURE);
        }
        Err(err) => {
            let report = error_report(
                workspace,
                mode.as_str().to_string(),
                options.dry_run,
                err.message(),
                remote.as_ref(),
            );
            return finish(report, &options, stdout, stderr, EXIT_FAILURE);
        }
    };

    let commands = selected_commands(&manifest, options.only);
    if commands.is_empty() {
        let label = options.only.map(Section::as_str).unwrap_or("verify");
        let report = error_report(
            workspace,
            mode.as_str().to_string(),
            options.dry_run,
            format!("{MANIFEST} declares no verify commands for {label}; nothing to verify"),
            remote.as_ref(),
        );
        return finish(report, &options, stdout, stderr, EXIT_FAILURE);
    }

    if options.dry_run {
        let command_reports = commands
            .into_iter()
            .map(|(section, command)| CommandReport {
                kind: section.as_str().to_string(),
                command,
                status: "planned".to_string(),
                exit_code: None,
                code: String::new(),
                duration_ms: 0,
                output: String::new(),
                truncated: false,
            })
            .collect::<Vec<_>>();
        let total = command_reports.len();
        let report = VerifyReport {
            workspace,
            manifest: MANIFEST.to_string(),
            sandbox: mode.as_str().to_string(),
            remote: remote_report(remote.as_ref()),
            dry_run: true,
            passed: 0,
            total,
            commands: command_reports,
            error: None,
        };
        return finish(report, &options, stdout, stderr, EXIT_OK);
    }

    let tool = match build_shell(cfg, &workspace, mode, remote.as_ref()) {
        Ok(tool) => tool,
        Err(error) => {
            let _ = writeln!(stderr, "haijiawe verify: {error}");
            return EXIT_FAILURE;
        }
    };

    let total = commands.len();
    let mut passed = 0;
    let mut command_reports = Vec::with_capacity(total);
    for (index, (section, command)) in commands.into_iter().enumerate() {
        let report = run_command(
            &tool,
            &workspace,
            section,
            &command,
            options.timeout_ms,
            index,
        );
        if report.status == "pass" {
            passed += 1;
        }
        command_reports.push(report);
    }

    let code = if passed == total {
        EXIT_OK
    } else {
        EXIT_FAILURE
    };
    let report = VerifyReport {
        workspace,
        manifest: MANIFEST.to_string(),
        sandbox: mode.as_str().to_string(),
        remote: remote_report(remote.as_ref()),
        dry_run: false,
        passed,
        total,
        commands: command_reports,
        error: None,
    };
    finish(report, &options, stdout, stderr, code)
}

fn run_with_config(
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    cfg: &Config,
) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let options = match parse(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };
    execute(options, cfg, stdout, stderr)
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let cfg = match load_config(stderr) {
        Ok(cfg) => cfg,
        Err(code) => return code,
    };
    run_with_config(args, stdout, stderr, &cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Temp {
        path: PathBuf,
    }

    impl Temp {
        fn new(tag: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "haijiawe-verify-test-{}-{tag}-{unique}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir_all(path.join(".haijiawe")).expect("workspace");
            Self { path }
        }

        fn write(&self, contents: &str) {
            fs::write(self.path.join(MANIFEST), contents).expect("manifest");
        }

        fn arg(&self) -> String {
            self.path.to_string_lossy().to_string()
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn run(args: &[String]) -> (i32, String, String) {
        let cfg = Config::defaults();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_with_config(args, &mut stdout, &mut stderr, &cfg);
        (
            code,
            String::from_utf8(stdout).expect("stdout utf8"),
            String::from_utf8(stderr).expect("stderr utf8"),
        )
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn dry_run(dir: &Temp) -> (i32, String, String) {
        run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--dry-run",
        ]))
    }

    fn dry_run_json(dir: &Temp) -> (i32, String, String) {
        run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--dry-run",
            "--json",
        ]))
    }

    #[test]
    fn ssh_without_its_workspace_is_a_usage_error() {
        let dir = Temp::new("ssh-pair");
        dir.write(r#"{"version":1,"verify":{"test":["echo test"]}}"#);
        let (code, _, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--ssh",
            "deploy@host",
            "--dry-run",
        ]));
        assert_eq!(code, 2, "{stderr}");
        assert!(stderr.contains("--ssh-workspace"), "{stderr}");
    }

    #[test]
    fn ssh_refuses_a_contained_sandbox_mode() {
        let dir = Temp::new("ssh-mode");
        dir.write(r#"{"version":1,"verify":{"test":["echo test"]}}"#);
        let (code, _, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "workspace-write",
            "--ssh",
            "deploy@host",
            "--ssh-workspace",
            "/srv/repo",
            "--dry-run",
        ]));
        assert_eq!(code, 2, "{stderr}");
        assert!(stderr.contains("full-access"), "{stderr}");
    }

    #[test]
    fn dry_run_lists_the_plan_and_runs_nothing() {
        let dir = Temp::new("dry-run");
        dir.write(
            r#"{"version":1,"verify":{"test":["echo test"],"lint":["echo lint"],"build":["echo build"]}}"#,
        );
        let (code, stdout, stderr) = dry_run(&dir);
        assert_eq!(code, 0, "{stdout}\n{stderr}");
        assert!(stdout.contains("DRY   [test] echo test"), "{stdout}");
        assert!(stdout.contains("DRY   [lint] echo lint"), "{stdout}");
        assert!(stdout.contains("DRY   [build] echo build"), "{stdout}");
        assert!(stdout.contains("3 command(s) planned"), "{stdout}");
        assert!(stderr.is_empty(), "{stderr}");
        assert!(!dir.path.join("marker.txt").exists());
    }

    #[test]
    fn dry_run_json_names_the_remote_endpoint_without_connecting() {
        let dir = Temp::new("dry-run-remote");
        dir.write(r#"{"version":1,"verify":{"test":["echo test"]}}"#);
        let (code, stdout, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--ssh",
            "deploy@host",
            "--ssh-workspace",
            "/srv/repo",
            "--ssh-port",
            "2222",
            "--dry-run",
            "--json",
        ]));
        assert_eq!(code, 0, "{stdout}\n{stderr}");
        let value: serde_json::Value = serde_json::from_str(&stdout).expect("json");
        assert_eq!(value["remote"]["target"], "deploy@host");
        assert_eq!(value["remote"]["workspace"], "/srv/repo");
        assert_eq!(value["remote"]["port"], 2222);
        assert_eq!(value["commands"][0]["status"], "planned");
        assert!(
            stderr.contains("remote shell on deploy@host at /srv/repo"),
            "{stderr}"
        );
    }

    #[test]
    fn dry_run_json_has_no_remote_field_without_ssh() {
        let dir = Temp::new("dry-run-local-json");
        dir.write(r#"{"version":1,"verify":{"test":["echo test"]}}"#);
        let (code, stdout, _stderr) = dry_run_json(&dir);
        assert_eq!(code, 0, "{stdout}");
        let value: serde_json::Value = serde_json::from_str(&stdout).expect("json");
        assert!(value.get("remote").is_none(), "{stdout}");
    }

    #[test]
    fn ssh_port_and_identity_require_a_target() {
        let dir = Temp::new("ssh-port-alone");
        dir.write(r#"{"version":1,"verify":{"test":["echo test"]}}"#);
        let (code, _stdout, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--ssh-port",
            "2222",
            "--dry-run",
        ]));
        assert_eq!(code, 2, "{stderr}");
        assert!(stderr.contains("--ssh-port requires --ssh"), "{stderr}");

        let (code, _stdout, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--ssh-identity",
            "/home/me/.ssh/id_ed25519",
            "--dry-run",
        ]));
        assert_eq!(code, 2, "{stderr}");
        assert!(stderr.contains("--ssh-identity requires --ssh"), "{stderr}");
    }

    #[test]
    fn a_bad_ssh_port_is_a_usage_error() {
        let dir = Temp::new("ssh-port-bad");
        dir.write(r#"{"version":1,"verify":{"test":["echo test"]}}"#);
        let (code, _stdout, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--ssh",
            "deploy@host",
            "--ssh-workspace",
            "/srv/repo",
            "--ssh-port",
            "0",
            "--dry-run",
        ]));
        assert_eq!(code, 2, "{stderr}");
        assert!(stderr.contains("--ssh-port"), "{stderr}");
    }

    #[test]
    fn remote_check_needs_ssh_and_does_not_need_a_manifest() {
        let dir = Temp::new("remote-check-no-ssh");
        // No environment.json: a plain verify would fail here. The check must
        // stop at the usage error before it ever looks for one.
        let (code, _stdout, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--remote-check",
        ]));
        assert_eq!(code, 2, "{stderr}");
        assert!(
            stderr.contains("--remote-check needs --ssh and --ssh-workspace"),
            "{stderr}"
        );
    }

    #[test]
    fn remote_check_rejects_dry_run() {
        let (code, _stdout, stderr) = run(&args(&[
            "--remote-check",
            "--dry-run",
            "--ssh",
            "deploy@host",
            "--ssh-workspace",
            "/srv/repo",
        ]));
        assert_eq!(code, 2, "{stderr}");
        assert!(stderr.contains("cannot be combined"), "{stderr}");
    }

    #[test]
    fn remote_check_json_is_one_fact_not_a_verify_report() {
        let remote = haijiawe_tool::RemoteShell::new("deploy@host", "/srv/repo").expect("remote");
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = finish_remote_check(
            "/local/workspace",
            Some(&remote),
            Ok(()),
            true,
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(code, 0, "{stderr:?}");
        let text = String::from_utf8(stdout).expect("stdout utf8");
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(value["ok"], true, "{text}");
        assert_eq!(value["workspace"], "/local/workspace");
        assert_eq!(value["remote"]["target"], "deploy@host");
        assert_eq!(value["remote"]["workspace"], "/srv/repo");
        assert!(value.get("commands").is_none(), "{text}");
    }

    #[test]
    fn remote_check_failure_is_json_and_sets_exit_one() {
        let remote = haijiawe_tool::RemoteShell::new("deploy@host", "/srv/repo").expect("remote");
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = finish_remote_check(
            "/local/workspace",
            Some(&remote),
            Err(
                "remote workspace is not writable; a read-only remote tree is unsupported"
                    .to_string(),
            ),
            true,
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(code, 1, "{stderr:?}");
        let text = String::from_utf8(stdout).expect("stdout utf8");
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(value["ok"], false, "{text}");
        assert!(
            value["error"]
                .as_str()
                .expect("error")
                .contains("remote workspace check"),
            "{text}"
        );
    }

    #[test]
    fn remote_check_human_success_names_both_sides() {
        let remote = haijiawe_tool::RemoteShell::new("deploy@host", "/srv/repo").expect("remote");
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = finish_remote_check(
            "/local/workspace",
            Some(&remote),
            Ok(()),
            false,
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(code, 0, "{stderr:?}");
        let text = String::from_utf8(stdout).expect("stdout utf8");
        assert!(
            text.contains("remote workspace check: ok")
                && text.contains("deploy@host")
                && text.contains("/srv/repo")
                && text.contains("/local/workspace"),
            "{text}"
        );
    }

    #[test]
    fn dry_run_does_not_create_a_side_effect() {
        let dir = Temp::new("no-side-effect");
        dir.write(r#"{"version":1,"verify":{"test":["echo ran > marker.txt"]}}"#);
        let (code, stdout, _stderr) = dry_run(&dir);
        assert_eq!(code, 0, "{stdout}");
        assert!(!dir.path.join("marker.txt").exists());
    }

    #[test]
    fn a_nonzero_exit_is_a_failure_and_all_commands_still_run() {
        let dir = Temp::new("failure");
        dir.write(
            r#"{"version":1,"verify":{"test":["echo ok"],"lint":["exit 3"],"build":["echo later"]}}"#,
        );
        let (code, stdout, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
        ]));
        assert_eq!(code, 1, "{stdout}\n{stderr}");
        assert!(stdout.contains("PASS  [test] echo ok"), "{stdout}");
        assert!(stdout.contains("FAIL  [lint] exit 3"), "{stdout}");
        assert!(stdout.contains("PASS  [build] echo later"), "{stdout}");
        assert!(stdout.contains("2/3 passed"), "{stdout}");
    }

    #[test]
    fn json_reports_one_stable_shape() {
        let dir = Temp::new("json");
        dir.write(r#"{"version":1,"verify":{"test":["echo ok"]}}"#);
        let (code, stdout, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--json",
        ]));
        assert_eq!(code, 0, "{stderr:?}");
        let value: serde_json::Value = serde_json::from_str(&stdout).expect("json");
        assert_eq!(value["passed"], 1);
        assert_eq!(value["total"], 1);
        assert_eq!(value["dryRun"], false);
        assert!(value["error"].is_null());
        assert_eq!(value["commands"][0]["kind"], "test");
        assert_eq!(value["commands"][0]["status"], "pass");
        assert_eq!(value["commands"][0]["exitCode"], 0);
        assert!(value["commands"][0]["durationMs"].is_i64());
        assert!(value["commands"][0]["output"].is_string());
    }

    #[test]
    fn json_dry_run_marks_planned_commands() {
        let dir = Temp::new("json-dry-run");
        dir.write(r#"{"version":1,"verify":{"test":["echo ok"]}}"#);
        let (code, stdout, _stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--dry-run",
            "--json",
        ]));
        assert_eq!(code, 0, "{stdout}");
        let value: serde_json::Value = serde_json::from_str(&stdout).expect("json");
        assert_eq!(value["passed"], 0);
        assert_eq!(value["total"], 1);
        assert_eq!(value["dryRun"], true);
        assert_eq!(value["commands"][0]["status"], "planned");
        assert!(value["commands"][0]["exitCode"].is_null());
    }

    #[test]
    fn a_missing_manifest_is_a_named_failure_not_an_empty_success() {
        let dir = Temp::new("missing");
        let (code, stdout, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--json",
        ]));
        assert_eq!(code, 1, "{stdout}\n{stderr}");
        let value: serde_json::Value = serde_json::from_str(&stdout).expect("json");
        assert_eq!(value["passed"], 0);
        assert_eq!(value["total"], 0);
        assert!(value["error"]
            .as_str()
            .unwrap_or_default()
            .contains("no environment manifest"));
        assert!(value["commands"].as_array().expect("commands").is_empty());
    }

    #[test]
    fn no_commands_is_a_failure() {
        let dir = Temp::new("no-commands");
        dir.write(r#"{"version":1,"verify":{}}"#);
        let (code, stdout, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--json",
        ]));
        assert_eq!(code, 1, "{stdout}\n{stderr}");
        let value: serde_json::Value = serde_json::from_str(&stdout).expect("json");
        assert!(value["error"]
            .as_str()
            .unwrap_or_default()
            .contains("declares no verify commands"));
    }

    #[test]
    fn a_missing_manifest_is_a_named_human_failure() {
        let dir = Temp::new("missing-human");
        let (code, stdout, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
        ]));
        assert_eq!(code, 1);
        assert!(stdout.is_empty(), "{stdout}");
        assert!(
            stderr.contains("no environment manifest at .haijiawe/environment.json"),
            "{stderr}"
        );
    }

    #[test]
    fn a_bad_manifest_is_reported_without_running_anything() {
        let dir = Temp::new("bad-json");
        dir.write(r#"{"version":1,"verify":{"test":["echo ok"]}"#);
        let (code, stdout, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--json",
        ]));
        assert_eq!(code, 1, "{stdout}\n{stderr}");
        let value: serde_json::Value = serde_json::from_str(&stdout).expect("json");
        assert!(value["error"]
            .as_str()
            .unwrap_or_default()
            .contains("not valid JSON"));
        assert!(value["commands"].as_array().expect("commands").is_empty());
    }

    #[test]
    fn only_runs_the_named_section() {
        let dir = Temp::new("only");
        dir.write(
            r#"{"version":1,"verify":{"test":["echo test"],"lint":["exit 5"],"build":["echo build"]}}"#,
        );
        let (code, stdout, stderr) = run(&args(&[
            "--workspace",
            &dir.arg(),
            "--sandbox",
            "full-access",
            "--only",
            "test",
        ]));
        assert_eq!(code, 0, "{stdout}\n{stderr}");
        assert!(stdout.contains("1/1 passed"), "{stdout}");
        assert!(!stdout.contains("exit 5"), "{stdout}");
    }

    #[test]
    fn bad_flags_are_usage_errors() {
        let (code, _stdout, stderr) = run(&args(&["--workspace"]));
        assert_eq!(code, 2);
        assert!(stderr.contains("--workspace needs a value"), "{stderr}");

        let (code, _stdout, stderr) = run(&args(&["--only", "nope"]));
        assert_eq!(code, 2);
        assert!(
            stderr.contains("--only must be test, lint or build"),
            "{stderr}"
        );

        let (code, _stdout, stderr) = run(&args(&["--timeout-ms", "0"]));
        assert_eq!(code, 2);
        assert!(
            stderr.contains("--timeout-ms must be 1..600000"),
            "{stderr}"
        );

        let (code, _stdout, stderr) = run(&args(&["--nope"]));
        assert_eq!(code, 2);
        assert!(stderr.contains("unknown flag --nope"), "{stderr}");

        let (code, _stdout, stderr) = run(&args(&["--sandbox", "yolo"]));
        assert_eq!(code, 2);
        assert!(stderr.contains("invalid --sandbox"), "{stderr}");
    }

    #[test]
    fn help_is_the_usage_text() {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_with_config(
            &args(&["--help"]),
            &mut stdout,
            &mut stderr,
            &Config::defaults(),
        );
        assert_eq!(code, 0);
        assert_eq!(String::from_utf8(stdout).expect("utf8"), USAGE);
        assert!(stderr.is_empty());
    }
}
