//! `computer`: observe and drive the Windows desktop.
//!
//! The Win32 primitives live in `agent-evolution-exec::computer` because this crate
//! forbids `unsafe`; this module owns the schema, argument checks and the
//! user-facing report. It is registered only in `full-access` on Windows: real
//! pointer and keyboard input cannot be confined by the process sandbox.
//!
//! Coordinates are physical pixels on the primary monitor. Visible top-level
//! windows can be listed and focused by handle; multi-monitor geometry and
//! per-window capture are not implemented, and every action says so rather than
//! guessing which display or window the caller meant.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::contract::{Call, Result as ToolResult, CODE_IO_ERROR, ERR_BAD_ARGS};
use crate::truncate::Limits;
use crate::Tool;

pub const COMPUTER_CODE_UNAVAILABLE: &str = "computer_unavailable";
pub const COMPUTER_CODE_FAILED: &str = "computer_failed";

const MAX_TEXT_CHARS: usize = 4096;
const MAX_KEY_CHARS: usize = 64;
const MAX_SCROLL_CLICKS: i32 = 100;
const MAX_WINDOWS: usize = 200;
static NEXT_SHOT: AtomicU64 = AtomicU64::new(1);

pub struct ComputerTool;

impl ComputerTool {
    pub fn new(_limits: Limits) -> Self {
        Self
    }

