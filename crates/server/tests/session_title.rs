//! 会话标题的判据：标题只从日志折出，绝不另存。
//!
//! 这些用例照 workbench_route.rs 的样子用裸 TcpStream 打真实 HTTP——标题是
//! 协议的一部分，必须在真正的响应字节里成立，而不是在某个内部函数里。
//! 用户消息用 Server::append_event 直接写进日志：这恰好证明标题来自日志本身，
//! 而不是来自某条只有跑过 runner 才会有的旁路。

use h_agent_core::{Event, EventType};
use h_agent_server::api::Options;
use h_agent_server::Server;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// 临时目录的守卫：测试结束（无论成败）都把它删掉，免得给下一轮留垃圾。
struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn unique_dir(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "agent-session-title-{label}-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ))
}

/// 最小可用的服务器配置：不填工作台目录，create 就不点名任何工作台，
/// 标题的折叠与工作台无关，没必要在这里拖进一整份目录。
fn options(data_dir: PathBuf) -> Options {
    Options {
        addr: "127.0.0.1:0".to_string(),
        data_dir,
        version: "session-title-test".to_string(),
        poll_interval: Duration::from_millis(2),
        delta_interval: Duration::from_millis(2),
        workspace_write: true,
        ..Options::default()
    }
}

struct Fixture {
    addr: String,
    token: String,
    server: Server,
    workspace: PathBuf,
    /// None 表示这个 fixture 不拥有临时目录——重启测试要复用同一个 data_dir，
    /// 清理只能由调用方那一层负责，否则第一个 fixture 析构就把日志删了。
    _temp: Option<TempGuard>,
}

impl Fixture {
    fn start(label: &str, options: Options) -> Self {
        let data_dir = options.data_dir.clone();
        Self::bind(label, options, Some(TempGuard(data_dir)))
    }

    fn start_reusing(label: &str, options: Options) -> Self {
        Self::bind(label, options, None)
    }

    fn bind(_label: &str, options: Options, temp: Option<TempGuard>) -> Self {
        let workspace = options.data_dir.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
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
            assert!(Instant::now() < deadline, "server did not bind in time");
            thread::sleep(Duration::from_millis(2));
        };
        let token = server.token().to_string();
        Self {
            addr,
            token,
            server,
            workspace,
            _temp: temp,
        }
    }

    fn api(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        extra: &[(&str, &str)],
    ) -> (u16, Value) {
        let bearer = format!("Bearer {}", self.token);
        let origin = format!("http://{}", self.addr);
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n             X-H-Agent-Protocol: 1\r\nOrigin: {origin}\r\nAuthorization: {bearer}\r\n",
            self.addr
        );
        for (name, value) in extra {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        let body_bytes = match body {
            Some(value) => {
                let bytes = serde_json::to_vec(value).expect("serialize body");
                request.push_str("Content-Type: application/json; charset=utf-8\r\n");
                request.push_str(&format!("Content-Length: {}\r\n", bytes.len()));
                bytes
            }
            None => Vec::new(),
        };
        request.push_str("\r\n");

        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("read timeout");
        stream.write_all(request.as_bytes()).expect("write request");
        if !body_bytes.is_empty() {
            stream.write_all(&body_bytes).expect("write body");
        }
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read response");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("header terminator");
        let head = String::from_utf8_lossy(&response[..split]).into_owned();
        let status: u16 = head
            .split("\r\n")
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .expect("status code");
        let body = &response[split + 4..];
        let value = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(body).unwrap_or(Value::Null)
        };
        (status, value)
    }

    fn create(&self) -> (u16, Value) {
        let body = json!({ "workspace": self.workspace.to_string_lossy() });
        self.api("POST", "/api/sessions", Some(&body), &[])
    }

    fn detail(&self, session: &str) -> Value {
        let (status, value) = self.api("GET", &format!("/api/sessions/{session}"), None, &[]);
        assert_eq!(status, 200, "detail: {value}");
        value
    }

    fn row(&self, session: &str) -> Value {
        let (status, value) = self.api("GET", "/api/sessions", None, &[]);
        assert_eq!(status, 200, "list: {value}");
        value["sessions"]
            .as_array()
            .expect("sessions array")
            .iter()
            .find(|row| row["id"] == session)
            .cloned()
            .expect("session in list")
    }

    fn rows(&self, session: &str) -> Vec<Value> {
        fs::read_to_string(self.server.path(session))
            .expect("read log")
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("log line"))
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.server.shutdown();
    }
}

