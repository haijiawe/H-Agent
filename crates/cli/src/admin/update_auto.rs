//! `h-agent update auto` — register and run a per-user background update check.
//!
//! `enable` writes a per-user scheduler entry (Windows Task Scheduler,
//! launchd on macOS, or a systemd user timer on Linux) that runs
//! `h-agent update auto run [--install]` on a fixed interval. `status` reports
//! the scheduler registration plus the last result stored under
//! `<home>/update/auto.json`; `disable` removes the scheduler entry. `run`
//! performs one update check (and optional install) using the normal update
//! path and records the outcome.

use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::{write_json, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

const TASK_NAME: &str = "H-Agent-AutoUpdate";
const LAUNCHD_LABEL: &str = "com.h-agent.autoupdate";
const SYSTEMD_SERVICE: &str = "h-agent-autoupdate.service";
const SYSTEMD_TIMER: &str = "h-agent-autoupdate.timer";
const DEFAULT_INTERVAL_HOURS: u64 = 24;
const MAX_INTERVAL_HOURS: u64 = 24;
const ERROR_CHARS: usize = 240;

pub const USAGE: &str = "usage: h-agent update auto <status|enable|disable|run> [flags]

Manage a per-user background update check. `enable` registers a scheduled task
that runs `h-agent update auto run` every --interval-hours (default 24, range
1-24) on this machine; `disable` removes it; `status` reports registration and
the last recorded check; `run` performs one check (used by the scheduler).

Flags:
  --json                 print one JSON object instead of a human line
  --interval-hours <n>   with enable: hours between background checks (1-24)
  --install              with enable or run: install a newer release when found
  --help                 show this message

exit: 0 completed, 1 scheduler/check failure, 2 usage error
";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct AutoState {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    interval_hours: u64,
    #[serde(default)]
    install: bool,
    #[serde(default)]
    platform: String,
    #[serde(default)]
    task_name: String,
    #[serde(default)]
    last_run_at: Option<u64>,
    #[serde(default)]
    last_status: Option<String>,
    #[serde(default)]
    last_current: Option<String>,
    #[serde(default)]
    last_latest: Option<String>,
    #[serde(default)]
    last_latest_tag: Option<String>,
    #[serde(default)]
    last_error: Option<String>,
}

impl Default for AutoState {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_hours: DEFAULT_INTERVAL_HOURS,
            install: false,
            platform: current_platform().to_string(),
            task_name: task_name().to_string(),
            last_run_at: None,
            last_status: None,
            last_current: None,
            last_latest: None,
            last_latest_tag: None,
            last_error: None,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AutoStatusReport {
    enabled: bool,
    registered: bool,
    platform: String,
    scheduler: String,
    task_name: String,
    interval_hours: u64,
    install: bool,
    state_path: String,
    last_run_at: Option<u64>,
    last_status: Option<String>,
    last_current: Option<String>,
    last_latest: Option<String>,
    last_latest_tag: Option<String>,
    last_error: Option<String>,
}

fn current_platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

fn scheduler_name(platform: &str) -> &'static str {
    match platform {
        "windows" => "schtasks",
        "macos" => "launchd",
        _ => "systemd-user",
    }
}

fn task_name() -> &'static str {
    match current_platform() {
        "macos" => LAUNCHD_LABEL,
        "windows" => TASK_NAME,
        _ => SYSTEMD_TIMER,
    }
}

fn home_dir() -> Result<PathBuf, String> {
    h_agent_config::home_dir().map_err(|err| format!("cannot locate H-Agent home: {err}"))
}

fn user_home_dir() -> Result<PathBuf, String> {
    for key in ["HOME", "USERPROFILE"] {
        if let Some(value) = std::env::var_os(key) {
            if !value.is_empty() {
                return Ok(PathBuf::from(value));
            }
        }
    }
    home_dir()
}

fn state_path(home: &Path) -> PathBuf {
    home.join("update").join("auto.json")
}

