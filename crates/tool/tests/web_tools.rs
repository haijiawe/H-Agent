//! Behaviour of the two network tools against a real loopback server.
//!
//! The point is not that HTML is stripped — the unit tests in `h-agent-net` cover
//! that — but that the tool builds a request a server answers, reports a
//! non-success as data, and turns a broken search endpoint into a code the
//! model can act on instead of a panic or a lie.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use h_agent_tool::builtin::web_auth::{
    save_profile, BrowserCookie, WebAuthProfile, CODE_AUTH_UNAVAILABLE,
};
use h_agent_tool::{
    Call, CandidateRankContext, PageQualityContext, ResearchJudge, ResearchPlanContext,
    ResearchPlanner, ResearchTool, SearchConfig, Tool, WebFetchTool, WebSearchTool,
    CODE_RENDER_FAILED, WEB_CODE_BAD_CONTENT,
};
use serde_json::json;

fn serve<F>(responses: usize, handler: F) -> String
where
    F: Fn(usize, &str) -> Vec<u8> + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("addr");
    let handler = Arc::new(handler);
    thread::spawn(move || {
        for index in 0..responses {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let head = read_head(&mut stream);
            let bytes = handler(index, &head);
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });
    format!("http://{address}")
}

fn read_head(stream: &mut TcpStream) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                head.push(byte[0]);
                if head.ends_with(b"\r\n\r\n") {
                    // Drain a JSON body so the client is not blocked writing it.
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(50)));
                    let mut sink = Vec::new();
                    let _ = stream.read_to_end(&mut sink);
                    break;
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&head).into_owned()
}

fn response(status: &str, headers: &[(&str, &str)], body: &str) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status}\r\n");
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    out.push_str(body);
    out.into_bytes()
}

fn client() -> Arc<h_agent_net::Client> {
    Arc::new(h_agent_net::Client::new(h_agent_net::ClientOptions::default()).expect("client"))
}

fn call(name: &str, args: serde_json::Value) -> Call {
    Call::new("c1", name, args, ".")
}

#[test]
fn fetch_turns_a_page_into_text_and_reports_the_status() {
    let base = serve(1, |_, _| {
        response(
            "200 OK",
            &[("Content-Type", "text/html; charset=utf-8")],
            "<html><head><title>t</title><style>p{}</style></head>\
             <body><h1>Heading</h1><p>first&amp;second</p><script>x()</script></body></html>",
        )
    });
    let tool = WebFetchTool::new(h_agent_tool::DefaultLimits, client());
    let result = tool.call(call("web_fetch", json!({ "url": base })));
    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.starts_with("200 "), "{}", result.output);
    assert!(result.output.contains("Heading"), "{}", result.output);
    assert!(result.output.contains("first&second"), "{}", result.output);
    assert!(!result.output.contains("x()"), "the script must be dropped");
    assert_eq!(result.meta.get("status"), Some(&json!(200)));
}

#[test]
fn fetch_sends_optional_headers_and_rejects_host_override() {
    let base = serve(1, move |_, head| {
        assert!(
            head.contains("cookie: session=abc") || head.contains("Cookie: session=abc"),
            "{head}"
        );
        assert!(
            head.contains("Authorization: Bearer secret")
                || head.contains("authorization: Bearer secret"),
            "{head}"
        );
        response("200 OK", &[("Content-Type", "text/plain")], "private page")
    });
    let tool = WebFetchTool::new(h_agent_tool::DefaultLimits, client());
    let result = tool.call(call(
        "web_fetch",
        json!({"url": base, "headers": {"Cookie": "session=abc", "Authorization": "Bearer secret"}}),
    ));
    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("private page"));

    for headers in [
        json!({"Host": "evil.example"}),
        json!({"Content-Length": "10"}),
        json!({"X-Test": "bad\nvalue"}),
        json!({"bad name": "x"}),
    ] {
        let rejected = tool.call(call(
            "web_fetch",
            json!({"url": "http://127.0.0.1:1/never", "headers": headers}),
        ));
        assert!(rejected.is_error, "{headers}");
        assert_eq!(rejected.code, h_agent_tool::ERR_BAD_ARGS, "{headers}");
    }
}

#[test]
fn fetch_uses_saved_browser_login_profile_cookies() {
    let dir = std::env::temp_dir().join(format!(
        "h-agent-web-tools-auth-{}-{}",
        std::process::id(),
        h_agent_core::now_millis()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    save_profile(
        &dir,
        &WebAuthProfile {
            version: 1,
            name: "work".into(),
            saved_at: 1,
            source_url: "http://127.0.0.1/login".into(),
            cookies: vec![
                BrowserCookie {
                    name: "session".into(),
                    value: "secret".into(),
                    domain: "127.0.0.1".into(),
                    path: "/".into(),
                    secure: false,
                    http_only: true,
                    expires: None,
                    same_site: None,
                },
                BrowserCookie {
                    name: "other".into(),
                    value: "skip-me".into(),
                    domain: "elsewhere.example.com".into(),
                    path: "/".into(),
                    secure: false,
                    http_only: false,
                    expires: None,
                    same_site: None,
                },
            ],
        },
    )
    .unwrap();
    let base = serve(1, |_, head| {
        let lower = head.to_ascii_lowercase();
        assert!(lower.contains("cookie: session=secret"), "{head}");
        assert!(
            !lower.contains("skip-me"),
            "unrelated cookie leaked: {head}"
        );
        response("200 OK", &[("Content-Type", "text/plain")], "private page")
    });
    let tool = WebFetchTool::new(h_agent_tool::DefaultLimits, client()).with_auth_dir(dir.clone());
    let result = tool.call(call(
        "web_fetch",
        json!({"url": format!("{base}/private"), "auth": "work"}),
    ));
    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("private page"), "{}", result.output);
    assert_eq!(result.meta.get("auth"), Some(&json!("work")));
    assert!(!result.output.contains("secret"), "cookie value leaked");

    let conflict = tool.call(call(
        "web_fetch",
        json!({
            "url": "http://127.0.0.1:1/never",
            "auth": "work",
            "headers": {"Cookie": "a=b"}
        }),
    ));
    assert!(conflict.is_error);
    assert_eq!(conflict.code, h_agent_tool::ERR_BAD_ARGS);

    for missing in ["missing", "../escape"] {
        let result = tool.call(call(
            "web_fetch",
            json!({"url": "http://127.0.0.1:1/never", "auth": missing}),
        ));
        assert!(result.is_error, "{missing}");
        assert_eq!(result.code, CODE_AUTH_UNAVAILABLE, "{}", result.output);
    }
    let bare = WebFetchTool::new(h_agent_tool::DefaultLimits, client());
    let result = bare.call(call(
        "web_fetch",
        json!({"url": "http://127.0.0.1:1/never", "auth": "work"}),
    ));
    assert!(result.is_error);
    assert_eq!(result.code, CODE_AUTH_UNAVAILABLE);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn research_sends_profile_cookies_only_on_page_fetches() {
    let dir = std::env::temp_dir().join(format!(
        "h-agent-web-tools-research-auth-{}-{}",
        std::process::id(),
        h_agent_core::now_millis()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    save_profile(
        &dir,
        &WebAuthProfile {
            version: 1,
            name: "work".into(),
            saved_at: 1,
            source_url: "http://127.0.0.1/login".into(),
            cookies: vec![BrowserCookie {
                name: "session".into(),
                value: "secret".into(),
                domain: "127.0.0.1".into(),
                path: "/".into(),
                secure: false,
                http_only: true,
                expires: None,
                same_site: None,
            }],
        },
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let origin = base.clone();
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let head = read_head(&mut stream);
            let lower = head.to_ascii_lowercase();
            let bytes = if head.starts_with("POST /search ") {
                assert!(
                    !lower.contains("cookie:"),
                    "search request must not carry profile cookies: {head}"
                );
                let results = format!(
                    r#"{{"results":[{{"title":"Private Doc","url":"{origin}/private"}}]}}"#
                );
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Connection", "close"),
                    ],
                    &results,
                )
            } else {
                assert!(lower.contains("cookie: session=secret"), "{head}");
                let body = "Substantive paragraph about the private topic. ".repeat(20);
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "text/html; charset=utf-8"),
                        ("Connection", "close"),
                    ],
                    &format!("<html><body><article><p>{body}</p></article></body></html>"),
                )
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });
    let tool = research(&base, "").with_auth_dir(dir.clone());
    let result = tool.call(call(
        "research",
        json!({"query": "private", "rounds": 1, "maxSources": 1, "auth": "work"}),
    ));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("Private Doc"), "{}", result.output);
    assert_eq!(result.meta.get("auth"), Some(&json!("work")));
    assert!(!result.output.contains("secret"), "cookie value leaked");

    let conflict = tool.call(call(
        "research",
        json!({"query": "x", "auth": "work", "headers": {"Cookie": "a=b"}}),
    ));
    assert!(conflict.is_error);
    assert_eq!(conflict.code, h_agent_tool::ERR_BAD_ARGS);
    let missing = tool.call(call("research", json!({"query": "x", "auth": "missing"})));
    assert!(missing.is_error);
    assert_eq!(missing.code, CODE_AUTH_UNAVAILABLE);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fetch_returns_a_non_success_status_as_data() {
    let base = serve(1, |_, _| {
        response("404 Not Found", &[("Content-Type", "text/plain")], "gone")
    });
    let tool = WebFetchTool::new(h_agent_tool::DefaultLimits, client());
    let result = tool.call(call("web_fetch", json!({ "url": base })));
    // A missing page is a fact about the page, not a broken tool.
    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.starts_with("404 "), "{}", result.output);
    assert!(result.output.contains("gone"));
}

