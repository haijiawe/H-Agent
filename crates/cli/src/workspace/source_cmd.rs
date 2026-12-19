//! `h-agent source`: a two-slot update loop for changes the runtime cannot hot-load.
//!
//! Plugins, modes and front-end panels are capability files and rebuild the
//! host automatically. Rust source and the embedded front end are different:
//! changing them means a new binary. Instead of editing the live tree in place,
//! the creator stages a full copy under `<dataDir>/source/next`, edits and
//! verifies *there*, then promotes it. Promotion snapshots the live tree into
//! `<dataDir>/source/backup` and applies only the files the stage changed, so
//! the old version is always one `rollback` away and unrelated edits in the
//! live tree are never overwritten.
//!
//! ```text
//! stage    source -> next                (source stays untouched)
//! verify   run a command in next, record a work-tree fingerprint
//! promote  next -> source, source -> backup (refuses stale/unverified work)
//! rollback backup -> source              (refuses if the live tree moved on)
//! discard  delete next
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::json;

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

pub const USAGE: &str = "usage: h-agent source <command> [flags] [-- <verify command...>]

Keep a live source tree and a staged copy apart so Rust or embedded-front-end
changes can be made, checked and swapped in with one rollback slot:

  stage [--from <dir>]   copy the source tree into <dataDir>/source/next
  verify -- <program> [args...]
                         run a check inside next/ and record its fingerprint
  promote                snapshot source to backup/, apply next/ changes,
                         build (front end when web/ changed + h-agent-cli),
                         and restart the managed daemon on the new binary
  rollback               restore the paths changed by the last promote,
                         rebuild and restart the managed daemon
  discard                delete next/ (backup/ is untouched)
  status                 show the two slots and whether promote is allowed

flags:
  --source <dir>       live source tree (default: current directory)
  --data-dir <dir>     data directory holding source/ (default: configured)
  --from <dir>         source tree to copy for `stage` (default: --source)
  --build-cmd <cmd>    replace the automatic build pipeline with one shell
                       command run in the live source root
  --binary <path>      binary for promoting/restarting (default: built target)
  --no-build           skip the build step after promote/rollback
  --no-restart         build but do not restart a running managed daemon
  --force              promote unverified/stale work, ignore rollback conflicts,
                       or replace an existing staging copy
  --json               machine-readable output
  -h, --help           this message

The split is deliberately file-level: build products (.git, target, node_modules,
dist, ...) are excluded, and paths that did not change in next/ are never touched
during promote or rollback. For an H-Agent source tree, promote/rollback build
automatically: web/ changes rebuild web/dist first, then `cargo build --release
-p h-agent-cli` embeds it. A failed build restores the live source and keeps a
staged change (or rollback backup) so it can be retried. When a managed daemon
was started with `h-agent daemon start`, it is stopped and restarted on the new
binary with its original flags; `--no-build`/`--no-restart` opt out.
";

#[derive(Debug, Default)]
struct Options {
    command: Option<String>,
    json: bool,
    force: bool,
    source: String,
    data_dir: String,
    from: String,
    verify_command: Vec<String>,
    build_cmd: String,
    binary: String,
    no_build: bool,
    no_restart: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Verification {
    fingerprint: String,
    command: Vec<String>,
    at_ms: u64,
    exit_code: i32,
    output_tail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StageState {
    source_root: String,
    staged_from: String,
    staged_at_ms: u64,
    base_files: BTreeMap<String, String>,
    verified: Option<Verification>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ActiveState {
    source_root: String,
    promoted_at_ms: u64,
    before_files: BTreeMap<String, String>,
    after_files: BTreeMap<String, String>,
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let opt = match parse(args, stderr) {
        Ok(opt) => opt,
        Err(code) => return code,
    };
    let Some(command) = opt.command.as_deref() else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    };
    let result = match command {
        "stage" => stage(&opt),
        "status" => status(&opt),
        "verify" => verify(&opt),
        "promote" => promote(&opt),
        "rollback" => rollback(&opt),
        "discard" => discard(&opt),
        other => Err(format!("unknown command {other:?}")),
    };
    match result {
        Ok(value) => {
            if opt.json {
                let _ = writeln!(
                    stdout,
                    "{}",
                    serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".into())
                );
            } else {
                print_human(stdout, command, &value);
            }
            EXIT_OK
        }
        Err(error) => {
            let _ = writeln!(stderr, "h-agent source {command}: {error}");
            EXIT_FAILURE
        }
    }
}

fn parse(args: &[String], stderr: &mut dyn Write) -> std::result::Result<Options, i32> {
    let mut opt = Options::default();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            opt.verify_command = args[i + 1..].to_vec();
            break;
        }
        if let Some(rest) = arg.strip_prefix("--") {
            let (name, inline) = match rest.split_once('=') {
                Some((name, value)) => (name, Some(value.to_string())),
                None => (rest, None),
            };
            let mut take_value = |name: &str| -> std::result::Result<String, i32> {
                if let Some(value) = inline.clone() {
                    return Ok(value);
                }
                i += 1;
                match args.get(i) {
                    Some(value) => Ok(value.clone()),
                    None => {
                        let _ = writeln!(stderr, "h-agent source: --{name} needs a value");
                        Err(EXIT_USAGE)
                    }
                }
            };
            match name {
                "json" if inline.is_none() => opt.json = true,
                "force" if inline.is_none() => opt.force = true,
                "no-build" if inline.is_none() => opt.no_build = true,
                "no-restart" if inline.is_none() => opt.no_restart = true,
                "help" if inline.is_none() => return Err(EXIT_USAGE),
                "source" => opt.source = take_value("source")?,
                "data-dir" => opt.data_dir = take_value("data-dir")?,
                "from" => opt.from = take_value("from")?,
                "build-cmd" => opt.build_cmd = take_value("build-cmd")?,
                "binary" => opt.binary = take_value("binary")?,
                other => {
                    let _ = writeln!(stderr, "h-agent source: unknown flag --{other}");
                    return Err(EXIT_USAGE);
                }
            }
        } else if opt.command.is_none() {
            opt.command = Some(arg.clone());
        } else if opt.command.as_deref() == Some("verify") && opt.verify_command.is_empty() {
            // `verify cargo check` without `--` is accepted too.
            opt.verify_command = args[i..].to_vec();
            break;
        } else {
            let _ = writeln!(stderr, "h-agent source: unexpected argument {arg:?}");
            return Err(EXIT_USAGE);
        }
        i += 1;
    }
    Ok(opt)
}

