//! `computer`: observe and drive the Windows desktop.
//!
//! The Win32 primitives live in `h-agent-exec::computer` because this crate
//! forbids `unsafe`; this module owns the schema, argument checks and the
//! user-facing report. It is registered only in `full-access` on Windows: real
//! pointer and keyboard input cannot be confined by the process sandbox.
//!
//! Coordinates are physical pixels on the virtual desktop (which can have
//! negative origins for displays left of or above the primary). `monitors`
//! lists every display with its rectangle; `screenshot` can capture any one of
//! them, and input actions can pass `monitor` to use coordinates relative to
//! that display's top-left. Visible top-level windows can be listed, focused
//! and captured by handle.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::builtin::computer_policy::{
    append_activity, authorize, authorize_control, load_policy, now_ms, system_input_allowed,
    ComputerActivity, ComputerPolicy, POLICY_MODE_ALLOW_ALL,
};
use crate::contract::{Call, Result as ToolResult, CODE_IO_ERROR, ERR_BAD_ARGS};
use crate::receipt::{self, Lookup, Receipts};
use crate::truncate::Limits;
use crate::Tool;

pub const COMPUTER_CODE_UNAVAILABLE: &str = "computer_unavailable";
pub const COMPUTER_CODE_FAILED: &str = "computer_failed";
pub const COMPUTER_CODE_DENIED: &str = "computer_denied";
/// System input is off until the operator authorizes it.
pub const COMPUTER_CODE_INPUT_DISABLED: &str = "computer_input_disabled";
/// The model tried to act twice without observing the result in between.
pub const COMPUTER_CODE_OBSERVE_FIRST: &str = "computer_observe_first";
/// The call's deadline elapsed before input was dispatched (or an input was
/// released by the ledger).
pub const COMPUTER_CODE_CANCELLED: &str = "computer_cancelled";

const OBSERVING_ACTIONS: &[&str] = &[
    "monitors",
    "windows",
    "focus",
    "screenshot",
    "screenshot_window",
];
const MUTATING_ACTIONS: &[&str] = &["move", "click", "drag", "scroll", "type", "key"];

const MAX_TEXT_CHARS: usize = 4096;
const MAX_KEY_CHARS: usize = 64;
const MAX_SCROLL_CLICKS: i32 = 100;
const DEFAULT_DRAG_MS: u64 = 350;
const MAX_DRAG_MS: u64 = 5000;
const MAX_WINDOWS: usize = 200;
static NEXT_SHOT: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct ObservationState {
    /// Incremented after every successful observation. Zero means the model
    /// has not seen the desktop in this tool instance yet.
    generation: u64,
    /// Display topology fingerprint observed alongside `generation`, so a
    /// hotplug/removal invalidates coordinates taken on the old layout.
    layout: Option<String>,
    /// OS display/device notification sequence observed alongside `layout`,
    /// so a watcher event invalidates coordinates even before the topology is
    /// re-enumerated.
    event_sequence: u64,
    /// The mutating action whose effect has not been observed yet.
    pending: Option<String>,
}

