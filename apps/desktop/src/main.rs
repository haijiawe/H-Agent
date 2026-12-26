//! The desktop shell: a window around the local server.
//!
//! This crate is a launcher, not an application. It starts `h-agent web` as a
//! child process, waits for the server to print the URL it is serving (the
//! server picks the port, so the shell must not choose one), and then opens a
//! window at that URL. Everything in the window is the same web UI a browser
//! would get.
//!
//! Why a child process instead of linking the server in:
//!
//! * The UI talks to the server over HTTP with a bearer token. Running that over
//!   a loopback socket is the same path the browser uses, so a bug in the shell
//!   cannot quietly diverge from a bug in the browser.
//! * The server owns the sandbox, the approval prompt and the event log. A shell
//!   that linked it would have to be trusted with all three, and a window frame
//!   has no business being trusted with anything.
//! * `h-agent` stays one binary that runs anywhere; the shell is an extra, and a
//!   machine without a desktop is not made worse by it.
//!
//! The window is created *after* the URL is known, and on the main thread, both
//! on purpose.
//!
//! Waiting for the URL must not block the main thread, because that thread is
//! the one that pumps the window's messages. Creating the window from the
//! waiting thread is worse: the document loads and its DOM is complete (read
//! through WebView2's debugging port: `#root` had 7,819 bytes of markup and an
//! empty error list) while the window paints nothing but black, because the
//! WebView2 controller belongs to the thread that runs the event loop. So the
//! wait happens on a worker thread and the window is built back on the main
//! thread through `run_on_main_thread`.

use h_agent_desktop::server::{spawn_server, wait_for_url, ServerProcess};
use tauri::{Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};

