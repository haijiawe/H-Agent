//! `worktrees` and `checkpoints` on the session route: the workspace comes from
//! the log, writes obey `workspace_write`, and a server without a CLI refuses
//! instead of returning an empty list that would read as "nothing exists".

mod common;

use std::sync::{Arc, Mutex};

use common::Fixture;
use haijiawe_server::maintenance_route::{
    Admin, CheckpointReport, CheckpointRow, Problem, RestoreReply, WorktreeReport, WorktreeRow,
};
use serde_json::{json, Value};

#[derive(Default)]
struct FakeAdmin {
    calls: Mutex<Vec<(String, String, String, String)>>,
}

impl FakeAdmin {
    fn calls(&self) -> Vec<(String, String, String, String)> {
        self.calls.lock().expect("calls lock").clone()
    }

    fn worktree_report(workspace: &str) -> WorktreeReport {
        WorktreeReport {
            worktrees: vec![WorktreeRow {
                name: "turn-1".into(),
                path: format!("{workspace}/.haijiawe/worktrees/turn-1"),
                branch: "turn-1".into(),
                managed: false,
            }],
            root: format!("{workspace}/.haijiawe/worktrees"),
            diagnostics: Vec::new(),
        }
    }

    fn checkpoint_report(workspace: &str) -> CheckpointReport {
        CheckpointReport {
            checkpoints: vec![CheckpointRow {
                id: "0123456789abcdef0123456789abcdef".into(),
                created_at: 1_794_873_600_000,
                reason: "edit".into(),
                source: "fs_edit".into(),
                files: 1,
                bytes: 12,
            }],
            path: format!("{workspace}/.haijiawe/checkpoints"),
            diagnostics: Vec::new(),
        }
    }
}

impl Admin for FakeAdmin {
    fn worktrees(&self, workspace: &str) -> Result<WorktreeReport, Problem> {
        self.calls.lock().expect("calls lock").push((
            "list".into(),
            workspace.into(),
            String::new(),
            String::new(),
        ));
        Ok(Self::worktree_report(workspace))
    }

    fn worktree_action(
        &self,
        workspace: &str,
        action: &str,
        name: &str,
    ) -> Result<WorktreeReport, Problem> {
        self.calls.lock().expect("calls lock").push((
            action.into(),
            workspace.into(),
            name.into(),
            String::new(),
        ));
        Ok(Self::worktree_report(workspace))
    }

    fn checkpoints(&self, workspace: &str) -> Result<CheckpointReport, Problem> {
        self.calls.lock().expect("calls lock").push((
            "checkpoints".into(),
            workspace.into(),
            String::new(),
            String::new(),
        ));
        Ok(Self::checkpoint_report(workspace))
    }

    fn restore_checkpoint(&self, workspace: &str, id: &str) -> Result<RestoreReply, Problem> {
        self.calls.lock().expect("calls lock").push((
            "restore".into(),
            workspace.into(),
            id.into(),
            String::new(),
        ));
        Ok(RestoreReply {
            restored: vec!["src/main.rs".into()],
            removed: Vec::new(),
            partial: false,
            failed: None,
            checkpoints: Self::checkpoint_report(workspace),
        })
    }

    fn discard_checkpoint(&self, workspace: &str, id: &str) -> Result<CheckpointReport, Problem> {
        self.calls.lock().expect("calls lock").push((
            "discard".into(),
            workspace.into(),
            id.into(),
            String::new(),
        ));
        Ok(Self::checkpoint_report(workspace))
    }
}

fn fixture(label: &str, admin: Arc<FakeAdmin>, write: bool) -> Fixture {
    Fixture::with(
        "maintenance-route",
        label,
        "maintenance-route-test",
        move |options| {
            options.workspace_write = write;
            options.maintenance_admin =
                Some(admin as haijiawe_server::maintenance_route::AdminHandle);
        },
    )
}