#[test]
fn fetch_refuses_a_url_that_is_not_http() {
    let tool = WebFetchTool::new(h_agent_tool::DefaultLimits, client());
    let result = tool.call(call("web_fetch", json!({ "url": "file:///etc/passwd" })));
    assert!(result.is_error);
    assert_eq!(result.code, h_agent_tool::ERR_BAD_ARGS);
}

#[test]
fn duckduckgo_search_reads_redirect_links_and_snippets() {
    let base = serve(1, |_, head| {
        assert!(head.starts_with("GET "), "got {head}");
        assert!(
            head.contains("q=rust%20async"),
            "the query must be percent-encoded: {head}"
        );
        response(
            "200 OK",
            &[("Content-Type", "text/html; charset=utf-8")],
            "<html><body>\
             <a rel=\"nofollow\" class=\"result__a\" \
                href=\"//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa&amp;rut=x\">\
                A &amp; B</a>\
             <a class=\"result__snippet\" href=\"https://example.com/a\">\
                Snippet <b>one</b></a>\
             <a class=\"result__a\" href=\"https://example.com/b\">B</a>\
             </body></html>",
        )
    });
    let tool = WebSearchTool::new(
        h_agent_tool::DefaultLimits,
        client(),
        SearchConfig {
            kind: h_agent_tool::SearchKind::DuckDuckGo,
            endpoint: format!("{base}/html/"),
            key: String::new(),
            fallbacks: Vec::new(),
        },
    );
    let result = tool.call(call(
        "web_search",
        json!({ "query": "rust async", "count": 1 }),
    ));
    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("A & B"), "{}", result.output);
    assert!(
        result.output.contains("https://example.com/a"),
        "the uddg redirect must be unwrapped: {}",
        result.output
    );
    assert!(result.output.contains("Snippet one"), "{}", result.output);
    assert!(
        !result.output.contains("example.com/b"),
        "count must clamp the page's extra hits: {}",
        result.output
    );
    assert_eq!(result.meta.get("count"), Some(&json!(1)));
}

#[test]
fn search_parses_bings_wrapped_result_links() {
    let base = serve(1, |_, head| {
        assert!(head.starts_with("GET "), "got {head}");
        assert!(
            head.contains("q=rust%20async"),
            "the query must be percent-encoded: {head}"
        );
        response(
            "200 OK",
            &[("Content-Type", "text/html; charset=utf-8")],
            "<html><body>\
             <li class=\"b_algo\"><h2><a href=\"https://www.bing.com/ck/a?!&amp;&amp;p=1&amp;u=a1aHR0cHM6Ly9leGFtcGxlLmNvbS9h&amp;ntb=1\">\
                A &amp; B</a></h2><p>Snippet <b>one</b>.</p></li>\
             <li class=\"b_algo\"><h2><a href=\"https://example.com/b\">B</a></h2>\
                <p>Snippet two.</p></li>\
             </body></html>",
        )
    });
    let tool = WebSearchTool::new(
        h_agent_tool::DefaultLimits,
        client(),
        SearchConfig {
            kind: h_agent_tool::SearchKind::Bing,
            endpoint: format!("{base}/search"),
            key: String::new(),
            fallbacks: Vec::new(),
        },
    );
    let result = tool.call(call(
        "web_search",
        json!({ "query": "rust async", "count": 1 }),
    ));
    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("A & B"), "{}", result.output);
    assert!(
        result.output.contains("https://example.com/a"),
        "the Bing redirect must be unwrapped: {}",
        result.output
    );
    assert!(result.output.contains("Snippet one"), "{}", result.output);
    assert!(
        !result.output.contains("example.com/b"),
        "count must clamp the page's extra hits: {}",
        result.output
    );
}

#[test]
fn search_parses_a_results_list_and_sends_the_key() {
    let base = serve(1, |_, head| {
        assert!(
            head.to_ascii_lowercase()
                .contains("authorization: bearer k3y"),
            "the key must travel in a header, not the URL: {head}"
        );
        assert!(head.starts_with("POST "), "got {head}");
        response(
            "200 OK",
            &[("Content-Type", "application/json")],
            r#"{"results":[{"title":"A","url":"https://a.example","snippet":"aa"},
                           {"name":"B","link":"https://b.example","description":"bb"}]}"#,
        )
    });
    let tool = WebSearchTool::new(
        h_agent_tool::DefaultLimits,
        client(),
        SearchConfig {
            kind: h_agent_tool::SearchKind::Json,
            endpoint: format!("{base}/search"),
            key: "k3y".to_string(),
            fallbacks: Vec::new(),
        },
    );
    let result = tool.call(call("web_search", json!({ "query": "anything" })));
    assert!(!result.is_error, "{}", result.output);
    assert!(
        result.output.contains("https://a.example"),
        "{}",
        result.output
    );
    // The second hit uses the other field spellings; a parser that only knows
    // one shape silently returns half the answer.
    assert!(
        result.output.contains("https://b.example"),
        "{}",
        result.output
    );
    assert!(result.output.contains("bb"));
}

#[test]
fn search_reports_an_endpoint_that_is_not_json() {
    let base = serve(1, |_, _| {
        response(
            "200 OK",
            &[("Content-Type", "text/html")],
            "<html>nope</html>",
        )
    });
    let tool = WebSearchTool::new(
        h_agent_tool::DefaultLimits,
        client(),
        SearchConfig {
            kind: h_agent_tool::SearchKind::Json,
            endpoint: format!("{base}/search"),
            key: String::new(),
            fallbacks: Vec::new(),
        },
    );
    let result = tool.call(call("web_search", json!({ "query": "anything" })));
    assert!(result.is_error);
    assert_eq!(result.code, WEB_CODE_BAD_CONTENT);
    assert!(
        !result.output.is_empty(),
        "the model must see what came back"
    );
}

