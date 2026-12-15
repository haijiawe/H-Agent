//! `POST /api/sessions/{id}/delete` on a real loopback listener.
//!
//! This is the only destructive route, so these cases pin what it refuses to
//! do as much as what it does: a missing id is 404 rather than a silent 200,
//! and a session that is gone really is gone from the list.

mod common;

use common::Fixture;
use serde_json::{json, Value};

#[test]
fn deleting_removes_the_log_and_takes_the_session_off_the_list() {
    let fixture = Fixture::start("haijiawe-delete-route", "ok", "delete-route-test");
    let id = fixture.create();
    let log = fixture
        .data_dir
        .join("sessions")
        .join(format!("{id}.jsonl"));
    assert!(log.is_file(), "the log should exist before the delete");

    let (status, body) = fixture.call(
        "POST",
        &format!("/api/sessions/{id}/delete"),
        Some(&json!({})),
    );
    assert_eq!(status, 200, "{body}");
    assert!(!log.is_file(), "the log must be gone");

    let (list_status, list) = fixture.call("GET", "/api/sessions", None);
    assert_eq!(list_status, 200, "{list}");
    let list: Value = serde_json::from_str(&list).expect("json");
    let found = list["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .any(|row| row["id"] == json!(id));
    assert!(!found, "a deleted session must not be listed: {list}");
}

#[test]
fn deleting_an_id_that_never_existed_is_not_found() {
    // A 200 here would teach a client its typo worked.
    let fixture = Fixture::start("haijiawe-delete-route", "missing", "delete-route-test");
    let (status, body) = fixture.call(
        "POST",
        "/api/sessions/s_does_not_exist/delete",
        Some(&json!({})),
    );
    assert_eq!(status, 404, "{body}");
    assert!(body.contains("no such session log"), "{body}");
}

#[test]
fn deleting_twice_answers_not_found_the_second_time() {
    let fixture = Fixture::start("haijiawe-delete-route", "twice", "delete-route-test");
    let id = fixture.create();
    let path = format!("/api/sessions/{id}/delete");
    let (first, _) = fixture.call("POST", &path, Some(&json!({})));
    assert_eq!(first, 200);
    let (second, body) = fixture.call("POST", &path, Some(&json!({})));
    assert_eq!(second, 404, "{second}: {body}");
}