fn user_message(session: &str, text: &str) -> Event {
    Event::new(
        session,
        EventType::USER_MESSAGE,
        Some(json!({ "text": text })),
    )
}

#[test]
fn the_first_user_message_names_the_session_and_later_ones_do_not_rename_it() {
    let fixture = Fixture::start("first", options(unique_dir("first")));
    let (status, created) = fixture.create();
    assert_eq!(status, 201, "create: {created}");
    let session = created["session"]["id"].as_str().expect("id").to_string();

    // 新建会话还没有用户消息：标题键整个缺席，而不是一个空串或编造的标签。
    assert!(
        created["session"].get("title").is_none(),
        "create: {created}"
    );
    assert!(fixture.detail(&session).get("title").is_none());
    assert!(fixture.row(&session).get("title").is_none());

    // 连续空白（含换行、制表符）压成一个空格，首尾去掉。
    fixture
        .server
        .append_event(
            &session,
            &user_message(&session, "  Fix   the login\nredirect\t now  "),
        )
        .expect("append first");
    let expected = "Fix the login redirect now";
    assert_eq!(fixture.detail(&session)["title"], expected);
    assert_eq!(fixture.row(&session)["title"], expected);

    // 第二条用户消息不改标题：左栏不能在每次 steer 之后换名字，
    // 否则读者刚认出的那条会话就丢了。
    fixture
        .server
        .append_event(
            &session,
            &user_message(&session, "a completely different subject"),
        )
        .expect("append second");
    assert_eq!(fixture.detail(&session)["title"], expected);

    // 标题只从日志折出：日志里只有 session/start 与两条 user/message，
    // 没有任何为标题另写的行。
    let types: Vec<String> = fixture
        .rows(&session)
        .iter()
        .map(|row| row["type"].as_str().expect("type").to_string())
        .collect();
    assert_eq!(types, vec!["session/start", "user/message", "user/message"]);
}

#[test]
fn a_log_without_a_usable_user_message_omits_the_title_key() {
    let fixture = Fixture::start("empty", options(unique_dir("empty")));
    let (status, created) = fixture.create();
    assert_eq!(status, 201, "create: {created}");
    let session = created["session"]["id"].as_str().expect("id").to_string();

    // 只有助手消息也不算：标题来自用户，不是来自任何消息。
    let assistant = Event::new(
        &session,
        EventType::ASSISTANT_MESSAGE,
        Some(json!({ "text": "hello" })),
    );
    fixture
        .server
        .append_event(&session, &assistant)
        .expect("append assistant");
    assert!(fixture.detail(&session).get("title").is_none());
    assert!(fixture.row(&session).get("title").is_none());

    // 压完为空的用户消息不占名字：它没有内容可命名，占掉之后真正的第一句话
    // 再也补不上，这个会话会永远没有标题。
    fixture
        .server
        .append_event(&session, &user_message(&session, "   \n\t  "))
        .expect("append blank");
    assert!(fixture.detail(&session).get("title").is_none());
    fixture
        .server
        .append_event(&session, &user_message(&session, "later real text"))
        .expect("append later");
    assert_eq!(
        fixture.detail(&session)["title"],
        "later real text",
        "a blank first message must not keep the session unnamed"
    );
    assert_eq!(fixture.row(&session)["title"], "later real text");
}

