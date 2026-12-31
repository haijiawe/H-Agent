//! The CLI half of the read-only desktop preview.
//!
//! `h-agent-server` owns the two routes and the wire shape; it does not link
//! the Win32 capture crate. This adapter reads `h-agent-exec::computer` (the
//! same functions the model's `computer` tool calls) and translates its
//! activity into the server's view types. Only installed for local Windows
//! full-access sessions, where the computer tool already exists; a read-only
//! or remote session never gets a desktop handle.

use std::sync::Arc;

use h_agent_server::desktop_route::{
    AdminHandle, DragView, Frame, MonitorView, PointerView, Source, StateView,
};

/// Reads the local monitors and the in-process pointer activity.
#[derive(Default)]
pub struct DesktopPreview;

impl Source for DesktopPreview {
    fn state(&self) -> Result<StateView, String> {
        let (width, height) = h_agent_exec::computer::screen_size()?;
        let monitors = h_agent_exec::computer::monitors()?
            .into_iter()
            .map(monitor_view)
            .collect();
        let mut state = state_view(h_agent_exec::computer::activity(), width, height)?;
        state.monitors = monitors;
        Ok(state)
    }

    fn frame(&self, monitor: Option<u32>) -> Result<Frame, String> {
        let (bytes, width, height) = match monitor {
            None => h_agent_exec::computer::capture_primary_bytes()?,
            Some(index) => {
                let (bytes, width, height, _) =
                    h_agent_exec::computer::capture_monitor_bytes(Some(index))?;
                (bytes, width, height)
            }
        };
        let (width, height) = dimensions(width, height)?;
        Ok(Frame {
            bytes,
            width,
            height,
        })
    }
}

fn monitor_view(monitor: h_agent_exec::computer::Monitor) -> MonitorView {
    MonitorView {
        index: monitor.index,
        primary: monitor.primary,
        x: monitor.x,
        y: monitor.y,
        width: monitor.width.max(0) as u32,
        height: monitor.height.max(0) as u32,
    }
}

/// Build the handle the server expects; separate so `run.rs` keeps the policy
/// (full-access + local Windows) in one readable line.
pub fn admin() -> AdminHandle {
    Arc::new(DesktopPreview)
}

fn dimensions(width: i32, height: i32) -> Result<(u32, u32), String> {
    if width > 0 && height > 0 {
        Ok((width as u32, height as u32))
    } else {
        Err(format!("invalid screen size {width}x{height}"))
    }
}

fn state_view(
    activity: h_agent_exec::computer::Activity,
    width: i32,
    height: i32,
) -> Result<StateView, String> {
    let (width, height) = dimensions(width, height)?;
    let pointer = activity.pointer.map(|pointer| PointerView {
        x: pointer.x,
        y: pointer.y,
        action: pointer.action.as_str().to_string(),
        at_ms: pointer.at_ms,
    });
    let drag = activity.drag.map(|drag| DragView {
        from_x: drag.from_x,
        from_y: drag.from_y,
        to_x: drag.to_x,
        to_y: drag.to_y,
        button: drag.button.as_str().to_string(),
        progress: drag.progress,
        active: drag.active,
        started_ms: drag.started_ms,
        updated_ms: drag.updated_ms,
    });
    Ok(StateView {
        width,
        height,
        monitors: Vec::new(),
        pointer,
        drag,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use h_agent_exec::computer::{Activity, Button, Drag, Pointer, PointerAction};

    #[test]
    fn activity_is_translated_without_inventing_values() {
        let activity = Activity {
            pointer: Some(Pointer {
                x: 12,
                y: 34,
                action: PointerAction::Drag,
                at_ms: 99,
            }),
            drag: Some(Drag {
                from_x: 10,
                from_y: 20,
                to_x: 30,
                to_y: 40,
                button: Button::Left,
                progress: 0.25,
                active: true,
                started_ms: 50,
                updated_ms: 99,
            }),
        };
        let state = state_view(activity, 1920, 1080).expect("state");
        assert_eq!((state.width, state.height), (1920, 1080));
        let pointer = state.pointer.expect("pointer");
        assert_eq!(
            (pointer.x, pointer.y, pointer.action.as_str()),
            (12, 34, "drag")
        );
        let drag = state.drag.expect("drag");
        assert_eq!(drag.button, "left");
        assert!(drag.active);
        assert_eq!(drag.progress, 0.25);
    }

    #[test]
    fn empty_activity_is_null_and_bad_dimensions_are_errors() {
        let state = state_view(Activity::default(), 800, 600).expect("state");
        assert!(state.pointer.is_none());
        assert!(state.drag.is_none());
        assert!(state.monitors.is_empty());
        assert!(state_view(Activity::default(), 0, 600).is_err());
        assert!(dimensions(-1, 10).is_err());
    }

    #[test]
    fn monitors_keep_their_virtual_desktop_rectangle() {
        let view = monitor_view(h_agent_exec::computer::Monitor {
            index: 2,
            primary: true,
            x: -1920,
            y: 0,
            width: 1920,
            height: 1080,
        });
        assert_eq!(view.index, 2);
        assert!(view.primary);
        assert_eq!(
            (view.x, view.y, view.width, view.height),
            (-1920, 0, 1920, 1080)
        );
    }
}