#[test]
fn a_list_reads_the_workspace_from_the_session_log() {
    let admin = Arc::new(FakeAdmin::default());
    let fixture = fixture("list", Arc::clone(&admin), false);
    let id = fixture.create();
    let workspace = fixture.data_dir.join("workspace").display().to_string();

    let (status, body) = fixture.call("GET", &format!("/api/sessions/{id}/worktrees"), None);
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(value["worktrees"][0]["name"], "turn-1");
    assert_eq!(value["root"], format!("{workspace}/.haijiawe/worktrees"));

    let calls = admin.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "list");
    assert_eq!(calls[0].1, workspace);
}

#[test]
fn a_write_action_is_forwarded_and_the_workspace_comes_from_the_log() {
    let admin = Arc::new(FakeAdmin::default());
    let fixture = fixture("create", Arc::clone(&admin), true);
    let id = fixture.create();
    let workspace = fixture.data_dir.join("workspace").display().to_string();

    let (status, body) = fixture.call(
        "POST",
        &format!("/api/sessions/{id}/worktrees"),
        Some(&json!({ "action": "create", "name": "turn-2" })),
    );
    assert_eq!(status, 200, "{body}");
    let calls = admin.calls();
    assert_eq!(calls[0].0, "create");
    assert_eq!(calls[0].1, workspace);
    assert_eq!(calls[0].2, "turn-2");
}

#[test]
fn a_read_only_server_refuses_a_worktree_write_but_still_lists() {
    let admin = Arc::new(FakeAdmin::default());
    let fixture = fixture("read-only", Arc::clone(&admin), false);
    let id = fixture.create();

    let (status, body) = fixture.call(
        "POST",
        &format!("/api/sessions/{id}/worktrees"),
        Some(&json!({ "action": "remove", "name": "turn-1" })),
    );
    assert_eq!(status, 403, "{body}");
    assert!(
        admin.calls().is_empty(),
        "a refused write must not reach the admin"
    );

    let (status, _) = fixture.call("GET", &format!("/api/sessions/{id}/worktrees"), None);
    assert_eq!(status, 200);
}

#[test]
fn an_unknown_action_is_422_and_never_reaches_the_admin() {
    let admin = Arc::new(FakeAdmin::default());
    let fixture = fixture("bad-action", Arc::clone(&admin), true);
    let id = fixture.create();

    let (status, body) = fixture.call(
        "POST",
        &format!("/api/sessions/{id}/worktrees"),
        Some(&json!({ "action": "drop", "name": "turn-1" })),
    );
    assert_eq!(status, 422, "{body}");
    assert!(admin.calls().is_empty());
}

#[test]
fn checkpoints_restore_and_discard_use_the_named_id() {
    let admin = Arc::new(FakeAdmin::default());
    let fixture = fixture("checkpoints", Arc::clone(&admin), true);
    let id = fixture.create();

    let (status, body) = fixture.call("GET", &format!("/api/sessions/{id}/checkpoints"), None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("0123456789abcdef0123456789abcdef"), "{body}");

    let (status, body) = fixture.call(
        "POST",
        &format!("/api/sessions/{id}/checkpoints/0123456789abcdef0123456789abcdef/restore"),
        Some(&json!({})),
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("\"restored\":[\"src/main.rs\"]"), "{body}");

    let (status, body) = fixture.call(
        "DELETE",
        &format!("/api/sessions/{id}/checkpoints/0123456789abcdef0123456789abcdef"),
        None,
    );
    assert_eq!(status, 200, "{body}");

    let calls = admin.calls();
    assert_eq!(calls[1].0, "restore");
    assert_eq!(calls[1].2, "0123456789abcdef0123456789abcdef");
    assert_eq!(calls[2].0, "discard");
}

#[test]
fn a_server_without_a_cli_answers_501_for_maintenance() {
    let fixture = Fixture::start("maintenance-route", "unwired", "maintenance-route-test");
    let id = fixture.create();
    let (status, body) = fixture.call("GET", &format!("/api/sessions/{id}/worktrees"), None);
    assert_eq!(status, 501, "{body}");
    assert!(body.contains("not available"), "{body}");
}