/// Stable fingerprint of the current monitor topology.
fn monitors_layout(monitors: &[h_agent_exec::computer::Monitor]) -> String {
    monitors
        .iter()
        .map(|monitor| {
            format!(
                "{}:{}:{},{},{},{}",
                monitor.index,
                if monitor.primary { 1 } else { 0 },
                monitor.x,
                monitor.y,
                monitor.width,
                monitor.height
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn current_monitors_layout() -> Option<String> {
    h_agent_exec::computer::monitors()
        .ok()
        .map(|monitors| monitors_layout(&monitors))
}

#[derive(Default)]
struct InputLedger {
    sequence: u64,
    last_action: Option<String>,
    last_at_ms: i64,
    released: u64,
}

pub struct ComputerTool {
    data_dir: PathBuf,
    observation: Mutex<ObservationState>,
    ledger: Mutex<InputLedger>,
    receipts: Option<Receipts>,
}

/// Create the workspace screenshot directory, or return the error result the
/// caller should hand back unchanged.
fn screenshot_directory(call: &Call) -> Result<PathBuf, ToolResult> {
    let workspace = if call.workspace.trim().is_empty() {
        "."
    } else {
        call.workspace.as_str()
    };
    let directory = Path::new(workspace)
        .join(crate::state::DIR)
        .join("screenshots");
    if let Err(err) = fs::create_dir_all(&directory) {
        return Err(ToolResult::error(
            CODE_IO_ERROR,
            format!(
                "computer: create {}: {err}; no screenshot was taken",
                directory.display()
            ),
        ));
    }
    Ok(directory)
}

fn next_screenshot_path(directory: &Path, prefix: &str) -> PathBuf {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let sequence = NEXT_SHOT.fetch_add(1, Ordering::Relaxed);
    directory.join(format!("{prefix}-{millis}-{sequence}.bmp"))
}

impl ComputerTool {
    pub fn new(_limits: Limits) -> Self {
        Self {
            data_dir: PathBuf::new(),
            observation: Mutex::new(ObservationState::default()),
            ledger: Mutex::new(InputLedger::default()),
            receipts: None,
        }
    }

    /// Record keyed input actions so a crash retry replays instead of sending
    /// the same click or keystroke to the desktop again.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }

    /// Release every held mouse button and modifier key. Called by the input
    /// ledger when a call is cancelled or fails partway.
    pub fn release_held_inputs(&self) -> Result<(), String> {
        h_agent_exec::computer::release_inputs()?;
        if let Ok(mut ledger) = self.ledger.lock() {
            ledger.released += 1;
            ledger.last_action = None;
        }
        Ok(())
    }

    fn observation_generation(&self) -> u64 {
        self.observation
            .lock()
            .map(|state| state.generation)
            .unwrap_or(0)
    }

    fn note_mutating(&self, action: &str) -> u64 {
        let sequence = match self.ledger.lock() {
            Ok(mut ledger) => {
                ledger.sequence += 1;
                ledger.last_action = Some(action.to_string());
                ledger.last_at_ms = now_ms();
                ledger.sequence
            }
            Err(poisoned) => poisoned.into_inner().sequence + 1,
        };
        if let Ok(mut state) = self.observation.lock() {
            state.pending = Some(action.to_string());
        }
        sequence
    }

    /// Where `computer-policy.json` and `computer/activity.jsonl` live. An
    /// empty path keeps the default allow-all policy and skips audit writes.
    pub fn with_data_dir(mut self, data_dir: PathBuf) -> Self {
        self.data_dir = data_dir;
        self
    }

    fn policy(&self) -> ComputerPolicy {
        if self.data_dir.as_os_str().is_empty() {
            ComputerPolicy::default()
        } else {
            load_policy(&self.data_dir)
        }
    }

    fn record(&self, call: &Call, action: &str, target: &str, allowed: bool, reason: &str) {
        if self.data_dir.as_os_str().is_empty() {
            return;
        }
        append_activity(
            &self.data_dir,
            &ComputerActivity {
                ts: crate::builtin::computer_policy::now_ms(),
                action: action.to_string(),
                target: target.to_string(),
                allowed,
                reason: reason.to_string(),
                call_id: call.id.clone(),
            },
        );
    }

    fn screenshot(&self, call: &Call, args: &serde_json::Map<String, Value>) -> ToolResult {
        let monitor = match requested_monitor(args) {
            Ok(monitor) => monitor,
            Err(message) => return ToolResult::error(ERR_BAD_ARGS, message),
        };
        let directory = match screenshot_directory(call) {
            Ok(directory) => directory,
            Err(result) => return result,
        };
        let prefix = match monitor {
            None => "screen".to_string(),
            Some(index) => format!("screen-{index}"),
        };
        let path = next_screenshot_path(&directory, &prefix);
        match h_agent_exec::computer::screenshot_monitor(&path, monitor) {
            Ok((width, height, display)) => {
                let bytes = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                let primary = if display.primary {
                    "primary"
                } else {
                    "secondary"
                };
                let mut out = ToolResult::ok(format!(
                    "captured monitor {} ({primary}) at virtual-desktop ({},{}) {}x{} to {}\n{}x{} physical pixels, {} bytes (32-bit BMP); show it with read_image",
                    display.index,
                    display.x,
                    display.y,
                    display.width,
                    display.height,
                    path.display(),
                    width,
                    height,
                    bytes
                ));
                out.meta
                    .insert("path".into(), json!(path.to_string_lossy()));
                out.meta.insert("width".into(), json!(width));
                out.meta.insert("height".into(), json!(height));
                out.meta.insert("bytes".into(), json!(bytes));
                out.meta.insert(
                    "monitor".into(),
                    json!({
                        "index": display.index,
                        "primary": display.primary,
                        "x": display.x,
                        "y": display.y,
                        "width": display.width,
                        "height": display.height,
                    }),
                );
                out
            }
            Err(message) => {
                let code = if cfg!(windows) {
                    COMPUTER_CODE_FAILED
                } else {
                    COMPUTER_CODE_UNAVAILABLE
                };
                ToolResult::error(
                    code,
                    format!("computer: {message}; no screenshot was written"),
                )
            }
        }
    }

    fn monitors(&self) -> ToolResult {
        match h_agent_exec::computer::monitors() {
            Ok(monitors) => {
                let rows: Vec<Value> = monitors
                    .iter()
                    .map(|monitor| {
                        json!({
                            "index": monitor.index,
                            "primary": monitor.primary,
                            "x": monitor.x,
                            "y": monitor.y,
                            "width": monitor.width,
                            "height": monitor.height,
                        })
                    })
                    .collect();
                let mut output = format!("monitors: {}", monitors.len());
                for row in &rows {
                    if let Ok(text) = serde_json::to_string(row) {
                        output.push('\n');
                        output.push_str(&text);
                    }
                }
                output.push_str(
                    "\nrectangles are physical virtual-desktop pixels (negative origins are valid); \
                     screenshot with monitor=<index> captures that display, and move/click/drag/scroll \
                     with monitor=<index> take x/y relative to its top-left",
                );
                let mut result = ToolResult::ok(output);
                result.meta.insert("count".into(), json!(monitors.len()));
                result.meta.insert("monitors".into(), json!(rows));
                result
            }
            Err(message) => failed(message),
        }
    }

    fn screenshot_window(&self, call: &Call, args: &serde_json::Map<String, Value>) -> ToolResult {
        let handle = match args.get("handle").and_then(Value::as_i64) {
            Some(handle) if handle > 0 => handle,
            Some(_) => {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    "computer: screenshot_window needs a positive integer \"handle\" from action=windows",
                )
            }
            None => {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    "computer: screenshot_window needs an integer \"handle\" from action=windows",
                )
            }
        };
        let directory = match screenshot_directory(call) {
            Ok(directory) => directory,
            Err(result) => return result,
        };
        let path = next_screenshot_path(&directory, &format!("window-{handle}"));
        match h_agent_exec::computer::capture_window(&path, handle) {
            Ok((width, height)) => {
                let bytes = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                let mut out = ToolResult::ok(format!(
                    "captured window {handle} to {}\n{}x{} physical pixels, {} bytes (32-bit BMP); show it with read_image",
                    path.display(),
                    width,
                    height,
                    bytes
                ));
                out.meta.insert("handle".into(), json!(handle));
                out.meta
                    .insert("path".into(), json!(path.to_string_lossy()));
                out.meta.insert("width".into(), json!(width));
                out.meta.insert("height".into(), json!(height));
                out.meta.insert("bytes".into(), json!(bytes));
                out
            }
            Err(message) => {
                let code = if cfg!(windows) {
                    COMPUTER_CODE_FAILED
                } else {
                    COMPUTER_CODE_UNAVAILABLE
                };
                ToolResult::error(
                    code,
                    format!("computer: {message}; no screenshot was written"),
                )
            }
        }
    }

    fn windows(&self, policy: &ComputerPolicy) -> ToolResult {
        match h_agent_exec::computer::windows() {
            Ok(windows) => {
                let windows: Vec<_> = if policy.mode == POLICY_MODE_ALLOW_ALL {
                    windows
                } else {
                    windows
                        .into_iter()
                        .filter(|window| {
                            let app = h_agent_exec::computer::process_name(window.process_id)
                                .unwrap_or_else(|| format!("pid:{}", window.process_id));
                            authorize(policy, &window.title, &app).is_ok()
                        })
                        .collect()
                };
                let total = windows.len();
                let shown = total.min(MAX_WINDOWS);
                let mut output = format!("visible top-level windows: {total}");
                if shown < total {
                    output.push_str(&format!(" (showing the first {MAX_WINDOWS})"));
                }
                let rows: Vec<Value> = windows
                    .iter()
                    .take(shown)
                    .map(|window| {
                        json!({
                            "handle": window.handle,
                            "title": window.title,
                            "processId": window.process_id,
                            "x": window.x,
                            "y": window.y,
                            "width": window.width,
                            "height": window.height,
                            "minimized": window.minimized,
                        })
                    })
                    .collect();
                for row in &rows {
                    if let Ok(text) = serde_json::to_string(row) {
                        output.push('\n');
                        output.push_str(&text);
                    }
                }
                output.push_str(
                    "\nfocus one by handle before typing or keying; coordinates are physical desktop pixels",
                );
                let mut result = ToolResult::ok(output);
                result.meta.insert("count".into(), json!(total));
                result.meta.insert("windows".into(), json!(rows));
                result.meta.insert("truncated".into(), json!(shown < total));
                result
            }
            Err(message) => failed(message),
        }
    }

    fn focus(&self, args: &serde_json::Map<String, Value>) -> ToolResult {
        let handle = match args.get("handle").and_then(Value::as_i64) {
            Some(handle) if handle > 0 => handle,
            Some(_) => {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    "computer: focus needs a positive integer \"handle\" from action=windows",
                )
            }
            None => {
                return ToolResult::error(
                    ERR_BAD_ARGS,
                    "computer: focus needs an integer \"handle\" from action=windows",
                )
            }
        };
        match h_agent_exec::computer::focus(handle) {
            Ok(title) => {
                let mut result = ToolResult::ok(format!("focused {handle}: {title}"));
                result.meta.insert("handle".into(), json!(handle));
                result.meta.insert("title".into(), json!(title));
                result
            }
            Err(message) => failed(message),
        }
    }

    fn action(&self, call: &Call) -> ToolResult {
        let args = match call.args.as_object() {
            Some(args) => args,
            None => {
                return ToolResult::error(ERR_BAD_ARGS, "computer: arguments must be an object")
            }
        };
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if action.is_empty() {
            return ToolResult::error(
                ERR_BAD_ARGS,
                "computer: \"action\" is required (monitors, windows, focus, screenshot, screenshot_window, move, click, drag, scroll, type or key)",
            );
        }
        if !matches!(
            action.as_str(),
            "monitors"
                | "windows"
                | "focus"
                | "screenshot"
                | "screenshot_window"
                | "move"
                | "click"
                | "drag"
                | "scroll"
                | "type"
                | "key"
                | "release"
        ) {
            return ToolResult::error(
                ERR_BAD_ARGS,
                format!(
                    "computer: unknown action {action:?}; use monitors, windows, focus, screenshot, screenshot_window, move, click, drag, scroll, type, key or release"
                ),
            );
        }
        if action == "release" {
            return match self.release_held_inputs() {
                Ok(()) => {
                    let mut result =
                        ToolResult::ok("computer: released held buttons and modifiers");
                    result.meta.insert("released".into(), json!(true));
                    result.meta.insert(
                        "observationGeneration".into(),
                        json!(self.observation_generation()),
                    );
                    result
                }
                Err(message) => ToolResult::error(
                    COMPUTER_CODE_UNAVAILABLE,
                    format!("computer: release: {message}"),
                ),
            };
        }

        // Governance is active whenever a data directory is configured (the
        // real tool). An empty directory is the unit-test/legacy embedded mode
        // and keeps the historical argument-checking behavior.
        let enforce = !self.data_dir.as_os_str().is_empty();
        let mutating = MUTATING_ACTIONS.contains(&action.as_str());
        let observing = OBSERVING_ACTIONS.contains(&action.as_str());
        let policy = self.policy();
        if enforce && mutating {
            if !system_input_allowed(&policy) {
                let reason = "system input is disabled by policy; observation actions still work, but pointer/keyboard input requires allowSystemInput=true in computer-policy.json";
                self.record(call, &action, "system-input", false, reason);
                return ToolResult::error(
                    COMPUTER_CODE_INPUT_DISABLED,
                    format!("computer: {reason}"),
                );
            }
            let mut state = match self.observation.lock() {
                Ok(state) => state,
                Err(_) => {
                    return ToolResult::error(
                        COMPUTER_CODE_UNAVAILABLE,
                        "computer: observation state lock poisoned",
                    )
                }
            };
            if state.generation > 0 {
                let (event_sequence, _) = h_agent_exec::computer::display_event_state();
                let os_event = event_sequence != state.event_sequence;
                let layout_changed = match (state.layout.as_deref(), current_monitors_layout()) {
                    (Some(previous), Some(now)) => previous != now,
                    _ => false,
                };
                if os_event || layout_changed {
                    state.generation = 0;
                    state.layout = None;
                    state.event_sequence = 0;
                    state.pending = None;
                    drop(state);
                    let reason = if layout_changed {
                        "the display layout changed since the last observation (monitor hotplug or resolution change); observe the desktop again before sending input"
                    } else {
                        "Windows reported a display or monitor device change since the last observation; observe the desktop again before sending input"
                    };
                    self.record(call, &action, "monitors", false, reason);
                    return ToolResult::error(
                        COMPUTER_CODE_OBSERVE_FIRST,
                        format!("computer: {reason}"),
                    );
                }
            }
            if state.generation == 0 {
                let reason = "observe the desktop before acting: call monitors, windows, focus/screenshot or screenshot_window first, then act on what you saw";
                drop(state);
                self.record(call, &action, "observation", false, reason);
                return ToolResult::error(
                    COMPUTER_CODE_OBSERVE_FIRST,
                    format!("computer: {reason}"),
                );
            }
            if let Some(pending) = &state.pending {
                let reason = format!(
                    "the effect of {pending} has not been observed yet; take a screenshot (or list windows) before another input so you act on the actual state"
                );
                drop(state);
                self.record(call, &action, &reason, false, &reason);
                return ToolResult::error(
                    COMPUTER_CODE_OBSERVE_FIRST,
                    format!("computer: {reason}"),
                );
            }
            drop(state);
            if call
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
            {
                let _ = self.release_held_inputs();
                let reason = "the call deadline elapsed before input was dispatched; any held input was released";
                self.record(call, &action, "deadline", false, reason);
                return ToolResult::error(COMPUTER_CODE_CANCELLED, format!("computer: {reason}"));
            }
        }

        let handle_arg = args.get("handle").and_then(Value::as_i64);
        let mut target = handle_arg
            .map(|handle| format!("window {handle}"))
            .unwrap_or_else(|| "foreground".to_string());
        let mut inspected: Option<(String, String)> = None;
        let verdict: Result<(), String> = if action == "windows"
            || action == "monitors"
            || (policy.mode == POLICY_MODE_ALLOW_ALL
                && (!mutating || policy.authorized_apps.is_empty()))
        {
            Ok(())
        } else if matches!(action.as_str(), "focus" | "screenshot_window") {
            match handle_arg.and_then(h_agent_exec::computer::window_by_handle) {
                Some(window) => {
                    let app = h_agent_exec::computer::process_name(window.process_id)
                        .unwrap_or_else(|| format!("pid:{}", window.process_id));
                    target = format!("{} ({})", window.title, app);
                    inspected = Some((window.title.clone(), app.clone()));
                    if mutating {
                        authorize_control(&policy, &window.title, &app)
                    } else {
                        authorize(&policy, &window.title, &app)
                    }
                }
                None => Err(
                    "window is not live/visible or not listed in action=windows; policy cannot authorize it"
                        .into(),
                ),
            }
        } else {
            match h_agent_exec::computer::foreground_window() {
                Ok(Some(window)) => {
                    let app = h_agent_exec::computer::process_name(window.process_id)
                        .unwrap_or_else(|| format!("pid:{}", window.process_id));
                    target = format!("{} ({})", window.title, app);
                    inspected = Some((window.title.clone(), app.clone()));
                    if mutating {
                        authorize_control(&policy, &window.title, &app)
                    } else {
                        authorize(&policy, &window.title, &app)
                    }
                }
                Ok(None) => {
                    Err("no foreground window is available for the computer policy check".into())
                }
                Err(message) => Err(format!(
                    "could not inspect the foreground window: {message}"
                )),
            }
        };
        let _ = inspected;
        if let Err(reason) = verdict {
            self.record(call, &action, &target, false, &reason);
            return ToolResult::error(COMPUTER_CODE_DENIED, format!("computer: {reason}"));
        }

        let mut result = if action == "windows" {
            self.windows(&policy)
        } else if action == "monitors" {
            self.monitors()
        } else if action == "focus" {
            self.focus(args)
        } else if action == "screenshot" {
            self.screenshot(call, args)
        } else if action == "screenshot_window" {
            self.screenshot_window(call, args)
        } else {
            self.perform_action(call, &action, args)
        };
        if mutating {
            if result.is_error {
                // A primitive that failed partway must not leave a button or
                // modifier held; release and record it in the ledger.
                let _ = self.release_held_inputs();
            } else {
                let sequence = self.note_mutating(&action);
                result.meta.insert("inputSequence".into(), json!(sequence));
                result.meta.insert("inputDispatched".into(), json!(true));
            }
            result.meta.insert("needsObservation".into(), json!(true));
        }
        if observing && !result.is_error {
            let layout = current_monitors_layout();
            let (event_sequence, _) = h_agent_exec::computer::display_event_state();
            if let Ok(mut state) = self.observation.lock() {
                state.generation += 1;
                state.pending = None;
                state.event_sequence = event_sequence;
                if layout.is_some() {
                    state.layout = layout;
                }
            }
        }
        if action == "monitors" && !result.is_error {
            if let Some(layout) = current_monitors_layout() {
                result.meta.insert("layout".into(), json!(layout));
            }
            let (sequence, watcher) = h_agent_exec::computer::display_event_state();
            result.meta.insert(
                "displayEvents".into(),
                json!({"sequence": sequence, "watcher": watcher}),
            );
        }
        result.meta.insert(
            "observationGeneration".into(),
            json!(self.observation_generation()),
        );
        self.record(call, &action, &target, true, "");
        result
    }

    fn perform_action(
        &self,
        _call: &Call,
        action: &str,
        args: &serde_json::Map<String, Value>,
    ) -> ToolResult {
        match action {
            "move" => match point(args) {
                Ok((x, y)) => match h_agent_exec::computer::move_to(x, y) {
                    Ok(()) => {
                        let mut out = ToolResult::ok(format!("moved the pointer to ({x},{y})"));
                        out.meta.insert("x".into(), json!(x));
                        out.meta.insert("y".into(), json!(y));
                        if let Ok(Some(index)) = requested_monitor(args) {
                            out.meta.insert("monitor".into(), json!(index));
                        }
                        out
                    }
                    Err(message) => failed(message),
                },
                Err(message) => ToolResult::error(ERR_BAD_ARGS, message),
            },
            "click" => match point(args) {
                Ok((x, y)) => {
                    let button = match parse_button(args) {
                        Ok(button) => button,
                        Err(message) => return ToolResult::error(ERR_BAD_ARGS, message),
                    };
                    let double = args.get("double").and_then(Value::as_bool).unwrap_or(false);
                    match h_agent_exec::computer::click(x, y, button, double) {
                        Ok(()) => {
                            let mut out = ToolResult::ok(format!(
                                "clicked {} {}at ({x},{y})",
                                button_name(button),
                                if double { "twice " } else { "" }
                            ));
                            out.meta.insert("x".into(), json!(x));
                            out.meta.insert("y".into(), json!(y));
                            out.meta.insert("button".into(), json!(button_name(button)));
                            out.meta.insert("double".into(), json!(double));
                            if let Ok(Some(index)) = requested_monitor(args) {
                                out.meta.insert("monitor".into(), json!(index));
                            }
                            out
                        }
                        Err(message) => failed(message),
                    }
                }
                Err(message) => ToolResult::error(ERR_BAD_ARGS, message),
            },
            "drag" => {
                let (from_x, from_y) = match named_point(args, "fromX", "fromY") {
                    Ok(point) => point,
                    Err(message) => return ToolResult::error(ERR_BAD_ARGS, message),
                };
                let (to_x, to_y) = match named_point(args, "toX", "toY") {
                    Ok(point) => point,
                    Err(message) => return ToolResult::error(ERR_BAD_ARGS, message),
                };
                let button = match parse_button(args) {
                    Ok(button) => button,
                    Err(message) => return ToolResult::error(ERR_BAD_ARGS, message),
                };
                let duration_ms = match args.get("durationMs") {
                    None => DEFAULT_DRAG_MS,
                    Some(value) => match value.as_u64() {
                        Some(ms) if ms <= MAX_DRAG_MS => ms,
                        _ => {
                            return ToolResult::error(
                                ERR_BAD_ARGS,
                                format!(
                                    "computer: drag durationMs must be an integer within 0..{MAX_DRAG_MS}"
                                ),
                            )
                        }
                    },
                };
                match h_agent_exec::computer::drag(
                    from_x,
                    from_y,
                    to_x,
                    to_y,
                    button,
                    duration_ms,
                ) {
                    Ok(()) => {
                        let mut out = ToolResult::ok(format!(
                            "dragged {} from ({from_x},{from_y}) to ({to_x},{to_y}) in {duration_ms} ms",
                            button_name(button)
                        ));
                        out.meta.insert("fromX".into(), json!(from_x));
                        out.meta.insert("fromY".into(), json!(from_y));
                        out.meta.insert("toX".into(), json!(to_x));
                        out.meta.insert("toY".into(), json!(to_y));
                        out.meta.insert("button".into(), json!(button_name(button)));
                        out.meta.insert("durationMs".into(), json!(duration_ms));
                        if let Ok(Some(index)) = requested_monitor(args) {
                            out.meta.insert("monitor".into(), json!(index));
                        }
                        out
                    }
                    Err(message) => failed(message),
                }
            }
            "scroll" => {
                let amount = match args.get("amount").and_then(Value::as_i64) {
                    Some(value) if value.abs() <= MAX_SCROLL_CLICKS as i64 && value != 0 => {
                        value as i32
                    }
                    Some(_) => {
                        return ToolResult::error(
                            ERR_BAD_ARGS,
                            format!(
                                "computer: scroll amount must be non-zero and within +/-{MAX_SCROLL_CLICKS}"
                            ),
                        )
                    }
                    None => {
                        return ToolResult::error(
                            ERR_BAD_ARGS,
                            "computer: scroll needs an integer \"amount\" (wheel clicks, positive up)",
                        )
                    }
                };
                match optional_point(args) {
                    Ok(Some((x, y))) => {
                        if let Err(message) = h_agent_exec::computer::move_to(x, y) {
                            return failed(message);
                        }
                    }
                    Ok(None) => {}
                    Err(message) => return ToolResult::error(ERR_BAD_ARGS, message),
                }
                match h_agent_exec::computer::scroll(amount) {
                    Ok(()) => {
                        let mut out =
                            ToolResult::ok(format!("scrolled {amount} wheel clicks"));
                        out.meta.insert("amount".into(), json!(amount));
                        out
                    }
                    Err(message) => failed(message),
                }
            }
            "type" => match args.get("text").and_then(Value::as_str) {
                Some(text) if !text.is_empty() => {
                    let units = text.encode_utf16().count();
                    if units > MAX_TEXT_CHARS {
                        return ToolResult::error(
                            ERR_BAD_ARGS,
                            format!(
                                "computer: type accepts at most {MAX_TEXT_CHARS} UTF-16 units; split the text"
                            ),
                        );
                    }
                    match h_agent_exec::computer::type_text(text) {
                        Ok(typed) => {
                            let mut out = ToolResult::ok(format!(
                                "typed {typed} UTF-16 units into the focused window"
                            ));
                            out.meta.insert("units".into(), json!(typed));
                            out
                        }
                        Err(message) => failed(message),
                    }
                }
                Some(_) => ToolResult::error(ERR_BAD_ARGS, "computer: type needs non-empty \"text\""),
                None => ToolResult::error(ERR_BAD_ARGS, "computer: type needs a string \"text\""),
            },
            "key" => match args.get("key").and_then(Value::as_str) {
                Some(combo)
                    if !combo.trim().is_empty()
                        && combo.chars().count() <= MAX_KEY_CHARS =>
                {
                    match h_agent_exec::computer::press_key(combo) {
                        Ok(()) => {
                            let mut out = ToolResult::ok(format!("pressed {combo:?}"));
                            out.meta.insert("key".into(), json!(combo));
                            out
                        }
                        Err(message) => failed(message),
                    }
                }
                Some(_) => ToolResult::error(
                    ERR_BAD_ARGS,
                    format!("computer: key must be 1-{MAX_KEY_CHARS} characters and non-empty"),
                ),
                None => ToolResult::error(ERR_BAD_ARGS, "computer: key needs a string \"key\""),
            },
            other => ToolResult::error(
                ERR_BAD_ARGS,
                format!(
                    "computer: unknown action {other:?}; use monitors, windows, focus, screenshot, screenshot_window, move, click, drag, scroll, type, key or release"
                ),
            ),
        }
    }
}

impl Tool for ComputerTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        h_agent_llm::ToolSpec {
            name: "computer".into(),
            description: "Observe or drive the Windows desktop (full-access only). monitors lists every display with index, primary flag and physical virtual-desktop rectangle (negative origins allowed). windows lists visible top-level windows with handles, process ids, rectangles and minimized state; focus brings one to the foreground by handle (Windows may refuse for elevated windows). screenshot writes a 32-bit BMP of the primary screen (or monitor=<index>) under <workspace>/.h-agent/screenshots and returns its path; screenshot_window writes a 32-bit BMP of one window by handle (including occluded windows, via PrintWindow) and returns its path. move/click/drag/scroll/type/key act at physical virtual-desktop coordinates; with monitor=<index>, x/y (and drag from/to) are relative to that display's top-left and must be inside it. drag presses a button at fromX/fromY, moves in small steps to toX/toY and always releases it; release lifts every held button/modifier. Governance: system input is refused with computer_input_disabled unless allowSystemInput is enabled in the policy; control additionally requires the app to match authorizedApps (when set) or the window title to match authorizedWindows; the first input needs a prior observation (monitors/windows/focus/screenshot/screenshot_window), and after every input the next input requires a fresh observation (computer_observe_first) so you act on what is actually on screen. Dispatched input is recorded in the input ledger and is not proof the app reacted: observe the result. Failures are errors, never silent no-ops."
                .into(),
            schema: receipt::with_key_property(
                json!({
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["monitors", "windows", "focus", "screenshot", "screenshot_window", "move", "click", "drag", "scroll", "type", "key", "release"]
                        },
                        "monitor": {"type": "integer", "description": "Monitor index from action=monitors: selects the display for screenshot, or switches pointer coordinates to be relative to its top-left."},
                        "handle": {"type": "integer", "description": "Window handle from action=windows, for focus or screenshot_window."},
                        "x": {"type": "integer", "description": "Physical x on the virtual desktop, or relative to monitor when monitor is set."},
                        "y": {"type": "integer", "description": "Physical y on the virtual desktop, or relative to monitor when monitor is set."},
                        "fromX": {"type": "integer", "description": "Drag start x on the virtual desktop or relative to monitor."},
                        "fromY": {"type": "integer", "description": "Drag start y on the virtual desktop or relative to monitor."},
                        "toX": {"type": "integer", "description": "Drag end x on the virtual desktop or relative to monitor."},
                        "toY": {"type": "integer", "description": "Drag end y on the virtual desktop or relative to monitor."},
                        "durationMs": {"type": "integer", "description": "Drag duration in milliseconds (0-5000, default 350)."},
                        "button": {"type": "string", "enum": ["left", "right", "middle"]},
                        "double": {"type": "boolean", "description": "Click twice (default false)."},
                        "amount": {"type": "integer", "description": "Wheel clicks for scroll; positive is up."},
                        "text": {"type": "string", "description": "Text for type; up to 4096 UTF-16 units."},
                        "key": {"type": "string", "description": "Key or combo for key, e.g. \"ENTER\", \"CTRL+S\"."}
                    },
                    "required": ["action"],
                    "additionalProperties": false
                }),
                self.receipts.is_some(),
            ),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        let key = call
            .args
            .get("idempotencyKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if key.is_empty() {
            return self.action(&call);
        }
        let action = call
            .args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if !MUTATING_ACTIONS.contains(&action.as_str()) {
            return ToolResult::error(
                ERR_BAD_ARGS,
                "computer: idempotencyKey only applies to input actions (move, click, drag, scroll, type, key); observation, focus and release are not recorded.",
            );
        }
        let Some(receipts) = self.receipts.as_ref() else {
            return ToolResult::error(
                receipt::CODE_UNAVAILABLE,
                "computer: idempotencyKey is not available in this turn: no receipt store is configured. Run without a key, or use a turn that has a data directory.",
            );
        };
        if !receipt::valid_key(&key) {
            return ToolResult::error(
                ERR_BAD_ARGS,
                "computer: idempotencyKey must be 1-128 characters from letters, digits, '.', '_', ':' or '-'.",
            );
        }
        let workspace_key = if call.workspace.trim().is_empty() {
            "."
        } else {
            call.workspace.as_str()
        };
        let mut canonical = call.args.clone();
        if let Some(object) = canonical.as_object_mut() {
            object.remove("idempotencyKey");
        }
        let command = canonical.to_string();
        let scope = format!("computer:local:{}", call.approved_escalation);
        match receipts.begin(workspace_key, &key, &scope, &command) {
            Ok(Lookup::Fresh(claim)) => receipt::Claim::finish_tool(
                claim,
                self.action(&call),
                &format!("computer {action} finished"),
                "Observe the desktop with a screenshot before using a new key.",
            ),
            Ok(Lookup::Finished(mut result)) => {
                result.meta.insert("idempotentReplay".into(), json!(true));
                result
            }
            Ok(Lookup::Ambiguous) => ToolResult::error(
                receipt::CODE_AMBIGUOUS,
                format!(
                    "computer: this idempotencyKey was claimed but no result was recorded; the {action} input may have been sent. Observe the desktop before doing anything else. Nothing ran now. Use a new key only if you intend to repeat it."
                ),
            ),
            Ok(Lookup::Conflict) => ToolResult::error(
                receipt::CODE_CONFLICT,
                "computer: this idempotencyKey was already used for a different input request. Nothing ran now. Use a different key for this action.",
            ),
            Ok(Lookup::Unreadable(reason)) => ToolResult::error(
                receipt::CODE_AMBIGUOUS,
                format!(
                    "computer: the receipt for this idempotencyKey cannot be read ({reason}); the previous input outcome is unknown and nothing ran now. Observe the desktop instead of guessing."
                ),
            ),
            Err(err) => ToolResult::error(
                receipt::CODE_AMBIGUOUS,
                format!("computer: could not claim idempotencyKey: {err}. Nothing ran now."),
            ),
        }
    }

    fn parallel_safe(&self) -> bool {
        false
    }
}

