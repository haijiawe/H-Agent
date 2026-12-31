//! Read-only desktop preview: all monitors plus the computer tool's last
//! pointer and drag.
//!
//! The browser cannot capture the desktop or move the pointer; the process that
//! serves the page can. As with the folder chooser and doctor report, the CLI
//! implements [`crate::desktop_route::Source`] and hands it over in
//! [`crate::api::Options`]. `None`
//! here means the server was embedded without a desktop, so the routes answer
//! 501 instead of inventing a frame.
//!
//! Preview is observation, not input: the overlay is drawn by the page from
//! the activity the `computer` tool recorded, and no route here clicks or
//! types. Input still goes through the model's tool calls (and their approval
//! gates), so a read-only page cannot become a second input channel.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Where the pointer was last seen and what it just did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PointerView {
    pub x: i32,
    pub y: i32,
    /// `move`, `click`, `drag` or `scroll`.
    pub action: String,
    pub at_ms: u64,
}

/// The latest drag, including a short tail after release.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DragView {
    pub from_x: i32,
    pub from_y: i32,
    pub to_x: i32,
    pub to_y: i32,
    /// `left`, `right` or `middle`.
    pub button: String,
    /// 0.0 at the press point, 1.0 at the release point.
    pub progress: f64,
    pub active: bool,
    pub started_ms: u64,
    pub updated_ms: u64,
}

/// One display in the virtual desktop, as exposed by `GET /api/desktop/state`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorView {
    pub index: u32,
    pub primary: bool,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// `GET /api/desktop/state`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateView {
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub monitors: Vec<MonitorView>,
    #[serde(default)]
    pub pointer: Option<PointerView>,
    #[serde(default)]
    pub drag: Option<DragView>,
}

/// One captured frame of a monitor (`None` is the primary).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// A 32-bit BMP exactly as Windows produced it.
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// The desktop half of the preview routes. Implemented by `h-agent-cli`.
pub trait Source: Send + Sync {
    /// Screen size, monitors, and the last pointer/drag activity. Cheap; does
    /// not capture.
    fn state(&self) -> Result<StateView, String>;
    /// Capture one monitor now; `None` is the primary monitor.
    fn frame(&self, monitor: Option<u32>) -> Result<Frame, String>;
}

pub type AdminHandle = Arc<dyn Source>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_serializes_camel_case_and_keeps_null_fields() {
        let state = StateView {
            width: 1920,
            height: 1080,
            monitors: vec![MonitorView {
                index: 0,
                primary: true,
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            }],
            pointer: None,
            drag: Some(DragView {
                from_x: 1,
                from_y: 2,
                to_x: 3,
                to_y: 4,
                button: "left".into(),
                progress: 0.5,
                active: true,
                started_ms: 10,
                updated_ms: 20,
            }),
        };
        let value = serde_json::to_value(&state).expect("json");
        assert_eq!(value["width"], 1920);
        assert_eq!(value["monitors"][0]["primary"], true);
        assert_eq!(value["monitors"][0]["width"], 1920);
        assert_eq!(value["pointer"], serde_json::Value::Null);
        assert_eq!(value["drag"]["fromX"], 1);
        assert_eq!(value["drag"]["button"], "left");
    }
}
