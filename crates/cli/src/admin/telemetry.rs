//! Opt-in telemetry: one OpenTelemetry-shaped span per turn.
//!
//! Two sinks, both off until an environment variable names one:
//!
//! - `H_AGENT_OTEL_FILE` writes JSON Lines to a file. A collector's
//!   `filelog` receiver can read it, and a local operator can read it with `jq`.
//! - `H_AGENT_OTLP_ENDPOINT` POSTs OTLP/JSON to that URL, e.g.
//!   `http://127.0.0.1:4318/v1/traces`. This one used to be refused on the
//!   grounds that it would grow a second network stack; that reason expired when
//!   `h-agent-net` arrived for the market client, so the sink now reuses
//!   it and there is still exactly one HTTP client in the tree.
//!
//! Both may be set at once. A failed export never fails a turn: it is reported
//! on stderr once and then dropped, because a collector being down is not a
//! reason to lose the answer the user already paid for.
//!
//! Prices are opt-in too: `H_AGENT_PRICE_INPUT_PER_M`,
//! `H_AGENT_PRICE_OUTPUT_PER_M` and `H_AGENT_PRICE_CACHED_PER_M` are USD per
//! million tokens. With no price set, the span says `priced: false` rather than
//! inventing a zero-dollar cost.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use h_agent_agent::{Dispatch, EventView};
use serde_json::{json, Value};

/// The `service.name` every span carries.
const SERVICE_NAME: &str = "h-agent";

#[derive(Default, Clone, Copy)]
struct Usage {
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    /// The part of `input` billed without a cache hit, when the decoder could
    /// split it. `None` means the provider did not report the split.
    uncached_input: Option<i64>,
    /// Set when any message in the turn omitted the split, so the total is not
    /// silently treated as complete.
    uncached_missing: bool,
}

