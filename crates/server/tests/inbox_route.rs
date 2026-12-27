//! `GET /api/sessions/{id}/inbox` and `POST .../inbox/cancel` against a real
//! loopback listener.
//!
//! The fixture is deliberately local, like `goal_route.rs`: one temp data dir,
//! one server on an ephemeral port, one authenticated helper. The queue rows
//! are appended through `Server::append_event`, which assigns the same `seq`
//! and `ts` a running turn would.

use h_agent_agent::inbox::{enqueue, Inbox, Msg, Target};
use h_agent_core::{Event, EventType, Result};
use h_agent_server::api::{Options, TurnContext, TurnRunner};
use h_agent_server::Server;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct IdleRunner;

impl TurnRunner for IdleRunner {
    fn run_turn(&self, _ctx: &TurnContext, _session_id: &str, _text: &str) -> Result<()> {
        Ok(())
    }
    fn cancel(&self) -> Result<()> {
        Ok(())
    }
}

fn unique_dir(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "agent-inbox-route-{}-{}-{}",
        label,
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ))
}

struct Fixture {
    addr: String,
    token: String,
    server: Server,
    stop: Arc<AtomicBool>,
    data_dir: PathBuf,
    _temp: TempGuard,
}

impl Fixture {
    fn start(label: &str) -> Self {
        let data_dir = unique_dir(label);
        let options = Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: data_dir.clone(),
            version: "inbox-route-test".to_string(),
            poll_interval: Duration::from_millis(2),
            delta_interval: Duration::from_millis(2),
            new_runner: Some(Arc::new(|_| Arc::new(IdleRunner) as Arc<dyn TurnRunner>)),
            ..Options::default()
        };
        let stop = Arc::new(AtomicBool::new(false));
        let server = Server::new(options).expect("start server");
        let worker = server.clone();
        thread::spawn(move || {
            let _ = worker.listen_and_serve();
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let addr = loop {
            if let Some(addr) = server.addr() {
                break addr;
            }
            assert!(Instant::now() < deadline, "server did not bind");
            thread::sleep(Duration::from_millis(2));
        };
        Self {
            addr,
            token: server.token().to_string(),
            server,
            stop,
            data_dir: data_dir.clone(),
            _temp: TempGuard(data_dir),
        }
    }

    fn api(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Vec<u8>) {
        let bearer = format!("Bearer {}", self.token);
        let origin = format!("http://{}", self.addr);
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-H-Agent-Protocol: 1\r\nOrigin: {origin}\r\nAuthorization: {bearer}\r\n",
            self.addr
        );
        let bytes = body.map(|value| serde_json::to_vec(value).expect("encode body"));
        if let Some(bytes) = &bytes {
            request.push_str("Content-Type: application/json; charset=utf-8\r\n");
            request.push_str(&format!("Content-Length: {}\r\n", bytes.len()));
        }
        request.push_str("\r\n");

        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        stream.write_all(request.as_bytes()).expect("write request");
        if let Some(bytes) = &bytes {
            stream.write_all(bytes).expect("write body");
        }
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read response");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("header terminator");
        let head = std::str::from_utf8(&response[..split]).expect("utf8 head");
        let status = head
            .split("\r\n")
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .expect("status");
        (status, response[split + 4..].to_vec())
    }

    fn create_session(&self) -> String {
        let workspace = self.data_dir.join("workspace");
        let _ = fs::create_dir_all(&workspace);
        let body = json!({
            "workspace": workspace.to_string_lossy(),
            "model": "inbox-route-model",
        });
        let (status, bytes) = self.api("POST", "/api/sessions", Some(&body));
        assert_eq!(
            status,
            201,
            "create failed: {}",
            String::from_utf8_lossy(&bytes)
        );
        let value: Value = serde_json::from_slice(&bytes).expect("decode create");
        value["session"]["id"].as_str().expect("id").to_string()
    }

    fn append(&self, session: &str, event: Event) {
        self.server
            .append_event(session, &event)
            .expect("append inbox event");
    }

    fn inbox(&self, session: &str) -> (u16, Value) {
        let (status, bytes) = self.api("GET", &format!("/api/sessions/{session}/inbox"), None);
        let value = serde_json::from_slice(&bytes).expect("decode inbox");
        (status, value)
    }

