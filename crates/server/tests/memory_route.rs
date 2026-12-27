//! `/api/memory` on a real loopback listener: 存下来的能读回、忘记的读不回、
//! 被拒绝的请求一行都不写 —— 以及最后那条，重启之后记忆还在。
//!
//! 重启是用「重新打开同一个数据目录、重新折一遍」模拟的：记忆的持久性根本不取决于
//! 进程里的状态，只取决于那个文件。这正是任务要求证明的那件事，所以它不许用
//! 「再发一次 GET」来搪塞。
//!
//! 形状照抄 `tests/rename_route.rs` 的 `call`：裸 HTTP/1.1，一条连接一次请求。
//! 「一行都没写」的判据一律是**文件字节数**，不是「列表里没有」—— 列表可能因为
//! 过滤条件而看不见某一行，而字节数不会撒谎。

mod common;

use std::fs;

use common::{entries, Fixture};
use serde_json::{json, Value};

#[test]
fn the_two_spellings_of_one_windows_workspace_are_one_project() {
    // 真机上踩到的：服务端自己会写出两种写法（有的会话行带扩展长度前缀、有的不带），
    // 而记忆的读路径原本是逐字节比较 workspace，于是同一条项目记忆因为调用方换了
    // 一种写法就查不到 —— 那不是「没有记忆」，是「查错了」。
    let fixture = Fixture::start("agent-memory-route", "spellings", "memory-route-test");
    // 两种写法都用百分号编码进查询串：带前缀的那种含反斜杠与问号，裸放会截断 URL。
    let plain = "E%3A%2Fwork%2Falpha";
    let prefixed = "%5C%5C%3F%5CE%3A%5Cwork%5Calpha";
    let (status, body) = fixture.remember("project", "E:/work/alpha", "写了一次");
    assert_eq!(status, 201, "{body}");

    let (list_status, list) = fixture.list(&format!("scope=project&workspace={prefixed}"));
    assert_eq!(list_status, 200, "{list}");
    assert_eq!(entries(&list).len(), 1, "另一种写法必须查到同一条: {list}");

    let (plain_status, plain_body) = fixture.list(&format!("scope=project&workspace={plain}"));
    assert_eq!(plain_status, 200, "{plain_body}");
    assert_eq!(entries(&plain_body).len(), 1, "{plain_body}");
}

#[test]
fn a_remembered_entry_with_ttl_seconds_expires_and_bad_ttl_writes_nothing() {
    let fixture = Fixture::start("agent-memory-route", "ttl", "memory-route-test");
    let (status, body) = fixture.call(
        "POST",
        "/api/memory",
        Some(&json!({"scope": "global", "text": "temporary freeze", "ttlSeconds": 1})),
    );
    assert_eq!(status, 201, "{body}");
    let stored: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(
        stored["expiresAt"].as_i64().expect("expiresAt") - stored["ts"].as_i64().expect("ts"),
        1_000,
        "{body}"
    );
    assert_eq!(fixture.store_lines(), 1);

    let (status, body) = fixture.call(
        "POST",
        "/api/memory",
        Some(&json!({"scope": "global", "text": "bad ttl", "ttlSeconds": 0})),
    );
    assert_eq!(status, 422, "{body}");
    assert_eq!(fixture.store_lines(), 1, "rejected ttl must append nothing");

    std::thread::sleep(std::time::Duration::from_millis(1_100));
    let (status, body) = fixture.list("scope=global");
    assert_eq!(status, 200, "{body}");
    assert!(entries(&body).is_empty(), "{body}");
}

