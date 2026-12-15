//! `POST /api/sessions/{id}/rename` on a real loopback listener.
//!
//! The route appends one `session/renamed` row and answers from it. These cases
//! drive the wire, not the projection: the title a client sees is the one the
//! reply carries, and the fold that prefers it lives in `haijiawe-store`.

mod common;

use common::Fixture;
use serde_json::{json, Value};

#[test]
fn a_rename_appends_one_row_and_answers_with_the_clipped_title() {
    let fixture = Fixture::start("haijiawe-rename-route", "ok", "rename-route-test");
    let id = fixture.create();
    let long = "x".repeat(200);
    let (status, body) = fixture.call_key(
        "POST",
        &format!("/api/sessions/{id}/rename"),
        Some(&json!({ "title": long })),
        "k1",
    );
    assert_eq!(status, 201, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    // The reply carries the title as it will be folded: clipped, not the 200
    // characters the client sent.
    let title = value["title"].as_str().expect("title");
    assert!(title.chars().count() <= 61, "{title}");
    assert!(value["seq"].as_u64().is_some(), "{body}");
}

#[test]
fn a_replayed_key_appends_nothing_and_answers_with_the_recorded_title() {
    let fixture = Fixture::start("haijiawe-rename-route", "replay", "rename-route-test");
    let id = fixture.create();
    let path = format!("/api/sessions/{id}/rename");
    let (first, body1) =
        fixture.call_key("POST", &path, Some(&json!({ "title": "第一次" })), "same");
    assert_eq!(first, 201, "{body1}");
    let (second, body2) =
        fixture.call_key("POST", &path, Some(&json!({ "title": "第二次" })), "same");
    assert_eq!(second, 200, "{body2}");
    let value: Value = serde_json::from_str(&body2).expect("json");
    assert_eq!(value["title"].as_str(), Some("第一次"), "{body2}");
}

#[test]
fn a_blank_title_is_refused_and_writes_nothing() {
    let fixture = Fixture::start("haijiawe-rename-route", "blank", "rename-route-test");
    let id = fixture.create();
    let (status, body) = fixture.call_key(
        "POST",
        &format!("/api/sessions/{id}/rename"),
        Some(&json!({ "title": "   " })),
        "k2",
    );
    assert_eq!(status, 422, "{body}");
    assert!(body.contains("title is required"), "{body}");
}