fn print_human(stdout: &mut dyn Write, command: &str, value: &serde_json::Value) {
    let _ = match command {
        "status" => {
            let staged = value["staged"].as_bool().unwrap_or(false);
            let backup = value["backupAvailable"].as_bool().unwrap_or(false);
            writeln!(
                stdout,
                "source: {}\nstaged: {} ({})\ncanPromote: {}\nbackup: {}\nverified: {}",
                value["sourceRoot"].as_str().unwrap_or("?"),
                staged,
                value["nextDir"].as_str().unwrap_or("?"),
                value["canPromote"].as_bool().unwrap_or(false),
                backup,
                value["verified"].as_bool().unwrap_or(false),
            )
        }
        "verify" => writeln!(
            stdout,
            "verified {} ({})",
            value["fingerprint"].as_str().unwrap_or("?"),
            value["command"]
                .as_array()
                .map(|parts| parts
                    .iter()
                    .filter_map(|part| part.as_str())
                    .collect::<Vec<_>>()
                    .join(" "))
                .unwrap_or_default()
        ),
        _ => writeln!(
            stdout,
            "{}",
            serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".into())
        ),
    };
}

struct Slots {
    data_dir: PathBuf,
    state_dir: PathBuf,
    next_dir: PathBuf,
    backup_dir: PathBuf,
    stage_file: PathBuf,
    active_file: PathBuf,
}

impl Slots {
    fn resolve(opt: &Options) -> std::result::Result<Self, String> {
        let data_dir = if opt.data_dir.trim().is_empty() {
            crate::default_data_dir().map_err(|error| error.message().to_string())?
        } else {
            PathBuf::from(opt.data_dir.trim())
        };
        let data_dir = absolute(&data_dir).map_err(|error| format!("data dir: {error}"))?;
        let state_dir = data_dir.join("source");
        Ok(Slots {
            next_dir: state_dir.join("next"),
            backup_dir: state_dir.join("backup"),
            stage_file: state_dir.join("stage.json"),
            active_file: state_dir.join("active.json"),
            state_dir,
            data_dir,
        })
    }

    fn source_root(&self, opt: &Options) -> std::result::Result<PathBuf, String> {
        let raw = if opt.source.trim().is_empty() {
            std::env::current_dir().map_err(|error| format!("current dir: {error}"))?
        } else {
            PathBuf::from(opt.source.trim())
        };
        let root = absolute(&raw).map_err(|error| format!("source: {error}"))?;
        if root.starts_with(&self.state_dir) {
            return Err(format!(
                "source {} is inside the update state directory {}",
                root.display(),
                self.state_dir.display()
            ));
        }
        if !root.is_dir() {
            return Err(format!("source {} is not a directory", root.display()));
        }
        Ok(root)
    }

    fn stage(&self) -> std::result::Result<StageState, String> {
        read_json(&self.stage_file, "stage state")
            .map(|value: Option<StageState>| value.unwrap_or_default())
    }

    fn active(&self) -> std::result::Result<Option<ActiveState>, String> {
        read_json(&self.active_file, "active state")
    }
}

fn stage(opt: &Options) -> std::result::Result<serde_json::Value, String> {
    let slots = Slots::resolve(opt)?;
    let source_root = slots.source_root(opt)?;
    let from_raw = if opt.from.trim().is_empty() {
        source_root.clone()
    } else {
        absolute(Path::new(opt.from.trim())).map_err(|error| format!("from: {error}"))?
    };
    if !from_raw.is_dir() {
        return Err(format!("from {} is not a directory", from_raw.display()));
    }
    if !from_raw.join("Cargo.toml").is_file()
        && !from_raw.join("web").join("package.json").is_file()
    {
        return Err(format!(
            "{} does not look like an H-Agent source tree (no Cargo.toml or web/package.json)",
            from_raw.display()
        ));
    }
    if slots.next_dir.exists() {
        if !opt.force {
            return Err(format!(
                "a staged copy already exists at {}; run `source discard` (or pass --force to replace it)",
                slots.next_dir.display()
            ));
        }
        fs::remove_dir_all(&slots.next_dir)
            .map_err(|error| format!("remove old staging {}: {error}", slots.next_dir.display()))?;
    }
    fs::create_dir_all(&slots.state_dir)
        .map_err(|error| format!("create {}: {error}", slots.state_dir.display()))?;
    let skip_prefixes = nested_skip_prefixes(&from_raw, &slots.data_dir);
    copy_tree(&from_raw, &slots.next_dir, &skip_prefixes)
        .map_err(|error| format!("copy source to {}: {error}", slots.next_dir.display()))?;
    let base_files = scan_files(&slots.next_dir)
        .map_err(|error| format!("scan {}: {error}", slots.next_dir.display()))?;
    let state = StageState {
        source_root: source_root.display().to_string(),
        staged_from: from_raw.display().to_string(),
        staged_at_ms: now_ms(),
        base_files,
        verified: None,
    };
    write_json(&slots.stage_file, &state)?;
    Ok(json!({
        "staged": true,
        "sourceRoot": source_root.display().to_string(),
        "stagedFrom": from_raw.display().to_string(),
        "nextDir": slots.next_dir.display().to_string(),
        "baseFiles": state.base_files.len(),
    }))
}

fn status(opt: &Options) -> std::result::Result<serde_json::Value, String> {
    let slots = Slots::resolve(opt)?;
    let stage = slots.stage().ok().filter(|_| slots.next_dir.is_dir());
    let active = slots.active()?;
    let backup_available = slots.backup_dir.is_dir() && active.is_some();
    let mut value = json!({
        "dataDir": slots.data_dir.display().to_string(),
        "stateDir": slots.state_dir.display().to_string(),
        "staged": stage.is_some(),
        "nextDir": slots.next_dir.display().to_string(),
        "backupDir": slots.backup_dir.display().to_string(),
        "backupAvailable": backup_available,
        "canPromote": false,
    });
    if let Some(stage) = &stage {
        let work = scan_files(&slots.next_dir).map_err(|error| format!("scan next: {error}"))?;
        let fingerprint = fingerprint_files(&work);
        let verified = stage
            .verified
            .as_ref()
            .is_some_and(|verified| verified.fingerprint == fingerprint);
        value["sourceRoot"] = json!(stage.source_root);
        value["stagedAtMs"] = json!(stage.staged_at_ms);
        value["workFingerprint"] = json!(fingerprint);
        value["verified"] = json!(verified);
        value["verifiedCommand"] = json!(stage.verified.as_ref().map(|v| &v.command));
        value["canPromote"] = json!(verified || opt.force);
    }
    if let Some(active) = &active {
        value["active"] = json!({
            "sourceRoot": active.source_root,
            "promotedAtMs": active.promoted_at_ms,
            "changedPaths": changed_paths(&active.before_files, &active.after_files),
        });
    }
    Ok(value)
}