fn load_state(home: &Path) -> Result<AutoState, String> {
    let path = state_path(home);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(AutoState::default())
        }
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    let mut state: AutoState = serde_json::from_slice(&bytes)
        .map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
    if state.interval_hours == 0 || state.interval_hours > MAX_INTERVAL_HOURS {
        state.interval_hours = DEFAULT_INTERVAL_HOURS;
    }
    if state.platform.is_empty() {
        state.platform = current_platform().to_string();
    }
    if state.task_name.is_empty() {
        state.task_name = task_name().to_string();
    }
    Ok(state)
}

fn save_state(home: &Path, state: &AutoState) -> Result<(), String> {
    let path = state_path(home);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    let body = serde_json::to_string_pretty(state)
        .map_err(|error| format!("cannot serialize auto update state: {error}"))?;
    fs::write(&path, format!("{body}\n"))
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

fn scheduled_command(exe: &Path, install: bool) -> String {
    let mut command = format!("\"{}\" update auto run", exe.display());
    if install {
        command.push_str(" --install");
    }
    command
}

fn windows_create_args(exe: &Path, install: bool, interval_hours: u64) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "/Create".into(),
        "/TN".into(),
        TASK_NAME.into(),
        "/TR".into(),
        scheduled_command(exe, install).into(),
        "/F".into(),
    ];
    if interval_hours >= 24 {
        args.extend(["/SC".into(), "DAILY".into(), "/ST".into(), "03:00".into()]);
    } else {
        args.extend([
            "/SC".into(),
            "HOURLY".into(),
            "/MO".into(),
            interval_hours.to_string().into(),
        ]);
    }
    args
}

fn windows_query_args() -> Vec<OsString> {
    vec!["/Query".into(), "/TN".into(), TASK_NAME.into()]
}

fn windows_delete_args() -> Vec<OsString> {
    vec![
        "/Delete".into(),
        "/TN".into(),
        TASK_NAME.into(),
        "/F".into(),
    ]
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render_launchd_plist(exe: &Path, install: bool, interval_hours: u64) -> String {
    let mut args = String::new();
    for value in ["update", "auto", "run"] {
        args.push_str(&format!("      <string>{value}</string>\n"));
    }
    if install {
        args.push_str("      <string>--install</string>\n");
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
  <dict>
    <key>Label</key>
    <string>{label}</string>
    <key>ProgramArguments</key>
    <array>
      <string>{exe}</string>
{args}    </array>
    <key>StartInterval</key>
    <integer>{seconds}</integer>
    <key>RunAtLoad</key>
    <false/>
  </dict>
</plist>
"#,
        label = LAUNCHD_LABEL,
        exe = xml_escape(&exe.display().to_string()),
        seconds = interval_hours.saturating_mul(3600),
    )
}

fn systemd_quote(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn render_systemd_service(exe: &Path, install: bool) -> String {
    let mut exec = format!(
        "{} update auto run",
        systemd_quote(&exe.display().to_string())
    );
    if install {
        exec.push_str(" --install");
    }
    format!(
        "[Unit]\nDescription=H-Agent background update check\n\n[Service]\nType=oneshot\nExecStart={exec}\n"
    )
}

fn render_systemd_timer(interval_hours: u64) -> String {
    format!(
        "[Unit]\nDescription=Run H-Agent background update check every {interval_hours}h\n\n[Timer]\nOnBootSec=5min\nOnUnitActiveSec={interval_hours}h\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n"
    )
}

fn launchd_plist_path(user_home: &Path) -> PathBuf {
    user_home
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{LAUNCHD_LABEL}.plist"))
}

fn systemd_unit_dir(user_home: &Path) -> PathBuf {
    user_home.join(".config").join("systemd").join("user")
}

fn run_scheduler_program(program: &str, args: &[OsString]) -> Result<(), String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("cannot run {program}: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            clip(&stderr, ERROR_CHARS)
        };
        Err(format!("{program} failed: {detail}"))
    }
}