#[test]
fn search_turns_an_error_status_into_an_error_result() {
    let base = serve(1, |_, _| {
        response("429 Too Many Requests", &[], "slow down")
    });
    let tool = WebSearchTool::new(
        h_agent_tool::DefaultLimits,
        client(),
        SearchConfig {
            kind: h_agent_tool::SearchKind::Json,
            endpoint: format!("{base}/search"),
            key: String::new(),
            fallbacks: Vec::new(),
        },
    );
    let result = tool.call(call("web_search", json!({ "query": "anything" })));
    assert!(result.is_error);
    assert_eq!(result.code, "rate_limited");
    assert!(result.output.contains("429"), "{}", result.output);
}

// ------------------------------------------------------------------ research

fn research(base: &str, key: &str) -> ResearchTool {
    ResearchTool::new(
        h_agent_tool::DefaultLimits,
        client(),
        SearchConfig {
            kind: h_agent_tool::SearchKind::Json,
            endpoint: format!("{base}/search"),
            key: key.to_string(),
            fallbacks: Vec::new(),
        },
    )
}

#[test]
fn research_auth_headers_reach_page_fetch_and_quality_is_reported() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let origin = base.clone();
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let head = read_head(&mut stream);
            let bytes = if head.starts_with("POST /search ") {
                let results = format!(
                    r#"{{"results":[{{"title":"Private Doc","url":"{origin}/private"}}]}}"#
                );
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Connection", "close"),
                    ],
                    &results,
                )
            } else {
                assert!(
                    head.contains("cookie: session=abc") || head.contains("Cookie: session=abc"),
                    "page fetch must carry caller headers: {head}"
                );
                assert!(
                    head.contains("Authorization: Bearer token")
                        || head.contains("authorization: Bearer token"),
                    "page fetch must carry authorization: {head}"
                );
                let body = "Substantive paragraph about the private topic. ".repeat(20);
                response(
                    "200 OK",
                    &[("Content-Type", "text/html; charset=utf-8"), ("Connection", "close")],
                    &format!(
                        "<html><body><article><h1>Private</h1><p>{body}</p><p>{body}</p><p>{body}</p><time>2026-01-01</time></article></body></html>"
                    ),
                )
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });
    let tool = research(&base, "");
    let result = tool.call(call(
        "research",
        json!({
            "query": "private",
            "rounds": 1,
            "headers": {"Cookie": "session=abc", "Authorization": "Bearer token"}
        }),
    ));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("Private Doc"), "{}", result.output);
    assert!(result.output.contains("- Quality: "), "{}", result.output);
    assert!(
        result.output.contains("page-level heuristic"),
        "{}",
        result.output
    );

    let rejected = tool.call(call(
        "research",
        json!({"query": "private", "rounds": 1, "headers": {"Host": "evil.example"}}),
    ));
    assert!(rejected.is_error);
    assert_eq!(rejected.code, h_agent_tool::ERR_BAD_ARGS);
}

#[test]
fn research_searches_fetches_cites_and_marks_failures() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let origin = base.clone();
    let server = thread::spawn(move || {
        let mut searches = 0usize;
        for _ in 0..6 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let head = read_head(&mut stream);
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let bytes = if head.starts_with("POST /search ") {
                let results = if searches == 0 {
                    format!(
                        r#"{{"results":[{{"title":"Alpha One","url":"{origin}/a","snippet":"s"}},{{"title":"Gone","url":"{origin}/missing"}},{{"title":"Alpha Again","url":"{origin}/a#frag"}}]}}"#
                    )
                } else {
                    format!(
                        r#"{{"results":[{{"title":"Mirror of A","url":"{origin}/mirror"}},{{"title":"Beta Two","url":"{origin}/b"}}]}}"#
                    )
                };
                searches += 1;
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Connection", "close"),
                    ],
                    &results,
                )
            } else {
                match path.as_str() {
                    "/a" | "/mirror" => response(
                        "200 OK",
                        &[
                            ("Content-Type", "text/html; charset=utf-8"),
                            ("Connection", "close"),
                        ],
                        "<html><body><h1>Alpha Page</h1><p>the alpha fact</p></body></html>",
                    ),
                    "/b" => response(
                        "200 OK",
                        &[("Content-Type", "text/plain"), ("Connection", "close")],
                        "beta body unique",
                    ),
                    _ => response(
                        "404 Not Found",
                        &[("Content-Type", "text/plain"), ("Connection", "close")],
                        "gone",
                    ),
                }
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });

    let tool = research(&base, "");
    let result = tool.call(call(
        "research",
        json!({ "query": "alpha; beta", "rounds": 1 }),
    ));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    let out = result.output;

    assert!(out.contains("# Research report: alpha; beta"), "{out}");
    assert!(out.contains("## Query plan\n1. alpha\n2. beta\n"), "{out}");
    // The numbered sources are the two pages with content, one per query.
    assert!(out.contains("### [1] Alpha One"), "{out}");
    assert!(out.contains(&format!("- URL: {base}/a\n")), "{out}");
    assert!(out.contains("- Status: ok (HTTP 200)"), "{out}");
    assert!(out.contains("- Found via: alpha"), "{out}");
    assert!(
        out.contains("- Fetched: 20"),
        "the fetch time must be stamped: {out}"
    );
    assert!(out.contains("the alpha fact"), "{out}");
    assert!(out.contains("### [2] Beta Two"), "{out}");
    assert!(out.contains(&format!("- URL: {base}/b\n")), "{out}");
    assert!(out.contains("- Found via: beta"), "{out}");
    assert!(out.contains("beta body unique"), "{out}");
    // The 404 is listed as failed with its status, not summarized or numbered.
    assert!(
        out.contains(&format!(
            "## Failed sources\n- {base}/missing — HTTP 404 (found via \"alpha\")\n"
        )),
        "{out}"
    );
    assert!(!out.contains("### [3]"), "{out}");
    // The mirror served identical text: collapsed to a duplicate note.
    assert!(
        out.contains(&format!(
            "- {base}/mirror — same text as [1] (found via \"beta\")"
        )),
        "{out}"
    );
    assert_eq!(result.meta.get("count"), Some(&json!(2)));
    assert_eq!(result.meta.get("failed"), Some(&json!(1)));
}

#[test]
fn research_merges_fallback_search_backends_by_url() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let origin = format!("http://{}", listener.local_addr().expect("addr"));
    let server_origin = origin.clone();
    let server = thread::spawn(move || {
        for index in 0..4 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let head = read_head(&mut stream);
            let bytes = match index {
                0 => {
                    assert!(head.starts_with("POST /search "), "got {head}");
                    response(
                        "200 OK",
                        &[("Content-Type", "application/json")],
                        &format!(
                            r#"{{"results":[{{"title":"Primary A","url":"{server_origin}/x"}}]}}"#
                        ),
                    )
                }
                1 => {
                    assert!(head.starts_with("POST /search2 "), "got {head}");
                    assert!(
                        head.to_ascii_lowercase()
                            .contains("authorization: bearer k2"),
                        "fallback key must travel in its own header: {head}"
                    );
                    let body = json!({
                        "results": [
                            {"title": "A again", "url": format!("{server_origin}/x")},
                            {"title": "Fallback B", "url": format!("{server_origin}/y")}
                        ]
                    })
                    .to_string();
                    response("200 OK", &[("Content-Type", "application/json")], &body)
                }
                2 => {
                    assert!(head.starts_with("GET /x "), "got {head}");
                    response(
                        "200 OK",
                        &[("Content-Type", "text/plain")],
                        "alpha page body",
                    )
                }
                _ => {
                    assert!(head.starts_with("GET /y "), "got {head}");
                    response(
                        "200 OK",
                        &[("Content-Type", "text/plain")],
                        "beta page body",
                    )
                }
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });
    let tool = ResearchTool::new(
        h_agent_tool::DefaultLimits,
        client(),
        SearchConfig {
            kind: h_agent_tool::SearchKind::Json,
            endpoint: format!("{origin}/search"),
            key: "k1".to_string(),
            fallbacks: vec![h_agent_tool::SearchSource {
                kind: h_agent_tool::SearchKind::Json,
                endpoint: format!("{origin}/search2"),
                key: "k2".to_string(),
            }],
        },
    );
    let result = tool.call(call(
        "research",
        json!({ "query": "multi", "rounds": 1, "maxSources": 2 }),
    ));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    let out = result.output;
    assert!(out.contains("### [1] Primary A"), "{out}");
    assert!(out.contains("### [2] Fallback B"), "{out}");
    assert!(
        out.contains("- Search engines: json, json#2\n"),
        "the URL returned by both backends must name both: {out}"
    );
    assert!(
        out.contains("beta page body") && out.contains("- Search engines: json#2\n"),
        "the unique fallback hit comes from the second backend: {out}"
    );
    assert!(
        !out.contains("### [3]"),
        "the duplicate URL must be merged: {out}"
    );
    assert_eq!(result.meta.get("count"), Some(&json!(2)));
}

