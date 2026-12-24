//! `browser_check`: let the model open a local page and say what it saw.
//!
//! A coding agent can run tests, but "the page renders" is not a test result
//! until something opens the page. The repository already has a Node CDP gate
//! for H's own shell; this tool makes the same kind of evidence available
//! to a turn. It is deliberately a *check*, not a general browsing surface:
//!
//! * the URL must be loopback (`localhost`, `127.0.0.1`, `[::1]`) or a
//!   `file://` URL that resolves inside the workspace;
//! * the browser runs headless in a throw-away profile;
//! * the helper is Embedded Node 22 source, not a runner script borrowed from
//!   the checkout, so the tool works outside this repository and fails clearly
//!   when Node 22 or Edge/Chrome is missing;
//! * selectors, text, a small action list (wait/click/type/press), one
//!   screenshot under the workspace, and console errors are the whole result.
//!
//! The browser is a child of the harness, not of the shell sandbox: `browser`
//! is a platform capability like `web_fetch`, so the policy prompt is the gate.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use h_agent_exec::{Command, Pipe, Result as ExecResult, Runner};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::builtin::remote_fs::{normalize_relative, RemoteFs, RemoteFsError};
use crate::contract::{
    decode_args, Call, Result, CODE_DENIED, CODE_IO_ERROR, CODE_NOT_FOUND, CODE_OUTSIDE_WORKSPACE,
    ERR_BAD_ARGS,
};
use crate::remote::shell_quote;
use crate::Tool;

pub const CODE_BAD_URL: &str = "browser_url_refused";
pub const CODE_RUNTIME_MISSING: &str = "browser_runtime_missing";
pub const CODE_BROWSER_MISSING: &str = "browser_not_found";
pub const CODE_CHECK_FAILED: &str = "browser_check_failed";

const HELPER: &str = include_str!("browser_helper.mjs");
const DEFAULT_WIDTH: u32 = 1440;
const DEFAULT_HEIGHT: u32 = 900;
const DEFAULT_TIMEOUT_MS: u32 = 15_000;
const MAX_SELECTORS: usize = 50;
const MAX_TEXT_CHECKS: usize = 50;
const MAX_ACTIONS: usize = 20;
const MAX_URL_BYTES: usize = 4096;
const MAX_HELPER_BYTES: usize = 2 << 20;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Args {
    url: String,
    allow_remote: bool,
    selectors: Vec<String>,
    text: Vec<String>,
    actions: Vec<Value>,
    screenshot: Option<String>,
    width: u32,
    height: u32,
    timeout_ms: u32,
    fail_on_console_error: Option<bool>,
    allow_console: Vec<String>,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            url: String::new(),
            allow_remote: false,
            selectors: Vec::new(),
            text: Vec::new(),
            actions: Vec::new(),
            screenshot: None,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            fail_on_console_error: None,
            allow_console: Vec::new(),
        }
    }
}

/// The tool. `runner` is injectable for tests; production uses [`Pipe`], which
/// gives the helper a deadline and keeps its output bounded.
pub struct BrowserCheck {
    runner: Option<Arc<dyn Runner + Send + Sync>>,
}

impl BrowserCheck {
    pub fn new() -> Self {
        Self { runner: None }
    }

    pub fn with_runner(mut self, runner: Arc<dyn Runner + Send + Sync>) -> Self {
        self.runner = Some(runner);
        self
    }

    /// Is this machine able to run the helper at all?
    ///
    /// The tool is advertised only when both halves exist: Node 22 (for the
    /// global `WebSocket`) and a Chromium browser. A tool that can only fail is
    /// worse than an absent one, so wiring asks this once at startup.
    pub fn available() -> bool {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(|| node_is_new_enough() && find_browser().is_some())
    }

    fn run_helper(&self, command: Command) -> std::result::Result<ExecResult, String> {
        match &self.runner {
            Some(runner) => runner.run(command).map_err(|error| error.to_string()),
            None => Pipe.run(command).map_err(|error| error.to_string()),
        }
    }
}

pub(crate) fn node_program() -> String {
    std::env::var("H_AGENT_NODE").unwrap_or_else(|_| "node".to_string())
}

fn node_is_new_enough() -> bool {
    let output = std::process::Command::new(node_program())
        .arg("--version")
        .output();
    let Ok(output) = output else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let version = String::from_utf8_lossy(&output.stdout);
    let version = version.trim().trim_start_matches('v');
    version
        .split('.')
        .next()
        .and_then(|major| major.parse::<u32>().ok())
        .is_some_and(|major| major >= 22)
}