fn main() {
    tauri::Builder::default()
        .runtime(tauri_runtime_wry::Wry::default())
        .manage(ServerProcess::default())
        .setup(|app| {
            let handle = app.handle().clone();
            let args: Vec<String> = std::env::args().skip(1).collect();
            match spawn_server(&args) {
                Ok(spawned) => {
                    // Register the child before waiting for the URL. If the
                    // shell exits while the server is still starting, the exit
                    // handler can still stop and reap it instead of leaving an
                    // orphan on a loopback port.
                    let lines = spawned.lines;
                    handle.state::<ServerProcess>().remember(spawned.child);
                    std::thread::spawn(move || match wait_for_url(&lines) {
                        Ok(url) => match url.parse::<tauri::Url>() {
                            Ok(target) => {
                                let mut logged = target.clone();
                                if logged.query_pairs().any(|(key, _)| key == "token") {
                                    logged.set_query(Some("token=redacted"));
                                }
                                eprintln!("h-agent-desktop: serving {logged}");
                                show(&handle, target);
                            }
                            Err(error) => {
                                // A URL the server itself printed that will not
                                // parse is a defect worth showing, not swallowing.
                                let problem = format!(
                                    "the server said it was serving {url}, which is not a URL: {error}"
                                );
                                fail_start(&handle, problem);
                            }
                        },
                        Err(problem) => fail_start(&handle, problem),
                    });
                }
                Err(problem) => {
                    let handle = handle.clone();
                    std::thread::spawn(move || {
                        eprintln!("h-agent-desktop: {problem}");
                        show_error(&handle, &problem);
                    });
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("build the H-Agent window")
        .run(|app, event| {
            if let RunEvent::ExitRequested { .. } | RunEvent::Exit = event {
                // The server is a child of this process; stopping it here is
                // what keeps a closed window from leaving a listener behind on
                // a loopback port. Idempotent with a failed-start cleanup.
                app.state::<ServerProcess>().stop();
            }
        });
}

/// Report a startup failure after stopping the child. If the exit handler has
/// already taken the child, the app is shutting down and no error window is
/// needed.
fn fail_start(handle: &tauri::AppHandle, problem: String) {
    if !handle.state::<ServerProcess>().stop() {
        return;
    }
    eprintln!("h-agent-desktop: {problem}");
    show_error(handle, &problem);
}

/// Open the single window of this process, from the main thread.
///
/// Called through `run_on_main_thread`: see the module documentation for what
/// happens when the window is built on the waiting thread instead.
fn show(handle: &tauri::AppHandle, url: tauri::Url) {
    let inside = handle.clone();
    let failed = handle.clone();
    let caller = handle.clone();
    let result = caller.run_on_main_thread(move || {
        if let Err(error) = open_window(&inside, url) {
            eprintln!("h-agent-desktop: could not open a window: {error}");
            failed.exit(1);
        }
    });
    if let Err(error) = result {
        eprintln!("h-agent-desktop: could not reach the main thread: {error}");
    }
}

/// Build the window. Main thread only.
fn open_window(handle: &tauri::AppHandle, url: tauri::Url) -> tauri::Result<()> {
    WebviewWindowBuilder::new(handle, "main", WebviewUrl::External(url))
        .title("H-Agent")
        .inner_size(1440.0, 900.0)
        .min_inner_size(900.0, 600.0)
        .build()?;
    Ok(())
}

/// Show why the server could not be started, in a window that explains it.
///
/// This used to build a `data:text/html` URL. That fails twice over: Tauri
/// refuses `data:` URLs unless the `webview-data-url` feature is compiled in,
/// and the failure happens while building the window — so the one page whose job
/// is to report a problem reported nothing, and the process exited with a blank
/// screen. An initialization script has no such precondition: it runs in the
/// bundled fallback page before that page's own scripts, on every load, so the
/// message cannot arrive before or after the document it describes.
fn show_error(handle: &tauri::AppHandle, problem: &str) {
    let inside = handle.clone();
    let failed = handle.clone();
    let caller = handle.clone();
    let message = problem.to_string();
    let result = caller.run_on_main_thread(move || {
        if let Err(error) = open_error_window(&inside, &message) {
            eprintln!("h-agent-desktop: could not show the failure: {error}");
            failed.exit(1);
        }
    });
    if let Err(error) = result {
        eprintln!("h-agent-desktop: could not reach the main thread: {error}");
    }
}

/// Build the failure window. Main thread only.
fn open_error_window(handle: &tauri::AppHandle, problem: &str) -> tauri::Result<()> {
    WebviewWindowBuilder::new(handle, "main", WebviewUrl::App("index.html".into()))
        .title("H-Agent 没能启动")
        .inner_size(900.0, 420.0)
        .min_inner_size(600.0, 300.0)
        .initialization_script(error_script(problem))
        .build()?;
    Ok(())
}

/// The script that replaces the fallback page with the failure message.
///
/// The text is escaped for HTML and then embedded as a JavaScript string
/// literal; both matter, because the argument is whatever the child process
/// printed.
fn error_script(problem: &str) -> String {
    let escaped = problem
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let html = format!(
        "<div style=\"margin:0;min-height:100vh;background:#1a1c21;color:#e8eaee;\
         font:14px/1.6 ui-monospace,monospace;padding:28px;box-sizing:border-box\">\
         <h1 style=\"font-size:16px;margin:0 0 12px\">H-Agent 没能启动</h1>\
         <p style=\"color:#ff8a3d\">{escaped}</p>\
         <p style=\"color:#8b8f98\">把窗口该用的参数传给它，例如<br>\
         <code>h-agent-desktop --model deepseek-chat</code><br>\
         或者把 H_AGENT_BIN 指向 H-Agent 可执行文件。</p></div>"
    );
    let literal = js_string(&html);
    format!(
        "document.addEventListener('DOMContentLoaded', function () {{\
         document.documentElement.innerHTML = {literal};}});"
    )
}

/// Encode one string as a JavaScript string literal.
///
/// Written by hand rather than pulling in a serializer: the only caller is the
/// script above, and JSON's string escaping is a subset of JavaScript's — with
/// the two line-separator characters added, which JSON may emit raw and
/// JavaScript may not.
fn js_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