#[test]
fn research_reports_one_failed_fallback_without_losing_the_other_backend() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let origin = format!("http://{}", listener.local_addr().expect("addr"));
    let server_origin = origin.clone();
    let server = thread::spawn(move || {
        for index in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let head = read_head(&mut stream);
            let bytes = match index {
                0 => {
                    assert!(head.starts_with("POST /search "), "got {head}");
                    response(
                        "200 OK",
                        &[("Content-Type", "application/json")],
                        &format!(
                            r#"{{"results":[{{"title":"Primary A","url":"{server_origin}/x"}}]}}"#
                        ),
                    )
                }
                1 => {
                    assert!(head.starts_with("POST /search2 "), "got {head}");
                    response(
                        "500 Internal Server Error",
                        &[("Content-Type", "text/plain")],
                        "fallback down",
                    )
                }
                _ => {
                    assert!(head.starts_with("GET /x "), "got {head}");
                    response(
                        "200 OK",
                        &[("Content-Type", "text/plain")],
                        "alpha page body",
                    )
                }
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });
    let tool = ResearchTool::new(
        h_agent_tool::DefaultLimits,
        client(),
        SearchConfig {
            kind: h_agent_tool::SearchKind::Json,
            endpoint: format!("{origin}/search"),
            key: String::new(),
            fallbacks: vec![h_agent_tool::SearchSource {
                kind: h_agent_tool::SearchKind::Json,
                endpoint: format!("{origin}/search2"),
                key: String::new(),
            }],
        },
    );
    let result = tool.call(call("research", json!({ "query": "multi", "rounds": 1 })));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    let out = result.output;
    assert!(out.contains("### [1] Primary A"), "{out}");
    assert!(out.contains("## Search failures"), "{out}");
    assert!(out.contains("\"multi [json#2]\""), "{out}");
    assert!(out.contains("500"), "{out}");
}

#[test]
fn research_lists_same_site_links_without_following_them() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let origin = base.clone();
    let server = thread::spawn(move || {
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let head = read_head(&mut stream);
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let bytes = if head.starts_with("POST /search ") {
                let results = format!(
                    r#"{{"results":[{{"title":"Hub","url":"{origin}/hub"}},{{"title":"Other","url":"{origin}/other"}}]}}"#
                );
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Connection", "close"),
                    ],
                    &results,
                )
            } else {
                match path.as_str() {
                    "/hub" => response(
                        "200 OK",
                        &[
                            ("Content-Type", "text/html; charset=utf-8"),
                            ("Connection", "close"),
                        ],
                        "<html><body><p>hub body</p>\
                         <a href='/deep'>Deep Page</a>\
                         <a href='https://outside.example/x'>Outside</a>\
                         <a href='mailto:a@b.example'>Mail</a>\
                         <a href='/other#part'>Other page</a></body></html>",
                    ),
                    _ => response(
                        "200 OK",
                        &[("Content-Type", "text/plain"), ("Connection", "close")],
                        "other body text",
                    ),
                }
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });
    let tool = research(&base, "");
    let result = tool.call(call("research", json!({ "query": "links", "rounds": 1 })));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    let out = result.output;
    assert!(
        out.contains(&format!(
            "- More on this site (listed, not fetched):\n  - Deep Page — {base}/deep\n  - Other page — {base}/other\n"
        )),
        "{out}"
    );
    assert!(
        !out.contains("outside"),
        "the offsite link must be dropped: {out}"
    );
    assert!(!out.contains("mailto:"), "{out}");
    // Links are listed, not fetched: the report has exactly the two search hits.
    assert_eq!(result.meta.get("count"), Some(&json!(2)));
    assert_eq!(result.meta.get("links"), Some(&json!(2)));
    assert!(!out.contains("### [3]"), "{out}");
}

#[test]
fn research_reads_pdf_sources_and_marks_unreadable_ones() {
    const PAPER: &str = "%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >> endobj\n\
4 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> endobj\n\
5 0 obj << >> stream\n\
BT /F1 12 Tf 72 720 Td (Hello PDF) Tj ET\n\
endstream endobj\n\
trailer << /Root 1 0 R >>\n\
%%EOF\n";
    const SCAN: &str = "%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >> endobj\n\
trailer << /Root 1 0 R >>\n\
%%EOF\n";
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let origin = base.clone();
    let server = thread::spawn(move || {
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let head = read_head(&mut stream);
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let bytes = if head.starts_with("POST /search ") {
                let results = format!(
                    r#"{{"results":[{{"title":"Paper Title","url":"{origin}/paper.pdf"}},{{"title":"Scan","url":"{origin}/scan.pdf"}}]}}"#
                );
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Connection", "close"),
                    ],
                    &results,
                )
            } else {
                match path.as_str() {
                    "/paper.pdf" => response(
                        "200 OK",
                        &[("Content-Type", "application/pdf"), ("Connection", "close")],
                        PAPER,
                    ),
                    _ => response(
                        "200 OK",
                        &[
                            ("Content-Type", "application/octet-stream"),
                            ("Connection", "close"),
                        ],
                        SCAN,
                    ),
                }
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });

    let tool = research(&base, "");
    let result = tool.call(call("research", json!({ "query": "papers", "rounds": 1 })));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    let out = result.output;
    assert!(out.contains("### [1] Paper Title"), "{out}");
    assert!(out.contains(&format!("- URL: {base}/paper.pdf\n")), "{out}");
    assert!(out.contains("- Format: PDF (1 page)"), "{out}");
    assert!(out.contains("Hello PDF"), "{out}");
    // A scan has no text layer: failed with the reason, no excerpt, no number.
    assert!(
        out.contains(&format!(
            "## Failed sources\n- {base}/scan.pdf — PDF has no extractable text"
        )),
        "{out}"
    );
    assert!(
        out.contains("(found via \"papers\")"),
        "the failure keeps its query: {out}"
    );
    assert!(!out.contains("### [2]"), "{out}");
    assert_eq!(result.meta.get("count"), Some(&json!(1)));
    assert_eq!(result.meta.get("failed"), Some(&json!(1)));
}

#[test]
fn research_fails_only_when_every_search_fails() {
    let base = serve(1, |_, _| {
        response(
            "500 Internal Server Error",
            &[("Connection", "close")],
            "search is down",
        )
    });
    let tool = research(&base, "");
    let result = tool.call(call("research", json!({ "query": "anything" })));
    assert!(result.is_error, "{}", result.output);
    assert_eq!(result.code, h_agent_net::status_slug(500));
    assert!(result.output.contains("500"), "{}", result.output);
}

#[test]
fn research_reports_no_results_without_inventing_sources() {
    let base = serve(1, |_, _| {
        response(
            "200 OK",
            &[
                ("Content-Type", "application/json"),
                ("Connection", "close"),
            ],
            r#"{"results":[]}"#,
        )
    });
    let tool = research(&base, "");
    let result = tool.call(call("research", json!({ "query": "nothing matches" })));
    assert!(!result.is_error, "{}", result.output);
    assert!(
        result
            .output
            .contains("(none: no search result could be fetched)"),
        "{}",
        result.output
    );
    assert!(!result.output.contains("### ["), "{}", result.output);
    assert_eq!(result.meta.get("count"), Some(&json!(0)));
    assert_eq!(result.meta.get("failed"), Some(&json!(0)));
}