    fn cancel(&self, session: &str, event_id: &str) -> (u16, Value) {
        let body = json!({ "id": event_id });
        let (status, bytes) = self.api(
            "POST",
            &format!("/api/sessions/{session}/inbox/cancel"),
            Some(&body),
        );
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("decode cancel")
        };
        (status, value)
    }

    fn move_item(&self, session: &str, event_id: &str, to_index: usize) -> (u16, Value) {
        let body = json!({ "id": event_id, "toIndex": to_index });
        let (status, bytes) = self.api(
            "POST",
            &format!("/api/sessions/{session}/inbox/move"),
            Some(&body),
        );
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("decode move")
        };
        (status, value)
    }

    fn move_item_to_queue(
        &self,
        session: &str,
        event_id: &str,
        to_index: usize,
        to_queue: &str,
    ) -> (u16, Value) {
        let body = json!({ "id": event_id, "toIndex": to_index, "toQueue": to_queue });
        let (status, bytes) = self.api(
            "POST",
            &format!("/api/sessions/{session}/inbox/move"),
            Some(&body),
        );
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("decode move")
        };
        (status, value)
    }

    fn pause(&self, session: &str, paused: bool) -> (u16, Value) {
        let body = json!({ "paused": paused });
        let (status, bytes) = self.api(
            "POST",
            &format!("/api/sessions/{session}/inbox/pause"),
            Some(&body),
        );
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("decode pause")
        };
        (status, value)
    }

    fn edit(&self, session: &str, id: &str, text: &str) -> (u16, Value) {
        let body = json!({ "id": id, "text": text });
        let (status, bytes) = self.api(
            "POST",
            &format!("/api/sessions/{session}/inbox/edit"),
            Some(&body),
        );
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("decode edit")
        };
        (status, value)
    }

    fn steer_queued(&self, session: &str, id: &str) -> (u16, Value) {
        let body = json!({ "id": id });
        let (status, bytes) = self.api(
            "POST",
            &format!("/api/sessions/{session}/inbox/steer"),
            Some(&body),
        );
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("decode steer")
        };
        (status, value)
    }

    fn post_message(&self, session: &str, body: &Value, key: Option<&str>) -> (u16, Value) {
        let headers: Vec<(&str, &str)> = key
            .map(|k| vec![("Idempotency-Key", k)])
            .unwrap_or_default();
        let bearer = format!("Bearer {}", self.token);
        let origin = format!("http://{}", self.addr);
        let path = format!("/api/sessions/{session}/messages");
        let mut request = format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-H-Agent-Protocol: 1\r\nOrigin: {origin}\r\nAuthorization: {bearer}\r\n",
            self.addr
        );
        let bytes = serde_json::to_vec(body).expect("encode body");
        request.push_str("Content-Type: application/json; charset=utf-8\r\n");
        request.push_str(&format!("Content-Length: {}\r\n", bytes.len()));
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        stream.write_all(request.as_bytes()).expect("write request");
        stream.write_all(&bytes).expect("write body");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read response");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("header terminator");
        let head = std::str::from_utf8(&response[..split]).expect("utf8 head");
        let status = head
            .split("\r\n")
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .expect("status");
        let body = &response[split + 4..];
        let value = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(body).expect("decode message reply")
        };
        (status, value)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.server.shutdown();
    }
}

#[test]
fn an_empty_queue_is_an_empty_list_not_a_404() {
    let fixture = Fixture::start("empty");
    let session = fixture.create_session();

    let (status, body) = fixture.inbox(&session);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["nextTurn"], json!([]));
    assert_eq!(body["nextStep"], json!([]));
    assert_eq!(body["paused"], json!(false));
    assert!(body["lastSeq"].as_u64().expect("lastSeq") > 0);
}