fn program_succeeds(program: &str, args: &[OsString]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn is_registered(platform: &str, user_home: &Path) -> bool {
    match platform {
        "windows" => program_succeeds("schtasks", &windows_query_args()),
        "macos" => launchd_plist_path(user_home).is_file(),
        _ => systemd_unit_dir(user_home).join(SYSTEMD_TIMER).is_file(),
    }
}

fn register_scheduler(
    platform: &str,
    user_home: &Path,
    exe: &Path,
    install: bool,
    interval_hours: u64,
) -> Result<(), String> {
    match platform {
        "windows" => run_scheduler_program(
            "schtasks",
            &windows_create_args(exe, install, interval_hours),
        ),
        "macos" => {
            let path = launchd_plist_path(user_home);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
            }
            let plist = render_launchd_plist(exe, install, interval_hours);
            fs::write(&path, plist)
                .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
            let _ = run_scheduler_program(
                "launchctl",
                &["unload".into(), path.as_os_str().to_os_string()],
            );
            run_scheduler_program(
                "launchctl",
                &["load".into(), "-w".into(), path.as_os_str().to_os_string()],
            )
        }
        _ => {
            let dir = systemd_unit_dir(user_home);
            fs::create_dir_all(&dir)
                .map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
            fs::write(
                dir.join(SYSTEMD_SERVICE),
                render_systemd_service(exe, install),
            )
            .map_err(|error| format!("cannot write systemd service: {error}"))?;
            fs::write(
                dir.join(SYSTEMD_TIMER),
                render_systemd_timer(interval_hours),
            )
            .map_err(|error| format!("cannot write systemd timer: {error}"))?;
            run_scheduler_program("systemctl", &["--user".into(), "daemon-reload".into()])?;
            run_scheduler_program(
                "systemctl",
                &[
                    "--user".into(),
                    "enable".into(),
                    "--now".into(),
                    SYSTEMD_TIMER.into(),
                ],
            )?;
            run_scheduler_program(
                "systemctl",
                &["--user".into(), "restart".into(), SYSTEMD_TIMER.into()],
            )
        }
    }
}

fn unregister_scheduler(platform: &str, user_home: &Path) -> Result<(), String> {
    match platform {
        "windows" => {
            if program_succeeds("schtasks", &windows_query_args()) {
                run_scheduler_program("schtasks", &windows_delete_args())?;
            }
            Ok(())
        }
        "macos" => {
            let path = launchd_plist_path(user_home);
            if path.is_file() {
                let _ = run_scheduler_program(
                    "launchctl",
                    &["unload".into(), path.as_os_str().to_os_string()],
                );
                fs::remove_file(&path)
                    .map_err(|error| format!("cannot remove {}: {error}", path.display()))?;
            }
            Ok(())
        }
        _ => {
            let dir = systemd_unit_dir(user_home);
            let timer = dir.join(SYSTEMD_TIMER);
            if timer.is_file() {
                let _ = run_scheduler_program(
                    "systemctl",
                    &[
                        "--user".into(),
                        "disable".into(),
                        "--now".into(),
                        SYSTEMD_TIMER.into(),
                    ],
                );
                let _ = fs::remove_file(&timer);
                let _ = fs::remove_file(dir.join(SYSTEMD_SERVICE));
                let _ =
                    run_scheduler_program("systemctl", &["--user".into(), "daemon-reload".into()]);
            }
            Ok(())
        }
    }
}