pub fn dispatch(session: &str, model: &str, provider: &str) -> Dispatch {
    let file = std::env::var("H_AGENT_OTEL_FILE")
        .ok()
        .map(|path| path.trim().to_string())
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    let otlp = match std::env::var("H_AGENT_OTLP_ENDPOINT") {
        Ok(endpoint) if !endpoint.trim().is_empty() => {
            let endpoint = endpoint.trim().to_string();
            if endpoint.starts_with("http://") || endpoint.starts_with("https://") {
                Some(endpoint)
            } else {
                // Refused out loud, before the first turn: an endpoint that is
                // neither http nor https would fail on every export later, and a
                // warning nobody sees until then is not a warning.
                eprintln!(
                    "agent otel: H_AGENT_OTLP_ENDPOINT={endpoint:?} is not an \
                     http(s) URL; OTLP export is off"
                );
                None
            }
        }
        _ => None,
    };
    if file.is_none() && otlp.is_none() {
        return Dispatch::default();
    }
    let session = session.to_string();
    let model = model.to_string();
    let provider = provider.to_string();
    let warned = Arc::new(AtomicBool::new(false));
    let turns: Arc<Mutex<BTreeMap<u32, Usage>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let state = Arc::clone(&turns);
    Dispatch::default().on_emit(Arc::new(move |event: &EventView<'_>| {
        let Some(payload) = event.payload else {
            return;
        };
        match event.typ {
            "assistant/message" => {
                let Some(usage) = payload.get("usage") else {
                    return;
                };
                let mut turns = match state.lock() {
                    Ok(turns) => turns,
                    Err(poison) => poison.into_inner(),
                };
                let slot = turns.entry(event.turn).or_default();
                slot.input += int(usage, "inputTokens");
                slot.output += int(usage, "outputTokens");
                slot.cache_read += int(usage, "cacheReadTokens");
                slot.cache_write += int(usage, "cacheWriteTokens");
                match usage.get("uncachedInputTokens").and_then(Value::as_i64) {
                    Some(uncached) => {
                        slot.uncached_input = Some(slot.uncached_input.unwrap_or(0) + uncached);
                    }
                    None => slot.uncached_missing = true,
                }
            }
            "turn/end" => {
                let usage = state
                    .lock()
                    .map(|mut turns| turns.remove(&event.turn).unwrap_or_default())
                    .unwrap_or_default();
                // `uncachedInputTokens` is the part of the prompt that was not a
                // cache hit. OpenAI-style APIs report an inclusive input count,
                // Anthropic reports an exclusive one; the decoder normalises the
                // split, so cost uses it when every message reported it.
                let split_known = matches!(
                    (usage.uncached_input, usage.uncached_missing),
                    (Some(_), false)
                );
                let billed_input = if split_known {
                    usage.uncached_input.unwrap_or(usage.input)
                } else {
                    usage.input
                };
                let cache_write = if split_known { usage.cache_write } else { 0 };
                let cache_read = if split_known { usage.cache_read } else { 0 };
                let priced = price("H_AGENT_PRICE_INPUT_PER_M", billed_input)
                    + price("H_AGENT_PRICE_INPUT_PER_M", cache_write)
                    + price("H_AGENT_PRICE_OUTPUT_PER_M", usage.output)
                    + price("H_AGENT_PRICE_CACHED_PER_M", cache_read);
                let priced_any = [
                    "H_AGENT_PRICE_INPUT_PER_M",
                    "H_AGENT_PRICE_OUTPUT_PER_M",
                    "H_AGENT_PRICE_CACHED_PER_M",
                ]
                .iter()
                .any(|name| {
                    std::env::var(name)
                        .ok()
                        .and_then(|raw| raw.trim().parse::<f64>().ok())
                        .map(|per_million| per_million > 0.0)
                        .unwrap_or(false)
                });
                // The cache-write tokens are charged at the input price when a
                // provider reports them separately; the span says which number
                // was used instead of pretending every provider agrees.
                let span = json!({
                    "traceId": trace_id(&session),
                    "spanId": span_id(&session, event.turn),
                    "name": "h-agent.turn",
                    "kind": "internal",
                    "attributes": {
                        "session.id": session,
                        "h-agent.session.id": session,
                        "gen_ai.system": provider,
                        "gen_ai.request.model": model,
                        "gen_ai.usage.input_tokens": usage.input,
                        "gen_ai.usage.output_tokens": usage.output,
                        "gen_ai.usage.cache_read_tokens": usage.cache_read,
                        "gen_ai.usage.cache_write_tokens": usage.cache_write,
                        "h-agent.turn": event.turn,
                        "h-agent.turn.reason": payload.get("reason").cloned().unwrap_or(Value::Null),
                        "h-agent.turn.steps": payload.get("steps").cloned().unwrap_or(Value::Null),
                        "h-agent.cost.usd": priced,
                        "h-agent.cost.priced": priced_any,
                    }
                });
                if let Some(path) = &file {
                    match OpenOptions::new().create(true).append(true).open(path) {
                        Ok(mut handle) => {
                            let _ = writeln!(handle, "{span}");
                        }
                        Err(error) => warn_once(
                            &warned,
                            format!("cannot append to {}: {error}", path.display()),
                        ),
                    }
                }
                if let Some(endpoint) = &otlp {
                    export(endpoint, &span, &warned);
                }
            }
            _ => {}
        }
    }))
}

fn int(usage: &Value, key: &str) -> i64 {
    usage.get(key).and_then(Value::as_i64).unwrap_or(0)
}

/// Post one span as an OTLP/JSON batch.
///
/// The span we already build is the flat, file-shaped one; OTLP wants the same
/// facts inside `resourceSpans → scopeSpans → spans` with typed attribute
/// values. Converting here, rather than building two shapes, keeps a single
/// definition of what a turn's span says.
fn export(endpoint: &str, span: &Value, warned: &AtomicBool) {
    let payload = otlp_payload(span);
    let body = payload.to_string();
    let client = match h_agent_net::Client::new(h_agent_net::ClientOptions::default()) {
        Ok(client) => client,
        Err(error) => {
            warn_once(
                warned,
                format!("cannot build the HTTP client: {}", error.message()),
            );
            return;
        }
    };
    match client.post_json(endpoint, body.as_bytes()) {
        Ok(response) if response.is_success() => {}
        Ok(response) => warn_once(
            warned,
            format!(
                "{endpoint} answered {}: {}",
                response.status,
                response.error_summary()
            ),
        ),
        Err(error) => warn_once(
            warned,
            format!("POST {endpoint} failed: {}", error.message()),
        ),
    }
}