fn verify(opt: &Options) -> std::result::Result<serde_json::Value, String> {
    if opt.verify_command.is_empty() {
        return Err(
            "no verification command; write `h-agent source verify -- cargo test ...`".into(),
        );
    }
    let slots = Slots::resolve(opt)?;
    let mut stage = slots
        .stage()
        .map_err(|error| format!("{error}; run `h-agent source stage` first"))?;
    if !slots.next_dir.is_dir() || stage.base_files.is_empty() {
        return Err(format!(
            "no staged copy at {}; run `h-agent source stage` first",
            slots.next_dir.display()
        ));
    }
    let before = scan_files(&slots.next_dir).map_err(|error| format!("scan next: {error}"))?;
    let program = &opt.verify_command[0];
    let mut command = verify_command(program, &opt.verify_command[1..]);
    command.current_dir(&slots.next_dir);
    let output = command
        .output()
        .map_err(|error| format!("start {} in {}: {error}", program, slots.next_dir.display()))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr_text = String::from_utf8_lossy(&output.stderr);
    let exit_code = output.status.code().unwrap_or(-1);
    let combined = format!("{stdout}{stderr_text}");
    let tail = tail_chars(&combined, 4000);
    if exit_code != 0 {
        return Err(format!(
            "verification command {:?} exited with {exit_code}; tail:\n{tail}",
            opt.verify_command
        ));
    }
    let after = scan_files(&slots.next_dir).map_err(|error| format!("scan next: {error}"))?;
    if before != after {
        return Err(
            "the verification command modified the staged tree; promote is still refused".into(),
        );
    }
    let fingerprint = fingerprint_files(&after);
    stage.verified = Some(Verification {
        fingerprint: fingerprint.clone(),
        command: opt.verify_command.clone(),
        at_ms: now_ms(),
        exit_code,
        output_tail: tail,
    });
    write_json(&slots.stage_file, &stage)?;
    Ok(json!({
        "verified": true,
        "fingerprint": fingerprint,
        "command": opt.verify_command,
        "exitCode": exit_code,
        "outputTail": stage.verified.as_ref().map(|v| &v.output_tail),
    }))
}

struct BuildResult {
    json: serde_json::Value,
    binary: Option<PathBuf>,
}

fn host_binary_name() -> &'static str {
    if cfg!(windows) {
        "h-agent.exe"
    } else {
        "h-agent"
    }
}

fn looks_like_h_agent(root: &Path) -> bool {
    root.join("Cargo.toml").is_file() && root.join("crates/cli/Cargo.toml").is_file()
}

fn default_target_binary(root: &Path) -> PathBuf {
    let target = match std::env::var_os("CARGO_TARGET_DIR") {
        Some(value) if !value.is_empty() => {
            let path = PathBuf::from(value);
            if path.is_absolute() {
                path
            } else {
                root.join(path)
            }
        }
        _ => root.join("target"),
    };
    target.join("release").join(host_binary_name())
}

fn explicit_binary(opt: &Options) -> std::result::Result<Option<PathBuf>, String> {
    if opt.binary.trim().is_empty() {
        return Ok(None);
    }
    let path =
        absolute(Path::new(opt.binary.trim())).map_err(|error| format!("binary: {error}"))?;
    Ok(Some(path))
}

fn auto_build_commands(root: &Path, changed: &[String]) -> Vec<(String, String)> {
    let mut commands = Vec::new();
    if root.join("web/package.json").is_file() {
        let web_changed = changed
            .iter()
            .any(|path| path.starts_with("web/") && !path.starts_with("web/dist/"));
        let dist_missing = !root.join("web/dist/index.html").is_file();
        if web_changed || dist_missing {
            let web = root.join("web");
            let line = if web.join("pnpm-lock.yaml").is_file() {
                format!("pnpm --dir \"{}\" build", web.display())
            } else if web.join("yarn.lock").is_file() {
                format!("yarn --cwd \"{}\" build", web.display())
            } else {
                format!("npm --prefix \"{}\" run build", web.display())
            };
            commands.push(("web".to_string(), line));
        }
    }
    commands.push((
        "rust".to_string(),
        "cargo build --release -p h-agent-cli".to_string(),
    ));
    commands
}

fn run_shell_line(root: &Path, line: &str) -> std::io::Result<std::process::Output> {
    #[cfg(windows)]
    {
        let mut command = Command::new("cmd");
        command.arg("/C").arg(line).current_dir(root);
        command.output()
    }
    #[cfg(not(windows))]
    {
        let mut command = Command::new("sh");
        command.arg("-c").arg(line).current_dir(root);
        command.output()
    }
}

fn build_tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    text.chars().skip(count - max).collect()
}

fn output_tail(stdout: &[u8], stderr: &[u8]) -> String {
    let out = String::from_utf8_lossy(stdout);
    let err = String::from_utf8_lossy(stderr);
    let mut combined = String::new();
    if !out.trim().is_empty() {
        combined.push_str(out.trim_end());
    }
    if !err.trim().is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(err.trim_end());
    }
    build_tail_chars(combined.trim(), 4000)
}

