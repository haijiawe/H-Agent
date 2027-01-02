//! Headless-browser rendering fallback for `research`.
//!
//! Static `h_agent_net::article_text` deliberately does not execute scripts. A
//! growing share of pages ship an almost empty HTML shell plus JavaScript that
//! mounts the prose into the light DOM, an open shadow root, or a same-origin
//! frame. This module runs the existing Node 22 + Chromium helper in its
//! `--render` mode, asks it for a synthetic HTML serialization of the rendered
//! document (open/closed shadow roots and accessible frames flattened in place,
//! and up to eight nested cross-origin frames inserted in place from main
//! worlds, isolated worlds or their own attached CDP targets), and hands that
//! HTML back to the same Rust Readability extractor. Closed shadow roots are
//! recorded by a pre-load `attachShadow` hook installed on the top document and
//! on paused out-of-process iframe targets before their scripts run, and
//! declarative closed roots (`<template shadowrootmode="closed">`) are read
//! through CDP's pierced DOM tree on the top document and each attached iframe
//! target. Closed roots stay closed (host `shadowRoot` remains null) while their
//! content is flattened too. Caller-supplied request headers are scoped to the
//! top-level origin, and when no browser/Node runtime is installed `research`
//! simply keeps the static extraction.

use std::fs;
use std::time::Duration;

use h_agent_exec::{Command, Pipe};
use serde_json::{json, Map, Value};

use super::browser::{find_browser, node_program, write_helper, BrowserCheck};

/// Maximum helper stdout accepted from a rendered page (4 MiB); the helper
/// itself caps the serialized HTML at 2M characters.
const MAX_RENDER_OUTPUT_BYTES: usize = 4 << 20;
/// Browser wait budget for navigation, script mounting and DOM serialization.
pub(crate) const RENDER_TIMEOUT_MS: u32 = 12_000;
/// A page whose static prose is below this many non-whitespace characters is
/// eligible for rendering when it also shows dynamic-DOM markers.
pub(crate) const STATIC_TEXT_TRIGGER_CHARS: usize = 400;

/// Result of loading a page in the headless browser and serializing its DOM.
#[derive(Debug, Clone)]
pub(crate) struct RenderedPage {
    pub final_url: String,
    pub title: String,
    pub html: String,
    pub truncated: bool,
    pub shadow_roots: usize,
    pub frames: usize,
    pub actions_executed: usize,
}

/// Decide whether a static HTML extraction looks like a thin dynamic shell.
///
/// Only pages with a small amount of static prose *and* evidence of client-side
/// DOM construction (a script, an iframe, or a declarative shadow root) are
/// sent to the browser. Fully static pages and already-extractable articles
/// never pay the browser startup cost.
pub(crate) fn should_render_static(html: &str, text: &str) -> bool {
    if non_whitespace_chars(text) >= STATIC_TEXT_TRIGGER_CHARS {
        return false;
    }
    let lower = html.to_ascii_lowercase();
    lower.contains("<script")
        || lower.contains("<iframe")
        || lower.contains("shadowroot")
        || lower.contains("shadowrootmode")
}

fn non_whitespace_chars(text: &str) -> usize {
    text.chars().filter(|ch| !ch.is_whitespace()).count()
}

/// Maximum number of controlled interaction steps accepted by `web_fetch`.
pub(crate) const MAX_RENDER_ACTIONS: usize = 16;
/// Per-action cap for selectors and key names.
const MAX_SELECTOR_BYTES: usize = 512;
const MAX_ACTION_TEXT_CHARS: usize = 4000;
const MAX_WAIT_TEXT_CHARS: usize = 512;
const MAX_KEY_BYTES: usize = 32;
const MIN_ACTION_TIMEOUT_MS: u32 = 100;
const MAX_ACTION_TIMEOUT_MS: u32 = 5000;

/// One bounded interaction executed by `browser_helper.mjs --render` after the
/// page reaches `document.readyState=complete` and before DOM serialization.
/// Only DOM-local steps are available: no navigation, no script evaluation and
/// no credential handling beyond the page's own form fields.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub(crate) enum RenderAction {
    Wait {
        selector: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, rename = "timeoutMs", skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u32>,
    },
    Click {
        selector: String,
        #[serde(default, rename = "timeoutMs", skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u32>,
    },
    Type {
        selector: String,
        text: String,
        #[serde(default, rename = "timeoutMs", skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u32>,
    },
    Press {
        key: String,
        #[serde(default, rename = "timeoutMs", skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u32>,
    },
}

