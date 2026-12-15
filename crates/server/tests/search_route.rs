//! `GET /api/search` 的判据：跨会话找消息，坏文件不毁掉整次搜索，空查询是 400。
//!
//! 用真实 loopback 监听 + 裸 HTTP/1.1 请求，形状照抄 `tests/memory_route.rs`：这条路由是
//! 协议的一部分，判据必须在真正的响应字节里成立，而不是在某个内部函数里。
//!
//! 会话日志由测试**手写**成文件而不是经 `POST /api/sessions` 造出来，理由有两条：
//! 搜索只读那些行，而手写才能造出这条路由真正要面对的东西——一个被写坏的
//! `.jsonl`、一条没有用户消息的日志、一条被改过名的会话。经服务器造出来的日志永远
//! 是良构的，用良构的语料去测「坏文件会不会毁掉整次搜索」等于没测。

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use haijiawe_server::api::Options;
use haijiawe_server::Server;
use serde_json::{json, Value};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Fixture {
    addr: String,
    token: String,
    data_dir: PathBuf,
    _temp: TempGuard,
}

impl Fixture {
    fn start(label: &str) -> Self {
        let data_dir = std::env::temp_dir().join(format!(
            "haijiawe-search-route-{}-{}-{}",
            label,
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&data_dir);
        fs::create_dir_all(&data_dir).expect("data dir");
        let options = Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: data_dir.clone(),
            version: "search-route-test".to_string(),
            poll_interval: Duration::from_millis(2),
            delta_interval: Duration::from_millis(2),
            ..Options::default()
        };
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
            data_dir: data_dir.clone(),
            _temp: TempGuard(data_dir),
        }
    }

    fn sessions_dir(&self) -> PathBuf {
        self.data_dir.join("sessions")
    }

    /// 写一条日志：每行一个事件，序号从 1 起。
    fn write_log(&self, id: &str, lines: &[Value]) {
        fs::create_dir_all(self.sessions_dir()).expect("sessions dir");
        let mut text = String::new();
        for (index, payload) in lines.iter().enumerate() {
            let mut record = json!({
                "v": 1,
                "seq": index as u64 + 1,
                "id": format!("{:032x}", index + 1),
                "ts": 1_794_787_200_000i64 + index as i64,
                "session": id,
                "type": payload["type"],
                "payload": payload["payload"],
            });
            // `turn` 是信封成员而不是载荷成员（events-v1 §2）：写在外面，且 0 就整个
            // 键不出现——那正是生产代码写出来的形状。
            if let Some(turn) = payload.get("turn").and_then(Value::as_u64) {
                if turn > 0 {
                    record["turn"] = json!(turn);
                }
            }
            text.push_str(&serde_json::to_string(&record).expect("encode record"));
            text.push('\n');
        }
        fs::write(self.sessions_dir().join(format!("{id}.jsonl")), text).expect("write log");
    }

    fn write_raw(&self, id: &str, text: &str) {
        fs::create_dir_all(self.sessions_dir()).expect("sessions dir");
        fs::write(self.sessions_dir().join(format!("{id}.jsonl")), text).expect("write raw log");
    }

    fn get(&self, path: &str) -> (u16, Value) {
        let bearer = format!("Bearer {}", self.token);
        let origin = format!("http://{}", self.addr);
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-HAIJIWE-Protocol: 1\r\nOrigin: {origin}\r\nAuthorization: {bearer}\r\n\r\n",
            self.addr
        );
        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        stream.write_all(request.as_bytes()).expect("write");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read");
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
        let body: Value = serde_json::from_slice(&response[split + 4..]).unwrap_or(Value::Null);
        (status, body)
    }
}

/// 一条用户消息 / 一条助手消息，就是搜索要的两类记录。
fn user(text: &str, turn: u32) -> Value {
    let mut value = json!({ "type": "user/message", "payload": { "text": text } });
    value["turn"] = json!(turn);
    value
}

fn assistant(text: &str, turn: u32) -> Value {
    let mut value = json!({ "type": "assistant/message", "payload": { "text": text } });
    value["turn"] = json!(turn);
    value
}

fn hits(body: &Value) -> Vec<Value> {
    body["hits"]
        .as_array()
        .unwrap_or_else(|| panic!("no hits array in {body}"))
        .clone()
}

#[test]
fn a_blank_query_is_refused_instead_of_matching_every_line() {
    let fixture = Fixture::start("blank");
    fixture.write_log("s_login", &[user("把登录页的报错改成中文", 1)]);

    for path in [
        "/api/search",
        "/api/search?q=",
        "/api/search?q=%20%20",
        "/api/search?q=%09",
    ] {
        let (status, body) = fixture.get(path);
        assert_eq!(status, 400, "{path} answered {status}: {body}");
        assert_eq!(
            body["error"]["code"], "bad_request",
            "{path} must be bad_request: {body}"
        );
    }
}