fn clip(value: &str, chars: usize) -> String {
    value
        .trim()
        .chars()
        .take(chars)
        .collect::<String>()
        .trim()
        .to_string()
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn status_report(
    home: &Path,
    user_home: &Path,
    state: &AutoState,
) -> Result<AutoStatusReport, String> {
    let platform = current_platform().to_string();
    let registered = is_registered(&platform, user_home);
    Ok(AutoStatusReport {
        enabled: state.enabled && registered,
        registered,
        scheduler: scheduler_name(&platform).to_string(),
        platform,
        task_name: task_name().to_string(),
        interval_hours: state.interval_hours,
        install: state.install,
        state_path: state_path(home).display().to_string(),
        last_run_at: state.last_run_at,
        last_status: state.last_status.clone(),
        last_current: state.last_current.clone(),
        last_latest: state.last_latest.clone(),
        last_latest_tag: state.last_latest_tag.clone(),
        last_error: state.last_error.clone(),
    })
}

fn print_status(
    report: &AutoStatusReport,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    if json {
        return if write_json(stdout, stderr, "updateAuto", report) == EXIT_OK {
            EXIT_OK
        } else {
            EXIT_FAILURE
        };
    }
    let state = if report.enabled {
        format!(
            "enabled every {}h (install: {}, scheduler: {})",
            report.interval_hours,
            if report.install { "yes" } else { "no" },
            report.scheduler
        )
    } else if report.registered {
        "scheduler registered but local state is disabled".to_string()
    } else {
        "disabled".to_string()
    };
    let mut line = format!("auto update: {state}");
    if let Some(status) = &report.last_status {
        let when = report
            .last_run_at
            .map(|secs| format!(" at unix {secs}"))
            .unwrap_or_default();
        line.push_str(&format!("; last run {status}{when}"));
    }
    if let Some(error) = &report.last_error {
        line.push_str(&format!("; last error: {error}"));
    }
    let _ = writeln!(stdout, "{line}");
    EXIT_OK
}

#[derive(Debug, PartialEq, Eq)]
struct AutoArgs {
    json: bool,
    install: bool,
    interval_hours: Option<u64>,
}

fn parse_auto_args(args: &[String], stderr: &mut dyn Write) -> Result<AutoArgs, i32> {
    let mut parsed = AutoArgs {
        json: false,
        install: false,
        interval_hours: None,
    };
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        index += 1;
        match arg {
            "--json" => parsed.json = true,
            "--install" => parsed.install = true,
            "--interval-hours" => {
                let Some(value) = args.get(index) else {
                    let _ = writeln!(
                        stderr,
                        "h-agent update auto: --interval-hours needs a value"
                    );
                    return Err(EXIT_USAGE);
                };
                let Ok(hours) = value.parse::<u64>() else {
                    let _ = writeln!(
                        stderr,
                        "h-agent update auto: --interval-hours must be an integer 1-{MAX_INTERVAL_HOURS}, got {value:?}"
                    );
                    return Err(EXIT_USAGE);
                };
                if !(1..=MAX_INTERVAL_HOURS).contains(&hours) {
                    let _ = writeln!(
                        stderr,
                        "h-agent update auto: --interval-hours must be an integer 1-{MAX_INTERVAL_HOURS}, got {hours}"
                    );
                    return Err(EXIT_USAGE);
                }
                parsed.interval_hours = Some(hours);
                index += 1;
            }
            other if other.starts_with('-') => {
                let _ = writeln!(
                    stderr,
                    "h-agent update auto: unknown flag {other:?}\n\n{USAGE}"
                );
                return Err(EXIT_USAGE);
            }
            other => {
                let _ = writeln!(
                    stderr,
                    "h-agent update auto: unexpected argument {other:?}\n\n{USAGE}"
                );
                return Err(EXIT_USAGE);
            }
        }
    }
    Ok(parsed)
}

