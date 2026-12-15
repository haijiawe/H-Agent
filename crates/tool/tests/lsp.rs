//! Integration coverage for the LSP tool against a deterministic fake server.
//! The fake is a separate binary so framing and process lifecycle are exercised
//! over real pipes, not through an in-process stub.

use std::path::{Path, PathBuf};

use haijiawe_tool::{Call, LspServer, LspTool, Tool};
use serde_json::json;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("haijiawe-lsp-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn server(name: &str) -> LspServer {
    LspServer {
        name: name.to_string(),
        language: "rust".to_string(),
        command: env!("CARGO_BIN_EXE_fake_lsp").to_string(),
        args: Vec::new(),
        extensions: vec!["rs".to_string()],
        timeout_ms: 5000,
    }
}

fn call(dir: &Path, args: serde_json::Value) -> Call {
    Call {
        id: "lsp-1".into(),
        name: "lsp".into(),
        args,
        workspace: dir.to_string_lossy().into_owned(),
        approved_escalation: false,
        deadline: None,
    }
}

#[test]
fn every_read_only_action_round_trips_over_a_real_pipe() {
    let dir = scratch("actions");
    std::fs::write(dir.join("main.rs"), "fn alpha() {}\nalpha;\n").expect("seed");
    let tool = LspTool::new(haijiawe_tool::DefaultLimits, vec![server("fake")]);

    let symbols = tool.call(call(&dir, json!({"action": "symbols", "path": "main.rs"})));
    assert!(!symbols.is_error, "{}", symbols.output);
    assert!(symbols.output.contains("alpha"), "{}", symbols.output);
    assert_eq!(symbols.meta["count"], 1);

    let definition = tool.call(call(
        &dir,
        json!({"action": "definition", "path": "main.rs", "line": 2, "column": 1}),
    ));
    assert!(!definition.is_error, "{}", definition.output);
    assert!(
        definition.output.contains("main.rs"),
        "{}",
        definition.output
    );
    assert!(definition.output.contains("L1:4"), "{}", definition.output);

    let references = tool.call(call(
        &dir,
        json!({"action": "references", "path": "main.rs", "line": 2, "column": 1}),
    ));
    assert!(!references.is_error, "{}", references.output);
    assert_eq!(references.meta["count"], 2, "{}", references.output);

    let hover = tool.call(call(
        &dir,
        json!({"action": "hover", "path": "main.rs", "line": 2, "column": 1}),
    ));
    assert!(!hover.is_error, "{}", hover.output);
    assert!(hover.output.contains("alpha: i32"), "{}", hover.output);

    let diagnostics = tool.call(call(
        &dir,
        json!({"action": "diagnostics", "path": "main.rs"}),
    ));
    assert!(!diagnostics.is_error, "{}", diagnostics.output);
    assert!(
        diagnostics.output.contains("alpha is unused"),
        "{}",
        diagnostics.output
    );
    assert_eq!(diagnostics.meta["count"], 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_with_no_configured_server_is_refused_with_a_named_code() {
    let dir = scratch("no-server");
    std::fs::write(dir.join("notes.txt"), "text\n").expect("seed");
    let tool = LspTool::new(haijiawe_tool::DefaultLimits, vec![server("fake")]);
    let result = tool.call(call(
        &dir,
        json!({"action": "symbols", "path": "notes.txt"}),
    ));
    assert!(result.is_error, "{}", result.output);
    assert_eq!(result.code, haijiawe_tool::LSP_CODE_NO_SERVER);
    assert!(
        result.output.contains("no configured server matches"),
        "{}",
        result.output
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_one_based_position_past_the_line_is_refused_before_the_server() {
    let dir = scratch("bad-position");
    std::fs::write(dir.join("main.rs"), "fn alpha() {}\n").expect("seed");
    let tool = LspTool::new(haijiawe_tool::DefaultLimits, vec![server("fake")]);
    let result = tool.call(call(
        &dir,
        json!({"action": "hover", "path": "main.rs", "line": 9, "column": 1}),
    ));
    assert!(result.is_error, "{}", result.output);
    assert_eq!(result.code, haijiawe_tool::LSP_CODE_BAD_POSITION);
    let _ = std::fs::remove_dir_all(&dir);
}