/// The OTLP/JSON envelope for one span.
///
/// Timestamps are the moment of export: the log records when a turn ended, but
/// this sink is fed at the end of the loop and carries no start time of its
/// own, so the span is exported with zero duration rather than a fabricated
/// one.
fn otlp_payload(span: &Value) -> Value {
    let mut attributes = Vec::new();
    if let Some(object) = span.get("attributes").and_then(Value::as_object) {
        for (key, value) in object {
            let typed = match value {
                Value::String(text) => json!({ "stringValue": text }),
                Value::Bool(flag) => json!({ "boolValue": flag }),
                Value::Number(number) if number.is_f64() => json!({ "doubleValue": number }),
                Value::Number(number) => json!({ "intValue": number.to_string() }),
                // `null` is what an absent reason looks like; OTLP has no null
                // scalar, and inventing a zero would be a lie about the turn.
                _ => continue,
            };
            attributes.push(json!({ "key": key, "value": typed }));
        }
    }
    let now = now_nanos().to_string();
    json!({
        "resourceSpans": [{
            "resource": {
                "attributes": [
                    { "key": "service.name", "value": { "stringValue": SERVICE_NAME } },
                    { "key": "service.version", "value": { "stringValue": env!("CARGO_PKG_VERSION") } }
                ]
            },
            "scopeSpans": [{
                "scope": { "name": SERVICE_NAME, "version": env!("CARGO_PKG_VERSION") },
                "spans": [{
                    "traceId": span.get("traceId").cloned().unwrap_or(Value::Null),
                    "spanId": span.get("spanId").cloned().unwrap_or(Value::Null),
                    "name": span.get("name").cloned().unwrap_or(Value::Null),
                    // 1 = SPAN_KIND_INTERNAL: a turn is work inside this process.
                    "kind": 1,
                    "startTimeUnixNano": now,
                    "endTimeUnixNano": now,
                    "attributes": attributes
                }]
            }]
        }]
    })
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0)
}

/// Say it once. A collector that is down would otherwise print a line per turn
/// until the operator stops reading stderr altogether.
fn warn_once(flag: &AtomicBool, message: String) {
    if !flag.swap(true, Ordering::Relaxed) {
        eprintln!("h-agent otel: {message}");
    }
}

fn trace_id(session: &str) -> String {
    format!("{:016x}{:016x}", hash(session, 0), hash(session, 1))
}

fn span_id(session: &str, turn: u32) -> String {
    format!(
        "{:016x}",
        hash(session, turn as u64 ^ 0x9e37_79b9_7f4a_7c15)
    )
}

fn hash(text: &str, salt: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    salt.hash(&mut hasher);
    text.hash(&mut hasher);
    hasher.finish()
}