#[test]
fn a_queued_message_is_visible_and_cancel_removes_only_it() {
    let fixture = Fixture::start("cancel");
    let session = fixture.create_session();

    let first = Msg::new("first prompt").expect("id");
    let second = Msg::new("second prompt").expect("id");
    fixture.append(
        &session,
        enqueue(&session, Target::NextTurn, &Inbox::default(), &first),
    );
    let after_first = Inbox {
        next_turn: vec![first.clone()],
        next_step: Vec::new(),
        paused: false,
        ..Inbox::default()
    };
    fixture.append(
        &session,
        enqueue(&session, Target::NextTurn, &after_first, &second),
    );

    let (status, body) = fixture.inbox(&session);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["nextTurn"][0]["id"], json!(first.id));
    assert_eq!(body["nextTurn"][1]["id"], json!(second.id));
    assert_eq!(body["nextStep"], json!([]));

    let (status, body) = fixture.cancel(&session, &first.id);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["cancelled"], json!(true));
    assert_eq!(body["id"], json!(first.id));
    assert!(body["seq"].as_u64().expect("seq") > 0);

    let (status, body) = fixture.inbox(&session);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["nextTurn"].as_array().expect("turn rows").len(), 1);
    assert_eq!(body["nextTurn"][0]["id"], json!(second.id));
    assert_eq!(body["nextTurn"][0]["text"], json!("second prompt"));
}

#[test]
fn cancelling_an_unknown_id_writes_nothing() {
    let fixture = Fixture::start("unknown");
    let session = fixture.create_session();

    let (status, body) = fixture.cancel(&session, "no-such-message");
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["error"]["code"], json!("not_found"));

    let path = fixture
        .data_dir
        .join("sessions")
        .join(format!("{session}.jsonl"));
    let before = fs::read(&path).expect("read log");
    let (status, body) = fixture.cancel(&session, "still-no-such-message");
    assert_eq!(status, 404, "{body}");
    let after = fs::read(&path).expect("read log again");
    assert_eq!(before, after, "a failed cancel appends no row");
}

#[test]
fn a_move_reorders_one_queue_and_leaves_the_other_alone() {
    let fixture = Fixture::start("move");
    let session = fixture.create_session();

    let a = Msg::new("alpha").expect("id");
    let b = Msg::new("beta").expect("id");
    let c = Msg::new("gamma").expect("id");
    let step = Msg::new("steer now").expect("id");
    let mut inbox = Inbox::default();
    for msg in [&a, &b, &c] {
        fixture.append(&session, enqueue(&session, Target::NextTurn, &inbox, msg));
        inbox = Inbox {
            next_turn: {
                let mut rows = inbox.next_turn.clone();
                rows.push(msg.clone());
                rows
            },
            next_step: inbox.next_step.clone(),
            paused: inbox.paused,
            ..Inbox::default()
        };
    }
    fixture.append(&session, enqueue(&session, Target::NextStep, &inbox, &step));

    let (status, body) = fixture.move_item(&session, &c.id, 0);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["id"], json!(c.id));
    assert_eq!(body["toIndex"], json!(0));
    assert!(body["seq"].as_u64().expect("seq") > 0);

    let (status, body) = fixture.inbox(&session);
    assert_eq!(status, 200, "{body}");
    let ids: Vec<&str> = body["nextTurn"]
        .as_array()
        .expect("turn rows")
        .iter()
        .map(|row| row["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, vec![c.id.as_str(), a.id.as_str(), b.id.as_str()]);
    assert_eq!(
        body["nextStep"][0]["id"],
        json!(step.id),
        "moving a next-turn message must not touch next-step"
    );
}

#[test]
fn a_move_down_keeps_every_message_exactly_once() {
    let fixture = Fixture::start("move-down");
    let session = fixture.create_session();

    let mut inbox = Inbox::default();
    let mut msgs = Vec::new();
    for text in ["one", "two", "three", "four"] {
        let msg = Msg::new(text).expect("id");
        fixture.append(&session, enqueue(&session, Target::NextTurn, &inbox, &msg));
        inbox.next_turn.push(msg.clone());
        msgs.push(msg);
    }

    let (status, body) = fixture.move_item(&session, &msgs[0].id, 3);
    assert_eq!(status, 200, "{body}");

    let (status, body) = fixture.inbox(&session);
    assert_eq!(status, 200, "{body}");
    let ids: Vec<&str> = body["nextTurn"]
        .as_array()
        .expect("turn rows")
        .iter()
        .map(|row| row["id"].as_str().expect("id"))
        .collect();
    assert_eq!(
        ids,
        vec![
            msgs[1].id.as_str(),
            msgs[2].id.as_str(),
            msgs[3].id.as_str(),
            msgs[0].id.as_str()
        ],
        "a move down is one splice, not a remove plus an append"
    );
}

#[test]
fn a_cross_queue_move_keeps_the_same_message_and_honours_destination_index() {
    let fixture = Fixture::start("move-cross");
    let session = fixture.create_session();

    let a = Msg::new("alpha").expect("id").with_source("web");
    let b = Msg::new("beta").expect("id");
    let s1 = Msg::new("step one").expect("id");
    let s2 = Msg::new("step two").expect("id");
    let mut inbox = Inbox::default();
    for (target, msg) in [
        (Target::NextTurn, &a),
        (Target::NextTurn, &b),
        (Target::NextStep, &s1),
        (Target::NextStep, &s2),
    ] {
        fixture.append(&session, enqueue(&session, target, &inbox, msg));
        match target {
            Target::NextTurn => inbox.next_turn.push(msg.clone()),
            Target::NextStep => inbox.next_step.push(msg.clone()),
        }
    }

    let (status, body) = fixture.move_item_to_queue(&session, &a.id, 1, "nextStep");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["id"], json!(a.id));
    assert_eq!(body["toIndex"], json!(1));
    assert!(body["seq"].as_u64().expect("seq") > 0);

    let (status, body) = fixture.inbox(&session);
    assert_eq!(status, 200, "{body}");
    let turn: Vec<&str> = body["nextTurn"]
        .as_array()
        .expect("turn rows")
        .iter()
        .map(|row| row["id"].as_str().expect("id"))
        .collect();
    let step: Vec<&str> = body["nextStep"]
        .as_array()
        .expect("step rows")
        .iter()
        .map(|row| row["id"].as_str().expect("id"))
        .collect();
    assert_eq!(turn, vec![b.id.as_str()]);
    assert_eq!(step, vec![s1.id.as_str(), a.id.as_str(), s2.id.as_str()]);
    assert_eq!(body["nextStep"][1]["text"], json!("alpha"));
    assert_eq!(body["nextStep"][1]["source"], json!("web"));
    assert!(
        body["nextStep"][1]["at"].as_i64().expect("at") > 0,
        "cross-queue move keeps the original arrival time"
    );

    let (status, body) = fixture.move_item_to_queue(&session, &s2.id, 1, "nextTurn");
    assert_eq!(status, 200, "{body}");
    let (status, body) = fixture.inbox(&session);
    assert_eq!(status, 200, "{body}");
    let turn: Vec<&str> = body["nextTurn"]
        .as_array()
        .expect("turn rows")
        .iter()
        .map(|row| row["id"].as_str().expect("id"))
        .collect();
    let step: Vec<&str> = body["nextStep"]
        .as_array()
        .expect("step rows")
        .iter()
        .map(|row| row["id"].as_str().expect("id"))
        .collect();
    assert_eq!(turn, vec![b.id.as_str(), s2.id.as_str()]);
    assert_eq!(step, vec![s1.id.as_str(), a.id.as_str()]);
}