#[test]
fn memory_history_separates_current_expired_and_corrected_records() {
    let fixture = Fixture::start("agent-memory-route", "history", "memory-route-test");
    let (status, body) = fixture.remember("global", "", "the build uses MSVC");
    assert_eq!(status, 201, "{body}");
    let first: Value = serde_json::from_str(&body).expect("json");
    let first_id = first["id"].as_str().expect("id").to_string();
    let (status, body) = fixture.remember("global", "", "the build uses GNU");
    assert_eq!(status, 201, "{body}");
    let (status, body) = fixture.call(
        "POST",
        "/api/memory",
        Some(&json!({"scope": "global", "text": "one minute note", "ttlSeconds": 60})),
    );
    assert_eq!(status, 201, "{body}");

    let (status, body) = fixture.call("GET", "/api/memory/history?scope=global", None);
    assert_eq!(status, 200, "{body}");
    let review: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(
        review["current"].as_array().expect("current").len(),
        2,
        "{body}"
    );
    let history = review["history"].as_array().expect("history");
    assert!(
        history
            .iter()
            .any(|record| record["entry"]["id"] == first_id.as_str()
                && record["state"] == "corrected"
                && record["supersededBy"] != Value::Null),
        "{body}"
    );
}

#[test]
fn repeating_a_live_text_is_an_upsert_without_a_second_line() {
    let fixture = Fixture::start("agent-memory-route", "dedup", "memory-route-test");
    let (status, body) = fixture.remember("global", "", "the build uses MSVC");
    assert_eq!(status, 201, "{body}");
    let first: Value = serde_json::from_str(&body).expect("json");
    let first_id = first["id"].as_str().expect("id").to_string();
    let first_seq = first["seq"].as_u64().expect("seq");

    let (status, body) = fixture.remember("global", "", "  the build uses MSVC  ");
    assert_eq!(status, 201, "{body}");
    let second: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(second["id"], first_id, "{body}");
    assert_eq!(second["seq"], first_seq, "{body}");
    assert_eq!(
        fixture.store_lines(),
        1,
        "a duplicate remember must not append a second line"
    );

    let (status, body) = fixture.list("scope=global");
    assert_eq!(status, 200, "{body}");
    assert_eq!(entries(&body).len(), 1, "{body}");
}

#[test]
fn a_near_duplicate_replaces_the_old_row_and_names_it() {
    let fixture = Fixture::start("agent-memory-route", "supersede", "memory-route-test");
    let (status, body) = fixture.remember("global", "", "提交信息用中文。");
    assert_eq!(status, 201, "{body}");
    let first: Value = serde_json::from_str(&body).expect("json");
    let first_id = first["id"].as_str().expect("id").to_string();

    let (status, body) = fixture.remember("global", "", "提交信息用中文，不要英文。");
    assert_eq!(status, 201, "{body}");
    let second: Value = serde_json::from_str(&body).expect("json");
    assert_ne!(second["id"], first_id, "{body}");
    assert_eq!(second["supersedes"], first_id, "{body}");
    // New entry first, forget row second: three lines, still append-only.
    assert_eq!(fixture.store_lines(), 3, "{body}");

    let (status, body) = fixture.list("scope=global");
    assert_eq!(status, 200, "{body}");
    let rows = entries(&body);
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["id"], second["id"]);
    assert_eq!(rows[0]["supersedes"], first_id);
}

#[test]
fn a_stored_entry_comes_back_and_the_answer_names_the_file() {
    let fixture = Fixture::start("agent-memory-route", "round-trip", "memory-route-test");
    let (status, body) = fixture.remember("global", "", "先读 AGENTS.md 再改文件");
    assert_eq!(status, 201, "{body}");
    let stored: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(stored["seq"], 1, "{body}");
    assert_eq!(stored["scope"], "global");
    // global 作用域没有工作区：空串，不是缺席，也不是随便一个 workspace。
    assert_eq!(stored["workspace"], "");
    let id = stored["id"].as_str().expect("id").to_string();

    let (status, body) = fixture.list("scope=global");
    assert_eq!(status, 200, "{body}");
    let rows = entries(&body);
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["id"], id);
    assert_eq!(rows[0]["text"], "先读 AGENTS.md 再改文件");
    // 答案里带路径：操作者不该靠猜这份记忆存在哪儿。
    assert!(body.contains("memory.jsonl"), "{body}");
}