fn failed(message: String) -> ToolResult {
    ToolResult::error(COMPUTER_CODE_FAILED, format!("computer: {message}"))
}

fn button_name(button: h_agent_exec::computer::Button) -> &'static str {
    match button {
        h_agent_exec::computer::Button::Left => "left",
        h_agent_exec::computer::Button::Right => "right",
        h_agent_exec::computer::Button::Middle => "middle",
    }
}

fn parse_button(
    args: &serde_json::Map<String, Value>,
) -> Result<h_agent_exec::computer::Button, String> {
    match args
        .get("button")
        .and_then(Value::as_str)
        .unwrap_or("left")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "left" => Ok(h_agent_exec::computer::Button::Left),
        "right" => Ok(h_agent_exec::computer::Button::Right),
        "middle" => Ok(h_agent_exec::computer::Button::Middle),
        other => Err(format!(
            "computer: unknown button {other:?}; use left, right or middle"
        )),
    }
}

fn point(args: &serde_json::Map<String, Value>) -> Result<(i32, i32), String> {
    named_point(args, "x", "y")
}

/// Parse the optional `monitor` argument for screenshot or pointer actions.
fn requested_monitor(args: &serde_json::Map<String, Value>) -> Result<Option<u32>, String> {
    match args.get("monitor") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_u64() {
            Some(index) if index <= u32::MAX as u64 => Ok(Some(index as u32)),
            _ => Err(
                "computer: \"monitor\" must be a non-negative integer index from action=monitors"
                    .into(),
            ),
        },
    }
}