#[test]
fn a_cjk_title_is_cut_by_characters_not_bytes() {
    let fixture = Fixture::start("cjk", options(unique_dir("cjk")));
    let (status, created) = fixture.create();
    assert_eq!(status, 201, "create: {created}");
    let session = created["session"]["id"].as_str().expect("id").to_string();

    // 65 个汉字：按字符截到 60 再补一个省略号。按字节截会画出半个字，
    // 左栏的读者看到乱码只会以为日志坏了。
    let long = "汉".repeat(65);
    fixture
        .server
        .append_event(&session, &user_message(&session, &long))
        .expect("append long");
    let title = fixture.detail(&session)["title"]
        .as_str()
        .expect("title")
        .to_string();
    assert_eq!(title, format!("{}…", "汉".repeat(60)));
    assert_eq!(title.chars().count(), 61, "60 个汉字加一个省略号");
    assert_eq!(title.len(), 60 * 3 + 3, "一个汉字三个字节，省略号也是三个");

    // 恰好 60 个字符不补省略号。同一个 workspace 里两个 idle 会话不冲突。
    let (status, created) = fixture.create();
    assert_eq!(status, 201, "create exact: {created}");
    let exact = created["session"]["id"].as_str().expect("id").to_string();
    let sixty = "汉".repeat(60);
    fixture
        .server
        .append_event(&exact, &user_message(&exact, &sixty))
        .expect("append exact");
    assert_eq!(fixture.detail(&exact)["title"], sixty);
}

#[test]
fn events_can_be_read_backwards_for_a_bounded_first_screen() {
    let fixture = Fixture::start("backwards", options(unique_dir("backwards")));
    let (status, created) = fixture.create();
    assert_eq!(status, 201, "create: {created}");
    let session = created["session"]["id"].as_str().expect("id").to_string();
    for text in ["one", "two", "three", "four"] {
        fixture
            .server
            .append_event(&session, &user_message(&session, text))
            .expect("append");
    }

    let (status, tail) = fixture.api(
        "GET",
        &format!("/api/sessions/{session}/events?after=0&limit=2&before=6"),
        None,
        &[],
    );
    assert_eq!(status, 200, "tail: {tail}");
    assert_eq!(tail["from"], 4);
    assert_eq!(tail["to"], 5);
    assert_eq!(tail["events"].as_array().expect("events").len(), 2);

    let (status, older) = fixture.api(
        "GET",
        &format!("/api/sessions/{session}/events?after=0&limit=2&before=4"),
        None,
        &[],
    );
    assert_eq!(status, 200, "older: {older}");
    assert_eq!(older["from"], 2);
    assert_eq!(older["to"], 3);
    assert_eq!(older["events"][0]["payload"]["text"], "one");
}

#[test]
fn the_fork_route_copies_a_completed_turn_into_a_new_session() {
    let fixture = Fixture::start("fork", options(unique_dir("fork")));
    let (status, created) = fixture.create();
    assert_eq!(status, 201, "create: {created}");
    let session = created["session"]["id"].as_str().expect("id").to_string();

    let mut start = Event::new(
        &session,
        EventType::TURN_START,
        Some(json!({ "number": 1 })),
    );
    start.turn = 1;
    fixture
        .server
        .append_event(&session, &start)
        .expect("turn start");
    let mut end = Event::new(&session, EventType::TURN_END, Some(json!({})));
    end.turn = 1;
    fixture
        .server
        .append_event(&session, &end)
        .expect("turn end");

    let (status, child) = fixture.api(
        "POST",
        &format!("/api/sessions/{session}/fork"),
        Some(&json!({ "atSeq": 3 })),
        &[],
    );
    assert_eq!(status, 201, "fork: {child}");
    let child_id = child["session"]["id"].as_str().expect("child id");
    assert_eq!(child["lastSeq"], 3);
    assert_eq!(child["session"]["turns"], 1);
    assert_eq!(fixture.detail(child_id)["lastSeq"], 3);
    fixture.server.shutdown().expect("shutdown");
}

