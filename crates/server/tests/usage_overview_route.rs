//! `GET /api/usage`: the cross-session token overview reads the newest logs
//! under `<dataDir>/sessions`, folds them into totals, per-model/provider/tool
//! rows and a session ranking, and never invents money or hides what it could
//! not read.

mod common;

use common::Fixture;
use h_agent_core::{Event, EventType};
use serde_json::{json, Value};

fn append_session(fixture: &Fixture, session: &str, model: &str, input: u64, output: u64) {
    let path = fixture
        .data_dir
        .join("sessions")
        .join(format!("{session}.jsonl"));
    std::fs::create_dir_all(path.parent().expect("sessions dir")).expect("create sessions");
    let store =
        h_agent_session::Store::open(&path, h_agent_session::store::configured()).expect("open");
    for (typ, payload) in [
        (EventType::SESSION_START, json!({ "model": model })),
        (EventType::TURN_START, json!({ "number": 1 })),
        (
            EventType::ASSISTANT_MESSAGE,
            json!({"text": "a", "usage": {"inputTokens": input, "outputTokens": output}}),
        ),
    ] {
        let event = Event::new(session, typ, Some(payload));
        store.append(&event).expect("append");
    }
}

#[test]
fn a_missing_sessions_directory_is_an_empty_overview() {
    let fixture = Fixture::start("usage", "empty", "usage-test");
    let (status, body) = fixture.call("GET", "/api/usage", None);
    assert_eq!(status, 200, "{body}");
    let report: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(report["sessions"], 0);
    assert_eq!(report["truncated"], false);
    assert_eq!(report["omitted"], 0);
    assert_eq!(report["limit"], 20);
    assert_eq!(report["priced"], false);
    assert_eq!(report["totals"]["inputTokens"], 0);
    assert_eq!(report["totals"]["pricedMessages"], 0);
    assert_eq!(report["totals"]["unpricedMessages"], 0);
    assert!(report["totals"].get("costUsd").is_none());
    assert!(report["models"].as_array().expect("models").is_empty());
    assert!(report["providers"]
        .as_array()
        .expect("providers")
        .is_empty());
    assert!(report["tools"].as_array().expect("tools").is_empty());
    assert!(report["rows"].as_array().expect("rows").is_empty());
    assert!(report["unreadable"]
        .as_array()
        .expect("unreadable")
        .is_empty());
}

#[test]
fn overview_folds_sessions_and_respects_limit() {
    let fixture = Fixture::start("usage", "fold", "usage-test");
    append_session(&fixture, "s_a", "m1", 30, 7);
    append_session(&fixture, "s_b", "m2", 60, 1);
    append_session(&fixture, "s_c", "m1", 10, 3);
    std::fs::write(
        fixture.data_dir.join("sessions").join("future.jsonl"),
        "{\"v\":2,\"seq\":1,\"session\":\"future\",\"type\":\"turn/start\",\"payload\":{}}\n",
    )
    .expect("write future log");

    let (status, body) = fixture.call("GET", "/api/usage?limit=2", None);
    assert_eq!(status, 200, "{body}");
    let report: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(report["sessions"], 3);
    assert_eq!(report["truncated"], false);
    assert_eq!(report["omitted"], 1);
    assert_eq!(report["limit"], 2);
    assert_eq!(report["unreadable"], json!(["future"]));
    assert_eq!(report["totals"]["turns"], 3);
    assert_eq!(report["totals"]["reportedMessages"], 3);
    assert_eq!(report["totals"]["inputTokens"], 100);
    assert_eq!(report["totals"]["outputTokens"], 11);
    assert_eq!(report["priced"], false);
    assert_eq!(report["totals"]["pricedMessages"], 0);
    assert_eq!(report["totals"]["unpricedMessages"], 3);
    assert!(report["totals"].get("costUsd").is_none());
    assert!(report["rows"][0].get("costUsd").is_none());
    assert_eq!(report["models"][0]["model"], "m2");
    assert_eq!(report["models"][0]["sessions"], 1);
    assert_eq!(report["models"][1]["model"], "m1");
    assert_eq!(report["models"][1]["sessions"], 2);
    assert_eq!(report["models"][1]["inputTokens"], 40);
    assert_eq!(report["rows"][0]["session"], "s_b");
    assert_eq!(report["rows"][1]["session"], "s_a");
    assert!(
        report.get("cost").is_none(),
        "costUsd appears only when priced"
    );
}

#[test]
fn overview_clamps_the_limit_and_refuses_bad_requests() {
    let fixture = Fixture::start("usage", "limits", "usage-test");
    let (status, body) = fixture.call("GET", "/api/usage?limit=0", None);
    assert_eq!(status, 400, "{body}");
    let (status, body) = fixture.call("GET", "/api/usage?limit=abc", None);
    assert_eq!(status, 400, "{body}");
    let (status, body) = fixture.call("GET", "/api/usage?limit=999999", None);
    assert_eq!(status, 200, "{body}");
    let report: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(report["limit"], 200);
    let (status, body) = fixture.call("POST", "/api/usage", Some(&json!({})));
    assert_eq!(status, 405, "{body}");
}

#[test]
fn overview_reports_provider_and_tool_rows() {
    let fixture = Fixture::start("usage", "breakdown", "usage-test");
    let path = fixture.data_dir.join("sessions").join("s_one.jsonl");
    std::fs::create_dir_all(path.parent().expect("sessions dir")).expect("create sessions");
    let store =
        h_agent_session::Store::open(&path, h_agent_session::store::configured()).expect("open");
    let rows = vec![
        (EventType::SESSION_START, json!({ "model": "m1" })),
        (EventType::TURN_START, json!({ "number": 1 })),
        (EventType::REQUEST_CONTEXT, json!({ "provider": "line-a" })),
        (
            EventType::ASSISTANT_MESSAGE,
            json!({"usage": {"inputTokens": 12, "outputTokens": 3}}),
        ),
        (
            EventType::TOOL_CALL,
            json!({"callId": "c1", "tool": "fs_read"}),
        ),
        (
            EventType::TOOL_RESULT,
            json!({"callId": "c1", "tool": "fs_read", "ok": false}),
        ),
    ];
    for (index, (typ, payload)) in rows.into_iter().enumerate() {
        let mut event = Event::new("s_one", typ, Some(payload));
        event.turn = if index < 1 { 0 } else { 1 };
        store.append(&event).expect("append");
    }
    let (status, body) = fixture.call("GET", "/api/usage", None);
    assert_eq!(status, 200, "{body}");
    let report: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(report["providers"][0]["provider"], "line-a");
    assert_eq!(report["providers"][0]["sessions"], 1);
    assert_eq!(report["providers"][0]["inputTokens"], 12);
    assert_eq!(report["tools"][0]["tool"], "fs_read");
    assert_eq!(report["tools"][0]["calls"], 1);
    assert_eq!(report["tools"][0]["failed"], 1);
}
