//! `/api/desktop/state` and `/api/desktop/frame` without a real desktop.
//!
//! The server only owns the wire; `h-agent-cli` captures. A fake source pins
//! the JSON shape, the BMP response metadata, the unwired 501 and the failed
//! capture 500. The fixture needs no listener: `Server::call` runs the same
//! auth, protocol and route checks in-process.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use h_agent_server::api::{Call, Options, Reply};
use h_agent_server::desktop_route::{AdminHandle, DragView, Frame, PointerView, Source, StateView};
use h_agent_server::Server;

const TOKEN: &str = "desktop-preview-test";
static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn server(admin: Option<AdminHandle>) -> Server {
    let data_dir = std::env::temp_dir().join(format!(
        "agent-desktop-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    Server::new(Options {
        addr: "127.0.0.1:0".into(),
        data_dir,
        version: "desktop-test".into(),
        token: TOKEN.into(),
        desktop_admin: admin,
        ..Options::default()
    })
    .expect("server")
}

fn signed(server: &Server, path: &str) -> Call {
    Call::get(path)
        .header("X-H-Agent-Protocol", "1")
        .bearer(server.token())
}

struct FakeDesktop;

impl Source for FakeDesktop {
    fn state(&self) -> Result<StateView, String> {
        Ok(StateView {
            width: 1920,
            height: 1080,
            pointer: Some(PointerView {
                x: 100,
                y: 200,
                action: "click".into(),
                at_ms: 42,
            }),
            drag: Some(DragView {
                from_x: 10,
                from_y: 20,
                to_x: 30,
                to_y: 40,
                button: "left".into(),
                progress: 0.5,
                active: true,
                started_ms: 10,
                updated_ms: 20,
            }),
        })
    }

    fn frame(&self) -> Result<Frame, String> {
        Ok(Frame {
            bytes: b"BMframe".to_vec(),
            width: 1920,
            height: 1080,
        })
    }
}

struct BrokenDesktop;

impl Source for BrokenDesktop {
    fn state(&self) -> Result<StateView, String> {
        Err("GetDC(NULL) returned no device context".into())
    }

    fn frame(&self) -> Result<Frame, String> {
        Err("BitBlt could not copy the screen".into())
    }
}

fn body_text(reply: &Reply) -> String {
    String::from_utf8_lossy(&reply.body).into_owned()
}

#[test]
fn an_embedded_server_without_a_desktop_answers_501() {
    let server = server(None);
    for path in ["/api/desktop/state", "/api/desktop/frame"] {
        let reply = server.call(signed(&server, path));
        assert_eq!(reply.status, 501, "{path}: {}", body_text(&reply));
        let body = reply.json().expect("error json");
        assert_eq!(body["error"]["code"], "not_implemented");
    }
}

#[test]
fn state_reports_screen_size_pointer_and_drag_in_camel_case() {
    let server = server(Some(Arc::new(FakeDesktop)));
    let reply = server.call(signed(&server, "/api/desktop/state"));
    assert_eq!(reply.status, 200, "{}", body_text(&reply));
    let body = reply.json().expect("state json");
    assert_eq!(body["width"], 1920);
    assert_eq!(body["height"], 1080);
    assert_eq!(body["pointer"]["x"], 100);
    assert_eq!(body["pointer"]["action"], "click");
    assert_eq!(body["pointer"]["atMs"], 42);
    assert_eq!(body["drag"]["fromX"], 10);
    assert_eq!(body["drag"]["button"], "left");
    assert_eq!(body["drag"]["progress"], 0.5);
    assert_eq!(body["drag"]["active"], true);
}

#[test]
fn frame_streams_bmp_bytes_with_no_store_cache_headers() {
    let server = server(Some(Arc::new(FakeDesktop)));
    let reply = server.call(signed(&server, "/api/desktop/frame"));
    assert_eq!(reply.status, 200, "{}", body_text(&reply));
    assert_eq!(reply.body, b"BMframe");
    assert_eq!(reply.header("Content-Type"), Some("image/bmp"));
    assert_eq!(reply.header("Cache-Control"), Some("no-store"));
    assert_eq!(reply.header("X-Content-Type-Options"), Some("nosniff"));
}

#[test]
fn a_failed_capture_is_500_with_the_reason_and_methods_are_get_only() {
    let server = server(Some(Arc::new(BrokenDesktop)));
    for path in ["/api/desktop/state", "/api/desktop/frame"] {
        let reply = server.call(signed(&server, path));
        assert_eq!(reply.status, 500, "{path}: {}", body_text(&reply));
        let body = reply.json().expect("error json");
        assert_eq!(body["error"]["code"], "internal_error");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("could not"),
            "{body}"
        );

        let reply = server.call(
            Call::new("POST", path)
                .header("X-H-Agent-Protocol", "1")
                .bearer(server.token())
                .body(Vec::new()),
        );
        assert_eq!(reply.status, 405, "{path}: {}", body_text(&reply));
    }

    let unknown = server.call(signed(&server, "/api/desktop/elsewhere"));
    assert_eq!(unknown.status, 404, "{}", body_text(&unknown));
}