#[test]
fn a_query_nobody_wrote_answers_an_empty_list_and_says_how_much_was_read() {
    let fixture = Fixture::start("miss");
    fixture.write_log("s_login", &[user("把登录页的报错改成中文", 1)]);
    fixture.write_log("s_logout", &[user("退出登录以后回到首页", 1)]);

    let (status, body) = fixture.get("/api/search?q=%E5%AF%BC%E5%87%BA%E8%A1%A8%E6%A0%BC");
    assert_eq!(status, 200, "{body}");
    assert_eq!(hits(&body).len(), 0, "{body}");
    // 光有 hits:[] 分不清「扫过了但没有」和「一个会话都没扫到」，所以这个计数是判据。
    assert_eq!(body["sessions"], 2, "{body}");
    assert_eq!(body["truncated"], false, "{body}");
    assert_eq!(body["query"], "导出表格", "{body}");
}

#[test]
fn a_query_with_no_qualifier_still_finds_both_sides_of_the_conversation() {
    let fixture = Fixture::start("both");
    fixture.write_log(
        "s_login",
        &[
            user("把登录页的报错改成中文", 1),
            assistant("改好了：登录失败现在提示「用户名或密码不对」", 1),
        ],
    );

    let (status, body) = fixture.get("/api/search?q=%E7%99%BB%E5%BD%95");
    assert_eq!(status, 200, "{body}");
    let found = hits(&body);
    assert_eq!(found.len(), 2, "{body}");
    // 会话内按 seq 顺序：那是人回读这条转录的顺序。
    assert!(
        found[0]["seq"].as_u64() < found[1]["seq"].as_u64(),
        "{body}"
    );
    assert_eq!(found[0]["type"], "user/message", "{body}");
    assert_eq!(found[1]["type"], "assistant/message", "{body}");
    assert_eq!(found[0]["sessionId"], "s_login", "{body}");
    assert_eq!(found[0]["turn"], 1, "{body}");
    assert!(
        found[0]["snippet"]
            .as_str()
            .expect("snippet")
            .contains("登录"),
        "{body}"
    );
    assert_eq!(
        found[0]["title"], "把登录页的报错改成中文",
        "标题从日志折出：{body}"
    );
}

#[test]
fn one_broken_log_is_a_diagnostic_and_the_rest_still_answer() {
    let fixture = Fixture::start("broken");
    fixture.write_log("s_good", &[user("把登录页的报错改成中文", 1)]);
    // 一个被写坏的文件：既不是 JSON，也没有一条能读的事件。
    fixture.write_raw("s_broken", "{\"v\":1,\"seq\":1,\"id\"\nnot json at all\n");

    let (status, body) = fixture.get("/api/search?q=%E7%99%BB%E5%BD%95");
    assert_eq!(status, 200, "一个坏文件不许毁掉整次搜索: {body}");
    assert_eq!(hits(&body).len(), 1, "{body}");
    assert_eq!(body["sessions"], 1, "坏文件不算「扫过的会话」: {body}");
    let diagnostics = body["diagnostics"]
        .as_array()
        .unwrap_or_else(|| panic!("no diagnostics in {body}"));
    assert_eq!(diagnostics.len(), 1, "{body}");
    assert!(
        diagnostics[0]
            .as_str()
            .expect("diagnostic")
            .contains("s_broken"),
        "诊断必须点名那个文件: {body}"
    );
}

#[test]
fn a_log_from_the_future_is_refused_by_its_version_not_searched() {
    let fixture = Fixture::start("version");
    fixture.write_log("s_good", &[user("把登录页的报错改成中文", 1)]);
    fixture.write_raw(
        "s_future",
        "{\"v\":2,\"seq\":1,\"id\":\"ab\",\"ts\":1,\"session\":\"s_future\",\"type\":\"user/message\",\"payload\":{\"text\":\"登录\"}}\n",
    );

    let (status, body) = fixture.get("/api/search?q=%E7%99%BB%E5%BD%95");
    assert_eq!(status, 200, "{body}");
    // 未知版本是错误，不是数据：那份日志一条都不许被搜，但也不许连累别人。
    assert_eq!(hits(&body).len(), 1, "{body}");
    assert_eq!(hits(&body)[0]["sessionId"], "s_good", "{body}");
    assert!(
        body["diagnostics"]
            .as_array()
            .is_some_and(|items| items.len() == 1),
        "{body}"
    );
}

#[test]
fn every_log_being_broken_is_a_500_not_an_empty_list() {
    let fixture = Fixture::start("all-broken");
    fixture.write_raw("s_one", "not json\n");
    fixture.write_raw("s_two", "{\"v\":1,\"seq\":1}\n");

    let (status, body) = fixture.get("/api/search?q=%E7%99%BB%E5%BD%95");
    // 空列表会谎称「没有这条消息」，而实际上这份构建根本没读过那些日志。
    assert_eq!(status, 500, "{body}");
    assert_eq!(body["error"]["code"], "log_read_failed", "{body}");
}

