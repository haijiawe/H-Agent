//! Rust mirror of the Go `internal/llm/openai` test suite.
//!
//! The source modules are included by path so the provider can be tested in
//! isolation. `use h_agent_llm::*` brings the frozen contract into this test
//! crate's root, where the included modules' `use crate::{Delta, …}` resolves.
//! It is deliberately private: a `pub use` here would now shadow the real
//! re-exports from `src/lib.rs` and trip `-D hidden_glob_reexports`.

use h_agent_llm::*;

#[path = "../src/providers/anthropic.rs"]
mod anthropic;
#[path = "../src/providers/gemini.rs"]
mod gemini;
#[path = "../src/providers/openai.rs"]
mod openai;
#[path = "../src/providers/responses.rs"]
mod responses;
#[path = "../src/providers/sse.rs"]
mod sse;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use h_agent_core::Error;
use openai::{
    parse_retry_after, transport_for_scheme, Client, Options, Transport, CODE_BAD_EVENT,
    CODE_CLOSED, CODE_INVALID_REQUEST, CODE_STREAM, CODE_TRANSPORT, MAX_ERROR_BODY,
};

const TEST_KEY: &str = "sk-test-KEY-0123456789abcdef";

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn transport_selection_uses_tls_for_https_only() {
    assert_eq!(transport_for_scheme("https"), Transport::Tls);
    assert_eq!(transport_for_scheme("HTTPS"), Transport::Tls);
    assert_eq!(transport_for_scheme("http"), Transport::Plain);
}

fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn new_client(options: Options) -> Client {
    let _guard = env_lock();
    Client::new(options).unwrap()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// A local, single-request HTTP server.
struct Server {
    url: String,
    captured: Arc<Mutex<Vec<u8>>>,
    handle: Option<JoinHandle<()>>,
}

impl Server {
    fn request(&self) -> Vec<u8> {
        self.captured.lock().unwrap().clone()
    }

    fn url(&self) -> String {
        self.url.clone()
    }

    fn finish(mut self) {
        if let Some(handle) = self.handle.take() {
            handle.join().unwrap();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn raw_server<F>(writer: F) -> Server
where
    F: FnOnce(TcpStream) + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        // Drain the request before replying: closing a Windows socket with
        // unread input sends RST, which would erase the response body.
        let _ = socket.set_read_timeout(Some(Duration::from_millis(50)));
        let mut sink = [0u8; 8192];
        while socket.read(&mut sink).map(|n| n > 0).unwrap_or(false) {}
        let _ = socket.set_read_timeout(None);
        writer(socket);
    });
    Server {
        url: format!("http://{addr}/v1"),
        captured: Arc::new(Mutex::new(Vec::new())),
        handle: Some(handle),
    }
}

fn read_request(socket: &mut TcpStream) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut body_start = None;
    let mut content_length = 0usize;
    loop {
        let n = socket.read(&mut buffer).unwrap();
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..n]);
        if body_start.is_none() {
            if let Some(position) = find_subslice(&data, b"\r\n\r\n") {
                body_start = Some(position + 4);
                let head = String::from_utf8_lossy(&data[..position]);
                for line in head.lines() {
                    let lower = line.to_ascii_lowercase();
                    if let Some(value) = lower.strip_prefix("content-length:") {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
            }
        }
        if let Some(start) = body_start {
            if data.len() >= start + content_length {
                break;
            }
        }
    }
    data
}

fn http_response(status: u16, body: &[u8], extra: &str, chunked: bool) -> Vec<u8> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        _ => "Status",
    };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n");
    if chunked {
        head.push_str("Transfer-Encoding: chunked\r\n");
    } else {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str(extra);
    head.push_str("Connection: close\r\n\r\n");
    let mut bytes = head.into_bytes();
    if chunked {
        bytes.extend_from_slice(format!("{:x}\r\n", body.len()).as_bytes());
        bytes.extend_from_slice(body);
        bytes.extend_from_slice(b"\r\n0\r\n\r\n");
    } else {
        bytes.extend_from_slice(body);
    }
    bytes
}

fn sse_body(events: &[&str]) -> Vec<u8> {
    let mut body = Vec::new();
    for event in events {
        body.extend_from_slice(b"data: ");
        body.extend_from_slice(event.as_bytes());
        body.extend_from_slice(b"\n\n");
    }
    body.extend_from_slice(b"data: [DONE]\n\n");
    body
}

fn scripted(events: &[&str]) -> Server {
    let response = http_response(200, &sse_body(events), "", false);
    let captured = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let captured2 = captured.clone();
    let handle = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        *captured2.lock().unwrap() = read_request(&mut socket);
        socket.write_all(&response).unwrap();
    });
    Server {
        url: format!("http://{addr}/v1"),
        captured,
        handle: Some(handle),
    }
}

fn request(model: &str) -> Request {
    Request {
        model: model.to_string(),
        messages: vec![Message::user("hello")],
        tools: vec![],
        temperature: None,
        top_p: None,
        reasoning_effort: None,
        max_tokens: None,
        stop: vec![],
    }
}

fn client(url: &str) -> Client {
    new_client(Options {
        base_url: url.to_string(),
        api_key: TEST_KEY.to_string(),
        api_key_provider: None,
        api: None,
        ca_file: None,
        ..Options::default()
    })
}

#[test]
fn a_base_url_provider_replaces_the_static_endpoint_per_request() {
    let server = scripted(&[]);
    let dynamic = server.url();
    let client = new_client(Options {
        // A dead static endpoint proves the provider, not the pinned value, is
        // what the request actually uses.
        base_url: "http://127.0.0.1:1/v1".to_string(),
        api_key: TEST_KEY.to_string(),
        api_key_provider: None,
        base_url_provider: Some(Arc::new(move || Ok(dynamic.clone()))),
        api: None,
        ca_file: None,
        ..Options::default()
    });
    let mut stream = client.stream(&request("gpt")).unwrap();
    let _ = drain(&mut *stream);
    let raw = server.request();
    assert!(
        raw.starts_with(b"POST /v1/chat/completions"),
        "{}",
        String::from_utf8_lossy(&raw)
    );
    server.finish();
}

