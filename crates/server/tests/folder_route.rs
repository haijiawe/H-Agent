//! `POST /api/workspaces/pick` and `GET /api/workspaces/pick/{id}` against a
//! real loopback listener.
//!
//! The route is a job handle, not a dialog: the fixture's admin answers at once
//! and the test checks the two shapes and the four statuses the page branches
//! on. The part that actually opens a window lives in `haijiawe-cli`,
//! where the desktop and the process are.

mod common;

use common::Fixture;
use haijiawe_server::folder_route::{Admin, PickRequest, PickStart, PickStatus};
use haijiawe_server::providers_route::AdminError;
use serde_json::Value;
use std::sync::Arc;

struct FakeAdmin;

impl Admin for FakeAdmin {
    fn begin_pick(&self, request: PickRequest) -> Result<PickStart, AdminError> {
        if request.start.contains("refuse") {
            return Err(AdminError::conflict("a dialog is already open"));
        }
        Ok(PickStart {
            id: "pick-1".into(),
            state: "waiting".into(),
        })
    }

    fn pick_status(&self, id: &str) -> Result<PickStatus, AdminError> {
        match id {
            "pick-1" => Ok(PickStatus {
                id: "pick-1".into(),
                state: "done".into(),
                path: "D:\\h".into(),
                message: "已选择文件夹".into(),
            }),
            "pick-cancel" => Ok(PickStatus {
                id: "pick-cancel".into(),
                state: "cancelled".into(),
                path: String::new(),
                message: "已取消选择".into(),
            }),
            other => Err(AdminError::not_found(format!(
                "no such folder pick: {other}"
            ))),
        }
    }
}

fn with_admin(name: &str, start: &str) -> Fixture {
    Fixture::with("haijiawe-folder-pick", name, start, |options| {
        options.folder_admin = Some(Arc::new(FakeAdmin));
    })
}

#[test]
fn a_server_without_a_chooser_says_so_instead_of_pretending() {
    let fixture = Fixture::start("haijiawe-folder-pick", "absent", "folder-pick-test");
    let (status, body) = fixture.call("POST", "/api/workspaces/pick", Some(&serde_json::json!({})));
    assert_eq!(status, 501, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["error"]["code"], "not_implemented");
    let (status, body) = fixture.call("GET", "/api/workspaces/pick/pick-1", None);
    assert_eq!(status, 501, "{body}");
}

#[test]
fn the_post_answers_a_job_handle_and_the_get_reports_the_choice() {
    let fixture = with_admin("job", "folder-pick-test");
    let (status, body) = fixture.call(
        "POST",
        "/api/workspaces/pick",
        Some(&serde_json::json!({ "start": "D:\\h" })),
    );
    assert_eq!(status, 202, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["id"], "pick-1");
    assert_eq!(value["state"], "waiting");

    let (status, body) = fixture.call("GET", "/api/workspaces/pick/pick-1", None);
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["id"], "pick-1");
    assert_eq!(value["state"], "done");
    assert_eq!(value["path"], "D:\\h");
}

#[test]
fn a_cancel_is_an_answer_not_an_error() {
    let fixture = with_admin("cancel", "folder-pick-test");
    let (status, body) = fixture.call("GET", "/api/workspaces/pick/pick-cancel", None);
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["state"], "cancelled");
    assert_eq!(value["path"], "");
}

#[test]
fn an_unknown_job_is_404_and_a_refused_start_keeps_the_reason() {
    let fixture = with_admin("errors", "folder-pick-test");
    let (status, body) = fixture.call("GET", "/api/workspaces/pick/nope", None);
    assert_eq!(status, 404, "{body}");
    let (status, body) = fixture.call(
        "POST",
        "/api/workspaces/pick",
        Some(&serde_json::json!({ "start": "refuse" })),
    );
    assert_eq!(status, 409, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["error"]["message"], "a dialog is already open");
}

#[test]
fn each_verb_has_one_route() {
    let fixture = with_admin("method", "folder-pick-test");
    let (status, body) = fixture.call("GET", "/api/workspaces/pick", None);
    assert_eq!(status, 405, "{body}");
    let (status, body) = fixture.call(
        "POST",
        "/api/workspaces/pick/pick-1",
        Some(&serde_json::json!({})),
    );
    assert_eq!(status, 405, "{body}");
}