fn validate_selector(index: usize, selector: &str) -> Result<(), String> {
    if selector.trim().is_empty() {
        return Err(format!(
            "render actions[{index}]: selector must not be empty"
        ));
    }
    if selector.len() > MAX_SELECTOR_BYTES || selector.chars().any(char::is_control) {
        return Err(format!(
            "render actions[{index}]: selector is too long or contains control characters"
        ));
    }
    Ok(())
}

fn validate_action_timeout(index: usize, timeout_ms: Option<u32>) -> Result<(), String> {
    if let Some(timeout) = timeout_ms {
        if !(MIN_ACTION_TIMEOUT_MS..=MAX_ACTION_TIMEOUT_MS).contains(&timeout) {
            return Err(format!(
                "render actions[{index}]: timeoutMs must be between {MIN_ACTION_TIMEOUT_MS} and {MAX_ACTION_TIMEOUT_MS}"
            ));
        }
    }
    Ok(())
}

/// Validate the public action list before any browser process is started.
pub(crate) fn validate_render_actions(actions: &[RenderAction]) -> Result<(), String> {
    if actions.len() > MAX_RENDER_ACTIONS {
        return Err(format!(
            "render actions must contain at most {MAX_RENDER_ACTIONS} steps"
        ));
    }
    for (index, action) in actions.iter().enumerate() {
        match action {
            RenderAction::Wait {
                selector,
                text,
                timeout_ms,
            } => {
                validate_action_timeout(index, *timeout_ms)?;
                validate_selector(index, selector)?;
                if let Some(text) = text {
                    if text.is_empty() || text.chars().count() > MAX_WAIT_TEXT_CHARS {
                        return Err(format!(
                            "render actions[{index}]: wait text must be 1..={MAX_WAIT_TEXT_CHARS} characters"
                        ));
                    }
                }
            }
            RenderAction::Click {
                selector,
                timeout_ms,
            } => {
                validate_action_timeout(index, *timeout_ms)?;
                validate_selector(index, selector)?;
            }
            RenderAction::Type {
                selector,
                text,
                timeout_ms,
            } => {
                validate_action_timeout(index, *timeout_ms)?;
                validate_selector(index, selector)?;
                if text.chars().count() > MAX_ACTION_TEXT_CHARS {
                    return Err(format!(
                        "render actions[{index}]: type text must be at most {MAX_ACTION_TEXT_CHARS} characters"
                    ));
                }
            }
            RenderAction::Press { key, timeout_ms } => {
                validate_action_timeout(index, *timeout_ms)?;
                if key.is_empty() || key.len() > MAX_KEY_BYTES || key.chars().any(char::is_control)
                {
                    return Err(format!(
                        "render actions[{index}]: press key must be 1..={MAX_KEY_BYTES} printable characters"
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Load `url` in headless Chromium with optional request headers (for example
/// cookies from a saved browser-login profile), wait for scripts to settle, and
/// return the serialized rendered document.
pub(crate) fn render_page(url: &str, headers: &[(String, String)]) -> Result<RenderedPage, String> {
    render_page_with_actions(url, headers, &[])
}

/// Like [`render_page`], but executes a bounded list of DOM-local actions
/// (`wait`, `click`, `type`, `press`) after load and before settling/snapshotting.
pub(crate) fn render_page_with_actions(
    url: &str,
    headers: &[(String, String)],
    actions: &[RenderAction],
) -> Result<RenderedPage, String> {
    if !BrowserCheck::available() {
        return Err("headless Chromium or Node 22 is not available on this machine".to_string());
    }
    validate_render_actions(actions)?;
    let helper = write_helper("agent-page-render")
        .map_err(|error| format!("cannot write render helper: {error}"))?;
    let mut header_map = Map::new();
    for (name, value) in headers {
        header_map.insert(name.clone(), Value::String(value.clone()));
    }
    let spec = json!({
        "url": url,
        "allowRemote": true,
        "timeoutMs": RENDER_TIMEOUT_MS,
        "settleMs": 400,
        "headers": header_map,
        "actions": actions,
        "browser": find_browser().map(|path| path.to_string_lossy().to_string()),
    });
    let payload = match serde_json::to_vec(&spec) {
        Ok(payload) => payload,
        Err(error) => {
            let _ = fs::remove_file(&helper);
            return Err(format!("cannot encode render request: {error}"));
        }
    };
    let command = Command::new(node_program())
        .arg(helper.to_string_lossy().to_string())
        .arg("--render")
        .dir(std::env::temp_dir().to_string_lossy().to_string())
        .stdin(payload)
        .timeout(Duration::from_millis(u64::from(RENDER_TIMEOUT_MS) + 15_000))
        .max_output_bytes(MAX_RENDER_OUTPUT_BYTES);
    let execution = Pipe.run(command);
    let _ = fs::remove_file(&helper);
    let execution = execution.map_err(|error| format!("cannot run render helper: {error}"))?;
    let stdout = String::from_utf8_lossy(&execution.stdout);
    let stderr = String::from_utf8_lossy(&execution.stderr);
    let report: Value = serde_json::from_str(stdout.trim()).map_err(|_| {
        let tail = stderr.trim();
        let tail = if tail.len() > 600 {
            &tail[tail.len() - 600..]
        } else {
            tail
        };
        format!(
            "render helper did not return JSON (exit {}): {}{}",
            execution.exit_code,
            tail,
            if execution.truncated {
                " [truncated]"
            } else {
                ""
            }
        )
    })?;
    if report.get("ok").and_then(Value::as_bool) != Some(true) {
        let message = report
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("browser rendering failed");
        return Err(message.to_string());
    }
    let field = |name: &str| {
        report
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    Ok(RenderedPage {
        final_url: field("finalUrl"),
        title: field("title"),
        html: field("html"),
        truncated: report
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        shadow_roots: report
            .get("shadowRoots")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
        frames: report.get("frames").and_then(Value::as_u64).unwrap_or(0) as usize,
        actions_executed: report
            .get("actionsExecuted")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_shells_are_selected_but_articles_and_static_pages_are_not() {
        let shell =
            "<html><body><div id=\"root\"></div><script src=\"app.js\"></script></body></html>";
        assert!(should_render_static(shell, "Loading..."));
        assert!(should_render_static(
            "<body><iframe src=\"/embed\"></iframe></body>",
            ""
        ));
        let article = format!(
            "<article><p>{}</p></article>",
            "Substantive static prose about a topic, with clauses and details. ".repeat(10)
        );
        let text = h_agent_net::article_text(&article);
        assert!(!should_render_static(&article, &text));
        assert!(!should_render_static(
            "<html><body><p>Plain page without dynamic content.</p></body></html>",
            "Plain page without dynamic content."
        ));
    }

    #[test]
    fn render_actions_validate_bounded_shapes_and_round_trip_camel_case_timeout() {
        let actions: Vec<RenderAction> = serde_json::from_value(json!([
            {"action":"wait","selector":"#content","text":"ready","timeoutMs":500},
            {"action":"click","selector":"#load"},
            {"action":"type","selector":"input[name=q]","text":"rust"},
            {"action":"press","key":"Enter","timeoutMs":1000}
        ]))
        .expect("valid actions decode");
        validate_render_actions(&actions).expect("valid actions pass");
        let encoded = serde_json::to_value(&actions[0]).expect("encode action");
        assert_eq!(encoded["action"], "wait");
        assert_eq!(encoded["timeoutMs"], 500);
        assert!(serde_json::from_value::<RenderAction>(
            json!({"action":"navigate","url":"https://example.com"})
        )
        .is_err());
        assert!(serde_json::from_value::<RenderAction>(
            json!({"action":"click","selector":"#x","extra":true})
        )
        .is_err());
        assert!(
            serde_json::from_value::<RenderAction>(json!({"action":"type","selector":"#x"}))
                .is_err()
        );
        assert!(validate_render_actions(&[RenderAction::Click {
            selector: "   ".to_string(),
            timeout_ms: None,
        }])
        .unwrap_err()
        .contains("selector"));
        assert!(validate_render_actions(&[RenderAction::Click {
            selector: "#x".to_string(),
            timeout_ms: Some(99),
        }])
        .unwrap_err()
        .contains("timeoutMs"));
        assert!(validate_render_actions(&[RenderAction::Type {
            selector: "#x".to_string(),
            text: "a".repeat(MAX_ACTION_TEXT_CHARS + 1),
            timeout_ms: None,
        }])
        .unwrap_err()
        .contains("type text"));
        let too_many = vec![
            RenderAction::Press {
                key: "Enter".to_string(),
                timeout_ms: None,
            };
            MAX_RENDER_ACTIONS + 1
        ];
        assert!(validate_render_actions(&too_many)
            .unwrap_err()
            .contains("at most"));
    }
    #[test]
    fn render_page_mounts_scripts_open_shadow_roots_and_same_origin_frames() {
        if !BrowserCheck::available()
            || (!cfg!(windows) && std::env::var_os("H_AGENT_TEST_BROWSER").is_none())
        {
            return;
        }
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};
        use std::thread;

        let remote_listener = TcpListener::bind("127.0.0.1:0").expect("bind remote");
        let remote_address = remote_listener.local_addr().expect("remote addr");
        remote_listener
            .set_nonblocking(true)
            .expect("nonblocking remote");
        let remote_stop = Arc::new(AtomicBool::new(false));
        let remote_server_stop = Arc::clone(&remote_stop);
        let remote_heads = Arc::new(Mutex::new(Vec::<String>::new()));
        let remote_heads_server = Arc::clone(&remote_heads);
        let remote_server = thread::spawn(move || {
            while !remote_server_stop.load(Ordering::Relaxed) {
                match remote_listener.accept() {
                    Ok((mut stream, _)) => {
                        let remote_heads = Arc::clone(&remote_heads_server);
                        thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                            let mut request = [0u8; 4096];
                            let read = stream.read(&mut request).unwrap_or(0);
                            let head = String::from_utf8_lossy(&request[..read]).to_string();
                            remote_heads.lock().expect("heads").push(head.clone());
                            let path = head.split_whitespace().nth(1).unwrap_or("/");
                            let (content_type, body) = if path.starts_with("/asset.js") {
                                (
                                    "application/javascript; charset=utf-8",
                                    "window.__remoteAsset = true;",
                                )
                            } else {
                                (
                                    "text/html; charset=utf-8",
                                    "<html><body><article><p>Cross-origin frame paragraph loaded \
from a separate origin and flattened from its own CDP target, with commas, clauses and \
enough prose to survive the extractor.</p></article></body></html>",
                                )
                            };
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.flush();
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let main_heads = Arc::new(Mutex::new(Vec::<String>::new()));
        let main_heads_server = Arc::clone(&main_heads);
        let server = thread::spawn(move || {
            while !server_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let main_heads = Arc::clone(&main_heads_server);
                        thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                            let mut request = [0u8; 4096];
                            let read = stream.read(&mut request).unwrap_or(0);
                            let head = String::from_utf8_lossy(&request[..read]).to_string();
                            main_heads.lock().expect("heads").push(head.clone());
                            let path = head.split_whitespace().nth(1).unwrap_or("/");
                            let body = if path.starts_with("/frame") {
                                "<html><body><article><p>Frame paragraph rendered inside a same-origin \
iframe, with enough clauses, commas and prose for the Readability extractor to keep it as \
evidence.</p></article></body></html>"
                                    .to_string()
                            } else {
                                format!(
                                    "<!doctype html><html><head><title>Rendered Shell</title></head><body>\
<div id=\"root\">Loading...</div>\
<script src=\"http://{remote_address}/asset.js\"></script>\
<script>\
const root = document.getElementById('root');\
root.innerHTML = '<section class=\"entry-content\"><p>Script-mounted prose was absent from the static HTML and only exists after JavaScript executes.</p><div id=\"host\"></div><iframe src=\"/frame\"></iframe><iframe src=\"http://{remote_address}/remote-frame\"></iframe></section>';\
const host = document.getElementById('host');\
const shadow = host.attachShadow({{mode: 'open'}});\
shadow.innerHTML = '<article><p>Open shadow root paragraph with commas, clauses and enough detail to survive extraction as rendered evidence.</p></article>';\
</script></body></html>"
                                )
                            };
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.flush();
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        let url = format!("http://{address}/shell");
        let rendered = render_page(
            &url,
            &[("Authorization".into(), "Bearer top-secret".into())],
        )
        .expect("render page");
        stop.store(true, Ordering::Relaxed);
        remote_stop.store(true, Ordering::Relaxed);
        server.join().expect("server");
        remote_server.join().expect("remote server");
        let main_heads = main_heads.lock().expect("heads").clone();
        let remote_heads = remote_heads.lock().expect("heads").clone();
        assert_eq!(rendered.title, "Rendered Shell");
        assert!(rendered.shadow_roots >= 1, "{rendered:?}");
        assert!(rendered.frames >= 2, "{rendered:?}");
        let text = h_agent_net::article_text(&rendered.html);
        assert!(text.contains("Script-mounted prose"), "{text}");
        assert!(text.contains("Open shadow root paragraph"), "{text}");
        assert!(text.contains("Frame paragraph"), "{text}");
        assert!(text.contains("Cross-origin frame paragraph"), "{text}");
        assert!(
            main_heads
                .iter()
                .any(|head| head.to_ascii_lowercase().contains("bearer top-secret")),
            "top document did not receive the caller header: {main_heads:?}"
        );
        assert!(
            remote_heads
                .iter()
                .all(|head| !head.to_ascii_lowercase().contains("top-secret")),
            "caller header leaked to a cross-origin asset or frame: {remote_heads:?}"
        );
    }

    #[test]
    fn render_page_waits_for_async_fetch_and_dom_settling() {
        if !BrowserCheck::available()
            || (!cfg!(windows) && std::env::var_os("H_AGENT_TEST_BROWSER").is_none())
        {
            return;
        }
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let server = thread::spawn(move || {
            while !server_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                            let mut request = [0u8; 4096];
                            let read = stream.read(&mut request).unwrap_or(0);
                            let head = String::from_utf8_lossy(&request[..read]);
                            let path = head.split_whitespace().nth(1).unwrap_or("/");
                            let (content_type, body) = if path.starts_with("/data") {
                                thread::sleep(Duration::from_millis(700));
                                (
                                    "text/plain; charset=utf-8",
                                    "Async fetched article paragraph that only arrives after the page \
load event, with commas, clauses and enough prose to survive extraction."
                                        .to_string(),
                                )
                            } else {
                                (
                                    "text/html; charset=utf-8",
                                    "<!doctype html><html><head><title>Async Shell</title></head><body>\
<div id=\"root\">Loading...</div>\
<script>\
setTimeout(() => { fetch('/data').then((r) => r.text()).then((text) => { document.getElementById('root').innerHTML = '<article><p>' + text + '</p></article>'; }); }, 300);\
</script></body></html>"
                                        .to_string(),
                                )
                            };
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.flush();
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        let url = format!("http://{address}/async");
        let rendered = render_page(&url, &[]).expect("render page");
        stop.store(true, Ordering::Relaxed);
        server.join().expect("server");
        assert_eq!(rendered.title, "Async Shell");
        let text = h_agent_net::article_text(&rendered.html);
        assert!(text.contains("Async fetched article paragraph"), "{text}");
    }

    #[test]
    fn render_page_scrolls_to_mount_lazy_sections() {
        if !BrowserCheck::available()
            || (!cfg!(windows) && std::env::var_os("H_AGENT_TEST_BROWSER").is_none())
        {
            return;
        }
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let server = thread::spawn(move || {
            while !server_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                            let mut request = [0u8; 4096];
                            let read = stream.read(&mut request).unwrap_or(0);
                            let _ = String::from_utf8_lossy(&request[..read]);
                            let body = "<!doctype html><html><head><title>Lazy Shell</title></head><body>\
<div id=\"root\"><article><p>Above the fold paragraph with enough commas, clauses and prose to anchor the document.</p></article>\
<div style=\"height:3000px\"></div><div id=\"lazy\"></div></div>\
<script>\
const marker = document.getElementById('lazy');\
const observer = new IntersectionObserver((entries) => {\
if (entries.some((entry) => entry.isIntersecting)) {\
marker.innerHTML = '<article><p>Lazy-loaded article section that mounts only after the viewport approaches its placeholder.</p></article>';\
observer.disconnect();\
}\
});\
observer.observe(marker);\
</script></body></html>";
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.flush();
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        let url = format!("http://{address}/lazy");
        let rendered = render_page(&url, &[]).expect("render page");
        stop.store(true, Ordering::Relaxed);
        server.join().expect("server");
        assert_eq!(rendered.title, "Lazy Shell");
        let text = h_agent_net::article_text(&rendered.html);
        assert!(text.contains("Above the fold paragraph"), "{text}");
        assert!(text.contains("Lazy-loaded article section"), "{text}");
    }

    #[test]
    fn render_page_flattens_closed_shadow_roots_without_reopening_them() {
        if !BrowserCheck::available()
            || (!cfg!(windows) && std::env::var_os("H_AGENT_TEST_BROWSER").is_none())
        {
            return;
        }
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let server = thread::spawn(move || {
            while !server_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                            let mut request = [0u8; 4096];
                            let read = stream.read(&mut request).unwrap_or(0);
                            let _ = String::from_utf8_lossy(&request[..read]);
                            let body = "<!doctype html><html><head><title>Closed Shell</title></head><body>\
<div id=\"root\"><article><p>Host paragraph with commas, clauses and enough prose to anchor the document.</p><div id=\"closed\"></div></article></div>\
<script>\
const host = document.getElementById('closed');\
const shadow = host.attachShadow({mode: 'closed'});\
shadow.innerHTML = '<article><p>Closed shadow root paragraph that should be extracted without making the host shadowRoot visible again.</p></article>';\
document.title = host.shadowRoot === null ? 'Closed Shell' : 'Leaked Open';\
</script></body></html>";
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.flush();
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        let url = format!("http://{address}/closed");
        let rendered = render_page(&url, &[]).expect("render page");
        stop.store(true, Ordering::Relaxed);
        server.join().expect("server");
        assert_eq!(rendered.title, "Closed Shell");
        assert!(rendered.shadow_roots >= 1, "{rendered:?}");
        let text = h_agent_net::article_text(&rendered.html);
        assert!(text.contains("Host paragraph"), "{text}");
        assert!(text.contains("Closed shadow root paragraph"), "{text}");
    }

    #[test]
    fn render_page_extracts_declarative_closed_shadow_roots() {
        if !BrowserCheck::available()
            || (!cfg!(windows) && std::env::var_os("H_AGENT_TEST_BROWSER").is_none())
        {
            return;
        }
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let server = thread::spawn(move || {
            while !server_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                            let mut request = [0u8; 4096];
                            let read = stream.read(&mut request).unwrap_or(0);
                            let _ = String::from_utf8_lossy(&request[..read]);
                            let body = "<!doctype html><html><head><title>Declarative Shell</title></head><body>\
<div id=\"root\"><article><p>Declarative host paragraph with commas, clauses and enough prose to anchor the document.</p>\
<div id=\"declarative\"><template shadowrootmode=\"closed\"><p>Declarative closed shadow paragraph parsed from a template and extracted without reopening the root.</p></template></div></article></div>\
<script>\
const host = document.getElementById('declarative');\
document.title = host.shadowRoot === null ? 'Declarative Closed' : 'Leaked Open';\
</script></body></html>";
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.flush();
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        let url = format!("http://{address}/declarative");
        let rendered = render_page(&url, &[]).expect("render page");
        stop.store(true, Ordering::Relaxed);
        server.join().expect("server");
        assert_eq!(rendered.title, "Declarative Closed");
        assert!(rendered.shadow_roots >= 1, "{rendered:?}");
        let text = h_agent_net::article_text(&rendered.html);
        assert!(text.contains("Declarative host paragraph"), "{text}");
        assert!(
            text.contains("Declarative closed shadow paragraph"),
            "{text}"
        );
    }

    #[test]
    fn render_page_extracts_closed_shadow_roots_in_nested_cross_origin_frames() {
        if !BrowserCheck::available()
            || (!cfg!(windows) && std::env::var_os("H_AGENT_TEST_BROWSER").is_none())
        {
            return;
        }
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::thread;

        fn serve<F>(
            listener: TcpListener,
            html_for: F,
            stop: Arc<AtomicBool>,
        ) -> thread::JoinHandle<()>
        where
            F: Fn(&str) -> String + Send + 'static,
        {
            listener.set_nonblocking(true).expect("nonblocking");
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let body_for = &html_for;
                            // The closure is shared across short-lived handler
                            // threads by cloning the produced body inline.
                            let html = {
                                let mut request = [0u8; 4096];
                                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                                let read = stream.read(&mut request).unwrap_or(0);
                                let head = String::from_utf8_lossy(&request[..read]);
                                let path =
                                    head.split_whitespace().nth(1).unwrap_or("/").to_string();
                                body_for(&path)
                            };
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                html.len(),
                                html
                            );
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.flush();
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(20));
                        }
                        Err(_) => break,
                    }
                }
            })
        }

        let main_listener = TcpListener::bind("127.0.0.1:0").expect("bind main");
        let main_port = main_listener.local_addr().expect("main addr").port();
        let frame_listener = TcpListener::bind("127.0.0.1:0").expect("bind frame");
        let frame_port = frame_listener.local_addr().expect("frame addr").port();
        let main_stop = Arc::new(AtomicBool::new(false));
        let frame_stop = Arc::new(AtomicBool::new(false));
        let main_server = serve(
            main_listener,
            move |path| {
                if path.starts_with("/inner") {
                    "<!doctype html><html><head><title>Inner</title></head><body>\
<article><p>Nested inner host paragraph with commas, clauses and enough prose to anchor the inner frame.</p><div id=\"inner-closed\"></div></article>\
<script>\
const host = document.getElementById('inner-closed');\
const shadow = host.attachShadow({mode: 'closed'});\
shadow.innerHTML = '<p>Nested inner closed shadow paragraph that must be extracted from the second-level frame.</p>';\
</script></body></html>"
                        .to_string()
                } else {
                    format!(
                        "<!doctype html><html><head><title>Nested Closed Shell</title></head><body>\
<article><p>Top-level host paragraph with commas, clauses and enough prose to survive extraction.</p><iframe id=\"outer\"></iframe></article>\
<script>\
document.getElementById('outer').src = 'http://localhost:{frame_port}/frame';\
</script></body></html>"
                    )
                }
            },
            Arc::clone(&main_stop),
        );
        // The outer frame lives on a different site (`localhost`) than the top
        // document (`127.0.0.1`), which forces Chromium to use an out-of-process
        // iframe; the second-level frame returns to the top origin.
        let frame_server = serve(
            frame_listener,
            move |_| {
                format!(
                    "<!doctype html><html><head><title>Frame Closed</title></head><body>\
<article><p>Cross-origin host paragraph with commas, clauses and enough prose to anchor the outer frame.</p><div id=\"frame-closed\"></div>\
<div id=\"frame-declarative\"><template shadowrootmode=\"closed\"><p>Cross-origin declarative closed paragraph parsed inside the outer frame.</p></template></div>\
<iframe src=\"http://127.0.0.1:{main_port}/inner\"></iframe></article>\
<script>\
const host = document.getElementById('frame-closed');\
const shadow = host.attachShadow({{mode: 'closed'}});\
shadow.innerHTML = '<p>Cross-origin closed shadow paragraph that must survive extraction without reopening the root.</p>';\
document.title = host.shadowRoot === null ? 'Frame Closed' : 'Frame Leaked';\
</script></body></html>"
                )
            },
            Arc::clone(&frame_stop),
        );
        let url = format!("http://127.0.0.1:{main_port}/top");
        let rendered = render_page(&url, &[]).expect("render page");
        main_stop.store(true, Ordering::Relaxed);
        frame_stop.store(true, Ordering::Relaxed);
        main_server.join().expect("main server");
        frame_server.join().expect("frame server");
        assert_eq!(rendered.title, "Nested Closed Shell");
        assert!(rendered.shadow_roots >= 3, "{rendered:?}");
        assert!(rendered.frames >= 2, "{rendered:?}");
        let text = h_agent_net::article_text(&rendered.html);
        assert!(text.contains("Top-level host paragraph"), "{text}");
        assert!(text.contains("Cross-origin host paragraph"), "{text}");
        assert!(
            text.contains("Cross-origin closed shadow paragraph"),
            "{text}"
        );
        assert!(
            text.contains("Cross-origin declarative closed paragraph"),
            "{text}"
        );
        assert!(text.contains("Nested inner host paragraph"), "{text}");
        assert!(
            text.contains("Nested inner closed shadow paragraph"),
            "{text}"
        );
    }
}