#[test]
fn limit_is_honoured_and_reaching_it_says_the_answer_is_incomplete() {
    let fixture = Fixture::start("limit");
    fixture.write_log(
        "s_many",
        &[
            user("登录一", 1),
            user("登录二", 1),
            user("登录三", 1),
            user("登录四", 1),
            user("登录五", 1),
        ],
    );

    let (status, body) = fixture.get("/api/search?q=%E7%99%BB%E5%BD%95&limit=2");
    assert_eq!(status, 200, "{body}");
    assert_eq!(hits(&body).len(), 2, "{body}");
    assert_eq!(body["truncated"], true, "{body}");

    // 默认 20：五条命中一次拿全，没有触顶。
    let (all_status, all) = fixture.get("/api/search?q=%E7%99%BB%E5%BD%95");
    assert_eq!(all_status, 200, "{all}");
    assert_eq!(hits(&all).len(), 5, "{all}");
    assert_eq!(all["truncated"], false, "{all}");

    // 上限 100：要更多也只会拿到 100。
    let (cap_status, capped) = fixture.get("/api/search?q=%E7%99%BB%E5%BD%95&limit=1000");
    assert_eq!(cap_status, 200, "{capped}");
    assert_eq!(hits(&capped).len(), 5, "{capped}");

    // 非正整数不是「默认」，是坏请求。
    let (bad_status, bad) = fixture.get("/api/search?q=%E7%99%BB%E5%BD%95&limit=0");
    assert_eq!(bad_status, 400, "{bad}");
    assert_eq!(bad["error"]["code"], "bad_request", "{bad}");
}

#[test]
fn search_route_matches_whatever_case_the_caller_typed() {
    let fixture = Fixture::start("case");
    fixture.write_log("s_login", &[user("Login page failed", 1)]);

    // 查询串由调用方原样给出，大小写不敏感是这条路由的承诺，而不是某个内部函数的。
    for query in ["Login", "login", "LOGIN"] {
        let (status, body) = fixture.get(&format!("/api/search?q={query}"));
        assert_eq!(status, 200, "{query}: {body}");
        assert_eq!(hits(&body).len(), 1, "{query}: {body}");
    }
}

#[test]
fn a_rename_outranks_the_first_message_in_the_reported_title() {
    let fixture = Fixture::start("rename");
    fixture.write_log(
        "s_renamed",
        &[
            user("把登录页的报错改成中文", 1),
            json!({ "type": "session/renamed", "payload": { "title": "登录页文案" } }),
        ],
    );

    let (status, body) = fixture.get("/api/search?q=%E7%99%BB%E5%BD%95");
    assert_eq!(status, 200, "{body}");
    assert_eq!(hits(&body)[0]["title"], "登录页文案", "{body}");
}

#[test]
fn a_data_dir_with_no_session_yet_answers_empty_and_appends_nothing() {
    let fixture = Fixture::start("empty");
    // 一个全新的空数据目录：`Server::new` 会建出 `sessions/`，但里面一个会话都没有。
    // 只读的判据只能落在「这次搜索自己动了什么」上：`sessions/` 里仍然没有任何文件。
    let (status, body) = fixture.get("/api/search?q=%E7%99%BB%E5%BD%95");
    assert_eq!(status, 200, "{body}");
    assert_eq!(hits(&body).len(), 0, "{body}");
    assert_eq!(body["sessions"], 0, "{body}");
    let count = fs::read_dir(fixture.sessions_dir())
        .expect("sessions dir")
        .count();
    assert_eq!(
        count, 0,
        "一次搜索在 sessions/ 里留下了文件，那就不是只读路由"
    );
}

#[test]
fn the_snippet_is_cut_around_the_match_and_never_draws_a_line_break() {
    let fixture = Fixture::start("snippet");
    let long = format!("{}登录{}", "前".repeat(80), "后".repeat(80));
    fixture.write_log("s_long", &[user(&format!("{long}\n第二行"), 1)]);

    let (status, body) = fixture.get("/api/search?q=%E7%99%BB%E5%BD%95");
    assert_eq!(status, 200, "{body}");
    let snippet = hits(&body)[0]["snippet"]
        .as_str()
        .expect("snippet")
        .to_string();
    assert!(snippet.contains("登录"), "{snippet}");
    assert!(!snippet.contains('\n'), "{snippet:?}");
    // 前后都截了，所以两头都是省略号；中间留着命中的那几个字。
    assert!(snippet.starts_with('…'), "{snippet}");
    assert!(snippet.ends_with('…'), "{snippet}");
}