pub fn run_auto_command(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.is_empty() {
        let _ = writeln!(stderr, "{USAGE}");
        return EXIT_USAGE;
    }
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let command = args[0].as_str();
    let rest = &args[1..];
    let parsed = match parse_auto_args(rest, stderr) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    if command != "enable" && parsed.interval_hours.is_some() {
        let _ = writeln!(
            stderr,
            "h-agent update auto: --interval-hours is only valid with enable"
        );
        return EXIT_USAGE;
    }
    if matches!(command, "status" | "disable") && parsed.install {
        let _ = writeln!(
            stderr,
            "h-agent update auto: --install is only valid with enable or run"
        );
        return EXIT_USAGE;
    }
    match command {
        "status" => {
            let home = match home_dir() {
                Ok(home) => home,
                Err(error) => {
                    let _ = writeln!(stderr, "h-agent update auto: {error}");
                    return EXIT_FAILURE;
                }
            };
            let user_home = match user_home_dir() {
                Ok(path) => path,
                Err(error) => {
                    let _ = writeln!(stderr, "h-agent update auto: {error}");
                    return EXIT_FAILURE;
                }
            };
            let state = match load_state(&home) {
                Ok(state) => state,
                Err(error) => {
                    let _ = writeln!(stderr, "h-agent update auto: {error}");
                    return EXIT_FAILURE;
                }
            };
            let report = match status_report(&home, &user_home, &state) {
                Ok(report) => report,
                Err(error) => {
                    let _ = writeln!(stderr, "h-agent update auto: {error}");
                    return EXIT_FAILURE;
                }
            };
            print_status(&report, parsed.json, stdout, stderr)
        }
        "enable" => {
            let home = match home_dir() {
                Ok(home) => home,
                Err(error) => {
                    let _ = writeln!(stderr, "h-agent update auto: {error}");
                    return EXIT_FAILURE;
                }
            };
            let user_home = match user_home_dir() {
                Ok(path) => path,
                Err(error) => {
                    let _ = writeln!(stderr, "h-agent update auto: {error}");
                    return EXIT_FAILURE;
                }
            };
            let exe = match std::env::current_exe() {
                Ok(exe) => exe,
                Err(error) => {
                    let _ = writeln!(
                        stderr,
                        "h-agent update auto: cannot locate current exe: {error}"
                    );
                    return EXIT_FAILURE;
                }
            };
            let mut state = match load_state(&home) {
                Ok(state) => state,
                Err(error) => {
                    let _ = writeln!(stderr, "h-agent update auto: {error}");
                    return EXIT_FAILURE;
                }
            };
            let interval_hours = parsed.interval_hours.unwrap_or(state.interval_hours);
            let platform = current_platform().to_string();
            if let Err(error) =
                register_scheduler(&platform, &user_home, &exe, parsed.install, interval_hours)
            {
                let _ = writeln!(stderr, "h-agent update auto: {error}");
                return EXIT_FAILURE;
            }
            state.enabled = true;
            state.interval_hours = interval_hours;
            state.install = parsed.install;
            state.platform = platform.clone();
            state.task_name = task_name().to_string();
            if let Err(error) = save_state(&home, &state) {
                let _ = unregister_scheduler(&platform, &user_home);
                let _ = writeln!(stderr, "h-agent update auto: {error}");
                return EXIT_FAILURE;
            }
            let report = match status_report(&home, &user_home, &state) {
                Ok(report) => report,
                Err(error) => {
                    let _ = writeln!(stderr, "h-agent update auto: {error}");
                    return EXIT_FAILURE;
                }
            };
            if parsed.json {
                return print_status(&report, true, stdout, stderr);
            }
            let _ = writeln!(
                stdout,
                "auto update enabled: every {}h (install: {}, scheduler: {}, task {})",
                report.interval_hours,
                if report.install { "yes" } else { "no" },
                report.scheduler,
                report.task_name
            );
            EXIT_OK
        }
        "disable" => {
            let home = match home_dir() {
                Ok(home) => home,
                Err(error) => {
                    let _ = writeln!(stderr, "h-agent update auto: {error}");
                    return EXIT_FAILURE;
                }
            };
            let user_home = match user_home_dir() {
                Ok(path) => path,
                Err(error) => {
                    let _ = writeln!(stderr, "h-agent update auto: {error}");
                    return EXIT_FAILURE;
                }
            };
            let mut state = match load_state(&home) {
                Ok(state) => state,
                Err(error) => {
                    let _ = writeln!(stderr, "h-agent update auto: {error}");
                    return EXIT_FAILURE;
                }
            };
            let platform = current_platform().to_string();
            if let Err(error) = unregister_scheduler(&platform, &user_home) {
                let _ = writeln!(stderr, "h-agent update auto: {error}");
                return EXIT_FAILURE;
            }
            state.enabled = false;
            if let Err(error) = save_state(&home, &state) {
                let _ = writeln!(stderr, "h-agent update auto: {error}");
                return EXIT_FAILURE;
            }
            let report = match status_report(&home, &user_home, &state) {
                Ok(report) => report,
                Err(error) => {
                    let _ = writeln!(stderr, "h-agent update auto: {error}");
                    return EXIT_FAILURE;
                }
            };
            if parsed.json {
                return print_status(&report, true, stdout, stderr);
            }
            let _ = writeln!(stdout, "auto update disabled");
            EXIT_OK
        }
        "run" => run_once(parsed, stdout, stderr),
        other => {
            let _ = writeln!(
                stderr,
                "h-agent update auto: unknown command {other:?}\n\n{USAGE}"
            );
            EXIT_USAGE
        }
    }
}