/// The Chromium browser this machine will use. `H_AGENT_BROWSER` wins; the
/// fallback mirrors the helper's own discovery order so the tool list and the
/// runtime agree.
pub(crate) fn find_browser() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(explicit) = std::env::var_os("H_AGENT_BROWSER") {
        candidates.push(PathBuf::from(explicit));
    }
    #[cfg(windows)]
    {
        let roots = [
            std::env::var_os("ProgramFiles(x86)"),
            std::env::var_os("ProgramFiles"),
            std::env::var_os("LOCALAPPDATA"),
        ];
        for root in roots.into_iter().flatten() {
            let root = PathBuf::from(root);
            candidates.push(root.join("Microsoft/Edge/Application/msedge.exe"));
            candidates.push(root.join("Google/Chrome/Application/chrome.exe"));
        }
        if let Some(home) = std::env::var_os("USERPROFILE") {
            let local = PathBuf::from(home).join("AppData/Local");
            candidates.push(local.join("Microsoft/Edge/Application/msedge.exe"));
            candidates.push(local.join("Google/Chrome/Application/chrome.exe"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        for path in [
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ] {
            candidates.push(PathBuf::from(path));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for path in [
            "/usr/bin/microsoft-edge",
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
        ] {
            candidates.push(PathBuf::from(path));
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

impl Default for BrowserCheck {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for BrowserCheck {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "browser_check".into(),
            description: "Open a page in headless Edge/Chrome and verify it: title, visible \
                selectors, required text, action results, optional screenshot under the \
                workspace, and console errors.\n\n\
                URLs: loopback http(s) (localhost, 127.0.0.1, [::1]) or file:// inside the \
                workspace by default; set allowRemote for an ordinary http(s) site. Other \
                schemes stay refused.\n\n\
                A check, not a browser: every call gets a throw-away profile and starts fresh. \
                Use browser_session when several actions must share one page. Requires Node 22 \
                and Edge/Chrome on this machine."
                .into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "url":{"type":"string","description":"Loopback http(s), workspace file://, or http(s) with allowRemote."},
                    "allowRemote":{"type":"boolean","description":"Allow an ordinary http(s) URL. Default false."},
                    "selectors":{"type":"array","items":{"type":"string"},"maxItems":50,"description":"CSS selectors that must exist and be visible."},
                    "text":{"type":"array","items":{"type":"string"},"maxItems":50,"description":"Exact strings that must appear in document.body.innerText."},
                    "actions":{"type":"array","maxItems":20,"description":"Ordered steps: {action:\"wait\",selector}, {action:\"click\",selector}, {action:\"type\",selector,text}, {action:\"press\",key}.","items":{"type":"object"}},
                    "screenshot":{"type":"string","description":"Workspace-relative PNG path."},
                    "width":{"type":"integer","minimum":320,"maximum":4096,"description":"Default 1440."},
                    "height":{"type":"integer","minimum":320,"maximum":4096,"description":"Default 900."},
                    "timeoutMs":{"type":"integer","minimum":1000,"maximum":60000,"description":"Whole check. Default 15000."},
                    "failOnConsoleError":{"type":"boolean","description":"Default true."},
                    "allowConsole":{"type":"array","items":{"type":"string"},"description":"Error text or URL fragments to ignore."}
                },
                "required":["url"]
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: Args = match serde_json::from_value(call.args.clone()) {
            Ok(args) => args,
            Err(err) => {
                return Result::error(ERR_BAD_ARGS, format!("browser_check: {err}"));
            }
        };
        let timeout_ms = args.timeout_ms;
        if !(1_000..=60_000).contains(&timeout_ms) {
            return Result::error(
                ERR_BAD_ARGS,
                "browser_check: timeoutMs must be between 1000 and 60000",
            );
        }
        if !(320..=4096).contains(&args.width) || !(320..=4096).contains(&args.height) {
            return Result::error(
                ERR_BAD_ARGS,
                "browser_check: width and height must be between 320 and 4096",
            );
        }
        if args.selectors.len() > MAX_SELECTORS || args.text.len() > MAX_TEXT_CHECKS {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "browser_check: at most {} selectors and {} text checks",
                    MAX_SELECTORS, MAX_TEXT_CHECKS
                ),
            );
        }
        if args
            .selectors
            .iter()
            .any(|selector| selector.trim().is_empty())
            || args.text.iter().any(|text| text.is_empty())
        {
            return Result::error(
                ERR_BAD_ARGS,
                "browser_check: selectors and text checks must be non-empty",
            );
        }
        if args
            .screenshot
            .as_deref()
            .is_some_and(|path| path.trim().is_empty())
        {
            return Result::error(ERR_BAD_ARGS, "browser_check: screenshot path is empty");
        }
        if args.actions.len() > MAX_ACTIONS {
            return Result::error(
                ERR_BAD_ARGS,
                format!("browser_check: at most {MAX_ACTIONS} actions"),
            );
        }
        if args.url.len() > MAX_URL_BYTES {
            return Result::error(ERR_BAD_ARGS, "browser_check: url is too long");
        }
        if let Err(message) = validate_url(&args.url, &call.workspace, args.allow_remote) {
            return Result::error(CODE_BAD_URL, message);
        }

        let screenshot = match args.screenshot.as_deref() {
            Some(raw) => match crate::path::resolve(&call.workspace, raw) {
                Ok(path) => {
                    if let Some(relative) = crate::path::rel(&call.workspace, &path) {
                        Some((relative, path))
                    } else {
                        return Result::error(
                            crate::CODE_OUTSIDE_WORKSPACE,
                            format!("browser_check: screenshot {raw:?} is outside the workspace"),
                        );
                    }
                }
                Err(err) => {
                    let code = if crate::path::is_outside(&err) {
                        crate::CODE_OUTSIDE_WORKSPACE
                    } else {
                        CODE_IO_ERROR
                    };
                    return Result::error(code, format!("browser_check: screenshot: {err}"));
                }
            },
            None => None,
        };

        let helper = match write_helper("agent-browser-check") {
            Ok(path) => path,
            Err(err) => {
                return Result::error(
                    CODE_RUNTIME_MISSING,
                    format!("browser_check: cannot write Node helper: {err}"),
                )
            }
        };

        let spec = json!({
            "url": args.url,
            "allowRemote": args.allow_remote,
            "workspace": call.workspace,
            "selectors": args.selectors,
            "text": args.text,
            "actions": args.actions,
            "screenshot": screenshot.as_ref().map(|(_, path)| path.to_string_lossy().to_string()),
            "width": args.width,
            "height": args.height,
            "timeoutMs": timeout_ms,
            "failOnConsoleError": args.fail_on_console_error.unwrap_or(true),
            "allowConsole": args.allow_console,
            "browser": find_browser().map(|path| path.to_string_lossy().to_string()),
        });
        let payload = match serde_json::to_vec(&spec) {
            Ok(payload) => payload,
            Err(err) => {
                let _ = fs::remove_file(&helper);
                return Result::error(
                    ERR_BAD_ARGS,
                    format!("browser_check: encode request: {err}"),
                );
            }
        };

        let node = node_program();
        let command = Command::new(node)
            .arg(helper.to_string_lossy().to_string())
            .dir(call.workspace.clone())
            .stdin(payload)
            .timeout(Duration::from_millis(u64::from(timeout_ms) + 10_000))
            .max_output_bytes(MAX_HELPER_BYTES);
        let execution = self.run_helper(command);
        let _ = fs::remove_file(&helper);

        let execution = match execution {
            Ok(execution) => execution,
            Err(err) => {
                return Result::error(
                    CODE_RUNTIME_MISSING,
                    format!("browser_check: cannot run Node 22 helper: {err}"),
                );
            }
        };
        let stdout = String::from_utf8_lossy(&execution.stdout);
        let stderr = String::from_utf8_lossy(&execution.stderr);
        let report: Value = match serde_json::from_str(stdout.trim()) {
            Ok(value) => value,
            Err(_) => {
                let tail = stderr.trim();
                let tail = if tail.len() > 800 {
                    &tail[tail.len() - 800..]
                } else {
                    tail
                };
                return Result::error(
                    CODE_RUNTIME_MISSING,
                    format!(
                        "browser_check: Node helper did not return JSON (exit {}): {}{}",
                        execution.exit_code,
                        tail,
                        if execution.truncated {
                            " [truncated]"
                        } else {
                            ""
                        }
                    ),
                );
            }
        };
        let ok = report.get("ok").and_then(Value::as_bool).unwrap_or(false);
        if !ok {
            let code = report
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or(CODE_CHECK_FAILED)
                .to_string();
            let message = report
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("browser check failed")
                .to_string();
            return Result::error(code, format!("browser_check: {message}"))
                .with_meta("browserReport", report);
        }

        let title = report.get("title").and_then(Value::as_str).unwrap_or("");
        let mut lines = vec![format!(
            "browser_check: ok title={:?} url={:?}",
            title, args.url
        )];
        if let Some(selectors) = report.get("selectors").and_then(Value::as_array) {
            for selector in selectors {
                if let Some(name) = selector.get("selector").and_then(Value::as_str) {
                    lines.push(format!("visible: {name}"));
                }
            }
        }
        if let Some(texts) = report.get("text").and_then(Value::as_array) {
            for text in texts {
                if let Some(needle) = text.get("text").and_then(Value::as_str) {
                    lines.push(format!("text: {needle:?}"));
                }
            }
        }
        if let Some(actions) = report.get("actions").and_then(Value::as_array) {
            for action in actions {
                if let Some(kind) = action.get("action").and_then(Value::as_str) {
                    lines.push(format!("action: {kind}"));
                }
            }
        }
        if let Some((relative, _)) = &screenshot {
            let bytes = report
                .get("screenshot")
                .and_then(|shot| shot.get("bytes"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            lines.push(format!("screenshot: {relative} ({bytes} bytes)"));
        }
        if let Some(console) = report.get("console").and_then(Value::as_array) {
            lines.push(format!("consoleErrors: {}", console.len()));
        }
        Result::ok(lines.join("\n"))
            .with_meta("browserReport", report)
            .with_meta(
                "screenshotPath",
                screenshot
                    .as_ref()
                    .map(|(relative, _)| json!(relative))
                    .unwrap_or(Value::Null),
            )
    }
}

/// `browser_check` for a `--ssh-fs` session.
///
/// The Node helper and its request are written into the remote workspace and
/// executed there with `node`; screenshots stay on the remote host. This is
/// deliberately a separate tool rather than a flag on the local one: the
/// browser executable, filesystem and URL rules all belong to the SSH host,
/// not to this process.
pub struct RemoteBrowserCheck {
    fs: RemoteFs,
}

impl RemoteBrowserCheck {
    pub fn new(fs: RemoteFs) -> Self {
        Self { fs }
    }

    /// Probe the host before advertising the tool. A missing Node 22 or
    /// browser means the tool is absent from the model's list rather than
    /// present and always-failing.
    pub fn available(fs: &RemoteFs) -> bool {
        const PROBE: &str = r#"command -v node >/dev/null 2>&1 || exit 1
major=$(node --version 2>/dev/null | sed 's/^v//' | cut -d. -f1)
[ -n "$major" ] && [ "$major" -ge 22 ] || exit 1
for browser in /usr/bin/microsoft-edge /usr/bin/google-chrome /usr/bin/google-chrome-stable /usr/bin/chromium /usr/bin/chromium-browser /snap/bin/chromium; do
  [ -x "$browser" ] && exit 0
done
exit 1
"#;
        fs.run_raw(PROBE, None, Duration::from_secs(8), 32 * 1024)
            .map(|result| result.exit_code == 0)
            .unwrap_or(false)
    }

    fn remote_error(op: &str, error: RemoteFsError) -> Result {
        let code = match error {
            RemoteFsError::Invalid(_) => ERR_BAD_ARGS,
            RemoteFsError::Outside(_) => CODE_OUTSIDE_WORKSPACE,
            RemoteFsError::NotFound(_) | RemoteFsError::NotAFile(_) => CODE_NOT_FOUND,
            RemoteFsError::Denied(_) => CODE_DENIED,
            RemoteFsError::Unsupported(_) | RemoteFsError::Connection(_) | RemoteFsError::Io(_) => {
                CODE_IO_ERROR
            }
        };
        Result::error(code, format!("browser_check: {op}: {error}"))
    }
}

impl Tool for RemoteBrowserCheck {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        let mut spec = BrowserCheck::new().spec();
        spec.description = format!(
            "Run a browser check on the SSH host {} in its workspace {}. The check, its screenshots and every file URL are remote: the Node 22 helper is written into the remote workspace, launched with `node`, and the page is loaded there. Only loopback HTTP(S), ordinary HTTP(S) when allowRemote is true, and file:/// URLs under the remote workspace are accepted. H does not run a local browser for this call, does not download the page, and does not fetch or inspect the remote screenshot; it reports the helper's JSON, including screenshot bytes and path. If the remote helper cannot start, the call says so instead of falling back to this machine.",
            self.fs.target(),
            self.fs.workspace()
        );
        spec
    }

    fn call(&self, call: Call) -> Result {
        let args: Args = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if !(1_000..=60_000).contains(&args.timeout_ms) {
            return Result::error(
                ERR_BAD_ARGS,
                "browser_check: timeoutMs must be between 1000 and 60000",
            );
        }
        if args.width < 320 || args.width > 4096 || args.height < 320 || args.height > 4096 {
            return Result::error(
                ERR_BAD_ARGS,
                "browser_check: width and height must be between 320 and 4096",
            );
        }
        if args.selectors.len() > MAX_SELECTORS || args.text.len() > MAX_TEXT_CHECKS {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "browser_check: at most {} selectors and {} text checks",
                    MAX_SELECTORS, MAX_TEXT_CHECKS
                ),
            );
        }
        if args
            .selectors
            .iter()
            .any(|selector| selector.trim().is_empty())
            || args.text.iter().any(|text| text.is_empty())
        {
            return Result::error(
                ERR_BAD_ARGS,
                "browser_check: selectors and text checks must be non-empty",
            );
        }
        if args
            .screenshot
            .as_deref()
            .is_some_and(|path| path.trim().is_empty())
        {
            return Result::error(ERR_BAD_ARGS, "browser_check: screenshot path is empty");
        }
        if args.actions.len() > MAX_ACTIONS {
            return Result::error(
                ERR_BAD_ARGS,
                format!("browser_check: at most {MAX_ACTIONS} actions"),
            );
        }
        if args.url.len() > MAX_URL_BYTES {
            return Result::error(ERR_BAD_ARGS, "browser_check: url is too long");
        }
        if let Err(message) = self.validate_remote_url(&args.url, args.allow_remote) {
            return Result::error(CODE_BAD_URL, message);
        }

        let screenshot = match args.screenshot.as_deref() {
            Some(raw) => {
                let relative =
                    match normalize_relative(raw) {
                        Ok(relative) if relative != "." => relative,
                        Ok(_) => return Result::error(
                            ERR_BAD_ARGS,
                            "browser_check: screenshot must be a file path, not the workspace root",
                        ),
                        Err(err) => return Self::remote_error("screenshot", err),
                    };
                // Create the parent directory and prove the target stays in
                // the workspace before the helper starts. Do not truncate: the
                // helper writes only when the check succeeds, and a failed
                // check must not destroy a file that was already there.
                if let Err(err) = self.fs.prepare_write(&relative) {
                    return Self::remote_error("screenshot", err);
                }
                Some(relative)
            }
            None => None,
        };

        let index = REMOTE_NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = format!(
            ".h-agent/browser-checks/{}-{}-{}",
            std::process::id(),
            index,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        );
        let helper = format!("{dir}/helper.mjs");
        let request = format!("{dir}/request.json");
        if let Err(err) = self.fs.write(&helper, HELPER.as_bytes()) {
            return Self::remote_error("write helper", err);
        }

        let workspace = self.fs.workspace();
        let root = workspace.trim_end_matches('/');
        let root = if root.is_empty() { "" } else { root };
        let screenshot = screenshot.map(|relative| {
            let absolute = format!("{root}/{relative}");
            (relative, absolute)
        });
        let timeout_ms = args.timeout_ms;
        let spec = json!({
            "url": args.url,
            "allowRemote": args.allow_remote,
            "workspace": workspace,
            "selectors": args.selectors,
            "text": args.text,
            "actions": args.actions,
            "screenshot": screenshot.as_ref().map(|(_, absolute)| absolute.clone()),
            "width": args.width,
            "height": args.height,
            "timeoutMs": timeout_ms,
            "failOnConsoleError": args.fail_on_console_error.unwrap_or(true),
            "allowConsole": args.allow_console,
        });
        let payload = match serde_json::to_vec(&spec) {
            Ok(payload) => payload,
            Err(err) => {
                let _ = self.fs.run_raw(
                    &format!("rm -rf -- {}", shell_quote(&dir)),
                    None,
                    Duration::from_secs(5),
                    64 * 1024,
                );
                return Result::error(
                    ERR_BAD_ARGS,
                    format!("browser_check: encode request: {err}"),
                );
            }
        };
        if let Err(err) = self.fs.write(&request, &payload) {
            let _ = self.fs.run_raw(
                &format!("rm -rf -- {}", shell_quote(&dir)),
                None,
                Duration::from_secs(5),
                64 * 1024,
            );
            return Self::remote_error("write request", err);
        }

        let command = format!("node {} < {}", shell_quote(&helper), shell_quote(&request));
        let execution = self.fs.run_raw(
            &command,
            None,
            Duration::from_millis(u64::from(timeout_ms) + 10_000),
            MAX_HELPER_BYTES,
        );
        let execution = match execution {
            Ok(execution) => execution,
            Err(err) => {
                let _ = self.fs.run_raw(
                    &format!("rm -rf -- {}", shell_quote(&dir)),
                    None,
                    Duration::from_secs(5),
                    64 * 1024,
                );
                return Self::remote_error("run Node 22 helper", err);
            }
        };
        let _ = self.fs.run_raw(
            &format!("rm -rf -- {}", shell_quote(&dir)),
            None,
            Duration::from_secs(5),
            64 * 1024,
        );

        let stdout = String::from_utf8_lossy(&execution.stdout);
        let stderr = String::from_utf8_lossy(&execution.stderr);
        let report: Value = match serde_json::from_str(stdout.trim()) {
            Ok(value) => value,
            Err(_) => {
                let tail = stderr.trim();
                let tail = if tail.len() > 800 {
                    &tail[tail.len() - 800..]
                } else {
                    tail
                };
                return Result::error(
                    CODE_RUNTIME_MISSING,
                    format!(
                        "browser_check: remote Node helper did not return JSON (exit {}): {}{}",
                        execution.exit_code,
                        tail,
                        if execution.truncated {
                            " [truncated]"
                        } else {
                            ""
                        }
                    ),
                )
                .with_meta("remoteTarget", json!(self.fs.target()))
                .with_meta("remoteWorkspace", json!(self.fs.workspace()));
            }
        };

        let ok = report.get("ok").and_then(Value::as_bool).unwrap_or(false);
        if !ok {
            let code = report
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or(CODE_CHECK_FAILED)
                .to_string();
            let message = report
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("browser check failed")
                .to_string();
            return Result::error(code, format!("browser_check: {message}"))
                .with_meta("browserReport", report)
                .with_meta("remoteTarget", json!(self.fs.target()))
                .with_meta("remoteWorkspace", json!(self.fs.workspace()));
        }

        let title = report.get("title").and_then(Value::as_str).unwrap_or("");
        let mut lines = vec![format!(
            "browser_check: ok title={:?} url={:?} [remote {}]",
            title,
            args.url,
            self.fs.target()
        )];
        if let Some(selectors) = report.get("selectors").and_then(Value::as_array) {
            for selector in selectors {
                if let Some(name) = selector.get("selector").and_then(Value::as_str) {
                    lines.push(format!("visible: {name}"));
                }
            }
        }
        if let Some(texts) = report.get("text").and_then(Value::as_array) {
            for text in texts {
                if let Some(needle) = text.get("text").and_then(Value::as_str) {
                    lines.push(format!("text: {needle:?}"));
                }
            }
        }
        if let Some(actions) = report.get("actions").and_then(Value::as_array) {
            for action in actions {
                if let Some(kind) = action.get("action").and_then(Value::as_str) {
                    lines.push(format!("action: {kind}"));
                }
            }
        }
        if let Some((relative, absolute)) = &screenshot {
            let bytes = report
                .get("screenshot")
                .and_then(|shot| shot.get("bytes"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            lines.push(format!(
                "screenshot: {relative} ({bytes} bytes) [remote: {absolute}]"
            ));
        }
        if let Some(console) = report.get("console").and_then(Value::as_array) {
            lines.push(format!("consoleErrors: {}", console.len()));
        }
        Result::ok(lines.join("\n"))
            .with_meta("browserReport", report)
            .with_meta(
                "screenshotPath",
                screenshot
                    .as_ref()
                    .map(|(relative, _)| json!(relative))
                    .unwrap_or(Value::Null),
            )
            .with_meta(
                "screenshotRemotePath",
                screenshot
                    .as_ref()
                    .map(|(_, absolute)| json!(absolute))
                    .unwrap_or(Value::Null),
            )
            .with_meta("remoteTarget", json!(self.fs.target()))
            .with_meta("remoteWorkspace", json!(self.fs.workspace()))
    }
}

impl RemoteBrowserCheck {
    fn validate_remote_url(
        &self,
        url: &str,
        allow_remote: bool,
    ) -> std::result::Result<(), String> {
        let trimmed = url.trim();
        if !trimmed.starts_with("file://") {
            return validate_url(trimmed, self.fs.workspace(), allow_remote);
        }
        let Some(rest) = trimmed.strip_prefix("file://") else {
            return validate_url(trimmed, self.fs.workspace(), allow_remote);
        };
        if !rest.starts_with('/') || rest.contains('?') || rest.contains('#') {
            return Err("browser_check: file URL must be an absolute file:/// path".into());
        }
        let decoded = h_agent_core::codec::percent_decode(rest);
        let workspace = self.fs.workspace().trim_end_matches('/');
        let workspace = if workspace.is_empty() { "/" } else { workspace };
        let relative = if decoded == workspace {
            ".".to_string()
        } else if let Some(relative) = decoded.strip_prefix(&format!("{workspace}/")) {
            relative.to_string()
        } else {
            return Err(format!(
                "browser_check: file URL is outside the remote workspace {workspace:?}"
            ));
        };
        self.fs
            .stat(&relative)
            .map(|_| ())
            .map_err(|err| format!("browser_check: file URL: {err}"))
    }
}

static REMOTE_NEXT: AtomicUsize = AtomicUsize::new(0);

/// Create a fresh helper file next to the system temp directory.
///
/// `create_new` means an existing path (including a planted symlink) is refused
/// rather than followed; the random suffix keeps an attacker from predicting the
/// name, and Unix creates the file with private permissions from its first byte.
pub(crate) fn write_helper(prefix: &str) -> std::io::Result<PathBuf> {
    for _ in 0..16 {
        let id = h_agent_core::new_id().map_err(|error| std::io::Error::other(error.message()))?;
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{id}.mjs", std::process::id()));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(HELPER.as_bytes()).and_then(|_| file.flush()) {
                    let _ = fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!("{prefix}: could not create a unique helper file"),
    ))
}

/// Accept loopback HTTP(S), ordinary HTTP(S) when `allow_remote` is set, and
/// `file://` URLs that resolve under the workspace.
pub(crate) fn validate_url(
    url: &str,
    workspace: &str,
    allow_remote: bool,
) -> std::result::Result<(), String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("browser_check: url is required".into());
    }
    if let Some(rest) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
    {
        if rest.contains('@') {
            return Err("browser_check: URL userinfo is refused".into());
        }
        let authority = rest
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let host = if authority.starts_with('[') {
            authority
                .split(']')
                .next()
                .unwrap_or(&authority)
                .trim_start_matches('[')
        } else {
            authority.split(':').next().unwrap_or(&authority)
        };
        if host.is_empty() {
            return Err("browser_check: URL host is empty".into());
        }
        if allow_remote || matches!(host, "localhost" | "127.0.0.1" | "::1") {
            return Ok(());
        }
        return Err(format!(
            "browser_check: URL host {host:?} is not loopback; only localhost, 127.0.0.1 and [::1] are accepted unless allowRemote is true"
        ));
    }

    if let Some(rest) = trimmed.strip_prefix("file://") {
        if !rest.starts_with('/') || rest.contains('?') || rest.contains('#') {
            return Err("browser_check: file URL must be an absolute file:/// path".into());
        }
        let decoded = h_agent_core::codec::percent_decode(rest);
        let path = file_url_path(&decoded);
        return match crate::path::resolve(workspace, &path) {
            Ok(_) => Ok(()),
            Err(err) if crate::path::is_outside(&err) => Err(format!(
                "browser_check: file URL is outside the workspace: {err}"
            )),
            Err(err) => Err(format!("browser_check: file URL: {err}")),
        };
    }

    Err("browser_check: only loopback http(s) and local file:// URLs are accepted".into())
}

fn file_url_path(decoded: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let bytes = decoded.as_bytes();
        if decoded.starts_with('/')
            && bytes.len() >= 3
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
        {
            return PathBuf::from(&decoded[1..]);
        }
    }
    PathBuf::from(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::Mutex;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agent-browser-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    fn call(workspace: &Path, args: Value) -> Call {
        Call::new(
            "c1",
            "browser_check",
            args,
            workspace.to_string_lossy().to_string(),
        )
    }

    #[derive(Default)]
    struct FakeRunner {
        result: Mutex<Option<h_agent_core::Result<ExecResult>>>,
        commands: Mutex<Vec<Command>>,
    }

    impl Runner for FakeRunner {
        fn run(&self, command: Command) -> h_agent_core::Result<ExecResult> {
            self.commands
                .lock()
                .expect("commands")
                .push(command.clone());
            self.result
                .lock()
                .expect("result")
                .take()
                .unwrap_or_else(|| {
                    Err(h_agent_core::Error::new(
                        h_agent_core::ErrorKind::Io,
                        "no result",
                    ))
                })
        }
    }

    fn exec_result(stdout: &str, exit_code: i32) -> ExecResult {
        ExecResult {
            exit_code,
            stdout: stdout.as_bytes().to_vec(),
            stderr: Vec::new(),
            duration: Duration::ZERO,
            truncated: false,
            cancelled: false,
        }
    }

    #[test]
    fn the_schema_says_local_only_and_names_the_actions() {
        let spec = BrowserCheck::new().spec();
        assert_eq!(spec.name, "browser_check");
        let description = &spec.description;
        assert!(description.contains("loopback"));
        assert!(description.contains("file://"));
        assert_eq!(spec.schema["properties"]["allowRemote"]["type"], "boolean");
        let actions = &spec.schema["properties"]["actions"];
        assert_eq!(actions["maxItems"], 20);
        assert_eq!(spec.schema["required"][0], "url");
    }

    #[test]
    fn allow_remote_opens_http_but_keeps_file_and_userinfo_closed() {
        let dir = scratch("remote-opt-in");
        for url in ["https://example.com/", "http://192.168.1.1/app"] {
            validate_url(url, &dir.to_string_lossy(), true)
                .unwrap_or_else(|err| panic!("{url}: {err}"));
        }
        let outside = std::env::temp_dir().join("agent-browser-remote-outside.html");
        fs::write(&outside, "outside").expect("outside file");
        let outside_url = format!("file:///{}", outside.to_string_lossy().replace('\\', "/"));
        let err = validate_url(&outside_url, &dir.to_string_lossy(), true).expect_err("outside");
        assert!(err.contains("outside the workspace"), "{err}");
        for url in ["https://user@example.com/", "http:///no-host"] {
            let err = validate_url(url, &dir.to_string_lossy(), true).expect_err(url);
            assert!(
                err.contains("userinfo") || err.contains("host is empty"),
                "{err}"
            );
        }
        let _ = fs::remove_file(outside);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_remote_url_is_refused_before_node_runs() {
        let runner = Arc::new(FakeRunner::default());
        let tool = BrowserCheck::new().with_runner(runner.clone());
        let dir = scratch("remote");
        let result = tool.call(call(&dir, json!({"url": "https://example.com/"})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_BAD_URL);
        assert!(runner.commands.lock().expect("commands").is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn userinfo_and_public_ip_hosts_are_refused() {
        let dir = scratch("hosts");
        for url in [
            "http://127.0.0.1@evil.invalid/",
            "http://192.168.1.1/",
            "http://localhost.evil.invalid/",
        ] {
            let err = validate_url(url, &dir.to_string_lossy(), false).expect_err(url);
            assert!(
                err.contains("not loopback") || err.contains("userinfo"),
                "{err}"
            );
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn allow_remote_reaches_the_helper_instead_of_being_refused_by_rust() {
        let runner = Arc::new(FakeRunner {
            result: Mutex::new(Some(Ok(exec_result(
                r#"{"ok":true,"title":"Remote","selectors":[],"text":[],"console":[]}"#,
                0,
            )))),
            commands: Mutex::new(Vec::new()),
        });
        let tool = BrowserCheck::new().with_runner(runner.clone());
        let dir = scratch("remote-helper");
        let result = tool.call(call(
            &dir,
            json!({"url": "https://example.com/", "allowRemote": true}),
        ));
        assert!(!result.is_error, "{}", result.output);
        let commands = runner.commands.lock().expect("commands");
        let command = commands.last().expect("one command");
        let stdin = command.stdin.as_ref().expect("spec on stdin");
        let spec: Value = serde_json::from_slice(stdin).expect("spec JSON");
        assert_eq!(spec["url"], "https://example.com/");
        assert_eq!(spec["allowRemote"], true);
        assert_eq!(spec["workspace"], dir.to_string_lossy().as_ref());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn loopback_forms_and_file_urls_inside_the_workspace_are_accepted() {
        let dir = scratch("accept");
        for url in [
            "http://127.0.0.1:58880/#/s/x",
            "http://localhost:3000/app",
            "http://[::1]:8080/",
            "https://127.0.0.1/",
        ] {
            validate_url(url, &dir.to_string_lossy(), false)
                .unwrap_or_else(|err| panic!("{url}: {err}"));
        }
        let file = format!(
            "file:///{}",
            dir.join("page.html").to_string_lossy().replace('\\', "/")
        );
        validate_url(&file, &dir.to_string_lossy(), false).expect("workspace file URL");
        let outside = std::env::temp_dir().join("agent-browser-outside.html");
        fs::write(&outside, "outside").expect("outside file");
        let outside_url = format!("file:///{}", outside.to_string_lossy().replace('\\', "/"));
        let err = validate_url(&outside_url, &dir.to_string_lossy(), false).expect_err("outside");
        assert!(err.contains("outside the workspace"), "{err}");
        let _ = fs::remove_file(outside);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_screenshot_outside_the_workspace_is_refused() {
        let runner = Arc::new(FakeRunner::default());
        let tool = BrowserCheck::new().with_runner(runner.clone());
        let dir = scratch("shot");
        let result = tool.call(call(
            &dir,
            json!({
                "url": "http://127.0.0.1:1/",
                "screenshot": "../outside.png"
            }),
        ));
        assert!(result.is_error);
        assert_eq!(result.code, crate::CODE_OUTSIDE_WORKSPACE);
        assert!(runner.commands.lock().expect("commands").is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_request_reaches_the_helper_and_a_success_is_summarised() {
        let runner = Arc::new(FakeRunner {
            result: Mutex::new(Some(Ok(exec_result(
                r##"{"ok":true,"title":"Check","selectors":[{"selector":"#ok","visible":true}],"text":[{"text":"ready","found":true}],"console":[],"screenshot":{"path":"shot.png","bytes":8}}"##,
                0,
            )))),
            commands: Mutex::new(Vec::new()),
        });
        let tool = BrowserCheck::new().with_runner(runner.clone());
        let dir = scratch("success");
        let result = tool.call(call(
            &dir,
            json!({
                "url": "http://127.0.0.1:3000/",
                "selectors": ["#ok"],
                "text": ["ready"],
                "screenshot": "shot.png"
            }),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert!(
            result.output.contains("title=\"Check\""),
            "{}",
            result.output
        );
        assert!(result.output.contains("visible: #ok"), "{}", result.output);
        assert!(
            result.output.contains("screenshot: shot.png"),
            "{}",
            result.output
        );
        let command = runner.commands.lock().expect("commands");
        let command = command.last().expect("one command");
        assert!(command.path.ends_with("node") || command.path == "node");
        assert_eq!(command.args.len(), 1);
        let stdin = command.stdin.as_ref().expect("spec on stdin");
        let spec: Value = serde_json::from_slice(stdin).expect("spec JSON");
        assert_eq!(spec["url"], "http://127.0.0.1:3000/");
        assert_eq!(spec["selectors"][0], "#ok");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_helper_failure_keeps_its_code_and_report() {
        let runner = Arc::new(FakeRunner {
            result: Mutex::new(Some(Ok(exec_result(
                r#"{"ok":false,"code":"browser_check_failed","message":"selector #missing was not visible"}"#,
                1,
            )))),
            commands: Mutex::new(Vec::new()),
        });
        let tool = BrowserCheck::new().with_runner(runner);
        let dir = scratch("failure");
        let result = tool.call(call(&dir, json!({"url": "http://127.0.0.1:3000/"})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_CHECK_FAILED);
        assert!(
            result.output.contains("selector #missing"),
            "{}",
            result.output
        );
        assert!(result.meta.contains_key("browserReport"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn write_helper_creates_a_fresh_private_file() {
        let first = write_helper("agent-helper-test").expect("first helper");
        let second = write_helper("agent-helper-test").expect("second helper");
        assert_ne!(first, second, "helper names must not be reused");
        assert_eq!(fs::read(&first).expect("read helper"), HELPER.as_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&first).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "helper must be private from creation");
        }
        let _ = fs::remove_file(first);
        let _ = fs::remove_file(second);
    }

    #[test]
    fn a_missing_node_is_a_runtime_error_not_a_browser_failure() {
        #[derive(Default)]
        struct Missing;
        impl Runner for Missing {
            fn run(&self, _command: Command) -> h_agent_core::Result<ExecResult> {
                Err(h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Io,
                    "program not found",
                ))
            }
        }
        let tool = BrowserCheck::new().with_runner(Arc::new(Missing));
        let dir = scratch("no-node");
        let result = tool.call(call(&dir, json!({"url": "http://127.0.0.1:3000/"})));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_RUNTIME_MISSING);
        assert!(
            result.output.contains("program not found"),
            "{}",
            result.output
        );
        let _ = fs::remove_dir_all(dir);
    }
}