#[test]
fn a_cross_queue_move_can_fill_an_empty_queue_and_refuses_bad_targets() {
    let fixture = Fixture::start("move-cross-empty");
    let session = fixture.create_session();
    let only = Msg::new("only").expect("id");
    fixture.append(
        &session,
        enqueue(&session, Target::NextTurn, &Inbox::default(), &only),
    );
    let path = fixture
        .data_dir
        .join("sessions")
        .join(format!("{session}.jsonl"));
    let before = fs::read(&path).expect("read log");

    let (status, body) = fixture.move_item_to_queue(&session, &only.id, 0, "later");
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["code"], json!("bad_request"));

    let (status, body) = fixture.move_item_to_queue(&session, "no-such-message", 0, "nextStep");
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["error"]["code"], json!("not_found"));

    let (status, body) = fixture.move_item_to_queue(&session, &only.id, 1, "nextStep");
    assert_eq!(status, 422, "past the empty destination: {body}");
    assert_eq!(body["error"]["code"], json!("unprocessable_entity"));

    let (status, body) = fixture.move_item_to_queue(&session, &only.id, 0, "nextTurn");
    assert_eq!(status, 422, "same queue still uses reorder rules: {body}");
    assert_eq!(body["error"]["code"], json!("unprocessable_entity"));

    let after = fs::read(&path).expect("read log again");
    assert_eq!(before, after, "refused cross-queue moves append no rows");

    let (status, body) = fixture.move_item_to_queue(&session, &only.id, 0, "nextStep");
    assert_eq!(status, 200, "{body}");
    let (status, body) = fixture.inbox(&session);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["nextTurn"], json!([]));
    assert_eq!(body["nextStep"][0]["id"], json!(only.id));
    assert_eq!(body["nextStep"][0]["text"], json!("only"));
}