#[test]
fn explicit_policy_puts_three_cache_breakpoints_on_the_anthropic_wire() {
    let server = scripted(&[]);
    let client = new_client(Options {
        base_url: server.url(),
        api_key: TEST_KEY.to_string(),
        api_key_provider: None,
        api: Some(openai::Api::Anthropic),
        ca_file: None,
        cache: h_agent_llm::CachePolicy {
            mode: h_agent_llm::CacheMode::Explicit,
            ..h_agent_llm::UNKNOWN
        },
        ..Options::default()
    });
    let req = Request {
        model: "claude-test".into(),
        messages: vec![Message::system("rules"), Message::user("hi")],
        tools: vec![h_agent_llm::ToolSpec {
            name: "fs_read".into(),
            description: "read".into(),
            schema: serde_json::json!({"type":"object","properties":{}}),
        }],
        temperature: None,
        top_p: None,
        reasoning_effort: None,
        max_tokens: Some(32),
        stop: Vec::new(),
    };
    let _ = client.stream(&req);
    let raw = server.request();
    let body = String::from_utf8_lossy(&raw);
    assert_eq!(
        body.matches("cache_control").count(),
        3,
        "system, one tool and the last message: {body}"
    );
    assert!(body.contains(r#""type":"ephemeral""#), "{body}");
    server.finish();
}

fn client_with_api(url: &str, api: openai::Api) -> Client {
    new_client(Options {
        base_url: url.to_string(),
        api_key: TEST_KEY.to_string(),
        api_key_provider: None,
        api: Some(api),
        ca_file: None,
        ..Options::default()
    })
}

fn drain(stream: &mut dyn Stream) -> Vec<Delta> {
    let mut deltas = Vec::new();
    while let Some(delta) = stream.recv().unwrap() {
        deltas.push(delta);
    }
    deltas
}

fn texts(deltas: &[Delta]) -> String {
    deltas.iter().map(|d| d.text.as_str()).collect()
}

fn provider_error(err: &Error) -> ProviderError {
    openai::provider_error(err)
        .expect("provider error missing")
        .clone()
}

// ---------------------------------------------------------------------------
// SSE framing
// ---------------------------------------------------------------------------

#[test]
fn sse_reader_byte_at_a_time_with_crlf() {
    wire_reads(
        |mut socket| {
            let body = b": comment\r\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"h\xc3\xa9llo \xe4\xb8\x96\xe7\x95\x8c \xf0\x9f\x9a\x80\"}}]}\r\n\r\ndata: [DONE]\r\n\r\n";
            let response = http_response(200, body, "", false);
            socket.write_all(&response).unwrap();
        },
        |client| {
            let mut stream = client.stream(&request("gpt-4o")).unwrap();
            let deltas = drain(&mut *stream);
            assert_eq!(texts(&deltas), "héllo 世界 🚀");
        },
    );
}

#[test]
fn sse_reader_skips_comments_keepalives_and_foreign_fields() {
    let noise = b":keep-alive\n\nevent: message\nid: 42\nretry: 10000\ndata:{\"choices\":[{\"index\":0,\"delta\":{\"content\":\"no-space\"}}]}\n\ndata: \n\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
    let custom = raw_server(move |mut socket| {
        let response = http_response(200, noise, "", false);
        socket.write_all(&response).unwrap();
    });
    let custom_client = client(&custom.url());
    let mut stream = custom_client.stream(&request("gpt-4o")).unwrap();
    let deltas = drain(&mut *stream);
    assert_eq!(texts(&deltas), "no-spaceok");
}

#[test]
fn sse_reader_trailing_event_without_blank_line() {
    let raw =
        b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"tail\"}}]}\n\ndata: [DONE]";
    let server = raw_server(move |mut socket| {
        socket
            .write_all(&http_response(200, raw, "", false))
            .unwrap();
    });
    let client = client(&server.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    let deltas = drain(&mut *stream);
    // No [DONE] => error, but the trailing event is delivered first.
    assert_eq!(texts(&deltas), "tail");
}

#[test]
fn oversize_line_errors() {
    let mut line = vec![b'x'; sse::MAX_EVENT_BYTES + 1];
    line.extend_from_slice(b"\n\n");
    let server = raw_server(move |mut socket| {
        socket
            .write_all(&http_response(200, &line, "", false))
            .unwrap();
    });
    let client = client(&server.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    let err = stream.recv().unwrap_err();
    let pe = provider_error(&err);
    assert_eq!(pe.code, CODE_STREAM);
    assert!(!pe.retryable);
}

#[test]
fn payloads_single_joined_and_separate() {
    let single = vec!["{}".to_string()];
    assert_eq!(sse::payloads(&single), single);
    let joined = vec!["{".to_string(), "\"a\": 1".to_string(), "}".to_string()];
    assert_eq!(sse::payloads(&joined), vec!["{\n\"a\": 1\n}"]);
    let separate = vec!["{}".to_string(), "{}".to_string()];
    assert_eq!(sse::payloads(&separate), separate);
}

#[test]
fn decode_usage_precedence() {
    let payload = r#"{"choices":[{"index":0,"delta":{}}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":99,"prompt_tokens_details":{"cached_tokens":64},"prompt_cache_hit_tokens":30,"cache_read_input_tokens":7,"cache_creation_input_tokens":8}}"#;
    let deltas = sse::decode_event(payload).unwrap();
    let usage = deltas.iter().find_map(|d| d.usage.as_ref()).unwrap();
    assert_eq!(usage.input_tokens, 10);
    assert_eq!(usage.output_tokens, 5);
    assert_eq!(usage.cache_read_tokens, 64);
    assert_eq!(usage.cache_write_tokens, 8);
    assert_eq!(usage.total(), 87);
}

#[test]
fn decode_reasoning_before_text_and_never_mixed() {
    let payload =
        r#"{"choices":[{"index":0,"delta":{"content":"answer","reasoning_content":"think"}}]}"#;
    let deltas = sse::decode_event(payload).unwrap();
    assert_eq!(deltas.len(), 2);
    assert_eq!(deltas[0].reasoning, "think");
    assert!(deltas[0].text.is_empty());
    assert_eq!(deltas[1].text, "answer");
    assert!(deltas[1].reasoning.is_empty());

    let legacy = r#"{"choices":[{"index":0,"delta":{"reasoning":"legacy"}}]}"#;
    let deltas = sse::decode_event(legacy).unwrap();
    assert_eq!(deltas[0].reasoning, "legacy");
}

#[test]
fn decode_tool_calls_then_finish_reason() {
    let payload = r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"get","arguments":"{\"x\":"}},{"index":0,"function":{"arguments":"1}"}}]},"finish_reason":"tool_calls"}]}"#;
    let deltas = sse::decode_event(payload).unwrap();
    assert_eq!(deltas.len(), 3);
    assert_eq!(deltas[0].tool_call.as_ref().unwrap().id, "call_1");
    assert_eq!(deltas[1].tool_call.as_ref().unwrap().args_fragment, "1}");
    assert_eq!(deltas[2].stop_reason.as_deref(), Some("tool_calls"));
}

#[test]
fn decode_empty_tool_fragment_skipped() {
    let payload = r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":""}}]}}]}"#;
    assert!(sse::decode_event(payload).unwrap().is_empty());
}

#[test]
fn decode_tolerates_null_strings_from_openai_gateways() {
    // A real gateway sends role-only chunks with `"content": null`, then
    // repeats a tool call with `"name": null` before the arguments arrive.
    // Both are valid "no text" spellings; the old decoder rejected the whole
    // stream at the first one.
    let role = r#"{"choices":[{"index":0,"delta":{"role":"assistant","content":null,"reasoning":null,"reasoning_content":null}}]}"#;
    assert!(sse::decode_event(role).unwrap().is_empty());

    let repeated = r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":null,"function":{"name":null,"arguments":"{}"}}]}}]}"#;
    let deltas = sse::decode_event(repeated).unwrap();
    assert_eq!(deltas.len(), 1);
    let call = deltas[0].tool_call.as_ref().unwrap();
    assert_eq!(call.index, 0);
    assert_eq!(call.id, "");
    assert_eq!(call.name, "");
    assert_eq!(call.args_fragment, "{}");
}

#[test]
fn decode_broken_json_is_bad_event() {
    let payload = "{not json";
    let err = sse::decode_event(payload).unwrap_err();
    let pe = provider_error(&err);
    assert_eq!(pe.code, CODE_BAD_EVENT);
    assert!(!pe.retryable);
    assert!(pe.body.contains("{not json"));
}

#[test]
fn decode_midstream_api_error() {
    let payload = r#"{"error":{"message":"too long","type":"invalid_request_error","code":"context_length_exceeded"}}"#;
    let err = sse::decode_event(payload).unwrap_err();
    let pe = provider_error(&err);
    assert_eq!(pe.code, "context_length_exceeded");
    assert_eq!(pe.message, "too long");
    assert!(!pe.retryable);
    assert!(pe.body.contains("context_length_exceeded"));
}

#[test]
fn first_choice_prefers_index_zero() {
    let payload = r#"{"choices":[{"index":1,"delta":{"content":"second"}},{"index":0,"delta":{"content":"first"}}]}"#;
    let deltas = sse::decode_event(payload).unwrap();
    assert_eq!(deltas[0].text, "first");
}