#[test]
fn a_forgotten_entry_is_gone_and_the_forget_is_its_own_row() {
    let fixture = Fixture::start("agent-memory-route", "forget", "memory-route-test");
    let (status, body) = fixture.remember("global", "", "这条待会儿要忘掉");
    assert_eq!(status, 201, "{body}");
    let stored: Value = serde_json::from_str(&body).expect("json");
    let id = stored["id"].as_str().expect("id").to_string();
    assert_eq!(fixture.store_lines(), 1);

    let (status, body) = fixture.call("POST", "/api/memory/forget", Some(&json!({ "id": id })));
    assert_eq!(status, 200, "{body}");
    let receipt: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(receipt["forget"], id);
    // 忘记是**追加**：两行都在，第二行才是否认。只追加是这份存储唯一的写方式。
    assert_eq!(fixture.store_lines(), 2, "forget must append, not rewrite");

    let (status, body) = fixture.list("scope=global");
    assert_eq!(status, 200, "{body}");
    assert!(entries(&body).is_empty(), "{body}");
}

#[test]
fn forgetting_an_unknown_id_is_404_and_appends_no_line() {
    let fixture = Fixture::start("agent-memory-route", "unknown", "memory-route-test");
    let (status, body) = fixture.remember("global", "", "留下的那条");
    assert_eq!(status, 201, "{body}");
    let before_bytes = fixture.store_bytes();
    assert_eq!(fixture.store_lines(), 1);

    let (status, body) = fixture.call(
        "POST",
        "/api/memory/forget",
        Some(&json!({ "id": "deadbeefdeadbeefdeadbeefdeadbeef" })),
    );
    assert_eq!(status, 404, "{body}");
    assert_eq!(fixture.store_lines(), 1, "{body}");
    assert_eq!(
        fixture.store_bytes(),
        before_bytes,
        "a refused forget must not append a single byte"
    );
}

#[test]
fn a_blank_text_is_422_and_appends_no_line() {
    let fixture = Fixture::start("agent-memory-route", "blank", "memory-route-test");
    for text in ["", "   ", "\t\n "] {
        let (status, body) = fixture.remember("global", "", text);
        assert_eq!(status, 422, "text {text:?} -> {body}");
    }
    // 一条都没写：文件根本还不该存在。「先写再校验」会让被拒绝的请求留下证据。
    assert_eq!(fixture.store_bytes(), Vec::<u8>::new());
}

#[test]
fn a_project_entry_without_a_workspace_is_422() {
    let fixture = Fixture::start("agent-memory-route", "project-blank", "memory-route-test");
    let (status, body) = fixture.remember("project", "", "项目里的经验");
    assert_eq!(status, 422, "{body}");
    let (status, body) = fixture.remember("project", "   ", "项目里的经验");
    assert_eq!(status, 422, "{body}");
    assert_eq!(fixture.store_bytes(), Vec::<u8>::new());

    // 反过来，project 带上工作区就是一个正常条目，并且按工作区过滤。
    let (status, body) = fixture.remember("project", "C:/ws/one", "one 的教训");
    assert_eq!(status, 201, "{body}");
    let (status, body) = fixture.remember("project", "C:/ws/two", "two 的教训");
    assert_eq!(status, 201, "{body}");
    let (status, body) = fixture.list("scope=project&workspace=C:/ws/one");
    assert_eq!(status, 200, "{body}");
    let rows = entries(&body);
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["text"], "one 的教训");
}

