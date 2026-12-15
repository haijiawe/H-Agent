//! The server's own fold and `haijiawe_session::SessionView` must answer the
//! same title, status, turns, workspace and model for one log.
//!
//! The store's rebuild was moved onto `SessionView`; the server still keeps an
//! incremental `SessionState` because it needs pending approvals and idempotency
//! keys that the projection does not. That is a performance cache, not a second
//! definition. This test pins the definition: both readers get the same
//! answers from the same bytes, including the cases that used to diverge (a
//! blank first message, a later rename, a pending approval).

use std::fs;
use std::path::Path;

use common::Fixture;
use haijiawe_core::Event;
use haijiawe_session::{Projection, SessionView};
use serde_json::{json, Value};

mod common;

const TS: i64 = 1_700_000_000_000;

fn line(seq: u64, typ: &str, ts: i64, turn: u32, payload: Value) -> String {
    json!({
        "v": 1,
        "seq": seq,
        "id": format!("e{seq}"),
        "ts": ts,
        "session": "s1",
        "type": typ,
        "turn": turn,
        "payload": payload,
    })
    .to_string()
}

fn write_log(data_dir: &Path) {
    let sessions = data_dir.join("sessions");
    fs::create_dir_all(&sessions).expect("sessions dir");
    let lines = [
        line(
            1,
            "session/start",
            TS,
            0,
            json!({"workspace": "/w/parity", "model": "view-model"}),
        ),
        // The blank first message must not claim the title.
        line(2, "user/message", TS + 10, 1, json!({"text": " \n\t "})),
        line(3, "user/message", TS + 20, 1, json!({"text": "real title"})),
        line(4, "turn/start", TS + 30, 1, json!({"number": 1})),
        line(
            5,
            "approval/request",
            TS + 40,
            1,
            json!({"approvalId": "a1", "tool": "run", "reason": "needs a person"}),
        ),
        line(
            6,
            "session/renamed",
            TS + 50,
            1,
            json!({"title": "operator name"}),
        ),
    ];
    fs::write(sessions.join("s1.jsonl"), lines.join("\n") + "\n").expect("write log");
}

#[test]
fn the_server_and_the_shared_view_agree_on_one_log() {
    let data_dir = common::temp_dir("haijiawe-fold-parity");
    write_log(&data_dir);

    let lines: Vec<String> = fs::read_to_string(data_dir.join("sessions").join("s1.jsonl"))
        .expect("read log")
        .lines()
        .map(str::to_string)
        .collect();
    let events: Vec<Event> = lines
        .iter()
        .map(|line| serde_json::from_str(line).expect("event"))
        .collect();
    let snapshot = Projection::project(&events).expect("project");
    let view = SessionView::from_snapshot(&snapshot, TS, TS + 50, false);

    let fixture = Fixture::start_at(&data_dir, "parity");
    let (status, body) = fixture.call("GET", "/api/sessions?limit=100", None);
    assert_eq!(status, 200, "{body}");
    let value: Value = serde_json::from_str(&body).expect("json");
    let row = value["sessions"]
        .as_array()
        .expect("sessions array")
        .iter()
        .find(|row| row["id"] == "s1")
        .expect("s1 in list");

    assert_eq!(row["title"], view.title, "{row}");
    assert_eq!(row["status"], view.status, "{row}");
    assert_eq!(row["turns"], view.turns, "{row}");
    assert_eq!(row["workspace"], view.workspace, "{row}");
    assert_eq!(row["model"], view.model, "{row}");
    assert_eq!(row["lastSeq"], view.last_seq, "{row}");
    assert_eq!(row["updatedAt"], view.updated_at, "{row}");

    let _ = fs::remove_dir_all(&data_dir);
}