#[test]
fn a_refused_move_writes_nothing() {
    let fixture = Fixture::start("move-refused");
    let session = fixture.create_session();

    let only = Msg::new("only").expect("id");
    fixture.append(
        &session,
        enqueue(&session, Target::NextTurn, &Inbox::default(), &only),
    );

    let path = fixture
        .data_dir
        .join("sessions")
        .join(format!("{session}.jsonl"));
    let before = fs::read(&path).expect("read log");

    let (status, body) = fixture.move_item(&session, "no-such-message", 0);
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["error"]["code"], json!("not_found"));

    let (status, body) = fixture.move_item(&session, &only.id, 1);
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["error"]["code"], json!("unprocessable_entity"));

    let (status, body) = fixture.move_item(&session, &only.id, 0);
    assert_eq!(status, 422, "the message is already at index 0: {body}");

    let after = fs::read(&path).expect("read log again");
    assert_eq!(before, after, "a refused move appends no row");
}

#[test]
fn pause_keeps_the_queue_visible_and_a_second_pause_is_a_noop() {
    let fixture = Fixture::start("pause");
    let session = fixture.create_session();
    let msg = Msg::new("hold me").expect("id").with_source("web");
    fixture.append(
        &session,
        enqueue(&session, Target::NextTurn, &Inbox::default(), &msg),
    );

    let path = fixture
        .data_dir
        .join("sessions")
        .join(format!("{session}.jsonl"));

    let (status, body) = fixture.pause(&session, true);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["paused"], json!(true));
    assert!(body["seq"].as_u64().expect("seq") > 0);

    let (status, body) = fixture.inbox(&session);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["paused"], json!(true));
    assert_eq!(body["nextTurn"][0]["id"], json!(msg.id));
    assert_eq!(body["nextTurn"][0]["source"], json!("web"));
    assert!(
        body["nextTurn"][0]["at"].as_i64().expect("at") > 0,
        "the row's arrival time comes from the log envelope"
    );

    let before = fs::read(&path).expect("read log");
    let (status, body) = fixture.pause(&session, true);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["paused"], json!(true));
    assert_eq!(body["seq"], json!(0), "already paused must not append");
    let after = fs::read(&path).expect("read log again");
    assert_eq!(before, after, "a no-op pause appends no row");

    let (status, body) = fixture.pause(&session, false);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["paused"], json!(false));
    assert!(body["seq"].as_u64().expect("seq") > 0);
    let (status, body) = fixture.inbox(&session);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["paused"], json!(false));
    assert_eq!(body["nextTurn"][0]["id"], json!(msg.id));
}

#[test]
fn a_pause_with_a_missing_flag_or_unknown_session_writes_nothing() {
    let fixture = Fixture::start("pause-refused");
    let session = fixture.create_session();
    let path = fixture
        .data_dir
        .join("sessions")
        .join(format!("{session}.jsonl"));
    let before = fs::read(&path).expect("read log");

    let (status, bytes) = fixture.api(
        "POST",
        &format!("/api/sessions/{session}/inbox/pause"),
        Some(&json!({})),
    );
    assert_eq!(status, 400, "{}", String::from_utf8_lossy(&bytes));

    let (status, bytes) = fixture.api(
        "POST",
        "/api/sessions/no-such-session/inbox/pause",
        Some(&json!({"paused": true})),
    );
    assert_eq!(status, 404, "{}", String::from_utf8_lossy(&bytes));

    let after = fs::read(&path).expect("read log again");
    assert_eq!(before, after, "a refused pause appends no row");
}