#[test]
fn compact_previews_then_appends_only_forget_rows() {
    let fixture = Fixture::start("agent-memory-route", "compact", "memory-route-test");
    let file = fixture.memory_path();
    fs::create_dir_all(file.parent().expect("parent")).expect("memory dir");
    // Seed a historical duplicate directly: `remember` would have collapsed it,
    // so this is exactly the state compact exists for.
    fs::write(
        &file,
        concat!(
            r#"{"v":1,"seq":1,"id":"old","ts":1,"scope":"global","workspace":"","text":"报告固定四段"}"#,
            "\n",
            r#"{"v":1,"seq":2,"id":"new","ts":2,"scope":"global","workspace":"","text":"报告固定四段"}"#,
            "\n"
        ),
    )
    .expect("seed memory");
    let before = fixture.store_bytes();

    let (status, body) = fixture.compact("global", "", true);
    assert_eq!(status, 200, "{body}");
    let preview: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(preview["dryRun"], true, "{body}");
    assert_eq!(preview["considered"], 2, "{body}");
    assert_eq!(preview["kept"], 1, "{body}");
    assert_eq!(preview["forgotten"][0]["seq"], 1, "{body}");
    assert_eq!(preview["forgotten"][0]["keptSeq"], 2, "{body}");
    assert_eq!(fixture.store_bytes(), before, "a dry run must not write");

    let (status, body) = fixture.compact("global", "", false);
    assert_eq!(status, 200, "{body}");
    let applied: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(applied["dryRun"], false, "{body}");
    assert_eq!(fixture.store_lines(), 3, "one append-only forget row");

    let (status, body) = fixture.list("scope=global");
    assert_eq!(status, 200, "{body}");
    let rows = entries(&body);
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["id"], "new", "{body}");
}

#[test]
fn compact_rejects_a_project_without_a_workspace_and_writes_nothing() {
    let fixture = Fixture::start("agent-memory-route", "compact-project", "memory-route-test");
    let (status, body) = fixture.remember("global", "", "one");
    assert_eq!(status, 201, "{body}");
    let before = fixture.store_bytes();

    let (status, body) = fixture.compact("project", "", true);
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        fixture.store_bytes(),
        before,
        "a refused compact must not append a byte"
    );
}