#[test]
fn research_runs_a_second_round_from_first_round_excerpts() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let origin = base.clone();
    let server = thread::spawn(move || {
        let mut searches = 0usize;
        for _ in 0..6 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let head = read_head(&mut stream);
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let bytes = if head.starts_with("POST /search ") {
                let results = if searches == 0 {
                    format!(r#"{{"results":[{{"title":"Tokio Guide","url":"{origin}/one"}}]}}"#)
                } else {
                    format!(
                        r#"{{"results":[{{"title":"Follow Up Two","url":"{origin}/two"}},{{"title":"Follow Up Three","url":"{origin}/three"}}]}}"#
                    )
                };
                searches += 1;
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Connection", "close"),
                    ],
                    &results,
                )
            } else {
                let body = match path.as_str() {
                    "/one" => "tokio executor runtime details",
                    "/two" => "second page text",
                    _ => "third page text",
                };
                response(
                    "200 OK",
                    &[("Content-Type", "text/plain"), ("Connection", "close")],
                    body,
                )
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });

    let tool = research(&base, "");
    let result = tool.call(call("research", json!({ "query": "rust async" })));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    let out = result.output;
    assert!(
        out.contains(
            "## Follow-up round\nQueries derived from first-round excerpts:\n- rust async tokio\n- rust async guide\n"
        ),
        "{out}"
    );
    assert!(out.contains("- Found via: rust async tokio\n"), "{out}");
    assert!(out.contains("### [1] Tokio Guide"), "{out}");
    assert!(out.contains("### [2] Follow Up Two"), "{out}");
    assert!(out.contains("### [3] Follow Up Three"), "{out}");
    assert_eq!(result.meta.get("count"), Some(&json!(3)));
    assert_eq!(result.meta.get("rounds"), Some(&json!(2)));
}

#[test]
fn research_refuses_an_empty_question() {
    let tool = research("http://127.0.0.1:9", "");
    let result = tool.call(call("research", json!({ "query": "  " })));
    assert!(result.is_error);
    assert_eq!(result.code, h_agent_tool::ERR_BAD_ARGS);
}

struct FixedPlanner {
    reply: std::result::Result<Vec<String>, String>,
    seen: Mutex<Vec<ResearchPlanContext>>,
}

impl FixedPlanner {
    fn new(reply: std::result::Result<Vec<String>, String>) -> Self {
        Self {
            reply,
            seen: Mutex::new(Vec::new()),
        }
    }
}

impl ResearchPlanner for FixedPlanner {
    fn follow_up_queries(
        &self,
        context: &ResearchPlanContext,
    ) -> std::result::Result<Vec<String>, String> {
        self.seen.lock().unwrap().push(context.clone());
        self.reply.clone()
    }
}

fn research_follow_up_server() -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let origin = base.clone();
    let server = thread::spawn(move || {
        let mut searches = 0usize;
        for _ in 0..6 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let head = read_head(&mut stream);
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let bytes = if head.starts_with("POST /search ") {
                let results = if searches == 0 {
                    format!(r#"{{"results":[{{"title":"Tokio Guide","url":"{origin}/one"}}]}}"#)
                } else {
                    format!(
                        r#"{{"results":[{{"title":"Follow Up Two","url":"{origin}/two"}},{{"title":"Follow Up Three","url":"{origin}/three"}}]}}"#
                    )
                };
                searches += 1;
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Connection", "close"),
                    ],
                    &results,
                )
            } else {
                let body = match path.as_str() {
                    "/one" => "tokio executor runtime details",
                    "/two" => "second page text",
                    _ => "third page text",
                };
                response(
                    "200 OK",
                    &[("Content-Type", "text/plain"), ("Connection", "close")],
                    body,
                )
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });
    (base, server)
}

#[test]
fn research_second_round_uses_model_planned_queries() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let origin = base.clone();
    let server = thread::spawn(move || {
        let mut searches = 0usize;
        for _ in 0..4 {
            let (mut stream, _) = listener.accept().expect("accept");
            let head = read_head(&mut stream);
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let bytes = if head.starts_with("POST /search ") {
                let results = if searches == 0 {
                    format!(r#"{{"results":[{{"title":"Tokio Guide","url":"{origin}/one"}}]}}"#)
                } else {
                    format!(r#"{{"results":[{{"title":"Model Followup","url":"{origin}/two"}}]}}"#)
                };
                searches += 1;
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Connection", "close"),
                    ],
                    &results,
                )
            } else if path == "/one" {
                response(
                    "200 OK",
                    &[("Content-Type", "text/plain"), ("Connection", "close")],
                    "tokio executor runtime details",
                )
            } else {
                response(
                    "200 OK",
                    &[("Content-Type", "text/plain"), ("Connection", "close")],
                    "second page text",
                )
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });
    let planner = Arc::new(FixedPlanner::new(Ok(vec!["llm followup".into()])));
    let tool = research(&base, "").with_planner(planner.clone());
    let result = tool.call(call("research", json!({"query": "llm plan test"})));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    let out = result.output;
    assert!(
        out.contains(
            "## Follow-up round\nQueries chosen by the model from the first-round excerpts:\n- llm followup\n"
        ),
        "{out}"
    );
    assert!(out.contains("- Found via: llm followup\n"), "{out}");
    assert!(out.contains("### [2] Model Followup"), "{out}");
    assert_eq!(result.meta.get("rounds"), Some(&json!(2)));
    assert_eq!(result.meta.get("followUpSource"), Some(&json!("llm")));
    assert!(result.meta.get("plannerFallback").is_none());
    let seen = planner.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].question, "llm plan test");
    assert_eq!(seen[0].planned_queries, vec!["llm plan test".to_string()]);
    assert_eq!(seen[0].sources.len(), 1);
    assert_eq!(seen[0].sources[0].title, "Tokio Guide");
    assert!(seen[0].sources[0].url.ends_with("/one"));
    assert!(seen[0].sources[0].excerpt.contains("tokio executor"));
}

#[test]
fn research_planner_failure_falls_back_to_term_heuristic() {
    let (base, server) = research_follow_up_server();
    let planner = Arc::new(FixedPlanner::new(Err("provider failed".into())));
    let tool = research(&base, "").with_planner(planner.clone());
    let result = tool.call(call("research", json!({"query": "rust async"})));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    let out = result.output;
    assert!(
        out.contains(
            "## Follow-up round\nQueries derived from first-round excerpts:\n- rust async tokio\n- rust async guide\n"
        ),
        "{out}"
    );
    assert!(
        out.contains("- Model follow-up planning failed; follow-up queries fell back to the built-in term heuristic.\n"),
        "{out}"
    );
    assert_eq!(result.meta.get("followUpSource"), Some(&json!("heuristic")));
    assert_eq!(result.meta.get("plannerFallback"), Some(&json!(true)));
    assert_eq!(planner.seen.lock().unwrap().len(), 1);
}

#[test]
fn research_accepts_an_empty_model_plan_without_a_second_round() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let origin = base.clone();
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let head = read_head(&mut stream);
            let bytes = if head.starts_with("POST /search ") {
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Connection", "close"),
                    ],
                    &format!(r#"{{"results":[{{"title":"Tokio Guide","url":"{origin}/one"}}]}}"#),
                )
            } else {
                response(
                    "200 OK",
                    &[("Content-Type", "text/plain"), ("Connection", "close")],
                    "tokio executor runtime details",
                )
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });
    let planner = Arc::new(FixedPlanner::new(Ok(Vec::new())));
    let tool = research(&base, "").with_planner(planner.clone());
    let result = tool.call(call("research", json!({"query": "nothing to add"})));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    assert!(
        !result.output.contains("## Follow-up round"),
        "{}",
        result.output
    );
    assert_eq!(result.meta.get("rounds"), Some(&json!(1)));
    assert_eq!(result.meta.get("followUpSource"), Some(&json!("llm")));
    assert!(result.meta.get("plannerFallback").is_none());
    assert_eq!(planner.seen.lock().unwrap().len(), 1);
}

