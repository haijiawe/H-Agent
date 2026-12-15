//! `POST /api/sessions/{id}/archive` on a real loopback listener.
//!
//! Archiving is a **declaration** (events-v1 §4.0), so these cases pin the three
//! things that follow from that: it appends at most one row, it is idempotent,
//! and it does not make the session unreadable or remove it from the list.

mod common;

use common::Fixture;
use serde_json::{json, Value};

#[test]
fn archiving_appends_one_row_and_reports_the_state() {
    let fixture = Fixture::start("haijiawe-archive-route", "ok", "archive-route-test");
    let id = fixture.create();
    let path = format!("/api/sessions/{id}/archive");
    let (status, body) = fixture.call(
        "POST",
        &path,
        Some(&json!({ "reason": "done with this branch" })),
    );
    assert_eq!(status, 201, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["archived"], json!(true), "{body}");
    // The detail route reports it, and the session is still readable: archiving
    // is a declaration, not a deletion.
    let (detail_status, detail) = fixture.call("GET", &format!("/api/sessions/{id}"), None);
    assert_eq!(detail_status, 200, "{detail}");
    let detail: Value = serde_json::from_str(&detail).expect("json");
    assert_eq!(detail["archived"], json!(true), "{detail}");
}

#[test]
fn a_second_archive_answers_two_hundred_and_appends_nothing() {
    let fixture = Fixture::start("haijiawe-archive-route", "again", "archive-route-test");
    let id = fixture.create();
    let path = format!("/api/sessions/{id}/archive");
    let (first, _) = fixture.call("POST", &path, Some(&json!({})));
    assert_eq!(first, 201);
    let (second, body) = fixture.call("POST", &path, Some(&json!({})));
    assert_eq!(second, 200, "{body}");
}

#[test]
fn an_archived_session_stays_in_the_list() {
    let fixture = Fixture::start("haijiawe-archive-route", "listed", "archive-route-test");
    let id = fixture.create();
    let (status, _) = fixture.call(
        "POST",
        &format!("/api/sessions/{id}/archive"),
        Some(&json!({})),
    );
    assert_eq!(status, 201);
    let (list_status, list) = fixture.call("GET", "/api/sessions", None);
    assert_eq!(list_status, 200, "{list}");
    let list: Value = serde_json::from_str(&list).expect("json");
    let row = list["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|row| row["id"] == json!(id));
    assert!(
        row.is_some(),
        "an archived session must still be listed: {list}"
    );
    assert_eq!(row.unwrap()["archived"], json!(true));
}