fn price(env: &str, tokens: i64) -> f64 {
    let Ok(raw) = std::env::var(env) else {
        return 0.0;
    };
    let Ok(per_million) = raw.trim().parse::<f64>() else {
        return 0.0;
    };
    if per_million <= 0.0 || tokens <= 0 {
        return 0.0;
    }
    per_million * tokens as f64 / 1_000_000.0
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;
    use h_agent_core::EventType;

    /// These tests read and write process-wide environment variables, and
    /// `cargo test` runs them on parallel threads. Serialising them is the only
    /// way one test's sink does not become another test's missing file.
    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    #[test]
    fn an_otlp_payload_wraps_the_span_with_typed_attributes() {
        let span = json!({
            "traceId": "0123456789abcdef0123456789abcdef",
            "spanId": "0123456789abcdef",
            "name": "h-agent.turn",
            "attributes": {
                "gen_ai.usage.input_tokens": 12,
                "h-agent.cost.usd": 0.5,
                "h-agent.cost.priced": true,
                "gen_ai.system": "openai",
                "h-agent.turn.reason": Value::Null,
            }
        });
        let payload = otlp_payload(&span);
        let resource = &payload["resourceSpans"][0]["resource"]["attributes"];
        assert_eq!(resource[0]["key"], "service.name");
        assert_eq!(resource[0]["value"]["stringValue"], SERVICE_NAME);

        let exported = &payload["resourceSpans"][0]["scopeSpans"][0]["spans"][0];
        assert_eq!(exported["name"], "h-agent.turn");
        assert_eq!(exported["traceId"], "0123456789abcdef0123456789abcdef");
        assert_eq!(exported["kind"], 1);
        let attributes = exported["attributes"].as_array().expect("attributes");
        // The null reason is dropped rather than exported as zero.
        assert_eq!(attributes.len(), 4);
        let by_key = |wanted: &str| -> Option<&Value> {
            attributes
                .iter()
                .find(|entry| entry["key"] == wanted)
                .map(|entry| &entry["value"])
        };
        assert_eq!(
            by_key("gen_ai.usage.input_tokens").unwrap()["intValue"],
            "12"
        );
        assert_eq!(by_key("h-agent.cost.usd").unwrap()["doubleValue"], 0.5);
        assert_eq!(by_key("h-agent.cost.priced").unwrap()["boolValue"], true);
        assert_eq!(by_key("gen_ai.system").unwrap()["stringValue"], "openai");
    }

    /// One request, read off a socket the test opened: the real client, the real
    /// body, on loopback (which the proxy logic already exempts).
    #[test]
    fn an_otlp_endpoint_receives_one_post_per_turn() {
        let _env = env_guard();
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let addr = listener.local_addr().expect("addr");
        let collector = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = Vec::new();
            let mut chunk = [0u8; 1024];
            // Read headers, then exactly Content-Length bytes of body.
            loop {
                if let Some(start) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&request[..start]).to_ascii_lowercase();
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    while request.len() < start + 4 + length {
                        let read = stream.read(&mut chunk).expect("read body");
                        if read == 0 {
                            break;
                        }
                        request.extend_from_slice(&chunk[..read]);
                    }
                    break;
                }
                let read = stream.read(&mut chunk).expect("read head");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
            }
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
            request
        });

        let endpoint = format!("http://{addr}/v1/traces");
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("H_AGENT_OTLP_ENDPOINT", &endpoint) };
        let dispatch = dispatch("s_otlp", "fake-model", "openai");
        assert_eq!(dispatch.len(), 1);
        dispatch.emit(&EventView::new(
            &EventType::ASSISTANT_MESSAGE,
            1,
            0,
            Some(&json!({"usage": {"inputTokens": 7, "outputTokens": 3}})),
        ));
        dispatch.emit(&EventView::new(
            &EventType::TURN_END,
            1,
            1,
            Some(&json!({"reason": "completed", "steps": 1})),
        ));
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::remove_var("H_AGENT_OTLP_ENDPOINT") };

        let request = collector.join().expect("collector");
        let text = String::from_utf8_lossy(&request);
        assert!(
            text.starts_with("POST /v1/traces HTTP/1.1"),
            "request line: {}",
            text.lines().next().unwrap_or_default()
        );
        assert!(text.contains("\"resourceSpans\""), "body: {text}");
        assert!(text.contains("\"h-agent.turn\""), "body: {text}");
        assert!(
            text.contains("\"gen_ai.usage.input_tokens\""),
            "body: {text}"
        );
    }

    #[test]
    fn price_is_per_million_and_never_negative() {
        let _env = env_guard();
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("H_AGENT_TEST_PRICE", "10") };
        assert!((price("H_AGENT_TEST_PRICE", 500_000) - 5.0).abs() < 1e-9);
        assert_eq!(price("H_AGENT_TEST_PRICE", 0), 0.0);
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::remove_var("H_AGENT_TEST_PRICE") };
    }

    #[test]
    fn a_turn_writes_one_span_with_usage_and_cost() {
        let _env = env_guard();
        let path = std::env::temp_dir().join(format!(
            "agent-telemetry-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_file(&path);
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("H_AGENT_OTEL_FILE", &path) };
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("H_AGENT_PRICE_INPUT_PER_M", "1") };
        let dispatch = dispatch("s_test", "fake-model", "openai");
        assert_eq!(dispatch.len(), 1);
        let usage = json!({
            "usage": {"inputTokens": 1_000_000, "outputTokens": 0, "cacheReadTokens": 0}
        });
        dispatch.emit(&EventView::new(
            &EventType::ASSISTANT_MESSAGE,
            1,
            0,
            Some(&usage),
        ));
        dispatch.emit(&EventView::new(
            &EventType::TURN_END,
            1,
            1,
            Some(&json!({"reason": "completed", "steps": 1})),
        ));
        let text = std::fs::read_to_string(&path).expect("span file");
        let span: Value = serde_json::from_str(text.trim()).expect("one JSON span");
        assert_eq!(span["attributes"]["gen_ai.usage.input_tokens"], 1_000_000);
        assert_eq!(span["attributes"]["h-agent.cost.priced"], true);
        assert!((span["attributes"]["h-agent.cost.usd"].as_f64().unwrap() - 1.0).abs() < 1e-9);
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::remove_var("H_AGENT_OTEL_FILE") };
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::remove_var("H_AGENT_PRICE_INPUT_PER_M") };
        let _ = std::fs::remove_file(&path);
    }
}