#[test]
fn a_restart_refolds_the_same_title_from_the_log_alone() {
    let data_dir = unique_dir("restart");
    let _temp = TempGuard(data_dir.clone());

    let first = Fixture::start_reusing("restart-a", options(data_dir.clone()));
    let (status, created) = first.create();
    assert_eq!(status, 201, "create: {created}");
    let session = created["session"]["id"].as_str().expect("id").to_string();
    first
        .server
        .append_event(&session, &user_message(&session, "Restart proof 标题"))
        .expect("append");
    let before = first.detail(&session)["title"]
        .as_str()
        .expect("title")
        .to_string();
    assert_eq!(before, "Restart proof 标题");
    first.server.shutdown().expect("shutdown first");

    // 同一个 data_dir 再起一个服务器：它内存里什么都没有，标题只能来自日志。
    let second = Fixture::start_reusing("restart-b", options(data_dir.clone()));
    let after = second.detail(&session)["title"]
        .as_str()
        .expect("title")
        .to_string();
    assert_eq!(after, before, "重启后必须仅凭日志折出同一个标题");
    assert_eq!(second.row(&session)["title"], before);
    second.server.shutdown().expect("shutdown second");

    // 没有为标题另存的文件：sessions 目录里只有那条追加日志。
    let mut entries: Vec<String> = fs::read_dir(data_dir.join("sessions"))
        .expect("sessions dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    entries.sort();
    assert_eq!(entries, vec![format!("{session}.jsonl")]);
}

#[test]
fn events_endpoint_filters_by_type_and_text_and_lists_every_type() {
    let fixture = Fixture::start("filter", options(unique_dir("filter")));
    let (status, created) = fixture.create();
    assert_eq!(status, 201, "create: {created}");
    let session = created["session"]["id"].as_str().expect("id").to_string();
    fixture
        .server
        .append_event(&session, &user_message(&session, "Find needle here"))
        .expect("append user 1");
    let assistant = Event::new(
        &session,
        EventType::ASSISTANT_MESSAGE,
        Some(json!({ "text": "plain answer" })),
    );
    fixture
        .server
        .append_event(&session, &assistant)
        .expect("append assistant");
    fixture
        .server
        .append_event(&session, &user_message(&session, "second needle"))
        .expect("append user 2");

    let path = format!("/api/sessions/{session}/events");

    // Exact type filter; `types` still carries every type in the log.
    let (status, value) = fixture.api(
        "GET",
        &format!("{path}?before=999&limit=10&type=user%2Fmessage"),
        None,
        &[],
    );
    assert_eq!(status, 200, "type filter: {value}");
    let seqs: Vec<u64> = value["events"]
        .as_array()
        .expect("events")
        .iter()
        .map(|row| row["seq"].as_u64().expect("seq"))
        .collect();
    assert_eq!(seqs, vec![2, 4]);
    assert_eq!(value["from"], 2);
    assert_eq!(value["to"], 4);
    assert_eq!(value["lastSeq"], 4);
    assert_eq!(
        value["types"],
        json!(["assistant/message", "session/start", "user/message"])
    );

    // Case-insensitive substring over the verbatim event payload.
    let (status, value) = fixture.api(
        "GET",
        &format!("{path}?before=999&limit=10&q=NEEDLE"),
        None,
        &[],
    );
    assert_eq!(status, 200, "q filter: {value}");
    let seqs: Vec<u64> = value["events"]
        .as_array()
        .expect("events")
        .iter()
        .map(|row| row["seq"].as_u64().expect("seq"))
        .collect();
    assert_eq!(seqs, vec![2, 4]);

    // `before` + filter returns the last matching event before the cursor.
    let (status, value) = fixture.api(
        "GET",
        &format!("{path}?before=999&limit=1&q=needle"),
        None,
        &[],
    );
    assert_eq!(status, 200, "before filter: {value}");
    let rows = value["events"].as_array().expect("events");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["seq"], 4);
    assert_eq!(value["from"], 4);

    // `after` + filter returns the next matching event.
    let (status, value) = fixture.api(
        "GET",
        &format!("{path}?after=2&limit=1&type=user%2Fmessage"),
        None,
        &[],
    );
    assert_eq!(status, 200, "after filter: {value}");
    let rows = value["events"].as_array().expect("events");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["seq"], 4);
    assert_eq!(value["nextAfter"], 4);

    // A filtered tail with no match still advances the cursor to lastSeq so a
    // poller stops instead of re-asking the same empty range forever.
    let (status, value) = fixture.api(
        "GET",
        &format!("{path}?after=3&limit=10&type=session%2Fstart"),
        None,
        &[],
    );
    assert_eq!(status, 200, "empty filter tail: {value}");
    assert_eq!(value["events"].as_array().expect("events").len(), 0);
    assert_eq!(value["nextAfter"], 4);
    assert_eq!(value["lastSeq"], 4);

    let (status, value) = fixture.api(
        "GET",
        &format!("{path}?after=0&limit=10&type=assistant%2Fmessage"),
        None,
        &[],
    );
    assert_eq!(status, 200, "assistant filter: {value}");
    let rows = value["events"].as_array().expect("events");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["seq"], 3);
    assert_eq!(value["nextAfter"], 4);
}