// ---------------------------------------------------------------------------
// Client / stream behaviour
// ---------------------------------------------------------------------------

fn wire_reads<F, G>(writer: F, check: G)
where
    F: FnOnce(TcpStream) + Send + 'static,
    G: FnOnce(Client),
{
    let server = raw_server(writer);
    let client = client(&server.url());
    check(client);
}

#[test]
fn plain_text_with_usage_and_request_wire() {
    let events = [
        r#"{"choices":[{"index":0,"delta":{"content":"hello"}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"content":" world"},"finish_reason":"stop"}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2}}"#,
    ];
    let server = scripted(&events);
    let client = client(&server.url());
    let mut stream = client.stream(&request("gpt-4o-mini")).unwrap();
    let deltas = drain(&mut *stream);
    assert_eq!(texts(&deltas), "hello world");
    assert_eq!(
        deltas.iter().find_map(|d| d.stop_reason.as_deref()),
        Some("stop")
    );
    assert_eq!(
        deltas
            .iter()
            .find_map(|d| d.usage.as_ref())
            .unwrap()
            .input_tokens,
        3
    );

    let raw = server.request();
    let split = find_subslice(&raw, b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&raw[..split]);
    assert!(
        head.contains("POST /v1/chat/completions HTTP/1.1"),
        "{head}"
    );
    assert!(head
        .to_ascii_lowercase()
        .contains(&format!("authorization: bearer {TEST_KEY}").to_ascii_lowercase()));
    assert!(head.contains("Content-Type: application/json"));
    assert!(head.contains("Accept: text/event-stream"));
    let body: serde_json::Value = serde_json::from_slice(&raw[split + 4..]).unwrap();
    assert_eq!(body["model"], "gpt-4o-mini");
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);
    assert_eq!(body["messages"][0]["content"], "hello");
    assert!(body.get("temperature").is_none());
    assert!(body.get("max_tokens").is_none());
    assert!(body.get("stop").is_none());
    assert!(body.get("tools").is_none());
    server.finish();
}

#[test]
fn oauth_provider_supplies_bearer_for_anthropic() {
    let events = [
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}}"#,
        r#"{"type":"message_stop"}"#,
    ];
    let server = scripted(&events);
    let calls = Arc::new(AtomicUsize::new(0));
    let calls2 = Arc::clone(&calls);
    let client = new_client(Options {
        base_url: server.url(),
        api_key: String::new(),
        api_key_provider: Some(Arc::new(move || {
            calls2.fetch_add(1, Ordering::SeqCst);
            Ok("oauth-live-token".to_string())
        })),
        api: Some(openai::Api::Anthropic),
        ca_file: None,
        ..Options::default()
    });
    let mut stream = client.stream(&request("claude")).unwrap();
    let deltas = drain(&mut *stream);
    assert_eq!(texts(&deltas), "ok");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let raw = server.request();
    let split = find_subslice(&raw, b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    assert!(
        head.contains("authorization: bearer oauth-live-token"),
        "{head}"
    );
    assert!(!head.contains("x-api-key"), "{head}");
    assert!(head.contains("anthropic-version: 2023-06-01"), "{head}");
    server.finish();
}

#[test]
fn request_encoding_full() {
    let mut req = request("gpt-4o");
    let mut assistant = Message::assistant("answer");
    assistant.tool_calls = vec![ToolCall {
        id: "call_1".to_string(),
        name: "lookup".to_string(),
        args: serde_json::json!({"q": 1}),
    }];
    req.messages = vec![
        Message::system("sys"),
        Message::user("question"),
        assistant,
        Message::tool_result("call_1", "result"),
    ];
    req.temperature = Some(0.25);
    req.max_tokens = Some(128);
    req.stop = vec!["\n\n".to_string()];
    req.tools = vec![ToolSpec {
        name: "lookup".to_string(),
        description: "look it up".to_string(),
        schema: serde_json::json!({"type":"object","properties":{"q":{"type":"integer"}}}),
    }];

    let server = scripted(&[]);
    let client = client(&server.url());
    let mut stream = client.stream(&req).unwrap();
    let _ = drain(&mut *stream);

    let raw = server.request();
    let split = find_subslice(&raw, b"\r\n\r\n").unwrap();
    let body: serde_json::Value = serde_json::from_slice(&raw[split + 4..]).unwrap();
    assert_eq!(body["temperature"], 0.25);
    assert_eq!(body["max_tokens"], 128);
    assert_eq!(body["stop"][0], "\n\n");
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][2]["tool_calls"][0]["type"], "function");
    assert_eq!(
        body["messages"][2]["tool_calls"][0]["function"]["name"],
        "lookup"
    );
    assert_eq!(
        body["messages"][2]["tool_calls"][0]["function"]["arguments"],
        "{\"q\":1}"
    );
    assert_eq!(body["messages"][3]["tool_call_id"], "call_1");
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["function"]["parameters"]["type"], "object");
    server.finish();
}

#[test]
fn interleaved_tool_indices_aggregate() {
    let events = [
        r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"one","arguments":"{\"x\":"}}]}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"two","arguments":"{\"y\":"}}]}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"1}"}}]}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"function":{"arguments":"2}"}}]}}]}"#,
    ];
    let server = scripted(&events);
    let client = client(&server.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    let mut aggregator = Aggregator::new();
    for delta in drain(&mut *stream) {
        if let Some(call) = delta.tool_call {
            aggregator.add(call);
        }
    }
    let calls = aggregator.finish().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].id, "a");
    assert_eq!(calls[0].name, "one");
    assert_eq!(calls[0].args, serde_json::json!({"x":1}));
    assert_eq!(calls[1].id, "b");
    assert_eq!(calls[1].name, "two");
    assert_eq!(calls[1].args, serde_json::json!({"y":2}));
}