#[test]
fn two_entries_survive_a_restart() {
    let fixture = Fixture::start("agent-memory-route", "restart", "memory-route-test");
    let (status, body) = fixture.remember("global", "", "第一条：只追加");
    assert_eq!(status, 201, "{body}");
    let (status, body) = fixture.remember("global", "", "第二条：空列表也必须可信");
    assert_eq!(status, 201, "{body}");
    assert_eq!(fixture.store_lines(), 2);

    // 「重启」：进程里什么都不留，只剩这个文件。seq 稠密、从 1 开始，是它能被重新
    // 折出来的前提 —— 跳号就是损坏，而不是「少了一条」。
    let reopened = fs::read_to_string(fixture.store_path()).expect("store file");
    let lines: Vec<&str> = reopened.lines().collect();
    assert_eq!(lines.len(), 2, "{reopened}");
    for (index, line) in lines.iter().enumerate() {
        let row: Value = serde_json::from_str(line).expect("json line");
        assert_eq!(row["v"], 1, "{line}");
        assert_eq!(row["seq"], index as u64 + 1, "{line}");
        assert!(row["ts"].as_i64().unwrap_or(0) > 0, "{line}");
    }

    // 一个全新的服务器，同一个数据目录：它读的是盘，不是上一条连接的记忆。
    let restarted = Fixture::start_at(&fixture.data_dir, "restart-again");
    let (status, body) = restarted.list("scope=global");
    assert_eq!(status, 200, "{body}");
    let texts: Vec<String> = entries(&body)
        .iter()
        .map(|row| row["text"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        texts,
        vec![
            "第一条：只追加".to_string(),
            "第二条：空列表也必须可信".to_string()
        ],
        "{body}"
    );
}

#[test]
fn purge_previews_then_physically_removes_forgotten_rows() {
    let fixture = Fixture::start("agent-memory-route", "purge", "memory-route-test");
    let (status, body) = fixture.remember("global", "", "keep this preference");
    assert_eq!(status, 201, "{body}");
    let (status, body) = fixture.remember("global", "", "erase this secret");
    assert_eq!(status, 201, "{body}");
    let gone: Value = serde_json::from_str(&body).expect("json");
    let gone_id = gone["id"].as_str().expect("id").to_string();
    let (status, body) = fixture.call("POST", "/api/memory/forget", Some(&json!({"id": gone_id})));
    assert_eq!(status, 200, "{body}");
    assert_eq!(fixture.store_lines(), 3);

    let (status, body) = fixture.call(
        "POST",
        "/api/memory/purge",
        Some(&json!({"scope": "global", "dryRun": true})),
    );
    assert_eq!(status, 200, "{body}");
    let preview: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(preview["dryRun"], true, "{body}");
    assert_eq!(preview["removed"], 1, "{body}");
    assert_eq!(preview["rowsRemoved"], 2, "{body}");
    assert_eq!(preview["kept"], 1, "{body}");
    assert_eq!(fixture.store_lines(), 3, "dry run must write nothing");

    let (status, body) = fixture.call(
        "POST",
        "/api/memory/purge",
        Some(&json!({"scope": "global", "dryRun": false})),
    );
    assert_eq!(status, 200, "{body}");
    let applied: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(applied["dryRun"], false, "{body}");
    assert_eq!(applied["removed"], 1, "{body}");
    assert_eq!(applied["rowsRemoved"], 2, "{body}");
    assert_eq!(fixture.store_lines(), 1);
    let raw = fs::read_to_string(fixture.store_path()).expect("store");
    assert!(!raw.contains("erase this secret"), "{raw}");
    assert!(raw.contains("keep this preference"), "{raw}");

    let (status, body) = fixture.list("scope=global");
    assert_eq!(status, 200, "{body}");
    assert_eq!(entries(&body).len(), 1, "{body}");
    let (status, body) = fixture.call("GET", "/api/memory/history?scope=global", None);
    assert_eq!(status, 200, "{body}");
    let review: Value = serde_json::from_str(&body).expect("json");
    assert!(
        review["history"].as_array().expect("history").is_empty(),
        "{body}"
    );
}

#[test]
fn session_scope_uses_the_workspace_field_as_the_session_id() {
    let fixture = Fixture::start("agent-memory-route", "session", "memory-route-test");
    let (status, body) = fixture.remember("session", "sess-a", "scratch note for a");
    assert_eq!(status, 201, "{body}");
    let (status, body) = fixture.list("scope=session&workspace=sess-a");
    assert_eq!(status, 200, "{body}");
    assert_eq!(entries(&body).len(), 1, "{body}");
    let (status, body) = fixture.list("scope=session&workspace=sess-b");
    assert_eq!(status, 200, "{body}");
    assert!(entries(&body).is_empty(), "{body}");
    let (status, body) = fixture.list("scope=global");
    assert_eq!(status, 200, "{body}");
    assert!(entries(&body).is_empty(), "{body}");

    let (status, body) = fixture.call(
        "GET",
        "/api/memory/history?scope=session&workspace=sess-a",
        None,
    );
    assert_eq!(status, 200, "{body}");
    let review: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(
        review["current"].as_array().expect("current").len(),
        1,
        "{body}"
    );

    let (status, body) = fixture.list("scope=session");
    assert_eq!(status, 422, "{body}");
    assert!(body.contains("session id"), "{body}");
    let (status, body) = fixture.call(
        "POST",
        "/api/memory",
        Some(&json!({"scope": "session", "workspace": " ", "text": "no session"})),
    );
    assert_eq!(status, 422, "{body}");
}

#[test]
fn a_remembered_todo_keeps_its_kind_and_an_unknown_kind_is_422() {
    let fixture = Fixture::start("agent-memory-route", "kind", "memory-route-test");
    let (status, body) = fixture.call(
        "POST",
        "/api/memory",
        Some(&json!({"scope": "global", "text": "把迁移文档补完", "kind": "todo"})),
    );
    assert_eq!(status, 201, "{body}");
    let todo: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(todo["kind"], "todo", "{body}");

    let (status, body) = fixture.remember("global", "", "ordinary fact");
    assert_eq!(status, 201, "{body}");
    let fact: Value = serde_json::from_str(&body).expect("json");
    assert!(fact.get("kind").is_none(), "{body}");

    let (status, body) = fixture.list("scope=global");
    assert_eq!(status, 200, "{body}");
    let listed: Value = serde_json::from_str(&body).expect("json");
    let entries = listed["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 2, "{body}");
    assert_eq!(entries[0]["kind"], "todo", "{body}");
    assert!(entries[1].get("kind").is_none(), "{body}");

    let lines_before = fixture.store_lines();
    let (status, body) = fixture.call(
        "POST",
        "/api/memory",
        Some(&json!({"scope": "global", "text": "bad kind", "kind": "later"})),
    );
    assert_eq!(status, 422, "{body}");
    assert_eq!(
        fixture.store_lines(),
        lines_before,
        "a rejected kind writes nothing"
    );
}

#[test]
fn memory_explain_ranks_matches_with_terms_and_reasons() {
    let fixture = Fixture::start("agent-memory-route", "explain", "memory-route-test");
    let (status, body) = fixture.remember("global", "", "the build uses MSVC");
    assert_eq!(status, 201, "{body}");
    let (status, body) = fixture.remember("global", "", "deploy on Fridays is forbidden");
    assert_eq!(status, 201, "{body}");

    let (status, body) = fixture.call(
        "GET",
        "/api/memory/explain?scope=global&query=MSVC%20build",
        None,
    );
    assert_eq!(status, 200, "{body}");
    let explain: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(explain["order"], "relevance", "{body}");
    assert_eq!(explain["query"], "MSVC build", "{body}");
    assert_eq!(explain["scope"], "global", "{body}");
    let items = explain["entries"].as_array().expect("entries");
    assert_eq!(items.len(), 2, "{body}");
    assert_eq!(items[0]["entry"]["text"], "the build uses MSVC", "{body}");
    assert_eq!(items[0]["rank"], 1, "{body}");
    assert!(items[0]["score"].as_u64().expect("score") > 0, "{body}");
    let matched: Vec<&str> = items[0]["matchedTerms"]
        .as_array()
        .expect("matchedTerms")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(matched, vec!["build", "msvc"], "{body}");
    let reasons = items[0]["reasons"].as_array().expect("reasons");
    assert!(reasons.contains(&json!("current")), "{body}");
    assert!(reasons.contains(&json!("scope")), "{body}");
    assert!(reasons.contains(&json!("query-match")), "{body}");

    assert_eq!(
        items[1]["entry"]["text"], "deploy on Fridays is forbidden",
        "{body}"
    );
    assert_eq!(items[1]["rank"], 2, "{body}");
    assert_eq!(items[1]["score"], 0, "{body}");
    assert!(
        items[1]["matchedTerms"]
            .as_array()
            .expect("terms")
            .is_empty(),
        "{body}"
    );
    assert!(
        items[1]["reasons"]
            .as_array()
            .expect("reasons")
            .contains(&json!("no-query-match")),
        "{body}"
    );

    // No query: newest first, and every reason says so instead of claiming a match.
    let (status, body) = fixture.call("GET", "/api/memory/explain?scope=global", None);
    assert_eq!(status, 200, "{body}");
    let plain: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(plain["order"], "newest-first", "{body}");
    let ordered = plain["entries"].as_array().expect("entries");
    assert_eq!(
        ordered[0]["entry"]["text"], "deploy on Fridays is forbidden",
        "{body}"
    );
    assert_eq!(ordered[0]["rank"], 1, "{body}");
    assert!(
        ordered[0]["reasons"]
            .as_array()
            .expect("reasons")
            .contains(&json!("newest-first")),
        "{body}"
    );
}