fn run_build(
    opt: &Options,
    root: &Path,
    changed: &[String],
) -> std::result::Result<BuildResult, String> {
    let explicit = explicit_binary(opt)?;
    if opt.no_build {
        if let Some(path) = explicit {
            if !path.is_file() {
                return Err(format!("--binary {} does not exist", path.display()));
            }
            return Ok(BuildResult {
                json: json!({
                    "status": "skipped",
                    "reason": "--no-build",
                    "binary": path.display().to_string(),
                }),
                binary: Some(path),
            });
        }
        return Ok(BuildResult {
            json: json!({"status": "skipped", "reason": "--no-build"}),
            binary: None,
        });
    }

    let commands: Vec<(String, String)> = if !opt.build_cmd.trim().is_empty() {
        vec![("custom".to_string(), opt.build_cmd.trim().to_string())]
    } else if looks_like_h_agent(root) {
        auto_build_commands(root, changed)
    } else {
        return Ok(BuildResult {
            json: json!({
                "status": "skipped",
                "reason": "no automatic build recipe for this source tree; pass --build-cmd <command>",
            }),
            binary: None,
        });
    };

    let mut reports = Vec::new();
    for (label, line) in &commands {
        let output = run_shell_line(root, line)
            .map_err(|error| format!("run {label} build `{line}`: {error}"))?;
        let code = output.status.code().unwrap_or(-1);
        let tail = output_tail(&output.stdout, &output.stderr);
        if !output.status.success() {
            let detail = if tail.is_empty() {
                String::new()
            } else {
                format!("\n{tail}")
            };
            return Err(format!(
                "{label} build failed (exit {code}): `{line}`{detail}"
            ));
        }
        reports.push(json!({
            "label": label,
            "command": line,
            "exitCode": code,
            "outputTail": tail,
        }));
    }

    let binary = if let Some(path) = explicit {
        if !path.is_file() {
            return Err(format!(
                "build finished but --binary {} does not exist",
                path.display()
            ));
        }
        Some(path)
    } else if looks_like_h_agent(root) {
        let path = default_target_binary(root);
        if !path.is_file() {
            return Err(format!(
                "build finished but the binary {} was not produced",
                path.display()
            ));
        }
        Some(path)
    } else {
        let fallback = root.join("target").join("release").join(host_binary_name());
        if fallback.is_file() {
            Some(fallback)
        } else {
            None
        }
    };
    let note = if binary.is_none() {
        "build finished, but no binary path is known; pass --binary <path> to restart a daemon"
    } else {
        ""
    };
    Ok(BuildResult {
        json: json!({
            "status": "built",
            "commands": reports,
            "binary": binary.as_ref().map(|path| path.display().to_string()),
            "note": note,
        }),
        binary,
    })
}

fn restart_after_update(
    opt: &Options,
    binary: Option<&Path>,
) -> std::result::Result<serde_json::Value, String> {
    if opt.no_restart {
        return Ok(json!({"status": "skipped", "reason": "--no-restart"}));
    }
    let Some(binary) = binary else {
        return Ok(json!({
            "status": "skipped",
            "reason": "no binary was built; pass --build-cmd or --binary to restart a daemon",
        }));
    };
    crate::daemoncmd::restart_managed(binary)
        .map_err(|error| format!("daemon restart failed: {error}"))
}

fn promote(opt: &Options) -> std::result::Result<serde_json::Value, String> {
    let slots = Slots::resolve(opt)?;
    let stage = slots
        .stage()
        .map_err(|error| format!("{error}; run `h-agent source stage` first"))?;
    if !slots.next_dir.is_dir() || stage.base_files.is_empty() {
        return Err(format!(
            "no staged copy at {}; run `h-agent source stage` first",
            slots.next_dir.display()
        ));
    }
    let source_root = PathBuf::from(&stage.source_root);
    if !source_root.is_dir() {
        return Err(format!(
            "live source {} is no longer a directory",
            source_root.display()
        ));
    }
    if source_root.starts_with(&slots.state_dir) {
        return Err("live source path points inside the update state directory".into());
    }
    let work = scan_files(&slots.next_dir).map_err(|error| format!("scan next: {error}"))?;
    let fingerprint = fingerprint_files(&work);
    match &stage.verified {
        Some(verified) if verified.fingerprint == fingerprint => {}
        Some(_) if !opt.force => {
            return Err(
                "the staged tree changed after it was verified; run `h-agent source verify -- ...` again (or pass --force)"
                    .into(),
            );
        }
        None if !opt.force => {
            return Err(
                "the staged tree has not been verified; run `h-agent source verify -- <command>` first (or pass --force)"
                    .into(),
            );
        }
        _ => {}
    }
    let base = &stage.base_files;
    let current = scan_files(&source_root).map_err(|error| format!("scan source: {error}"))?;

    let all_paths: BTreeSet<&String> = base.keys().chain(work.keys()).collect();
    let mut actions: Vec<(String, Option<String>)> = Vec::new();
    let mut conflicts: Vec<String> = Vec::new();
    for path in all_paths {
        let before = base.get(path);
        let after = work.get(path);
        if before == after {
            continue;
        }
        if current.get(path) == before {
            actions.push((path.clone(), after.cloned()));
        } else {
            conflicts.push(path.clone());
        }
    }
    if !conflicts.is_empty() && !opt.force {
        return Err(format!(
            "live source changed outside the update for {} path(s): {}\nre-stage from the current source (or resolve the files first)",
            conflicts.len(),
            conflicts.join(", ")
        ));
    }

    // Snapshot the live included files first. `backup` is the only rollback
    // slot, so the new snapshot replaces the previous one only once complete.
    let backup_new = slots.state_dir.join("backup.new");
    if backup_new.exists() {
        fs::remove_dir_all(&backup_new).map_err(|error| format!("remove backup.new: {error}"))?;
    }
    let skip_prefixes = nested_skip_prefixes(&source_root, &slots.data_dir);
    copy_tree(&source_root, &backup_new, &skip_prefixes)
        .map_err(|error| format!("snapshot source to {}: {error}", backup_new.display()))?;
    if slots.backup_dir.exists() {
        fs::remove_dir_all(&slots.backup_dir)
            .map_err(|error| format!("replace old backup: {error}"))?;
    }
    fs::rename(&backup_new, &slots.backup_dir)
        .map_err(|error| format!("activate backup {}: {error}", slots.backup_dir.display()))?;

    let mut after_files = current.clone();
    for (path, after) in &actions {
        if let Err(error) = apply_one(&source_root, &slots.next_dir, path, after.as_deref()) {
            // Best effort: put back every path this promote already touched.
            let _ = restore_paths(&source_root, &slots.backup_dir, &actions, &current);
            let _ = fs::remove_dir_all(&slots.backup_dir);
            return Err(format!("apply {path}: {error}; live source was restored"));
        }
        match after {
            Some(hash) => {
                after_files.insert(path.clone(), hash.clone());
            }
            None => {
                after_files.remove(path);
            }
        }
    }
    let changed = changed_paths(&current, &after_files);
    let build = match run_build(opt, &source_root, &changed) {
        Ok(build) => build,
        Err(error) => {
            let _ = restore_paths(&source_root, &slots.backup_dir, &actions, &current);
            let _ = fs::remove_dir_all(&slots.backup_dir);
            return Err(format!(
                "{error}\nlive source was restored; the staged copy and its verification are kept for another attempt"
            ));
        }
    };
    let active = ActiveState {
        source_root: source_root.display().to_string(),
        promoted_at_ms: now_ms(),
        before_files: current,
        after_files,
    };
    write_json(&slots.active_file, &active)?;
    let _ = fs::remove_dir_all(&slots.next_dir);
    let _ = fs::remove_file(&slots.stage_file);
    let restart = restart_after_update(opt, build.binary.as_deref())
        .map_err(|error| format!("promoted {} path(s) and built, but {error}", changed.len()))?;
    Ok(json!({
        "promoted": true,
        "sourceRoot": source_root.display().to_string(),
        "backupDir": slots.backup_dir.display().to_string(),
        "changedPaths": changed,
        "build": build.json,
        "restart": restart,
    }))
}