#[test]
fn arguments_256kib_beyond_default_scanner_limit() {
    let fragment = "a".repeat(256 * 1024);
    let payload = format!(
        "{{\"choices\":[{{\"index\":0,\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"big\",\"function\":{{\"name\":\"f\",\"arguments\":\"{fragment}\"}}}}]}}}}]}}"
    );
    let server = scripted(&[&payload]);
    let client = client(&server.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    let deltas = drain(&mut *stream);
    assert_eq!(deltas.len(), 1);
    assert_eq!(
        deltas[0].tool_call.as_ref().unwrap().args_fragment.len(),
        256 * 1024
    );
}

#[test]
fn done_ignores_deltas_queued_after_it() {
    // Append trailing data after [DONE] in the raw response.
    let body = sse_body(&[r#"{"choices":[{"index":0,"delta":{"content":"kept"}}]}"#]);
    let mut body = body;
    body.extend_from_slice(
        b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"leaked\"}}]}\n\n",
    );
    let response = http_response(200, &body, "", false);
    let server = raw_server(move |mut socket| {
        socket.write_all(&response).unwrap();
    });
    let client = client(&server.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    let deltas = drain(&mut *stream);
    assert_eq!(texts(&deltas), "kept");
    assert!(!texts(&deltas).contains("leaked"));
}

#[test]
fn comments_keepalive_crlf_and_unknown_fields() {
    let raw = b": ping\r\n\r\nevent: x\r\nid: 7\r\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"fine\"}}]}\r\n\r\ndata: [DONE]\r\n\r\n";
    let server = raw_server(move |mut socket| {
        socket
            .write_all(&http_response(200, raw, "", false))
            .unwrap();
    });
    let client = client(&server.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    assert_eq!(texts(&drain(&mut *stream)), "fine");
}

#[test]
fn clean_eof_without_done_is_error_and_sticky() {
    let raw = b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"half\"}}]}\n\n";
    let server = raw_server(move |mut socket| {
        socket
            .write_all(&http_response(200, raw, "", false))
            .unwrap();
    });
    let client = client(&server.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    let first = stream.recv().unwrap().unwrap();
    assert_eq!(first.text, "half");
    let err = stream.recv().unwrap_err();
    let pe = provider_error(&err);
    assert_eq!(pe.code, CODE_STREAM);
    assert!(!pe.retryable);
    assert!(err.to_string().contains("[DONE]"));
    let again = stream.recv().unwrap_err();
    assert_eq!(provider_error(&again).code, CODE_STREAM);
}

#[test]
fn utf8_split_inside_emoji_across_writes() {
    let full = "hello 🚀 world";
    let bytes = full.as_bytes();
    let emoji = "🚀".as_bytes();
    let cut = bytes
        .windows(emoji.len())
        .position(|window| window == emoji)
        .unwrap()
        + 2;
    let first = bytes[..cut].to_vec();
    let second = bytes[cut..].to_vec();
    let mut payload = b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"".to_vec();
    payload.extend_from_slice(&first);
    let mut body = payload.clone();
    body.extend_from_slice(&second);
    body.extend_from_slice(b"\"}}]}\n\ndata: [DONE]\n\n");
    let header = http_response(200, &body, "", false);
    let server = raw_server(move |mut socket| {
        socket.write_all(&header).unwrap();
        socket.write_all(&payload).unwrap();
        thread::sleep(Duration::from_millis(80));
        socket.write_all(&body[payload.len()..]).unwrap();
    });
    let client = client(&server.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    assert_eq!(texts(&drain(&mut *stream)), full);
}

#[test]
fn multi_line_data_event_joined() {
    let raw = b"data: {\ndata: \"choices\":[{\"index\":0,\"delta\":{\"content\":\"joined\"}}]\ndata: }\n\ndata: [DONE]\n\n";
    let server = raw_server(move |mut socket| {
        socket
            .write_all(&http_response(200, raw, "", false))
            .unwrap();
    });
    let client = client(&server.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    assert_eq!(texts(&drain(&mut *stream)), "joined");
}

#[test]
fn status_error_table() {
    let cases = [
        (
            500,
            "{\"error\":{\"message\":\"boom\",\"type\":\"internal_error\"}}",
            true,
            "internal_error",
        ),
        (
            429,
            "{\"error\":{\"message\":\"slow\",\"code\":\"rate_limit_error\"}}",
            true,
            "rate_limit_error",
        ),
        (
            502,
            "{\"error\":{\"message\":\"bad\",\"type\":\"server_error\"}}",
            true,
            "server_error",
        ),
        (
            400,
            "{\"error\":{\"message\":\"bad\",\"type\":\"invalid_request_error\"}}",
            false,
            "invalid_request_error",
        ),
        (
            401,
            "{\"error\":{\"message\":\"no\",\"type\":\"unauthorized\"}}",
            false,
            "unauthorized",
        ),
        (403, "", false, "forbidden"),
        (
            404,
            "{\"error\":{\"message\":\"missing\",\"type\":\"not_found\"}}",
            false,
            "not_found",
        ),
    ];
    for (status, body, retryable, code) in cases {
        let response = http_response(status, body.as_bytes(), "", false);
        let server = raw_server(move |mut socket| {
            socket.write_all(&response).unwrap();
        });
        let client = client(&server.url());
        let err = client
            .stream(&request("gpt-4o"))
            .err()
            .expect("expected error");
        let pe = provider_error(&err);
        assert_eq!(pe.status, status as i32, "status {status}");
        assert_eq!(pe.retryable, retryable, "status {status}");
        assert_eq!(pe.code, code, "status {status}");
    }
}

#[test]
fn error_body_is_clipped() {
    let body = "x".repeat(64 * 1024);
    let response = http_response(400, body.as_bytes(), "", false);
    let server = raw_server(move |mut socket| {
        socket.write_all(&response).unwrap();
    });
    let client = client(&server.url());
    let err = client
        .stream(&request("gpt-4o"))
        .err()
        .expect("expected error");
    let pe = provider_error(&err);
    assert!(pe.body.len() <= MAX_ERROR_BODY + 32);
    assert!(pe.body.ends_with("(truncated)"));
}

#[test]
fn error_advisor_can_override_retry_code_and_message() {
    let response = http_response(
        418,
        b"{\"error\":{\"message\":\"teapot\",\"type\":\"teapot_error\"}}",
        "",
        false,
    );
    let server = raw_server(move |mut socket| {
        socket.write_all(&response).unwrap();
    });
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorder = seen.clone();
    let client = new_client(Options {
        base_url: server.url(),
        api_key: TEST_KEY.to_string(),
        api_key_provider: None,
        api: None,
        ca_file: None,
        error_advisor: Some(Arc::new(move |context| {
            recorder.lock().unwrap().push((
                context.model.clone(),
                context.phase.clone(),
                context.error.status,
                context.error.retryable,
                context.error.body.clone(),
            ));
            if context.error.status != 418 {
                return None;
            }
            Some(h_agent_llm::ProviderErrorAdvice {
                retryable: Some(true),
                retry_after: Some(Duration::from_millis(1500)),
                code: Some("provider_retry_later".to_string()),
                message: Some("retry after a short pause".to_string()),
            })
        })),
        ..Options::default()
    });
    let err = client
        .stream(&request("advisor-model"))
        .err()
        .expect("expected error");
    let pe = provider_error(&err);
    assert_eq!(pe.status, 418);
    assert!(pe.retryable, "advisor made this retryable");
    assert_eq!(pe.retry_after, Duration::from_millis(1500));
    assert_eq!(pe.code, "provider_retry_later");
    assert_eq!(pe.message, "retry after a short pause");
    assert!(pe.body.contains("teapot"));
    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "advisor-model");
    assert_eq!(calls[0].1, "chat");
    assert_eq!(calls[0].2, 418);
    assert!(!calls[0].3);
    assert!(calls[0].4.contains("teapot_error"));
}

#[test]
fn retry_after_seconds_and_http_date() {
    assert_eq!(parse_retry_after("7"), Duration::from_secs(7));
    assert_eq!(parse_retry_after("soon-ish"), Duration::ZERO);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let future = now + Duration::from_secs(30);
    let secs = future.as_secs();
    let date = "Thu, 01 Jan 1970 00:00:00 GMT";
    assert_eq!(parse_retry_after(date), Duration::ZERO);
    // A dynamic HTTP date roughly 30 seconds out.
    let dynamic = http_date_from_epoch(secs);
    let parsed = parse_retry_after(&dynamic);
    assert!(
        parsed >= Duration::from_secs(25) && parsed <= Duration::from_secs(30),
        "{dynamic} -> {parsed:?}"
    );
}

fn http_date_from_epoch(epoch: u64) -> String {
    let total_days = (epoch / 86_400) as i64;
    let seconds = epoch % 86_400;
    let (year, month, day) = civil_from_days(total_days);
    let weekday =
        ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][(total_days + 4).rem_euclid(7) as usize];
    let month_name = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][month as usize - 1];
    format!(
        "{weekday}, {day:02} {month_name} {year:04} {:02}:{:02}:{:02} GMT",
        seconds / 3600,
        (seconds % 3600) / 60,
        seconds % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month as u32, day as u32)
}

#[test]
fn retry_after_header_on_429_is_retryable() {
    let response = http_response(
        429,
        b"{\"error\":{\"message\":\"slow\",\"type\":\"rate_limited\"}}",
        "Retry-After: 7\r\n",
        false,
    );
    let server = raw_server(move |mut socket| {
        socket.write_all(&response).unwrap();
    });
    let client = client(&server.url());
    let err = client
        .stream(&request("gpt-4o"))
        .err()
        .expect("expected error");
    let pe = provider_error(&err);
    assert!(pe.retryable);
    assert_eq!(pe.retry_after, Duration::from_secs(7));
}

#[test]
fn transport_error_on_closed_port() {
    // A freed port is not a private resource. Another test binding `:0` at the
    // same moment can be handed the number this test just released, and then
    // "the connection must fail" is simply not true. Retry with a fresh port
    // rather than pretending the race does not exist: what is being asserted is
    // the *shape* of the error, not the state of one particular port.
    for _ in 0..5 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        drop(listener);
        let client = client(&url);
        match client.stream(&request("gpt-4o")) {
            // Somebody else took the port in between; the next iteration gets a
            // different one.
            Ok(stream) => {
                drop(stream);
                continue;
            }
            Err(err) => {
                let pe = provider_error(&err);
                assert_eq!(pe.code, CODE_TRANSPORT);
                assert!(pe.retryable);
                assert_eq!(pe.status, 0);
                return;
            }
        }
    }
    panic!("every closed port was taken by another process within the retry budget");
}

#[test]
fn close_unblocks_blocked_recv() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let _request = read_request(&mut socket);
        // Write headers with a Content-Length but no body, then stay open.
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 100\r\nConnection: close\r\n\r\n")
            .unwrap();
        thread::sleep(Duration::from_secs(2));
    });
    let client = client(&url);
    let mut stream = client.stream_open(&request("gpt-4o")).unwrap();
    let canceller = stream.canceller();
    let started = Instant::now();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        canceller.close();
    });
    let err = stream.recv().unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(provider_error(&err).code, CODE_CLOSED);
    stream.close(); // idempotent
    assert_eq!(
        provider_error(&stream.recv().unwrap_err()).code,
        CODE_CLOSED
    );
    handle.join().unwrap();
}