fn run_once(parsed: AutoArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let home = match home_dir() {
        Ok(home) => home,
        Err(error) => {
            let _ = writeln!(stderr, "h-agent update auto: {error}");
            return EXIT_FAILURE;
        }
    };
    let mut state = match load_state(&home) {
        Ok(state) => state,
        Err(error) => {
            let _ = writeln!(stderr, "h-agent update auto: {error}");
            return EXIT_FAILURE;
        }
    };
    if !state.enabled {
        let _ = writeln!(
            stderr,
            "h-agent update auto: auto update is not enabled; run `h-agent update auto enable` first"
        );
        return EXIT_FAILURE;
    }
    let mut child_args: Vec<String> = vec!["--json".to_string()];
    if state.install || parsed.install {
        child_args.push("--install".to_string());
    }
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = super::run(&child_args, &mut out, &mut err);
    state.last_run_at = Some(now_unix());
    if code != EXIT_OK {
        let error = clip(&String::from_utf8_lossy(&err), ERROR_CHARS);
        state.last_status = Some("error".to_string());
        state.last_error = Some(if error.is_empty() {
            format!("update exited with {code}")
        } else {
            error
        });
        if let Err(save_error) = save_state(&home, &state) {
            let _ = writeln!(stderr, "h-agent update auto: {save_error}");
        }
        if !err.is_empty() {
            let _ = stderr.write_all(&err);
        }
        return code;
    }
    let value: serde_json::Value = match serde_json::from_slice(&out) {
        Ok(value) => value,
        Err(error) => {
            state.last_status = Some("error".to_string());
            state.last_error = Some(format!("cannot parse update report: {error}"));
            let _ = save_state(&home, &state);
            let _ = writeln!(
                stderr,
                "h-agent update auto: cannot parse update report: {error}"
            );
            return EXIT_FAILURE;
        }
    };
    state.last_status = value
        .get("status")
        .and_then(|item| item.as_str())
        .map(str::to_string);
    state.last_current = value
        .get("current")
        .and_then(|item| item.as_str())
        .map(str::to_string);
    state.last_latest = value
        .get("latest")
        .and_then(|item| item.as_str())
        .map(str::to_string);
    state.last_latest_tag = value
        .get("latestTag")
        .and_then(|item| item.as_str())
        .map(str::to_string);
    state.last_error = None;
    if let Err(error) = save_state(&home, &state) {
        let _ = writeln!(stderr, "h-agent update auto: {error}");
        return EXIT_FAILURE;
    }
    if parsed.json {
        let _ = stdout.write_all(&out);
        return EXIT_OK;
    }
    let status = state.last_status.as_deref().unwrap_or("ok");
    let current = state.last_current.as_deref().unwrap_or("?");
    let latest = state.last_latest.as_deref().unwrap_or("?");
    let mut line = format!("auto update: {status} (current {current}, latest {latest})");
    if let Some(install) = value.get("install") {
        if let Some(asset) = install.get("asset").and_then(|item| item.as_str()) {
            let target = install
                .get("target")
                .and_then(|item| item.as_str())
                .unwrap_or("?");
            line.push_str(&format!("; installed {asset} to {target}"));
        }
    }
    let _ = writeln!(stdout, "{line}");
    EXIT_OK
}

#[cfg(test)]
#[path = "update_auto_test.rs"]
mod tests;