fn rollback(opt: &Options) -> std::result::Result<serde_json::Value, String> {
    let slots = Slots::resolve(opt)?;
    let active = slots
        .active()?
        .ok_or_else(|| "no promoted update to roll back".to_string())?;
    let source_root = PathBuf::from(&active.source_root);
    if !source_root.is_dir() {
        return Err(format!(
            "live source {} is no longer a directory",
            source_root.display()
        ));
    }
    if !slots.backup_dir.is_dir() {
        return Err(format!(
            "backup directory {} is missing",
            slots.backup_dir.display()
        ));
    }
    let current = scan_files(&source_root).map_err(|error| format!("scan source: {error}"))?;
    let paths = changed_paths(&active.before_files, &active.after_files);
    let conflicts: Vec<String> = paths
        .iter()
        .filter(|path| current.get(*path) != active.after_files.get(*path))
        .cloned()
        .collect();
    if !conflicts.is_empty() && !opt.force {
        return Err(format!(
            "live source changed after promote for {} path(s): {}\nre-stage or resolve them first (or pass --force)",
            conflicts.len(),
            conflicts.join(", ")
        ));
    }
    let actions: Vec<(String, Option<String>)> = paths
        .iter()
        .map(|path| (path.clone(), active.after_files.get(path).cloned()))
        .collect();
    let keep = slots.state_dir.join("rollback-keep");
    if keep.exists() {
        fs::remove_dir_all(&keep).map_err(|error| format!("remove rollback-keep: {error}"))?;
    }
    for path in &paths {
        if active.after_files.contains_key(path) {
            let from = source_root.join(path);
            let to = keep.join(path);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("create {}: {error}", parent.display()))?;
            }
            fs::copy(&from, &to)
                .map_err(|error| format!("save {} before rollback: {error}", from.display()))?;
        }
    }
    if let Err(error) = restore_paths(
        &source_root,
        &slots.backup_dir,
        &actions,
        &active.before_files,
    ) {
        let _ = fs::remove_dir_all(&keep);
        return Err(error);
    }
    let build = match run_build(opt, &source_root, &paths) {
        Ok(build) => build,
        Err(error) => {
            let restored = restore_paths(&source_root, &keep, &actions, &active.after_files);
            let _ = fs::remove_dir_all(&keep);
            let tail = match restored {
                Ok(()) => "live source was restored to the promoted version; backup and active state were kept for another attempt".to_string(),
                Err(restore_error) => format!(
                    "restoring the promoted version also failed ({restore_error}); backup and rollback-keep were kept"
                ),
            };
            return Err(format!("{error}\n{tail}"));
        }
    };
    let _ = fs::remove_dir_all(&keep);
    let _ = fs::remove_dir_all(&slots.backup_dir);
    let _ = fs::remove_file(&slots.active_file);
    let restart = restart_after_update(opt, build.binary.as_deref())
        .map_err(|error| format!("rolled back {} path(s) and built, but {error}", paths.len()))?;
    Ok(json!({
        "rolledBack": true,
        "sourceRoot": source_root.display().to_string(),
        "restoredPaths": paths,
        "build": build.json,
        "restart": restart,
    }))
}

fn discard(opt: &Options) -> std::result::Result<serde_json::Value, String> {
    let slots = Slots::resolve(opt)?;
    let existed = slots.next_dir.exists() || slots.stage_file.exists();
    if slots.next_dir.exists() {
        fs::remove_dir_all(&slots.next_dir).map_err(|error| format!("remove next: {error}"))?;
    }
    if slots.stage_file.exists() {
        fs::remove_file(&slots.stage_file)
            .map_err(|error| format!("remove stage state: {error}"))?;
    }
    Ok(json!({
        "discarded": existed,
        "nextDir": slots.next_dir.display().to_string(),
        "backupAvailable": slots.backup_dir.is_dir(),
    }))
}

fn changed_paths(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
) -> Vec<String> {
    let all: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    all.into_iter()
        .filter(|path| before.get(*path) != after.get(*path))
        .cloned()
        .collect()
}

fn apply_one(
    source_root: &Path,
    next_dir: &Path,
    path: &str,
    after: Option<&str>,
) -> std::io::Result<()> {
    let destination = source_root.join(path);
    match after {
        Some(_) => {
            let from = next_dir.join(path);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&from, &destination)?;
            Ok(())
        }
        None => match fs::remove_file(&destination) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        },
    }
}

/// Restore every path in `actions` to its state in the backup snapshot.
/// `present_in_backup` is the snapshot's file map: a path in it is copied back,
/// a path absent from it was added by the update and is removed.
fn restore_paths(
    source_root: &Path,
    backup_dir: &Path,
    actions: &[(String, Option<String>)],
    present_in_backup: &BTreeMap<String, String>,
) -> std::result::Result<(), String> {
    for (path, wanted) in actions {
        let _ = wanted;
        let destination = source_root.join(path);
        if present_in_backup.contains_key(path) {
            let from = backup_dir.join(path);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("create {}: {error}", parent.display()))?;
            }
            fs::copy(&from, &destination)
                .map_err(|error| format!("restore {}: {error}", destination.display()))?;
        } else if destination.is_file() {
            fs::remove_file(&destination)
                .map_err(|error| format!("remove {}: {error}", destination.display()))?;
        }
    }
    Ok(())
}