#[test]
fn close_is_safe_after_an_error() {
    let server = scripted(&[r#"{"error":{"message":"boom","type":"server_busy"}}"#]);
    let client = client(&server.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    let err = stream.recv().unwrap_err();
    assert_eq!(provider_error(&err).code, "server_busy");
    stream.close();
    assert_eq!(stream.recv().unwrap_err().to_string(), err.to_string());
}

#[test]
fn midstream_error_keeps_partial_text() {
    let events = [
        r#"{"choices":[{"index":0,"delta":{"content":"partial"}}]}"#,
        r#"{"error":{"message":"busy","type":"server_busy"}}"#,
    ];
    let server = scripted(&events);
    let client = client(&server.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    let first = stream.recv().unwrap().unwrap();
    assert_eq!(first.text, "partial");
    let err = stream.recv().unwrap_err();
    let pe = provider_error(&err);
    assert_eq!(pe.code, "server_busy");
    assert!(!pe.retryable);
    assert!(!err.to_string().contains(TEST_KEY));
}

#[test]
fn invalid_request_fails_before_connecting() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let client = client(&url);
    let bad = Request {
        model: String::new(),
        messages: vec![],
        tools: vec![],
        temperature: None,
        top_p: None,
        reasoning_effort: None,
        max_tokens: None,
        stop: vec![],
    };
    let err = client.stream(&bad).err().expect("expected error");
    let pe = provider_error(&err);
    assert_eq!(pe.code, CODE_INVALID_REQUEST);
    assert_eq!(pe.status, 0);
    assert!(!pe.retryable);
}

#[test]
fn new_defaults_precedence_and_bad_urls() {
    let _guard = env_lock();
    // FIXME: Audit that the environment access only happens in single-threaded code.
    unsafe { std::env::remove_var("H_AGENT_BASE_URL") };
    // FIXME: Audit that the environment access only happens in single-threaded code.
    unsafe { std::env::remove_var("H_AGENT_API_KEY") };
    let client = Client::new(Options::default()).unwrap();
    assert_eq!(client.base_url(), "https://api.openai.com/v1");

    for bad in ["api.openai.com/v1", "ftp://example.com", "https://", "://"] {
        assert!(
            Client::new(Options {
                base_url: bad.to_string(),
                ..Default::default()
            })
            .is_err(),
            "{bad}"
        );
    }

    // Environment fallback: observe both values through a local server.
    let server = scripted(&[]);
    // FIXME: Audit that the environment access only happens in single-threaded code.
    unsafe { std::env::set_var("H_AGENT_BASE_URL", format!("{}/", server.url())) };
    // FIXME: Audit that the environment access only happens in single-threaded code.
    unsafe { std::env::set_var("H_AGENT_API_KEY", "env-key") };
    let client = Client::new(Options::default()).unwrap();
    assert_eq!(client.base_url(), server.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    let _ = drain(&mut *stream);
    let raw = server.request();
    let head = String::from_utf8_lossy(&raw[..find_subslice(&raw, b"\r\n\r\n").unwrap()]);
    assert!(head.contains("Bearer env-key"), "{head}");

    // Options override the environment, including trailing-slash trimming.
    let server2 = scripted(&[]);
    let client = Client::new(Options {
        base_url: format!("{}/", server2.url()),
        api_key: "option-key".to_string(),
        api_key_provider: None,
        api: None,
        ca_file: None,
        ..Options::default()
    })
    .unwrap();
    assert_eq!(client.base_url(), server2.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    let _ = drain(&mut *stream);
    let raw = server2.request();
    let head = String::from_utf8_lossy(&raw[..find_subslice(&raw, b"\r\n\r\n").unwrap()]);
    assert!(head.contains("Bearer option-key"), "{head}");
    assert!(!head.contains("env-key"), "{head}");
    server.finish();
    server2.finish();

    // FIXME: Audit that the environment access only happens in single-threaded code.
    unsafe { std::env::remove_var("H_AGENT_BASE_URL") };
    // FIXME: Audit that the environment access only happens in single-threaded code.
    unsafe { std::env::remove_var("H_AGENT_API_KEY") };
}

#[test]
fn omits_auth_header_without_key() {
    let server = scripted(&[]);
    let client = new_client(Options {
        base_url: server.url(),
        api_key: String::new(),
        api_key_provider: None,
        api: None,
        ca_file: None,
        ..Options::default()
    });
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    let _ = drain(&mut *stream);
    let raw = server.request();
    let head = String::from_utf8_lossy(&raw[..find_subslice(&raw, b"\r\n\r\n").unwrap()]);
    assert!(!head.to_ascii_lowercase().contains("authorization"));
    server.finish();
}

#[test]
fn codex_adds_its_account_and_store_headers_and_a_false_store() {
    let server = scripted(&[]);
    let payload = r#"{"https://api.openai.com/auth":{"chatgpt_account_id":"acct-7"}}"#;
    let jwt = format!(
        "{}.{}.sig",
        h_agent_core::codec::base64_encode(br#"{"alg":"none"}"#, true),
        h_agent_core::codec::base64_encode(payload.as_bytes(), true)
    );
    let client = new_client(Options {
        base_url: server.url(),
        api_key: jwt,
        api_key_provider: None,
        api: Some(openai::Api::Codex),
        ca_file: None,
        ..Options::default()
    });
    let mut stream = client.stream(&request("gpt-5-codex")).unwrap();
    let _ = drain(&mut *stream);
    let raw = server.request();
    let split = find_subslice(&raw, b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&raw[..split]);
    let body = String::from_utf8_lossy(&raw[split + 4..]);
    assert!(head.starts_with("POST /v1/responses "), "{head}");
    assert!(head.contains("chatgpt-account-id: acct-7"), "{head}");
    assert!(
        head.contains("OpenAI-Beta: responses=experimental"),
        "{head}"
    );
    assert!(head.contains("originator: h"), "{head}");
    assert!(head.contains("Authorization: Bearer "), "{head}");
    assert!(body.contains(r#""store":false"#), "{body}");
    server.finish();
}

#[test]
fn anthropic_oauth_gets_identity_headers_and_a_system_prefix() {
    let server = scripted(&[]);
    let client = new_client(Options {
        base_url: server.url(),
        api_key: "sk-ant-oat-test".to_string(),
        api_key_provider: Some(Arc::new(|| Ok("sk-ant-oat-test".to_string()))),
        base_url_provider: None,
        api: Some(openai::Api::Anthropic),
        ca_file: None,
        system_prefix: "You are Claude Code, Anthropic's official CLI for Claude.".to_string(),
        extra_headers: vec![
            ("anthropic-beta".to_string(), "oauth-2025-04-20".to_string()),
            ("x-app".to_string(), "cli".to_string()),
        ],
        cache: Default::default(),
        request_preparer: None,
        error_advisor: None,
    });
    let mut stream = client.stream(&request("claude")).unwrap();
    let _ = drain(&mut *stream);
    let raw = server.request();
    let split = find_subslice(&raw, b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&raw[..split]);
    let body = String::from_utf8_lossy(&raw[split + 4..]);
    assert!(head.contains("anthropic-beta: oauth-2025-04-20"), "{head}");
    assert!(head.contains("x-app: cli"), "{head}");
    assert!(
        head.contains("Authorization: Bearer sk-ant-oat-test"),
        "{head}"
    );
    assert!(!head.contains("x-api-key"), "{head}");
    let value: serde_json::Value = serde_json::from_str(&body).expect("json body");
    let system = value
        .get("system")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    assert!(
        system.starts_with("You are Claude Code, Anthropic's official CLI for Claude."),
        "{system}"
    );
    server.finish();
}

#[test]
fn errors_never_leak_the_api_key() {
    let response = http_response(401, b"{\"error\":{\"message\":\"nope\"}}", "", false);
    let server = raw_server(move |mut socket| {
        socket.write_all(&response).unwrap();
    });
    let client = client(&server.url());
    let err = client
        .stream(&request("gpt-4o"))
        .err()
        .expect("expected error");
    assert!(!err.to_string().contains(TEST_KEY));
    assert!(!provider_error(&err).body.contains(TEST_KEY));
    assert!(!format!("{:?}", provider_error(&err)).contains(TEST_KEY));
}

#[test]
fn truncated_chunked_body_is_stream_error_with_partial_text() {
    let mut raw = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
    let chunk = b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"half\"}}]}\n\n";
    raw.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
    raw.extend_from_slice(chunk);
    raw.extend_from_slice(b"\r\n");
    // Stop mid-stream: no zero chunk, socket closes.
    let server = raw_server(move |mut socket| {
        socket.write_all(&raw).unwrap();
    });
    let client = client(&server.url());
    let mut stream = client.stream(&request("gpt-4o")).unwrap();
    let first = stream.recv().unwrap().unwrap();
    assert_eq!(first.text, "half");
    let err = stream.recv().unwrap_err();
    assert_eq!(provider_error(&err).code, CODE_STREAM);
    assert_eq!(provider_error(&err).status, 0);
    assert!(!provider_error(&err).retryable);
}

// ---------------------------------------------------------------------------
// Private-CA trust store. These tests never touch a socket: they exercise the
// root-store builder directly, so they stay deterministic and offline.
// ---------------------------------------------------------------------------

/// A fixed, public self-signed CA certificate (basicConstraints CA:TRUE,
/// keyUsage keyCertSign). The matching private key was discarded; only the
/// certificate is needed to grow a trust store.
const TEST_CA_PEM: &str = "\
-----BEGIN CERTIFICATE-----
MIIC/zCCAeegAwIBAgIIEwKZJtVQYs4wDQYJKoZIhvcNAQELBQAwLTETMBEGA1UEChMKRm9yZ2Ug\
VGVzdDEWMBQGA1UEAxMNZm9yZ2UtdGVzdC1jYTAeFw0yNjExMTUxMzE1NTVaFw0zNjExMTYxMzE1\
NTVaMC0xEzARBgNVBAoTCkZvcmdlIFRlc3QxFjAUBgNVBAMTDWZvcmdlLXRlc3QtY2EwggEiMA0G\
CSqGSIb3DQEBAQUAA4IBDwAwggEKAoIBAQDmuD1WbHXnY0CWEbST+1S189WsFuqYXrnlriy57yv0\
2QuM3bp8D6U4SgejrTPu/YPuXk3oA/6bziuvADKhanqV6jv75MwEfaZ2+Y5JQ2jUwoCRquTbURFJ\
pketgcG4fVT4y1rTfsWOUKT9a65+FEAaellKoPbZp10MVh2yM+3xxaiQaAS5i74vCDbYd/QZyp5S\
dIYhd6EIJDOkKG1gyGzLIgxG3lwGrPTnwp75N0+RGvwov+gTiM0RrSS+tjREmJ7op8xrlYcQ8A5j\
Ul/NrGd5P/sCbKMauFxY0lrC7oCu25F1h3TKQyfmP/DetPyx4tOsl2lVf0ORNJEeK38S+iGlAgMB\
AAGjIzAhMA8GA1UdEwEB/wQFMAMBAf8wDgYDVR0PAQH/BAQDAgEGMA0GCSqGSIb3DQEBCwUAA4IB\
AQA/5iDto4+ao19jvfUXj3wsl4NZBBLT//JhF6KrNZ6moYTw+xbD6Ay/gvDu30XMliu38VdeCMKY\
zrPXIYHkbEJQ/k8ZTyTBKasn/GEtq0MSkXLdJyf78x/ZfPWF/Rr8TMjkNbOhy6HA8mX0e2Qklrdq\
dudgfmBCdDxDWZkn86KtngcYXt3tXnyoexkme1cdmIHm/lniLxtoueYJT9uJ4xLw4trHus1XdZBz\
VjSgpWaI+pcdiCEXVH7KMOl4SfVzD+x1jsq5q5u6sLuyTmNcjWGxb1zV3KtfE3BG5f54KLvMPqY+\
ay0BY4Kmh4QFxaX/6qD1/L8xQ+Jh3ATMzgvQNjl8
-----END CERTIFICATE-----
";

/// A unique scratch directory per call, so parallel tests never collide.
fn unique_temp_dir(tag: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("agent-llm-ca-{}-{}-{}", std::process::id(), tag, n));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn default_tls_roots_are_only_the_webpki_bundle() {
    let roots = openai::build_root_store(None).unwrap();
    assert_eq!(roots.len(), webpki_roots::TLS_SERVER_ROOTS.len());
    assert!(!roots.is_empty());
}

#[test]
fn configured_ca_is_added_to_the_public_roots() {
    let dir = unique_temp_dir("ca-ok");
    let path = dir.join("ca.pem");
    std::fs::write(&path, TEST_CA_PEM).unwrap();

    let roots = openai::build_root_store(Some(&path)).unwrap();
    // The private CA is added *on top of* the public bundle, not swapped in.
    assert_eq!(roots.len(), webpki_roots::TLS_SERVER_ROOTS.len() + 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_ca_file_is_a_typed_io_error() {
    let dir = unique_temp_dir("ca-missing");
    let path = dir.join("does-not-exist.pem");

    let err = openai::build_root_store(Some(&path)).unwrap_err();
    assert_eq!(err.kind(), h_agent_core::ErrorKind::Io);
    let pe = provider_error(&err);
    assert_eq!(pe.code, CODE_TRANSPORT);
    assert!(!pe.retryable);
    let text = err.to_string();
    assert!(text.contains("CA file"), "{text}");
    assert!(!text.contains("-----BEGIN"), "{text}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn client_new_reports_a_bad_ca_file_before_any_connection() {
    let dir = unique_temp_dir("ca-client-new");
    let path = dir.join("absent.pem");

    let err = Client::new(Options {
        base_url: "https://api.openai.com/v1".to_string(),
        api_key: String::new(),
        api_key_provider: None,
        api: None,
        ca_file: Some(path),
        ..Options::default()
    })
    .err()
    .expect("expected a CA configuration error");
    assert_eq!(err.kind(), h_agent_core::ErrorKind::Io);
    let pe = provider_error(&err);
    assert_eq!(pe.code, CODE_TRANSPORT);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn malformed_ca_pem_is_a_typed_invalid_error() {
    let dir = unique_temp_dir("ca-bad");
    let path = dir.join("bad.pem");
    std::fs::write(
        &path,
        "-----BEGIN CERTIFICATE-----\nnot base64!!!\n-----END CERTIFICATE-----\n",
    )
    .unwrap();

    let err = openai::build_root_store(Some(&path)).unwrap_err();
    assert_eq!(err.kind(), h_agent_core::ErrorKind::Invalid);
    let pe = provider_error(&err);
    assert_eq!(pe.code, CODE_TRANSPORT);
    // The message names the file but never echoes its bytes.
    let text = err.to_string();
    assert!(
        text.contains("CA PEM") || text.contains("CA file"),
        "{text}"
    );
    assert!(!text.contains("not base64"), "{text}");
    assert!(!text.contains("-----BEGIN"), "{text}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ca_file_without_certificates_is_a_typed_invalid_error() {
    let dir = unique_temp_dir("ca-empty");
    let path = dir.join("empty.pem");
    std::fs::write(&path, "").unwrap();

    let err = openai::build_root_store(Some(&path)).unwrap_err();
    assert_eq!(err.kind(), h_agent_core::ErrorKind::Invalid);
    let pe = provider_error(&err);
    assert_eq!(pe.code, CODE_TRANSPORT);
    assert!(!err.to_string().contains("-----BEGIN"));

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Non-text message parts
// ---------------------------------------------------------------------------

/// The bytes 0x89 0x50 0x4E 0x47 are a PNG signature; base64 of a three-byte
/// payload is what makes padding appear, so the encoder is checked against a
/// value computed outside this crate.
const TINY_PNG: [u8; 4] = [0x89, 0x50, 0x4E, 0x47];

#[test]
fn a_message_without_parts_still_encodes_as_a_bare_string() {
    // This is the compatibility guarantee: every existing frozen fixture and
    // every provider that only understands strings must see exactly what it
    // saw before parts existed.
    let server =
        scripted(&[r#"{"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]}"#]);
    let client = client(&server.url());
    let mut req = request("gpt-4o-mini");
    req.messages = vec![
        Message::system("sys"),
        Message::user("question"),
        Message::assistant("answer"),
    ];
    let mut stream = client.stream(&req).unwrap();
    let _ = drain(&mut *stream);

    let raw = server.request();
    let split = find_subslice(&raw, b"\r\n\r\n").unwrap();
    let body: serde_json::Value = serde_json::from_slice(&raw[split + 4..]).unwrap();
    assert_eq!(body["messages"][0]["content"], "sys");
    assert_eq!(body["messages"][1]["content"], "question");
    assert_eq!(body["messages"][2]["content"], "answer");
    // Array form means the encoder took the parts path; it must not.
    for message in body["messages"].as_array().unwrap() {
        assert!(
            message["content"].is_string(),
            "a partless message must encode as a string: {message}"
        );
    }
    server.finish();
}

#[test]
fn an_image_part_encodes_as_a_data_uri_in_the_array_form() {
    let server = scripted(&[
        r#"{"choices":[{"index":0,"delta":{"content":"seen"},"finish_reason":"stop"}]}"#,
    ]);
    let client = client(&server.url());
    let mut req = request("gpt-4o-mini");
    req.messages = vec![Message::user("what is this?")
        .with_parts(vec![ContentPart::image("image/png", TINY_PNG.to_vec())])];
    let mut stream = client.stream(&req).unwrap();
    let _ = drain(&mut *stream);

    let raw = server.request();
    let split = find_subslice(&raw, b"\r\n\r\n").unwrap();
    let body: serde_json::Value = serde_json::from_slice(&raw[split + 4..]).unwrap();
    let content = &body["messages"][0]["content"];
    assert!(
        content.is_array(),
        "a message with parts must use the array form: {content}"
    );
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[0]["text"], "what is this?");
    assert_eq!(content[1]["type"], "image_url");
    // base64 of 89 50 4E 47 is "iVBORw==": 4 bytes leave one padding character.
    // The expected string was produced by an outside tool, not by this encoder.
    assert_eq!(
        content[1]["image_url"]["url"],
        "data:image/png;base64,iVBORw=="
    );
    server.finish();
}

#[test]
fn an_audio_part_encodes_as_input_audio() {
    let server = scripted(&[
        r#"{"choices":[{"index":0,"delta":{"content":"heard"},"finish_reason":"stop"}]}"#,
    ]);
    let client = client(&server.url());
    let mut req = request("gpt-4o-audio-preview");
    req.messages =
        vec![Message::user("listen")
            .with_parts(vec![ContentPart::audio("audio/wav", b"RIFF".to_vec())])];
    let mut stream = client.stream(&req).unwrap();
    let _ = drain(&mut *stream);

    let raw = server.request();
    let split = find_subslice(&raw, b"\r\n\r\n").unwrap();
    let body: serde_json::Value = serde_json::from_slice(&raw[split + 4..]).unwrap();
    let content = &body["messages"][0]["content"];
    assert!(
        content.is_array(),
        "audio must force the array form: {content}"
    );
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[1]["type"], "input_audio");
    assert_eq!(content[1]["input_audio"]["format"], "wav");
    // base64 of "RIFF" is "UklGRg==", checked outside this encoder.
    assert_eq!(content[1]["input_audio"]["data"], "UklGRg==");
    server.finish();
}

#[test]
fn an_unsupported_video_part_becomes_a_named_text_note() {
    let server =
        scripted(&[r#"{"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]}"#]);
    let client = client(&server.url());
    let mut req = request("gpt-4o-mini");
    req.messages =
        vec![Message::user("watch").with_parts(vec![ContentPart::video("video/mp4", vec![0, 1])])];
    let mut stream = client.stream(&req).unwrap();
    let _ = drain(&mut *stream);

    let raw = server.request();
    let split = find_subslice(&raw, b"\r\n\r\n").unwrap();
    let body: serde_json::Value = serde_json::from_slice(&raw[split + 4..]).unwrap();
    let content = &body["messages"][0]["content"];
    assert_eq!(content[1]["type"], "text");
    assert!(
        content[1]["text"]
            .as_str()
            .unwrap()
            .contains("video/mp4 omitted"),
        "{content}"
    );
    server.finish();
}

#[test]
fn several_images_and_text_parts_are_ordered_as_given() {
    let server =
        scripted(&[r#"{"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]}"#]);
    let client = client(&server.url());
    let mut req = request("gpt-4o-mini");
    req.messages = vec![Message::user("first").with_parts(vec![
        ContentPart::text("a caption"),
        ContentPart::image("image/png", vec![0x89, 0x50]),
    ])];
    let mut stream = client.stream(&req).unwrap();
    let _ = drain(&mut *stream);

    let raw = server.request();
    let split = find_subslice(&raw, b"\r\n\r\n").unwrap();
    let body: serde_json::Value = serde_json::from_slice(&raw[split + 4..]).unwrap();
    let content = body["messages"][0]["content"]
        .as_array()
        .expect("array form");
    assert_eq!(content.len(), 3);
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[0]["text"], "first");
    assert_eq!(content[1]["type"], "text");
    assert_eq!(content[1]["text"], "a caption");
    assert_eq!(content[2]["type"], "image_url");
    // Two bytes pad once: "iVA=".
    assert_eq!(content[2]["image_url"]["url"], "data:image/png;base64,iVA=");
    server.finish();
}

#[test]
fn base64_matches_the_standard_alphabet_at_every_padding_length() {
    // The three remainder cases, each against a value computed elsewhere:
    // 3 bytes -> no padding, 4 -> one, 5 -> two.
    assert_eq!(
        openai::encode_message_image_uri("image/png", b"abc"),
        "data:image/png;base64,YWJj"
    );
    assert_eq!(
        openai::encode_message_image_uri("image/png", b"abcd"),
        "data:image/png;base64,YWJjZA=="
    );
    assert_eq!(
        openai::encode_message_image_uri("image/png", b"abcde"),
        "data:image/png;base64,YWJjZGU="
    );
}

#[test]
fn parts_do_not_appear_in_the_contract_json() {
    // `Message` is compared byte for byte against frozen fixtures elsewhere; the
    // parts field is for the wire only and must not leak into that JSON.
    let message = Message::user("hi").with_parts(vec![ContentPart::image("image/png", vec![1, 2])]);
    let json = serde_json::to_string(&message).unwrap();
    assert!(!json.contains("parts"), "{json}");
    assert!(!json.contains("image/png"), "{json}");
    assert_eq!(json, r#"{"role":"user","content":"hi"}"#);
}

#[test]
fn an_image_only_message_is_not_rejected_as_empty() {
    let req = Request {
        model: "gpt-4o".to_string(),
        messages: vec![
            Message::user("").with_parts(vec![ContentPart::image("image/png", vec![1, 2, 3])])
        ],
        tools: vec![],
        temperature: None,
        top_p: None,
        reasoning_effort: None,
        max_tokens: None,
        stop: vec![],
    };
    req.validate().expect("an image-only message has content");
}

#[test]
fn uncached_input_is_the_split_of_an_inclusive_prompt_count() {
    // DeepSeek documents prompt_tokens as cache-hit + cache-miss, so the
    // uncached part is a subtraction while input_tokens stays the raw number.
    let payload = r#"{"choices":[{"index":0,"delta":{}}],"usage":{"prompt_tokens":100,"completion_tokens":5,"prompt_cache_hit_tokens":40}}"#;
    let deltas = sse::decode_event(payload).unwrap();
    let usage = deltas.iter().find_map(|d| d.usage.as_ref()).unwrap();
    assert_eq!(usage.input_tokens, 100);
    assert_eq!(usage.uncached_input_tokens, Some(60));

    // Every input token was a hit: the decoder still reports Some(0) so the
    // payload can write the zero instead of dropping the member.
    let all_hit = r#"{"choices":[{"index":0,"delta":{}}],"usage":{"prompt_tokens":40,"completion_tokens":5,"prompt_cache_hit_tokens":40}}"#;
    let deltas = sse::decode_event(all_hit).unwrap();
    let usage = deltas.iter().find_map(|d| d.usage.as_ref()).unwrap();
    assert_eq!(usage.uncached_input_tokens, Some(0));

    // No input count at all: the split is unknown, which is not the same as 0.
    let missing = r#"{"choices":[{"index":0,"delta":{}}],"usage":{"completion_tokens":5,"cache_read_input_tokens":7}}"#;
    let deltas = sse::decode_event(missing).unwrap();
    let usage = deltas.iter().find_map(|d| d.usage.as_ref()).unwrap();
    assert_eq!(usage.uncached_input_tokens, None);
}

#[test]
fn gemini_stream_keeps_reading_after_finish_reason_for_usage() {
    let body = [
        r#"data: {"candidates":[{"content":{"parts":[{"text":"hi"}]},"finishReason":"STOP"}]}"#,
        r#"data: {"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2,"cachedContentTokenCount":4}}"#,
    ]
    .join("\n\n")
        + "\n\n";
    let server = raw_server(move |mut socket| {
        socket
            .write_all(&http_response(200, body.as_bytes(), "", false))
            .unwrap();
    });
    let client = client_with_api(&server.url(), openai::Api::Gemini);
    let mut stream = client.stream(&request("auto/model")).unwrap();
    let deltas = drain(&mut *stream);
    assert_eq!(texts(&deltas), "hi");
    let usage = deltas.iter().find_map(|d| d.usage.as_ref()).unwrap();
    assert_eq!(usage.input_tokens, 10);
    assert_eq!(usage.cache_read_tokens, 4);
}

#[test]
fn responses_stream_decodes_tool_call_and_completed_usage() {
    let body = [
        r#"data: {"type":"response.output_text.delta","delta":"hi"}"#,
        r#"data: {"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"fs_read","arguments":""}}"#,
        r#"data: {"type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"path\":\"README.md\"}"}"#,
        r#"data: {"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":10,"output_tokens":2,"input_tokens_details":{"cached_tokens":4}}}}"#,
    ]
    .join("\n\n")
        + "\n\n";
    let server = raw_server(move |mut socket| {
        socket
            .write_all(&http_response(200, body.as_bytes(), "", false))
            .unwrap();
    });
    let client = client_with_api(&server.url(), openai::Api::Responses);
    let mut stream = client.stream(&request("gpt-test")).unwrap();
    let deltas = drain(&mut *stream);
    assert_eq!(texts(&deltas), "hi");
    let call = deltas.iter().find_map(|d| d.tool_call.as_ref()).unwrap();
    assert_eq!(call.id, "call_1");
    assert_eq!(call.name, "fs_read");
    let arguments: String = deltas
        .iter()
        .filter_map(|d| d.tool_call.as_ref())
        .map(|call| call.args_fragment.as_str())
        .collect();
    assert_eq!(arguments, r#"{"path":"README.md"}"#);
    let usage = deltas.iter().find_map(|d| d.usage.as_ref()).unwrap();
    assert_eq!(usage.input_tokens, 10);
    assert_eq!(usage.cache_read_tokens, 4);
}

#[test]
fn generation_defaults_reach_the_chat_wire_only_when_set() {
    let server = scripted(&[]);
    let mut req = request("gpt-test");
    req.temperature = Some(0.35);
    req.top_p = Some(0.8);
    req.reasoning_effort = Some("high".into());
    req.max_tokens = Some(4096);
    let mut stream = client(&server.url()).stream(&req).unwrap();
    let _ = drain(&mut *stream);
    let raw = server.request();
    let body_start = find_subslice(&raw, b"\r\n\r\n").unwrap() + 4;
    let body: serde_json::Value = serde_json::from_slice(&raw[body_start..]).unwrap();
    assert_eq!(body["temperature"], 0.35);
    assert_eq!(body["top_p"], 0.8);
    assert_eq!(body["reasoning_effort"], "high");
    assert_eq!(body["max_tokens"], 4096);
}

#[test]
fn absent_generation_defaults_stay_off_the_chat_wire() {
    let server = scripted(&[]);
    let mut stream = client(&server.url()).stream(&request("gpt-test")).unwrap();
    let _ = drain(&mut *stream);
    let raw = server.request();
    let body_start = find_subslice(&raw, b"\r\n\r\n").unwrap() + 4;
    let body: serde_json::Value = serde_json::from_slice(&raw[body_start..]).unwrap();
    assert!(body.get("temperature").is_none());
    assert!(body.get("top_p").is_none());
    assert!(body.get("reasoning_effort").is_none());
    assert!(body.get("max_tokens").is_none());
}