    fn screenshot(&self, call: &Call) -> ToolResult {
        let workspace = if call.workspace.trim().is_empty() {
            "."
        } else {
            call.workspace.as_str()
        };
        let directory = Path::new(workspace)
            .join(".agent-evolution")
            .join("screenshots");
        if let Err(err) = fs::create_dir_all(&directory) {
            return ToolResult::error(
                CODE_IO_ERROR,
                format!(
                    "computer: create {}: {err}; no screenshot was taken",
                    directory.display()
                ),
            );
        }
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0);
        let sequence = NEXT_SHOT.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!("screen-{millis}-{sequence}.bmp"));
        match agent_evolution_exec::computer::screenshot(&path) {
            Ok((width, height)) => {
                let bytes = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                let mut out = ToolResult::ok(format!(
                    "captured the primary screen to {}\n{}x{} physical pixels, {} bytes (32-bit BMP); show it with read_image",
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

    fn windows(&self) -> ToolResult {
        match agent_evolution_exec::computer::windows() {
            Ok(windows) => {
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
        match agent_evolution_exec::computer::focus(handle) {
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
                "computer: \"action\" is required (windows, focus, screenshot, move, click, scroll, type or key)",
            );
        }
        if action == "windows" {
            return self.windows();
        }
        if action == "focus" {
            return self.focus(args);
        }
        if action == "screenshot" {
            return self.screenshot(call);
        }
        match action.as_str() {
            "move" => match point(args) {
                Ok((x, y)) => match agent_evolution_exec::computer::move_to(x, y) {
                    Ok(()) => {
                        let mut out = ToolResult::ok(format!("moved the pointer to ({x},{y})"));
                        out.meta.insert("x".into(), json!(x));
                        out.meta.insert("y".into(), json!(y));
                        out
                    }
                    Err(message) => failed(message),
                },
                Err(message) => ToolResult::error(ERR_BAD_ARGS, message),
            },
            "click" => match point(args) {
                Ok((x, y)) => {
                    let button = match args
                        .get("button")
                        .and_then(Value::as_str)
                        .unwrap_or("left")
                        .trim()
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "left" => agent_evolution_exec::computer::Button::Left,
                        "right" => agent_evolution_exec::computer::Button::Right,
                        "middle" => agent_evolution_exec::computer::Button::Middle,
                        other => {
                            return ToolResult::error(
                                ERR_BAD_ARGS,
                                format!(
                                    "computer: unknown button {other:?}; use left, right or middle"
                                ),
                            )
                        }
                    };
                    let double = args.get("double").and_then(Value::as_bool).unwrap_or(false);
                    match agent_evolution_exec::computer::click(x, y, button, double) {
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
                            out
                        }
                        Err(message) => failed(message),
                    }
                }
                Err(message) => ToolResult::error(ERR_BAD_ARGS, message),
            },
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
                        if let Err(message) = agent_evolution_exec::computer::move_to(x, y) {
                            return failed(message);
                        }
                    }
                    Ok(None) => {}
                    Err(message) => return ToolResult::error(ERR_BAD_ARGS, message),
                }
                match agent_evolution_exec::computer::scroll(amount) {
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
                    match agent_evolution_exec::computer::type_text(text) {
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
                    match agent_evolution_exec::computer::press_key(combo) {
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
                    "computer: unknown action {other:?}; use windows, focus, screenshot, move, click, scroll, type or key"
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

    fn spec(&self) -> agent_evolution_llm::ToolSpec {
        agent_evolution_llm::ToolSpec {
            name: "computer".into(),
            description: "Observe or drive the Windows desktop (full-access only). windows lists visible top-level windows with handles, process ids, rectangles and minimized state; focus brings one to the foreground by handle (Windows may refuse for elevated windows). screenshot writes a 32-bit BMP of the primary screen under <workspace>/.agent-evolution/screenshots and returns its path; move/click/scroll/type/key act at physical primary-screen coordinates. Focus, then screenshot, then act. Failures are errors, never silent no-ops.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["windows", "focus", "screenshot", "move", "click", "scroll", "type", "key"]
                    },
                    "handle": {"type": "integer", "description": "Window handle from action=windows, for focus."},
                    "x": {"type": "integer", "description": "Physical x coordinate on the primary monitor."},
                    "y": {"type": "integer", "description": "Physical y coordinate on the primary monitor."},
                    "button": {"type": "string", "enum": ["left", "right", "middle"]},
                    "double": {"type": "boolean", "description": "Click twice (default false)."},
                    "amount": {"type": "integer", "description": "Wheel clicks for scroll; positive is up."},
                    "text": {"type": "string", "description": "Text for type; up to 4096 UTF-16 units."},
                    "key": {"type": "string", "description": "Key or combo for key, e.g. \"ENTER\", \"CTRL+S\"."}
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        }
    }

    fn call(&self, call: Call) -> ToolResult {
        self.action(&call)
    }

    fn parallel_safe(&self) -> bool {
        false
    }
}

fn failed(message: String) -> ToolResult {
    ToolResult::error(COMPUTER_CODE_FAILED, format!("computer: {message}"))
}

fn button_name(button: agent_evolution_exec::computer::Button) -> &'static str {
    match button {
        agent_evolution_exec::computer::Button::Left => "left",
        agent_evolution_exec::computer::Button::Right => "right",
        agent_evolution_exec::computer::Button::Middle => "middle",
    }
}

fn point(args: &serde_json::Map<String, Value>) -> Result<(i32, i32), String> {
    let x = args
        .get("x")
        .and_then(Value::as_i64)
        .ok_or_else(|| "computer: this action needs an integer \"x\"".to_string())?;
    let y = args
        .get("y")
        .and_then(Value::as_i64)
        .ok_or_else(|| "computer: this action needs an integer \"y\"".to_string())?;
    let (width, height) = agent_evolution_exec::computer::screen_size().map_err(|err| {
        format!("computer: {err}; coordinates cannot be checked on this platform")
    })?;
    if x < 0 || y < 0 || x >= width as i64 || y >= height as i64 {
        return Err(format!(
            "computer: ({x},{y}) is outside the primary monitor 0..{width} x 0..{height}; \
             multi-monitor coordinates are not supported"
        ));
    }
    Ok((x as i32, y as i32))
}

fn optional_point(args: &serde_json::Map<String, Value>) -> Result<Option<(i32, i32)>, String> {
    if args.contains_key("x") || args.contains_key("y") {
        point(args).map(Some)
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
            json!({"action": "scroll"}),
            json!({"action": "type"}),
            json!({"action": "key"}),
            json!({"action": "focus"}),
            json!({"action": "focus", "handle": 0}),
            json!({"action": "wat"}),
        ] {
            let result = tool.call(call(args.clone()));
            assert!(result.is_error, "{args}: {}", result.output);
            assert_eq!(result.code, ERR_BAD_ARGS, "{args}: {}", result.output);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_screenshot_is_a_readable_bmp_with_the_reported_size() {
        let dir = temp_dir();
        let tool = ComputerTool::new(Limits::default());
        let mut call = call(json!({"action": "screenshot"}));
        call.workspace = dir.to_string_lossy().into_owned();
        let result = tool.call(call);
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
    fn temp_dir() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "agent-evolution-computer-shot-{}-{}",
            std::process::id(),
            NEXT_SHOT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("scratch");
        path
    }
}