fn verify_command(program: &str, args: &[String]) -> Command {
    #[cfg(windows)]
    {
        let lower = program.to_ascii_lowercase();
        let resolved = resolve_program(program);
        let is_batch = lower.ends_with(".cmd")
            || lower.ends_with(".bat")
            || resolved.as_ref().is_some_and(|path| {
                let ext = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                ext == "cmd" || ext == "bat"
            });
        if is_batch {
            let mut command = Command::new("cmd");
            command.arg("/D").arg("/C");
            let mut line = quote_windows_arg(program);
            for arg in args {
                line.push(' ');
                line.push_str(&quote_windows_arg(arg));
            }
            command.arg(line);
            return command;
        }
    }
    let mut command = Command::new(program);
    command.args(args);
    command
}

#[cfg(windows)]
fn quote_windows_arg(value: &str) -> String {
    if !value.is_empty()
        && !value
            .chars()
            .any(|c| c.is_whitespace() || "\"&|<>^()%".contains(c))
    {
        return value.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in value.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            out.push_str(&"\\".repeat(backslashes * 2 + 1));
            out.push('"');
            backslashes = 0;
        } else {
            if backslashes > 0 {
                out.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
            }
            out.push(ch);
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

#[cfg(windows)]
fn resolve_program(program: &str) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.is_absolute() || program.contains('/') || program.contains('\\') {
        return path.is_file().then(|| path.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into());
    for dir in std::env::split_paths(&path_var) {
        let direct = dir.join(program);
        if direct.is_file() {
            return Some(direct);
        }
        for ext in pathext.split(';') {
            let ext = ext.trim();
            if ext.is_empty() {
                continue;
            }
            let candidate = dir.join(format!("{program}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Build exclusion prefixes when the data directory lives inside the source.
fn nested_skip_prefixes(root: &Path, data_dir: &Path) -> Vec<String> {
    match data_dir.strip_prefix(root) {
        Ok(relative) if !relative.as_os_str().is_empty() => vec![slash_path(relative)],
        _ => Vec::new(),
    }
}

const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    ".next",
    ".turbo",
    ".vite",
    "coverage",
    ".cache",
];

fn should_skip_dir(name: &str) -> bool {
    name == ".git"
        || name == "target"
        || name == "node_modules"
        || name == "dist"
        || name == ".next"
        || name == ".turbo"
        || name == ".vite"
        || name == "coverage"
        || name == ".cache"
}

fn should_skip_file(name: &str) -> bool {
    name == ".DS_Store"
}

fn is_prefixed(relative: &str, prefixes: &[String]) -> bool {
    prefixes.iter().any(|prefix| {
        relative == prefix
            || relative
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn scan_files(root: &Path) -> std::io::Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    let _ = SKIP_DIRS;
    scan_dir(root, "", &mut out)?;
    Ok(out)
}

fn scan_dir(dir: &Path, relative: &str, out: &mut BTreeMap<String, String>) -> std::io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let metadata = entry.metadata()?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let child_rel = if relative.is_empty() {
            name.to_string()
        } else {
            format!("{relative}/{name}")
        };
        if metadata.is_dir() {
            if should_skip_dir(&name) {
                continue;
            }
            scan_dir(&entry.path(), &child_rel, out)?;
        } else if metadata.is_file() {
            if should_skip_file(&name) || name.ends_with(".tmp") {
                continue;
            }
            out.insert(child_rel, hash_file(&entry.path())?);
        }
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path, skip_prefixes: &[String]) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    copy_dir(from, to, "", skip_prefixes)
}

fn copy_dir(
    from: &Path,
    to: &Path,
    relative: &str,
    skip_prefixes: &[String],
) -> std::io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(from)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let metadata = entry.metadata()?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy();
        let child_rel = if relative.is_empty() {
            name.to_string()
        } else {
            format!("{relative}/{name}")
        };
        if is_prefixed(&child_rel, skip_prefixes) {
            continue;
        }
        if metadata.is_dir() {
            if should_skip_dir(&name) {
                continue;
            }
            let next = to.join(name.as_ref());
            fs::create_dir_all(&next)?;
            copy_dir(&entry.path(), &next, &child_rel, skip_prefixes)?;
        } else if metadata.is_file() {
            if should_skip_file(&name) || name.ends_with(".tmp") {
                continue;
            }
            fs::copy(entry.path(), to.join(name.as_ref()))?;
        }
    }
    Ok(())
}

fn hash_file(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = 0xcbf29ce484222325u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        for byte in &buffer[..read] {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    Ok(format!("{hash:016x}"))
}

fn fingerprint_files(files: &BTreeMap<String, String>) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    let mut feed = |text: &str| {
        for byte in text.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    };
    for (path, content_hash) in files {
        feed(path);
        feed("\0");
        feed(content_hash);
        feed("\n");
    }
    format!("{hash:016x}")
}

fn absolute(path: &Path) -> std::result::Result<PathBuf, String> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| format!("current dir: {error}"))?
            .join(path)
    };
    fs::canonicalize(&joined)
        .map_err(|error| format!("{}: {error}", joined.display()))
        .map(
            |canonical| match canonical.to_string_lossy().strip_prefix(r"\\?\") {
                Some(rest) => PathBuf::from(rest),
                None => canonical,
            },
        )
}

fn slash_path(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn tail_chars(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return text.to_string();
    }
    chars[chars.len() - max..].iter().collect()
}

fn read_json<T: for<'de> Deserialize<'de>>(
    path: &Path,
    label: &str,
) -> std::result::Result<Option<T>, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| format!("{label} {} is invalid: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("read {label} {}: {error}", path.display())),
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> std::result::Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(value)
        .map_err(|error| format!("serialize {}: {error}", path.display()))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|error| format!("write {}: {error}", tmp.display()))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|error| format!("rename {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "h-agent-source-{name}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&base);
        let source = base.join("repo");
        let data = base.join("data");
        fs::create_dir_all(source.join("src")).expect("source dir");
        fs::create_dir_all(&data).expect("data dir");
        fs::write(source.join("Cargo.toml"), "[package]\nname=\"demo\"\n").expect("Cargo.toml");
        fs::write(source.join("src/lib.rs"), "pub fn version() -> u32 { 1 }\n").expect("lib.rs");
        (base, source, data)
    }

    fn verify_args() -> Vec<String> {
        #[cfg(windows)]
        {
            vec!["cmd".into(), "/C".into(), "exit 0".into()]
        }
        #[cfg(not(windows))]
        {
            vec!["true".into()]
        }
    }

    fn run_ok(args: &[&str]) -> serde_json::Value {
        let mut args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        args.push("--json".into());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args, &mut out, &mut err);
        assert_eq!(
            code,
            EXIT_OK,
            "args {args:?}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out),
            String::from_utf8_lossy(&err)
        );
        serde_json::from_slice(&out).expect("json output")
    }

    fn run_code(args: &[&str]) -> (i32, String) {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args, &mut out, &mut err);
        (code, String::from_utf8_lossy(&err).into_owned())
    }

    #[test]
    fn stage_verify_promote_and_rollback_keep_one_backup() {
        let (base, source, data) = scratch("loop");
        let source_s = source.display().to_string();
        let data_s = data.display().to_string();

        let staged = run_ok(&["stage", "--source", &source_s, "--data-dir", &data_s]);
        assert_eq!(staged["staged"], true);
        let next = data.join("source").join("next");
        assert_eq!(
            fs::read_to_string(next.join("src/lib.rs")).unwrap(),
            "pub fn version() -> u32 { 1 }\n"
        );

        // Edit the staged copy, not the live tree.
        fs::write(next.join("src/lib.rs"), "pub fn version() -> u32 { 2 }\n").unwrap();
        fs::write(next.join("NEW.txt"), "new file\n").unwrap();
        assert_eq!(
            fs::read_to_string(source.join("src/lib.rs")).unwrap(),
            "pub fn version() -> u32 { 1 }\n"
        );

        // Unverified work is refused.
        let (code, err) = run_code(&["promote", "--source", &source_s, "--data-dir", &data_s]);
        assert_eq!(code, EXIT_FAILURE);
        assert!(err.contains("not been verified"), "{err}");

        let mut verify = vec![
            "verify".to_string(),
            "--source".to_string(),
            source_s.clone(),
            "--data-dir".to_string(),
            data_s.clone(),
            "--".to_string(),
        ];
        verify.extend(verify_args());
        let mut out = Vec::new();
        let mut err_out = Vec::new();
        assert_eq!(
            run(&verify, &mut out, &mut err_out),
            EXIT_OK,
            "{}",
            String::from_utf8_lossy(&err_out)
        );

        let promoted = run_ok(&["promote", "--source", &source_s, "--data-dir", &data_s]);
        assert_eq!(promoted["promoted"], true);
        assert_eq!(
            fs::read_to_string(source.join("src/lib.rs")).unwrap(),
            "pub fn version() -> u32 { 2 }\n"
        );
        assert_eq!(
            fs::read_to_string(source.join("NEW.txt")).unwrap(),
            "new file\n"
        );
        assert!(!next.exists(), "promote consumes the staging copy");
        let backup = data.join("source").join("backup");
        assert_eq!(
            fs::read_to_string(backup.join("src/lib.rs")).unwrap(),
            "pub fn version() -> u32 { 1 }\n"
        );

        let rolled = run_ok(&["rollback", "--source", &source_s, "--data-dir", &data_s]);
        assert_eq!(rolled["rolledBack"], true);
        assert_eq!(
            fs::read_to_string(source.join("src/lib.rs")).unwrap(),
            "pub fn version() -> u32 { 1 }\n"
        );
        assert!(
            !source.join("NEW.txt").exists(),
            "rollback removes added files"
        );
        assert!(!backup.exists(), "rollback consumes the backup slot");
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn stale_verification_and_concurrent_source_edits_are_refused() {
        let (base, source, data) = scratch("conflict");
        let source_s = source.display().to_string();
        let data_s = data.display().to_string();
        run_ok(&["stage", "--source", &source_s, "--data-dir", &data_s]);
        let next = data.join("source").join("next");
        fs::write(next.join("src/lib.rs"), "pub fn version() -> u32 { 2 }\n").unwrap();

        let mut verify = vec![
            "verify".to_string(),
            "--source".to_string(),
            source_s.clone(),
            "--data-dir".to_string(),
            data_s.clone(),
            "--".to_string(),
        ];
        verify.extend(verify_args());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(run(&verify, &mut out, &mut err), EXIT_OK);

        // Editing after verification makes the recorded fingerprint stale.
        fs::write(next.join("src/lib.rs"), "pub fn version() -> u32 { 3 }\n").unwrap();
        let (code, err) = run_code(&["promote", "--source", &source_s, "--data-dir", &data_s]);
        assert_eq!(code, EXIT_FAILURE);
        assert!(err.contains("changed after it was verified"), "{err}");

        // Re-verify, then move the live tree underneath the stage.
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run(&verify, &mut out, &mut err), EXIT_OK);
        fs::write(source.join("src/lib.rs"), "pub fn version() -> u32 { 9 }\n").unwrap();
        let (code, err) = run_code(&["promote", "--source", &source_s, "--data-dir", &data_s]);
        assert_eq!(code, EXIT_FAILURE);
        assert!(err.contains("changed outside the update"), "{err}");
        assert_eq!(
            fs::read_to_string(source.join("src/lib.rs")).unwrap(),
            "pub fn version() -> u32 { 9 }\n"
        );

        // A new stage from the changed source sees the new baseline.
        run_ok(&[
            "stage",
            "--source",
            &source_s,
            "--data-dir",
            &data_s,
            "--force",
        ]);
        assert_eq!(
            fs::read_to_string(data.join("source").join("next/src/lib.rs")).unwrap(),
            "pub fn version() -> u32 { 9 }\n"
        );
        let _ = fs::remove_dir_all(base);
    }

    fn build_ok_command() -> &'static str {
        if cfg!(windows) {
            "echo built> built.txt"
        } else {
            "printf built > built.txt"
        }
    }

    #[test]
    fn build_failure_restores_live_source_and_keeps_stage_for_retry() {
        let (base, source, data) = scratch("build-fail");
        let source_s = source.display().to_string();
        let data_s = data.display().to_string();
        run_ok(&["stage", "--source", &source_s, "--data-dir", &data_s]);
        let next = data.join("source").join("next");
        fs::write(next.join("src/lib.rs"), "pub fn version() -> u32 { 2 }\n").unwrap();
        let mut verify = vec![
            "verify".to_string(),
            "--source".to_string(),
            source_s.clone(),
            "--data-dir".to_string(),
            data_s.clone(),
            "--".to_string(),
        ];
        verify.extend(verify_args());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(run(&verify, &mut out, &mut err), EXIT_OK);

        let (code, error) = run_code(&[
            "promote",
            "--source",
            &source_s,
            "--data-dir",
            &data_s,
            "--build-cmd",
            "exit 3",
            "--no-restart",
        ]);
        assert_eq!(code, EXIT_FAILURE);
        assert!(error.contains("custom build failed (exit 3)"), "{error}");
        assert!(error.contains("live source was restored"), "{error}");
        assert_eq!(
            fs::read_to_string(source.join("src/lib.rs")).unwrap(),
            "pub fn version() -> u32 { 1 }\n",
            "a failed build must not leave promoted files in the live tree"
        );
        assert_eq!(
            fs::read_to_string(next.join("src/lib.rs")).unwrap(),
            "pub fn version() -> u32 { 2 }\n",
            "the staged copy survives so the same change can be retried"
        );
        assert!(data.join("source/stage.json").is_file());
        assert!(!data.join("source/active.json").exists());
        assert!(!data.join("source/backup").exists());

        let fake_bin = source.join(if cfg!(windows) {
            "fake-bin.exe"
        } else {
            "fake-bin"
        });
        fs::write(&fake_bin, "fake").unwrap();
        let bin_s = fake_bin.display().to_string();
        let promoted = run_ok(&[
            "promote",
            "--source",
            &source_s,
            "--data-dir",
            &data_s,
            "--build-cmd",
            build_ok_command(),
            "--binary",
            &bin_s,
            "--no-restart",
        ]);
        assert_eq!(promoted["promoted"], true);
        assert_eq!(promoted["build"]["status"], "built");
        assert_eq!(
            promoted["build"]["commands"][0]["command"],
            build_ok_command()
        );
        assert_eq!(promoted["restart"]["status"], "skipped");
        assert_eq!(promoted["restart"]["reason"], "--no-restart");
        assert_eq!(
            promoted["build"]["binary"],
            absolute(&fake_bin).unwrap().display().to_string()
        );
        assert_eq!(
            fs::read_to_string(source.join("built.txt")).unwrap().trim(),
            "built"
        );
        assert_eq!(
            fs::read_to_string(source.join("src/lib.rs")).unwrap(),
            "pub fn version() -> u32 { 2 }\n"
        );

        let (code, error) = run_code(&[
            "rollback",
            "--source",
            &source_s,
            "--data-dir",
            &data_s,
            "--build-cmd",
            "exit 4",
            "--binary",
            &bin_s,
            "--no-restart",
        ]);
        assert_eq!(code, EXIT_FAILURE);
        assert!(error.contains("custom build failed (exit 4)"), "{error}");
        assert!(
            error.contains("restored to the promoted version"),
            "{error}"
        );
        assert_eq!(
            fs::read_to_string(source.join("src/lib.rs")).unwrap(),
            "pub fn version() -> u32 { 2 }\n",
            "a failed rollback build must keep the promoted version"
        );
        assert!(
            data.join("source/backup").is_dir() && data.join("source/active.json").is_file(),
            "a failed rollback build keeps the backup for another attempt"
        );

        let rolled = run_ok(&[
            "rollback",
            "--source",
            &source_s,
            "--data-dir",
            &data_s,
            "--build-cmd",
            build_ok_command(),
            "--binary",
            &bin_s,
            "--no-restart",
        ]);
        assert_eq!(rolled["rolledBack"], true);
        assert_eq!(rolled["build"]["status"], "built");
        assert_eq!(rolled["restart"]["status"], "skipped");
        assert_eq!(
            fs::read_to_string(source.join("src/lib.rs")).unwrap(),
            "pub fn version() -> u32 { 1 }\n"
        );
        assert!(!data.join("source/backup").exists());
        assert!(!data.join("source/active.json").exists());
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn auto_build_recipe_orders_web_before_rust_and_skips_clean_web() {
        let root = std::env::temp_dir().join(format!(
            "h-agent-source-recipe-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("crates/cli")).unwrap();
        fs::create_dir_all(root.join("web")).unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(
            root.join("crates/cli/Cargo.toml"),
            "[package]\nname=\"h-agent-cli\"\n",
        )
        .unwrap();
        fs::write(
            root.join("web/package.json"),
            "{\"scripts\":{\"build\":\"vite build\"}}",
        )
        .unwrap();
        let with_pnpm = auto_build_commands(&root, &["web/src/App.tsx".to_string()]);
        assert_eq!(
            with_pnpm
                .iter()
                .map(|(label, _)| label.as_str())
                .collect::<Vec<_>>(),
            vec!["web", "rust"],
            "a web change rebuilds the embedded UI before the CLI binary"
        );
        assert!(with_pnpm[0].1.contains("npm --prefix") || with_pnpm[0].1.contains("pnpm --dir"));
        assert!(with_pnpm[1]
            .1
            .contains("cargo build --release -p h-agent-cli"));

        fs::write(root.join("web/pnpm-lock.yaml"), "lockfileVersion: '9.0'\n").unwrap();
        let pnpm = auto_build_commands(&root, &["web/src/App.tsx".to_string()]);
        assert_eq!(
            pnpm[0].1,
            format!("pnpm --dir \"{}\" build", root.join("web").display())
        );

        // With dist already built, a Rust-only change does not pay for the frontend build.
        fs::create_dir_all(root.join("web/dist")).unwrap();
        fs::write(root.join("web/dist/index.html"), "<!doctype html>").unwrap();
        let rust_only = auto_build_commands(&root, &["crates/cli/src/lib.rs".to_string()]);
        assert_eq!(rust_only.len(), 1);
        assert_eq!(rust_only[0].0, "rust");
        let _ = fs::remove_dir_all(&root);
    }
}