struct FixedJudge {
    rank: std::result::Result<Vec<(String, u8)>, String>,
    quality: std::result::Result<Vec<(String, u8)>, String>,
    rank_seen: Mutex<Vec<CandidateRankContext>>,
    quality_seen: Mutex<Vec<PageQualityContext>>,
}

impl FixedJudge {
    fn new(
        rank: std::result::Result<Vec<(String, u8)>, String>,
        quality: std::result::Result<Vec<(String, u8)>, String>,
    ) -> Self {
        Self {
            rank,
            quality,
            rank_seen: Mutex::new(Vec::new()),
            quality_seen: Mutex::new(Vec::new()),
        }
    }
}

impl ResearchJudge for FixedJudge {
    fn rank_candidates(
        &self,
        context: &CandidateRankContext,
    ) -> std::result::Result<Vec<(String, u8)>, String> {
        self.rank_seen.lock().unwrap().push(context.clone());
        self.rank.clone()
    }

    fn score_pages(
        &self,
        context: &PageQualityContext,
    ) -> std::result::Result<Vec<(String, u8)>, String> {
        self.quality_seen.lock().unwrap().push(context.clone());
        self.quality.clone()
    }
}

#[test]
fn research_uses_semantic_judge_for_ranking_and_quality() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let origin = base.clone();
    let server = thread::spawn(move || {
        for step in 0..3 {
            let (mut stream, _) = listener.accept().expect("accept");
            let head = read_head(&mut stream);
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let bytes = if step == 0 {
                assert!(head.starts_with("POST /search "), "{head}");
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Connection", "close"),
                    ],
                    &format!(
                        r#"{{"results":[{{"title":"Low Page","url":"{origin}/low","snippet":"snippet low"}},{{"title":"High Page","url":"{origin}/high","snippet":"snippet high"}}]}}"#
                    ),
                )
            } else if step == 1 {
                assert_eq!(path, "/high", "{head}");
                response(
                    "200 OK",
                    &[("Content-Type", "text/plain"), ("Connection", "close")],
                    "substantive high quality page text",
                )
            } else {
                assert_eq!(path, "/low", "{head}");
                response(
                    "200 OK",
                    &[("Content-Type", "text/plain"), ("Connection", "close")],
                    "thin low page text",
                )
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });
    let judge = Arc::new(FixedJudge::new(
        Ok(vec![
            (format!("{base}/low"), 3),
            (format!("{base}/high"), 9),
        ]),
        Ok(vec![
            (format!("{base}/high"), 9),
            (format!("{base}/low"), 4),
        ]),
    ));
    let tool = research(&base, "").with_judge(judge.clone());
    let result = tool.call(call(
        "research",
        json!({"query": "judge test", "rounds": 1, "maxSources": 2}),
    ));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    let out = result.output;
    let high = out.find("### [1] High Page").expect("high page first");
    let low = out.find("### [2] Low Page").expect("low page second");
    assert!(high < low, "{out}");
    assert!(out.contains("- Quality: 9/10 ("), "{out}");
    assert!(out.contains("- Quality: 4/10 ("), "{out}");
    assert!(!out.contains("page-level heuristic"), "{out}");
    assert_eq!(result.meta.get("rankingSource"), Some(&json!("llm")));
    assert_eq!(result.meta.get("qualitySource"), Some(&json!("llm")));
    assert!(result.meta.get("judgeFallback").is_none());

    let rank_seen = judge.rank_seen.lock().unwrap();
    assert_eq!(rank_seen.len(), 1);
    assert_eq!(rank_seen[0].question, "judge test");
    assert_eq!(rank_seen[0].candidates.len(), 2);
    assert_eq!(rank_seen[0].candidates[0].snippet, "snippet low");
    let quality_seen = judge.quality_seen.lock().unwrap();
    assert_eq!(quality_seen.len(), 1);
    assert_eq!(quality_seen[0].pages.len(), 2);
    assert_eq!(quality_seen[0].pages[1].title, "Low Page");
}

#[test]
fn research_judge_failure_falls_back_to_heuristics() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let origin = base.clone();
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let head = read_head(&mut stream);
            let bytes = if head.starts_with("POST /search ") {
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Connection", "close"),
                    ],
                    &format!(r#"{{"results":[{{"title":"Only Page","url":"{origin}/only"}}]}}"#),
                )
            } else {
                response(
                    "200 OK",
                    &[("Content-Type", "text/plain"), ("Connection", "close")],
                    "fallback page text",
                )
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });
    let judge = Arc::new(FixedJudge::new(
        Err("rank provider failed".into()),
        Err("quality provider failed".into()),
    ));
    let tool = research(&base, "").with_judge(judge.clone());
    let result = tool.call(call(
        "research",
        json!({"query": "judge fallback", "rounds": 1, "maxSources": 1}),
    ));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    assert!(
        result.output.contains("page-level heuristic"),
        "{}",
        result.output
    );
    assert!(
        result
            .output
            .contains("- Model semantic judging failed; affected ranking or quality fell back to the built-in heuristic."),
        "{}",
        result.output
    );
    assert_eq!(result.meta.get("rankingSource"), Some(&json!("heuristic")));
    assert_eq!(result.meta.get("qualitySource"), Some(&json!("heuristic")));
    assert_eq!(result.meta.get("judgeFallback"), Some(&json!(true)));
}

#[test]
fn research_judge_partial_quality_reply_falls_back_instead_of_mixing_labels() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let origin = base.clone();
    let server = thread::spawn(move || {
        for step in 0..3 {
            let (mut stream, _) = listener.accept().expect("accept");
            let head = read_head(&mut stream);
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let bytes = if step == 0 {
                response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/json"),
                        ("Connection", "close"),
                    ],
                    &format!(
                        r#"{{"results":[{{"title":"Page A","url":"{origin}/a"}},{{"title":"Page B","url":"{origin}/b"}}]}}"#
                    ),
                )
            } else if path == "/a" {
                response(
                    "200 OK",
                    &[("Content-Type", "text/plain"), ("Connection", "close")],
                    "alpha page body text with unique words",
                )
            } else {
                assert_eq!(path, "/b", "{head}");
                response(
                    "200 OK",
                    &[("Content-Type", "text/plain"), ("Connection", "close")],
                    "beta page body text with different details",
                )
            };
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
        }
    });
    let judge = Arc::new(FixedJudge::new(
        Ok(vec![(format!("{base}/a"), 5), (format!("{base}/b"), 5)]),
        Ok(vec![(format!("{base}/a"), 8)]),
    ));
    let tool = research(&base, "").with_judge(judge);
    let result = tool.call(call(
        "research",
        json!({"query": "partial quality", "rounds": 1, "maxSources": 2}),
    ));
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    assert_eq!(result.meta.get("rankingSource"), Some(&json!("llm")));
    assert_eq!(result.meta.get("qualitySource"), Some(&json!("heuristic")));
    assert_eq!(result.meta.get("judgeFallback"), Some(&json!(true)));
    assert!(
        result.output.contains("page-level heuristic"),
        "{}",
        result.output
    );
    assert!(
        !result.output.contains("model semantic"),
        "{}",
        result.output
    );
}