#[test]
fn editing_a_queued_message_keeps_its_id_and_position() {
    let fixture = Fixture::start("edit");
    let session = fixture.create_session();
    let first = Msg::new("first").expect("id");
    let second = Msg::new("draft text").expect("id");
    fixture.append(
        &session,
        enqueue(&session, Target::NextTurn, &Inbox::default(), &first),
    );
    let after_first = Inbox {
        next_turn: vec![first.clone()],
        ..Inbox::default()
    };
    fixture.append(
        &session,
        enqueue(&session, Target::NextTurn, &after_first, &second),
    );

    let (status, body) = fixture.edit(&session, &second.id, "fixed text");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["id"], json!(second.id));
    assert!(body["seq"].as_u64().expect("seq") > 0);

    let (status, body) = fixture.inbox(&session);
    assert_eq!(status, 200, "{body}");
    let rows = body["nextTurn"].as_array().expect("turn rows");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], json!(first.id));
    assert_eq!(rows[1]["id"], json!(second.id));
    assert_eq!(rows[1]["text"], json!("fixed text"));

    let (status, body) = fixture.edit(&session, "no-such-message", "x");
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["error"]["code"], json!("not_found"));
}

#[test]
fn steering_a_queued_message_moves_it_to_next_step_only_while_running() {
    let fixture = Fixture::start("steer-queued");
    let session = fixture.create_session();
    let msg = Msg::new("do this next").expect("id");
    fixture.append(
        &session,
        enqueue(&session, Target::NextTurn, &Inbox::default(), &msg),
    );

    let (status, body) = fixture.steer_queued(&session, &msg.id);
    assert_eq!(status, 409, "idle cannot steer: {body}");

    let mut start = Event::new(&session, EventType::TURN_START, Some(json!({"number": 1})));
    start.turn = 1;
    fixture.append(&session, start);

    let (status, body) = fixture.steer_queued(&session, &msg.id);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["id"], json!(msg.id));
    assert!(body["seq"].as_u64().expect("seq") > 0);

    let (status, body) = fixture.inbox(&session);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["nextTurn"], json!([]));
    assert_eq!(body["nextStep"][0]["id"], json!(msg.id));
    assert_eq!(body["nextStep"][0]["text"], json!("do this next"));

    let (status, body) = fixture.steer_queued(&session, &msg.id);
    assert_eq!(status, 409, "already next-step: {body}");
}

#[test]
fn message_modes_enqueue_durable_rows_and_reject_unknown_or_idle_queue() {
    let fixture = Fixture::start("modes");
    let session = fixture.create_session();

    let (status, body) = fixture.post_message(
        &session,
        &json!({"text": "x", "mode": "queue"}),
        Some("idle-q"),
    );
    assert_eq!(status, 409, "queue requires running: {body}");
    let (status, body) = fixture.post_message(
        &session,
        &json!({"text": "x", "mode": "steer"}),
        Some("idle-s"),
    );
    assert_eq!(status, 409, "steer requires running: {body}");
    let (status, body) = fixture.post_message(
        &session,
        &json!({"text": "x", "mode": "bogus"}),
        Some("bogus"),
    );
    assert_eq!(status, 400, "{body}");

    let mut start = Event::new(&session, EventType::TURN_START, Some(json!({"number": 1})));
    start.turn = 1;
    fixture.append(&session, start);

    let (status, body) = fixture.post_message(
        &session,
        &json!({"text": "queued behind", "mode": "queue", "plan": true}),
        Some("mode-queue-1"),
    );
    assert_eq!(status, 202, "{body}");
    assert_eq!(body["accepted"], json!(true));

    let (status, body) = fixture.post_message(
        &session,
        &json!({"text": "queued behind", "mode": "queue", "plan": true}),
        Some("mode-queue-1"),
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["deduplicated"], json!(true));

    let (status, body) = fixture.post_message(
        &session,
        &json!({"text": "insert at step", "mode": "steer"}),
        Some("mode-steer-1"),
    );
    assert_eq!(status, 202, "{body}");
    assert_eq!(body["accepted"], json!(true));

    let (status, body) = fixture.inbox(&session);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["nextTurn"].as_array().expect("turn rows").len(), 1);
    assert_eq!(body["nextTurn"][0]["text"], json!("queued behind"));
    assert_eq!(body["nextTurn"][0]["source"], json!("web"));
    assert_eq!(body["nextStep"].as_array().expect("step rows").len(), 1);
    assert_eq!(body["nextStep"][0]["text"], json!("insert at step"));

    let log = fs::read_to_string(
        fixture
            .data_dir
            .join("sessions")
            .join(format!("{session}.jsonl")),
    )
    .expect("session log");
    assert!(
        log.contains("\"plan\":true"),
        "plan flag rides on the inbox row: {log}"
    );
}
