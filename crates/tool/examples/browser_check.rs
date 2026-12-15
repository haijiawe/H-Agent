//! Manual smoke test for `browser_check`.
//!
//! `check.ps1 -Browser` runs this after the H UI gate: it proves that the
//! embedded Node helper, the Rust tool wrapper, the executor-facing `Pipe`
//! path, and the local Edge/Chrome installation agree on a real page. It is an
//! example rather than a default test because a machine without a browser
//! cannot run it, and a gate that silently skips is worse than no gate.

use std::fs;

use haijiawe_tool::builtin::BrowserCheck;
use haijiawe_tool::{Call, Tool};

fn run() -> Result<(), String> {
    if !BrowserCheck::available() {
        return Err(
            "browser_check is unavailable: Node 22 and Edge/Chrome/Chromium are required".into(),
        );
    }
    let workspace =
        std::env::temp_dir().join(format!("haijiawe-browser-example-{}", std::process::id()));
    let _ = fs::remove_dir_all(&workspace);
    fs::create_dir_all(&workspace).map_err(|err| format!("create workspace: {err}"))?;
    fs::write(
        workspace.join("page.html"),
        r#"<!doctype html><html><head><meta charset="utf-8"><title>Browser Check</title></head>
<body><h1 id="ok">Ready</h1><button id="go" onclick="document.getElementById('result').textContent='clicked'">Go</button><div id="result"></div>
<input id="name" type="text"><div id="shown"></div>
<script>document.getElementById('name').addEventListener('input', e => { document.getElementById('shown').textContent = e.target.value; });</script>
</body></html>"#,
    )
    .map_err(|err| format!("write page: {err}"))?;
    let file = format!(
        "file:///{}",
        workspace
            .join("page.html")
            .to_string_lossy()
            .replace('\\', "/")
    );
    let result = BrowserCheck::new().call(Call::new(
        "browser-check-example",
        "browser_check",
        serde_json::json!({
            "url": file,
            "selectors": ["#ok", "#go"],
            "text": ["Ready"],
            "actions": [
                {"action": "click", "selector": "#go"},
                {"action": "type", "selector": "#name", "text": "H"},
                {"action": "wait", "selector": "#shown", "text": "H"}
            ],
            "screenshot": "browser-check.png",
            "width": 1000,
            "height": 700,
            "timeoutMs": 15000
        }),
        workspace.to_string_lossy(),
    ));
    let cleanup = || {
        let _ = fs::remove_dir_all(&workspace);
    };
    if result.is_error {
        cleanup();
        return Err(format!("browser_check failed: {}", result.output));
    }
    if !workspace.join("browser-check.png").is_file() {
        cleanup();
        return Err("browser_check did not write its screenshot".into());
    }
    println!("{}", result.output);

    // Optional real-network smoke: only runs when the operator supplies a URL.
    // The gate never sets this, so a machine without network still passes.
    if let Ok(url) = std::env::var("HAIJIWE_BROWSER_REMOTE_URL") {
        let remote = BrowserCheck::new().call(Call::new(
            "browser-check-remote",
            "browser_check",
            serde_json::json!({
                "url": url,
                "allowRemote": true,
                "selectors": ["body"],
                "width": 1000,
                "height": 700,
                "timeoutMs": 15000
            }),
            workspace.to_string_lossy(),
        ));
        if remote.is_error {
            cleanup();
            return Err(format!("remote browser_check failed: {}", remote.output));
        }
        println!(
            "remote: {}",
            remote.output.lines().next().unwrap_or_default()
        );
    }
    cleanup();
    Ok(())
}

fn main() {
    if let Err(err) = run() {
        eprintln!("browser_check example: {err}");
        std::process::exit(1);
    }
}