/// Resolve a requested point against the monitor list. Without `monitor` the
/// point is an absolute virtual-desktop coordinate and must fall inside some
/// display; with `monitor` it is relative to that display's top-left.
fn resolve_point(
    x: i64,
    y: i64,
    monitor: Option<u32>,
    monitors: &[h_agent_exec::computer::Monitor],
) -> Result<(i32, i32), String> {
    let inside = |left: i64, top: i64, width: i64, height: i64| {
        x >= left && y >= top && x < left + width && y < top + height
    };
    match monitor {
        None => {
            if monitors
                .iter()
                .any(|m| inside(m.x as i64, m.y as i64, m.width as i64, m.height as i64))
            {
                return Ok((x as i32, y as i32));
            }
            let shown = monitors
                .iter()
                .map(|m| {
                    format!(
                        "{}={}..{}x{}..{}",
                        m.index,
                        m.x,
                        m.x.saturating_add(m.width),
                        m.y,
                        m.y.saturating_add(m.height)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            Err(format!(
                "computer: ({x},{y}) is outside every monitor ({shown}); call action=monitors \
                 or pass monitor plus coordinates relative to that monitor"
            ))
        }
        Some(index) => {
            let display = monitors.iter().find(|m| m.index == index).ok_or_else(|| {
                format!(
                    "computer: monitor index {index} does not exist (valid indices are 0..{})",
                    monitors.len().saturating_sub(1)
                )
            })?;
            if !inside(0, 0, display.width as i64, display.height as i64) {
                return Err(format!(
                    "computer: ({x},{y}) is outside monitor {index} (0..{} x 0..{}); \
                     coordinates with monitor={index} are relative to its top-left",
                    display.width, display.height
                ));
            }
            let abs_x = display.x as i64 + x;
            let abs_y = display.y as i64 + y;
            let (Ok(abs_x), Ok(abs_y)) = (i32::try_from(abs_x), i32::try_from(abs_y)) else {
                return Err(format!(
                    "computer: ({x},{y}) on monitor {index} overflows the virtual desktop"
                ));
            };
            Ok((abs_x, abs_y))
        }
    }
}

fn named_point(
    args: &serde_json::Map<String, Value>,
    x_key: &str,
    y_key: &str,
) -> Result<(i32, i32), String> {
    let x = args
        .get(x_key)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("computer: this action needs an integer \"{x_key}\""))?;
    let y = args
        .get(y_key)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("computer: this action needs an integer \"{y_key}\""))?;
    let monitor = requested_monitor(args)?;
    let monitors = h_agent_exec::computer::monitors().map_err(|err| {
        format!("computer: {err}; coordinates cannot be checked on this platform")
    })?;
    resolve_point(x, y, monitor, &monitors)
}

fn optional_point(args: &serde_json::Map<String, Value>) -> Result<Option<(i32, i32)>, String> {
    if args.contains_key("x") || args.contains_key("y") {
        point(args).map(Some)
    } else if args.contains_key("monitor") {
        Err("computer: \"monitor\" for scroll also needs \"x\" and \"y\"".into())
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use std::path::PathBuf;

    fn call(args: Value) -> Call {
        Call {
            id: "c1".into(),
            name: "computer".into(),
            args,
            workspace: std::env::temp_dir().to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        }
    }

    #[test]
    fn every_action_requires_its_arguments_before_touching_the_desktop() {
        let tool = ComputerTool::new(Limits::default());
        for args in [
            json!({}),
            json!({"action": "move"}),
            json!({"action": "click", "x": 0}),
            json!({"action": "drag"}),
            json!({"action": "drag", "fromX": 0, "fromY": 0}),
            json!({"action": "drag", "fromX": 0, "fromY": 0, "toX": 1, "toY": 1, "durationMs": 6000}),
            json!({"action": "scroll"}),
            json!({"action": "type"}),
            json!({"action": "key"}),
            json!({"action": "focus"}),
            json!({"action": "focus", "handle": 0}),
            json!({"action": "screenshot_window"}),
            json!({"action": "screenshot_window", "handle": 0}),
            json!({"action": "screenshot", "monitor": -1}),
            json!({"action": "move", "x": 0, "y": 0, "monitor": -1}),
            json!({"action": "scroll", "amount": 1, "monitor": 0}),
            json!({"action": "wat"}),
        ] {
            let result = tool.call(call(args.clone()));
            assert!(result.is_error, "{args}: {}", result.output);
            assert_eq!(result.code, ERR_BAD_ARGS, "{args}: {}", result.output);
        }
    }

    #[test]
    fn points_resolve_against_virtual_desktop_and_monitor_relative_origins() {
        use h_agent_exec::computer::Monitor;
        let monitors = vec![
            Monitor {
                index: 0,
                primary: true,
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            Monitor {
                index: 1,
                primary: false,
                x: -1280,
                y: 0,
                width: 1280,
                height: 1024,
            },
            Monitor {
                index: 2,
                primary: false,
                x: 1920,
                y: 100,
                width: 2560,
                height: 1440,
            },
        ];
        assert_eq!(
            resolve_point(1919, 1079, None, &monitors).unwrap(),
            (1919, 1079)
        );
        assert_eq!(
            resolve_point(-1280, 0, None, &monitors).unwrap(),
            (-1280, 0)
        );
        assert_eq!(
            resolve_point(1920 + 2559, 100 + 1439, None, &monitors).unwrap(),
            (4479, 1539)
        );
        // Monitor-relative coordinates shift by that display's top-left.
        assert_eq!(
            resolve_point(10, 20, Some(1), &monitors).unwrap(),
            (-1270, 20)
        );
        assert_eq!(
            resolve_point(10, 20, Some(2), &monitors).unwrap(),
            (1930, 120)
        );
        // A gap between displays is not a valid virtual-desktop point.
        let gap = resolve_point(1919 + 1, 50, None, &monitors).unwrap_err();
        assert!(gap.contains("outside every monitor"), "{gap}");
        // Monitor-relative points must stay inside that display.
        let outside = resolve_point(1920, 10, Some(0), &monitors).unwrap_err();
        assert!(outside.contains("outside monitor 0"), "{outside}");
        let missing = resolve_point(0, 0, Some(9), &monitors).unwrap_err();
        assert!(
            missing.contains("monitor index 9 does not exist"),
            "{missing}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_screenshot_is_a_readable_bmp_with_the_reported_size() {
        let dir = temp_dir();
        let tool = ComputerTool::new(Limits::default());
        let mut call = call(json!({"action": "screenshot"}));
        call.workspace = dir.to_string_lossy().into_owned();
        let result = tool.call(call);
        // A Windows service/headless session has no interactive desktop, so
        // BitBlt cannot copy the screen. That is an environment limitation, not
        // a defect in the screenshot code path; skip instead of failing the
        // suite on machines with no desktop to capture.
        if result.is_error && result.output.contains("BitBlt could not copy") {
            eprintln!(
                "skipping screenshot BMP assertion: no interactive desktop ({})",
                result.output
            );
            let _ = fs::remove_dir_all(dir);
            return;
        }
        assert!(!result.is_error, "{}", result.output);
        let path = result
            .meta
            .get("path")
            .and_then(Value::as_str)
            .expect("path");
        let bytes = fs::read(path).expect("bmp");
        assert_eq!(&bytes[..2], b"BM");
        let width = u32::from_le_bytes(bytes[18..22].try_into().unwrap());
        let height = i32::from_le_bytes(bytes[22..26].try_into().unwrap()).unsigned_abs();
        assert!(width > 0 && height > 0);
        assert_eq!(
            result.meta.get("width").and_then(Value::as_u64),
            Some(width as u64)
        );
        assert_eq!(
            result.meta.get("height").and_then(Value::as_u64),
            Some(height as u64)
        );
        assert_eq!(bytes.len(), 54 + width as usize * height as usize * 4);
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    #[test]
    fn governance_gates_system_input_and_requires_observation_first() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-computer-governance-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let tool = ComputerTool::new(Limits::default()).with_data_dir(dir.clone());
        // Default policy: observation allowed, synthetic input disabled.
        let result = tool.call(call(json!({"action": "click", "x": 1, "y": 1})));
        assert!(result.is_error);
        assert_eq!(result.code, COMPUTER_CODE_INPUT_DISABLED);

        let policy = ComputerPolicy {
            allow_system_input: true,
            ..Default::default()
        };
        crate::builtin::computer_policy::save_policy(&dir, policy).expect("save policy");
        let result = tool.call(call(json!({"action": "click", "x": 1, "y": 1})));
        assert!(result.is_error);
        assert_eq!(result.code, COMPUTER_CODE_OBSERVE_FIRST);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn os_display_event_invalidates_observation_before_input() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-computer-display-event-{}-{}",
            std::process::id(),
            NEXT_SHOT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let policy = ComputerPolicy {
            allow_system_input: true,
            mode: POLICY_MODE_ALLOW_ALL.into(),
            ..Default::default()
        };
        crate::builtin::computer_policy::save_policy(&dir, policy).expect("save policy");
        let tool = ComputerTool::new(Limits::default()).with_data_dir(dir.clone());

        let layout = current_monitors_layout().expect("monitor layout");
        let (sequence, ready) = h_agent_exec::computer::display_event_state();
        assert!(ready, "OS display watcher should be ready");
        {
            let mut state = tool.observation.lock().expect("observation state");
            state.generation = 1;
            state.layout = Some(layout);
            state.event_sequence = sequence.wrapping_add(1);
            state.pending = None;
        }

        let result = tool.call(call(json!({"action": "click", "x": 1, "y": 1})));
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, COMPUTER_CODE_OBSERVE_FIRST);
        assert!(
            result.output.contains("display or monitor device change"),
            "{}",
            result.output
        );
        assert_eq!(tool.observation_generation(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_reports_the_desktop_without_focusing_anything() {
        let tool = ComputerTool::new(Limits::default());
        let result = tool.call(call(json!({"action": "windows"})));
        assert!(!result.is_error, "{}", result.output);
        let count = result.meta.get("count").and_then(Value::as_u64).unwrap();
        let rows = result
            .meta
            .get("windows")
            .and_then(Value::as_array)
            .unwrap();
        assert_eq!(rows.len() as u64, count);
        for row in rows {
            assert!(row.get("handle").and_then(Value::as_i64).unwrap() > 0);
            assert!(!row
                .get("title")
                .and_then(Value::as_str)
                .unwrap()
                .trim()
                .is_empty());
        }
    }

    #[cfg(windows)]
    #[test]
    fn monitors_reports_each_display_with_index_primary_and_rectangle() {
        let tool = ComputerTool::new(Limits::default());
        let result = tool.call(call(json!({"action": "monitors"})));
        assert!(!result.is_error, "{}", result.output);
        let count = result.meta.get("count").and_then(Value::as_u64).unwrap();
        let rows = result
            .meta
            .get("monitors")
            .and_then(Value::as_array)
            .unwrap();
        assert_eq!(rows.len() as u64, count);
        assert!(count >= 1);
        let mut primaries = 0;
        for (position, row) in rows.iter().enumerate() {
            assert_eq!(
                row.get("index").and_then(Value::as_u64),
                Some(position as u64),
                "{row}"
            );
            assert!(
                row.get("width").and_then(Value::as_i64).unwrap() > 0,
                "{row}"
            );
            assert!(
                row.get("height").and_then(Value::as_i64).unwrap() > 0,
                "{row}"
            );
            if row.get("primary").and_then(Value::as_bool).unwrap() {
                primaries += 1;
                assert_eq!(row.get("x").and_then(Value::as_i64), Some(0), "{row}");
                assert_eq!(row.get("y").and_then(Value::as_i64), Some(0), "{row}");
            }
        }
        assert_eq!(primaries, 1, "exactly one display is primary");
        assert!(result.meta.get("layout").and_then(Value::as_str).is_some());
        let events = result
            .meta
            .get("displayEvents")
            .and_then(Value::as_object)
            .expect("displayEvents");
        assert_eq!(
            events.get("watcher").and_then(Value::as_bool),
            Some(true),
            "OS display watcher should be ready on Windows"
        );
        assert!(events.get("sequence").and_then(Value::as_u64).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn screenshot_with_an_unknown_monitor_is_an_error_without_writing() {
        let dir = temp_dir();
        let tool = ComputerTool::new(Limits::default());
        let mut call = call(json!({"action": "screenshot", "monitor": 9999}));
        call.workspace = dir.to_string_lossy().into_owned();
        let result = tool.call(call);
        assert!(result.is_error, "{}", result.output);
        assert!(
            result.output.contains("monitor index 9999 does not exist"),
            "{}",
            result.output
        );
        assert!(
            !fs::read_dir(dir.join(".h-agent/screenshots"))
                .map(|mut entries| entries.next().is_some())
                .unwrap_or(false),
            "a rejected monitor must not leave a screenshot behind"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    fn temp_dir() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "agent-computer-shot-{}-{}",
            std::process::id(),
            NEXT_SHOT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("scratch");
        path
    }

    #[test]
    fn monitor_layout_fingerprint_changes_on_hotplug_or_resolution_change() {
        use h_agent_exec::computer::Monitor;
        let base = Monitor {
            index: 0,
            primary: true,
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let fingerprint = monitors_layout(std::slice::from_ref(&base));
        assert_eq!(monitors_layout(std::slice::from_ref(&base)), fingerprint);

        let mut moved = base.clone();
        moved.x = 1;
        assert_ne!(monitors_layout(&[moved]), fingerprint);

        let mut resized = base.clone();
        resized.width = 2560;
        assert_ne!(monitors_layout(&[resized]), fingerprint);

        let extra = Monitor {
            index: 1,
            primary: false,
            x: 1920,
            y: 0,
            width: 1280,
            height: 1024,
        };
        assert_ne!(monitors_layout(&[base, extra]), fingerprint);
    }

    #[test]
    fn keyed_computer_inputs_replay_without_touching_desktop() {
        let base = std::env::temp_dir().join(format!(
            "agent-computer-receipt-{}-{}",
            std::process::id(),
            NEXT_SHOT.fetch_add(1, Ordering::Relaxed)
        ));
        let workspace = base.join("ws");
        let receipts_root = base.join("receipts");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::create_dir_all(&receipts_root).expect("receipts root");

        let bare = ComputerTool::new(Limits::default());
        assert!(bare.spec().schema["properties"]
            .get("idempotencyKey")
            .is_none());
        let keyed = ComputerTool::new(Limits::default())
            .with_data_dir(workspace.clone())
            .with_receipts(receipts_root.clone(), "s1");
        assert!(keyed.spec().schema["properties"]
            .get("idempotencyKey")
            .is_some());

        let with_workspace = |args: Value| {
            let mut call = call(args);
            call.workspace = workspace.to_string_lossy().into_owned();
            call
        };

        // No store and bad keys fail before any desktop access; read-only
        // actions are never recorded.
        let no_store = bare.call(call(
            json!({"action":"click","x":1,"y":1,"idempotencyKey":"k-click"}),
        ));
        assert_eq!(no_store.code, receipt::CODE_UNAVAILABLE);
        for action in ["monitors", "windows", "focus", "screenshot", "release"] {
            let rejected = keyed.call(with_workspace(json!({
                "action": action, "idempotencyKey": "k-other"
            })));
            assert_eq!(rejected.code, ERR_BAD_ARGS, "{action}: {}", rejected.output);
        }
        let invalid_key = keyed.call(with_workspace(
            json!({"action":"click","x":1,"y":1,"idempotencyKey":"a/b"}),
        ));
        assert_eq!(invalid_key.code, ERR_BAD_ARGS);

        // Seed a finished click receipt and replay it: the tool must not reach
        // Win32 input, and the result comes from disk.
        let workspace_key = workspace.to_string_lossy().into_owned();
        let request = json!({"action":"click","x":10,"y":20,"idempotencyKey":"k-click"});
        let mut canonical = request.clone();
        canonical
            .as_object_mut()
            .expect("object")
            .remove("idempotencyKey");
        let command = canonical.to_string();
        let receipts = Receipts::for_session(receipts_root.clone(), "s1");
        let claim = receipts
            .begin(&workspace_key, "k-click", "computer:local:false", &command)
            .expect("claim");
        let Lookup::Fresh(claim) = claim else {
            panic!("seeded key should be fresh");
        };
        let seeded = ToolResult::ok("computer: clicked 10,20").with_meta("x", json!(10));
        claim.finish(&seeded).expect("finish seeded receipt");

        let replay = keyed.call(with_workspace(request));
        assert!(!replay.is_error, "replay failed: {}", replay.output);
        assert_eq!(replay.output, "computer: clicked 10,20");
        assert_eq!(replay.meta.get("idempotentReplay"), Some(&json!(true)));
        assert_eq!(replay.meta.get("x"), Some(&json!(10)));

        let conflict = keyed.call(with_workspace(
            json!({"action":"click","x":10,"y":21,"idempotencyKey":"k-click"}),
        ));
        assert_eq!(conflict.code, receipt::CODE_CONFLICT);

        let stale = receipts
            .begin(
                &workspace_key,
                "k-amb",
                "computer:local:false",
                &json!({"action":"key","key":"ENTER"}).to_string(),
            )
            .expect("claim");
        assert!(matches!(stale, Lookup::Fresh(_)));
        drop(stale);
        let ambiguous = keyed.call(with_workspace(
            json!({"action":"key","key":"ENTER","idempotencyKey":"k-amb"}),
        ));
        assert_eq!(ambiguous.code, receipt::CODE_AMBIGUOUS);

        let _ = fs::remove_dir_all(&base);
    }
}