#[test]
fn research_renders_thin_script_shadow_and_iframe_shells_in_a_browser() {
    if !h_agent_tool::builtin::browser::BrowserCheck::available()
        || (!cfg!(windows) && std::env::var_os("H_AGENT_TEST_BROWSER").is_none())
    {
        return;
    }
    use std::sync::atomic::{AtomicBool, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let origin = base.clone();
    listener.set_nonblocking(true).expect("nonblocking");
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop);
    let server = thread::spawn(move || {
        while !server_stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let origin = origin.clone();
                    thread::spawn(move || {
                        let _ =
                            stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
                        let head = read_head(&mut stream);
                        let path = head.split_whitespace().nth(1).unwrap_or("/");
                        let bytes = if path.starts_with("/search") {
                            let results = format!(
                                r#"{{"results":[{{"title":"Dynamic Shell","url":"{origin}/shell"}}]}}"#
                            );
                            response(
                                "200 OK",
                                &[
                                    ("Content-Type", "application/json"),
                                    ("Connection", "close"),
                                ],
                                &results,
                            )
                        } else if path.starts_with("/frame") {
                            response(
                                "200 OK",
                                &[
                                    ("Content-Type", "text/html; charset=utf-8"),
                                    ("Connection", "close"),
                                ],
                                "<html><body><article><p>Same-origin frame paragraph with commas, \
clauses and enough prose to survive Readability as rendered evidence inside the iframe.</p>\
</article></body></html>",
                            )
                        } else {
                            response(
                                "200 OK",
                                &[
                                    ("Content-Type", "text/html; charset=utf-8"),
                                    ("Connection", "close"),
                                ],
                                "<!doctype html><html><head><title>Dynamic Shell</title></head><body>\
<div id=\"root\">Loading...</div>\
<script>\
const root = document.getElementById('root');\
root.innerHTML = '<section class=\"entry-content\"><p>Script-mounted dynamic paragraph was absent from the static HTML and appears only after JavaScript runs in the page.</p><div id=\"host\"></div><iframe src=\"/frame\"></iframe></section>';\
const host = document.getElementById('host');\
const shadow = host.attachShadow({mode: 'open'});\
shadow.innerHTML = '<article><p>Shadow root paragraph with commas, clauses and enough detail to survive extraction as rendered evidence.</p></article>';\
</script></body></html>",
                            )
                        };
                        let _ = stream.write_all(&bytes);
                        let _ = stream.flush();
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
    });
    let tool = research(&base, "");
    let result = tool.call(call(
        "research",
        json!({"query": "dynamic shadow dom", "rounds": 1, "maxSources": 1}),
    ));
    stop.store(true, Ordering::Relaxed);
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    assert!(
        result.output.contains("Script-mounted dynamic paragraph"),
        "{}",
        result.output
    );
    assert!(
        result.output.contains("Shadow root paragraph"),
        "{}",
        result.output
    );
    assert!(
        result.output.contains("Same-origin frame paragraph"),
        "{}",
        result.output
    );
    assert!(
        result.output.contains("Rendered: local headless browser"),
        "{}",
        result.output
    );
    assert_eq!(result.meta.get("renderedSources"), Some(&json!(1)));
    assert!(
        !result.output.contains("document.getElementById"),
        "script source leaked into the excerpt: {}",
        result.output
    );
}

#[test]
fn fetch_renders_thin_script_shadow_shells_in_a_browser() {
    if !h_agent_tool::builtin::browser::BrowserCheck::available()
        || (!cfg!(windows) && std::env::var_os("H_AGENT_TEST_BROWSER").is_none())
    {
        return;
    }
    use std::sync::atomic::{AtomicBool, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    listener.set_nonblocking(true).expect("nonblocking");
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop);
    let server = thread::spawn(move || {
        while !server_stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    thread::spawn(move || {
                        let _ =
                            stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
                        let _head = read_head(&mut stream);
                        let bytes = response(
                            "200 OK",
                            &[
                                ("Content-Type", "text/html; charset=utf-8"),
                                ("Connection", "close"),
                            ],
                            "<!doctype html><html><head><title>Fetch Shell</title></head><body>\
<div id=\"root\">Loading...</div>\
<script>\
const root = document.getElementById('root');\
root.innerHTML = '<section class=\"entry-content\"><p>Fetch script-mounted paragraph was missing from static text and appears only after JavaScript runs in the page.</p><div id=\"host\"></div></section>';\
const shadow = document.getElementById('host').attachShadow({mode: 'open'});\
shadow.innerHTML = '<div><p>Fetch open shadow paragraph with commas, clauses and detail enough for Readability to keep it after rendering.</p></div>';\
</script></body></html>",
                        );
                        let _ = stream.write_all(&bytes);
                        let _ = stream.flush();
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
    });
    let tool = WebFetchTool::new(h_agent_tool::DefaultLimits, client());
    let result = tool.call(call("web_fetch", json!({"url": format!("{base}/shell")})));
    stop.store(true, Ordering::Relaxed);
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    assert!(
        result.output.contains("Fetch script-mounted paragraph"),
        "{}",
        result.output
    );
    assert!(
        result.output.contains("Fetch open shadow paragraph"),
        "{}",
        result.output
    );
    assert_eq!(result.meta.get("rendered"), Some(&json!(true)));
    assert_eq!(result.meta.get("shadowRoots"), Some(&json!(1)));
    assert!(
        !result.output.contains("document.getElementById"),
        "script source leaked into fetched text: {}",
        result.output
    );
}
#[test]
fn fetch_actions_validate_before_network_and_reject_conflicts() {
    let tool = WebFetchTool::new(h_agent_tool::DefaultLimits, client());
    let cases = [
        json!({
            "url": "http://127.0.0.1:9/never",
            "raw": true,
            "actions": [{"action": "click", "selector": "#go"}]
        }),
        json!({"url": "http://127.0.0.1:9/never", "actions": []}),
        json!({
            "url": "http://127.0.0.1:9/never",
            "actions": [{"action": "click", "selector": "#go", "timeoutMs": 50}]
        }),
        json!({
            "url": "http://127.0.0.1:9/never",
            "actions": [{"action": "wait", "selector": "#out", "text": ""}]
        }),
        json!({
            "url": "http://127.0.0.1:9/never",
            "actions": [{"action": "wait", "selector": "   "}]
        }),
        json!({
            "url": "http://127.0.0.1:9/never",
            "actions": [{"action": "type", "selector": "#q"}]
        }),
        json!({
            "url": "http://127.0.0.1:9/never",
            "actions": [{"action": "click", "selector": "#go", "extra": true}]
        }),
        json!({
            "url": "http://127.0.0.1:9/never",
            "actions": [{"action": "evaluate", "selector": "#go"}]
        }),
    ];
    for args in cases {
        let result = tool.call(call("web_fetch", args.clone()));
        assert!(result.is_error, "expected rejection for {args}");
        assert_eq!(
            result.code, "bad_args",
            "wrong code for {args}: {}",
            result.output
        );
    }
    let too_many: Vec<_> = (0..17)
        .map(|_| json!({"action": "press", "key": "Enter"}))
        .collect();
    let result = tool.call(call(
        "web_fetch",
        json!({"url": "http://127.0.0.1:9/never", "actions": too_many}),
    ));
    assert!(result.is_error);
    assert_eq!(result.code, "bad_args");
    assert!(result.output.contains("at most 16"), "{}", result.output);
}

#[test]
fn fetch_runs_controlled_actions_before_extracting_text() {
    if !h_agent_tool::builtin::browser::BrowserCheck::available()
        || (!cfg!(windows) && std::env::var_os("H_AGENT_TEST_BROWSER").is_none())
    {
        return;
    }
    use std::sync::atomic::{AtomicBool, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    listener.set_nonblocking(true).expect("nonblocking");
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop);
    let server = thread::spawn(move || {
        while !server_stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    thread::spawn(move || {
                        let _ =
                            stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
                        let _head = read_head(&mut stream);
                        let static_prose = "Static introductory prose is already long enough that the automatic thin-shell renderer would not run without explicit actions. ".repeat(5);
                        let body = format!(
                            "<!doctype html><html><head><title>Action Page</title></head><body>\
<main class=\"entry-content\"><p>{static_prose}</p>\
<input id=\"q\" type=\"text\"><button id=\"go\" type=\"button\">Load</button>\
<div id=\"out\"></div><button id=\"more\" type=\"button\">More</button><div id=\"revealed\"></div></main>\
<script>\
const q = document.getElementById('q');\
const out = document.getElementById('out');\
const revealed = document.getElementById('revealed');\
function load() {{ out.innerHTML = '<p>Fetched interactive result for ' + q.value + ' with commas, clauses and enough detail for extraction after the controlled actions run.</p>'; }}\
document.getElementById('go').addEventListener('click', load);\
document.getElementById('more').addEventListener('click', () => {{ revealed.innerHTML = '<p>Second fetched reveal from click with enough prose to remain in the extracted text.</p>'; }});\
q.addEventListener('keydown', (event) => {{ if (event.key === 'Enter') load(); }});\
</script></body></html>"
                        );
                        let bytes = response(
                            "200 OK",
                            &[
                                ("Content-Type", "text/html; charset=utf-8"),
                                ("Connection", "close"),
                            ],
                            &body,
                        );
                        let _ = stream.write_all(&bytes);
                        let _ = stream.flush();
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
    });
    let tool = WebFetchTool::new(h_agent_tool::DefaultLimits, client());
    let result = tool.call(call(
        "web_fetch",
        json!({
            "url": format!("{base}/actions"),
            "actions": [
                {"action": "wait", "selector": "#q"},
                {"action": "type", "selector": "#q", "text": "alpha-42"},
                {"action": "press", "key": "Enter"},
                {"action": "wait", "selector": "#out", "text": "Fetched interactive result for alpha-42"},
                {"action": "click", "selector": "#more"},
                {"action": "wait", "selector": "#revealed", "text": "Second fetched reveal"}
            ]
        }),
    ));
    stop.store(true, Ordering::Relaxed);
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    assert!(
        result
            .output
            .contains("Fetched interactive result for alpha-42"),
        "{}",
        result.output
    );
    assert!(
        result.output.contains("Second fetched reveal from click"),
        "{}",
        result.output
    );
    assert_eq!(result.meta.get("rendered"), Some(&json!(true)));
    assert_eq!(result.meta.get("actions"), Some(&json!(6)));
    assert!(
        !result.output.contains("document.getElementById"),
        "script source leaked into fetched text: {}",
        result.output
    );
}

#[test]
fn fetch_actions_fail_loudly_when_a_selector_never_appears() {
    if !h_agent_tool::builtin::browser::BrowserCheck::available()
        || (!cfg!(windows) && std::env::var_os("H_AGENT_TEST_BROWSER").is_none())
    {
        return;
    }
    use std::sync::atomic::{AtomicBool, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    listener.set_nonblocking(true).expect("nonblocking");
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop);
    let server = thread::spawn(move || {
        while !server_stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    thread::spawn(move || {
                        let _ =
                            stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
                        let _head = read_head(&mut stream);
                        let bytes = response(
                            "200 OK",
                            &[
                                ("Content-Type", "text/html; charset=utf-8"),
                                ("Connection", "close"),
                            ],
                            "<!doctype html><html><body><main><p>Action failure fixture page.</p></main></body></html>",
                        );
                        let _ = stream.write_all(&bytes);
                        let _ = stream.flush();
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
    });
    let tool = WebFetchTool::new(h_agent_tool::DefaultLimits, client());
    let result = tool.call(call(
        "web_fetch",
        json!({
            "url": format!("{base}/missing"),
            "actions": [{"action": "wait", "selector": "#never", "timeoutMs": 100}]
        }),
    ));
    stop.store(true, Ordering::Relaxed);
    server.join().expect("server thread");
    assert!(result.is_error, "{}", result.output);
    assert_eq!(result.code, CODE_RENDER_FAILED);
    assert!(
        result.output.contains("render actions failed"),
        "{}",
        result.output
    );
    assert!(result.output.contains("#never"), "{}", result.output);
}
#[test]
fn fetch_actions_pierce_open_shadow_roots_and_same_origin_frames() {
    if !h_agent_tool::builtin::browser::BrowserCheck::available()
        || (!cfg!(windows) && std::env::var_os("H_AGENT_TEST_BROWSER").is_none())
    {
        return;
    }
    use std::sync::atomic::{AtomicBool, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    listener.set_nonblocking(true).expect("nonblocking");
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop);
    let server = thread::spawn(move || {
        while !server_stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    thread::spawn(move || {
                        let _ =
                            stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
                        let _head = read_head(&mut stream);
                        let body = r#"<!doctype html><html><head><title>Deep Action Page</title></head><body>
<main class="entry-content"><p>Static introductory prose is already long enough that the automatic thin-shell renderer would not run without explicit actions. Static introductory prose is already long enough that the automatic thin-shell renderer would not run without explicit actions. Static introductory prose is already long enough that the automatic thin-shell renderer would not run without explicit actions.</p>
<div id="shadow-host"></div><iframe id="child-frame"></iframe></main>
<script>
const host = document.getElementById('shadow-host');
const shadow = host.attachShadow({mode: 'open'});
shadow.innerHTML = '<button id="shadow-button" type="button">Show shadow</button><div id="shadow-reveal"></div>';
shadow.getElementById('shadow-button').addEventListener('click', () => {
  shadow.getElementById('shadow-reveal').innerHTML = '<p>Deep shadow action reveal with commas, clauses and enough detail for extraction after the controlled action runs.</p>';
});
const frame = document.getElementById('child-frame');
frame.addEventListener('load', () => {
  const doc = frame.contentDocument;
  const q = doc.getElementById('frame-q');
  doc.getElementById('frame-go').addEventListener('click', () => {
    doc.getElementById('frame-reveal').innerHTML = '<p>Deep frame action reveal for ' + q.value + ' with commas, clauses and enough detail for extraction after the controlled action runs.</p>';
  });
});
frame.srcdoc = '<!doctype html><html><body><input id="frame-q" type="text"><button id="frame-go" type="button">Go</button><div id="frame-reveal"></div></body></html>';
</script></body></html>"#;
                        let bytes = response(
                            "200 OK",
                            &[
                                ("Content-Type", "text/html; charset=utf-8"),
                                ("Connection", "close"),
                            ],
                            body,
                        );
                        let _ = stream.write_all(&bytes);
                        let _ = stream.flush();
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
    });
    let tool = WebFetchTool::new(h_agent_tool::DefaultLimits, client());
    let result = tool.call(call(
        "web_fetch",
        json!({
            "url": format!("{base}/deep-actions"),
            "actions": [
                {"action": "wait", "selector": "#shadow-button"},
                {"action": "click", "selector": "#shadow-button"},
                {"action": "wait", "selector": "#shadow-reveal", "text": "Deep shadow action reveal"},
                {"action": "wait", "selector": "#frame-q"},
                {"action": "type", "selector": "#frame-q", "text": "beta-7"},
                {"action": "click", "selector": "#frame-go"},
                {"action": "wait", "selector": "#frame-reveal", "text": "Deep frame action reveal for beta-7"}
            ]
        }),
    ));
    stop.store(true, Ordering::Relaxed);
    server.join().expect("server thread");
    assert!(!result.is_error, "{}", result.output);
    assert!(
        result.output.contains("Deep shadow action reveal"),
        "{}",
        result.output
    );
    assert!(
        result
            .output
            .contains("Deep frame action reveal for beta-7"),
        "{}",
        result.output
    );
    assert_eq!(result.meta.get("rendered"), Some(&json!(true)));
    assert_eq!(result.meta.get("actions"), Some(&json!(7)));
    assert!(
        !result.output.contains("attachShadow"),
        "script source leaked into fetched text: {}",
        result.output
    );
}
