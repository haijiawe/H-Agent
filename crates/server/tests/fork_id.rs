//! A forked session must be a session like any other.
//!
//! The id grammar accepts 32 bare hex characters, so a fork that minted the
//! generic id produced a child every route still served — nothing failed, and
//! that is exactly why this needs a test. What was wrong was the shape: the CLI
//! mints `s_`-prefixed ids, the create route mints `s_`-prefixed ids, and the
//! fork route quietly did not, so one session in a list looked unlike the rest.

mod common;

use std::fs;

use common::Fixture;
use serde_json::{json, Value};

#[test]
fn a_forked_session_id_carries_the_same_prefix_as_every_other_one() {
    let fixture = Fixture::start("haijiawe-fork-id", "prefix", "fork-id-test");
    let workspace = std::env::temp_dir().join(format!("haijiawe-fork-ws-{}", std::process::id()));
    fs::create_dir_all(&workspace).expect("workspace");
    let (status, body) = fixture.call(
        "POST",
        "/api/sessions",
        Some(&json!({ "workspace": workspace.display().to_string() })),
    );
    assert_eq!(status, 201, "{body}");
    let parent: Value = serde_json::from_str(&body).expect("json");
    let parent_id = parent["session"]["id"].as_str().expect("id").to_string();
    assert!(
        parent_id.starts_with("s_"),
        "a created id is s_-prefixed: {parent_id}"
    );

    // atSeq 1 is the end of session/start, the only cut a one-event log offers.
    let (fork_status, fork_body) = fixture.call(
        "POST",
        &format!("/api/sessions/{parent_id}/fork"),
        Some(&json!({ "atSeq": 1 })),
    );
    assert_eq!(fork_status, 201, "{fork_body}");
    let child: Value = serde_json::from_str(&fork_body).expect("json");
    let child_id = child["session"]["id"].as_str().expect("id");
    assert!(
        child_id.starts_with("s_"),
        "a forked id must look like every other session id, got {child_id}"
    );
}
