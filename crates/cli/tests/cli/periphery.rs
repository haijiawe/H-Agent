//! Real-process periphery smoke test: starts the actual `h-agent web` binary
//! against a scripted model, a scripted external HTTP endpoint (GitHub API,
//! GitLab API and IM reply webhook) and a real local ASR command, then drives
//! every periphery surface over HTTP the way the browser and third-party
//! gateways do.

use super::*;

#[derive(Debug, Clone)]
struct MockRequest {
    method: String,
    path: String,
    headers: String,
    body: String,
}

struct MockHttp {
    base: String,
    requests: Arc<Mutex<Vec<MockRequest>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockHttp {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&str, &str, &str) -> (u16, String) + Send + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock http");
        let port = listener.local_addr().expect("mock http address").port();
        listener
            .set_nonblocking(true)
            .expect("mock http nonblocking");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&requests);
        let end = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !end.load(Ordering::Relaxed) {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                // The listener is nonblocking only so shutdown can break out of
                // `accept`. On Windows the accepted socket can inherit that
                // mode; an early `read_line` then returns without a request line
                // and the mock answers 404 for a request the client did send.
                stream.set_nonblocking(false).expect("mock stream blocking");
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let mut reader = BufReader::new(stream.try_clone().expect("mock stream clone"));
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                let length = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; length];
                let _ = reader.read_exact(&mut body);
                let request_line = head.lines().next().unwrap_or("");
                let mut parts = request_line.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let path = parts.next().unwrap_or("").to_string();
                let body_text = String::from_utf8_lossy(&body).into_owned();
                seen.lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(MockRequest {
                        method: method.clone(),
                        path: path.clone(),
                        headers: head.clone(),
                        body: body_text.clone(),
                    });
                let (status, response_body) = handler(&method, &path, &body_text);
                let reason = match status {
                    200 => "OK",
                    201 => "Created",
                    202 => "Accepted",
                    401 => "Unauthorized",
                    404 => "Not Found",
                    _ => "Status",
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                    if path == "/speech/v1/audio/speech" {
                        "audio/pcm"
                    } else {
                        "application/json"
                    },
                    response_body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });
        Self {
            base: format!("http://127.0.0.1:{port}"),
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn requests(&self) -> Vec<MockRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

impl Drop for MockHttp {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// HTTP request without the host bearer token (public webhook/IM/share routes).
fn raw_http(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect web raw");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream
        .write_all(request.as_bytes())
        .expect("write raw request");
    let mut raw = String::new();
    let _ = stream.read_to_string(&mut raw);
    let status = raw
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let body = raw
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    (status, body)
}

fn wait_until(label: &str, timeout: Duration, mut predicate: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + timeout;
    while !predicate() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {label}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn session_events(port: u16, token: &str, session_id: &str) -> String {
    let (status, body) = web_request(
        port,
        "GET",
        &format!("/api/sessions/{session_id}/events?limit=1000"),
        token,
        "",
        "",
    );
    assert_eq!(status, 200, "events for {session_id}: {body}");
    body
}

fn wait_turn_done(port: u16, token: &str, session_id: &str) {
    wait_until("session turn to finish", Duration::from_secs(15), || {
        let body = session_events(port, token, session_id);
        body.contains("assistant/message") && body.contains("turn/end")
    });
}

fn json_of(body: &str) -> serde_json::Value {
    serde_json::from_str(body).unwrap_or_else(|err| panic!("invalid JSON ({err}): {body}"))
}

#[test]
fn periphery_end_to_end_over_a_real_web_process() {
    let _turn = web_lock().lock().unwrap_or_else(|p| p.into_inner());
    let dir = TempDir::new("periphery-e2e");
    let home = dir.path.join("home");
    let workspace = dir.path.join("workspace");
    let webhook_workspace = dir.path.join("webhook-workspace");
    let im_workspace = dir.path.join("im-workspace");
    fs::create_dir_all(&home).expect("home");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::create_dir_all(&webhook_workspace).expect("webhook workspace");
    fs::create_dir_all(&im_workspace).expect("im workspace");
    fs::write(
        home.join("config.json"),
        r#"{"memory":{"autoExtract":false}}"#,
    )
    .expect("config");

    let fake = FakeLlm::start();
    let github_merged = Arc::new(Mutex::new(false));
    let merged_flag = Arc::clone(&github_merged);
    let external = MockHttp::start(move |method, path, _body| {
        if method == "GET" && path == "/gh/repos/acme/demo/pulls/7" {
            let merged = *merged_flag.lock().unwrap_or_else(|p| p.into_inner());
            let body = if merged {
                serde_json::json!({
                    "title": "Add E2E coverage",
                    "state": "closed",
                    "merged": true,
                    "draft": false,
                    "head": {"ref": "feat/e2e"},
                    "base": {"ref": "main"},
                    "user": {"login": "octo"},
                    "mergeable": true,
                    "html_url": "https://github.example.test/acme/demo/pull/7"
                })
            } else {
                serde_json::json!({
                    "title": "Add E2E coverage",
                    "state": "open",
                    "merged": false,
                    "draft": false,
                    "head": {"ref": "feat/e2e"},
                    "base": {"ref": "main"},
                    "user": {"login": "octo"},
                    "mergeable": true,
                    "html_url": "https://github.example.test/acme/demo/pull/7"
                })
            };
            return (200, body.to_string());
        }
        if method == "GET"
            && path.eq_ignore_ascii_case("/gl/projects/group%2fsub%2fapp/merge_requests/3")
        {
            return (
                200,
                serde_json::json!({
                    "title": "GitLab MR live",
                    "state": "opened",
                    "draft": true,
                    "source_branch": "feature/gl",
                    "target_branch": "main",
                    "author": {"username": "gluser"},
                    "detailed_merge_status": "mergeable",
                    "web_url": "https://gitlab.example.test/group/sub/app/-/merge_requests/3"
                })
                .to_string(),
            );
        }
        if method == "POST" && path == "/im/reply" {
            return (200, "{\"ok\":true}".to_string());
        }
        if method == "POST" && path == "/speech/v1/audio/transcriptions" {
            return (
                200,
                serde_json::json!({"text": "cloud transcript", "duration": 0.25}).to_string(),
            );
        }
        if method == "POST" && path == "/speech/v1/audio/speech" {
            // Four headerless PCM16 bytes; kept ASCII so the mock transport can
            // carry them through its string-based response body.
            return (
                200,
                String::from_utf8(vec![0u8, 1, 0, 2]).expect("ascii pcm"),
            );
        }
        (404, "{\"error\":\"not found\"}".to_string())
    });

    let stderr_path = dir.path.join("web.stderr");
    let workspace_arg = workspace.to_string_lossy().to_string();
    let asr_command = if cfg!(windows) {
        "cmd /C echo voiced-ok {input}"
    } else {
        "sh -c \"echo voiced-ok {input}\""
    };
    let _child = WebChild(spawn_web_with_args(
        &home,
        &workspace_arg,
        fake.base_url(),
        &stderr_path,
        &[
            // Other tests in this binary (`delivery.rs`) share the process
            // environment and may hold GITHUB_PAT while running in parallel.
            // An inherited GITHUB_PAT outranks GITHUB_TOKEN in forge.rs, so
            // clear it for the child to keep this test's token deterministic.
            ("GITHUB_PAT", ""),
            ("GITHUB_TOKEN", "ghp_test"),
            ("GITLAB_TOKEN", "glpat_test"),
            ("H_AGENT_ASR_CMD", asr_command),
        ],
        &[],
    ));
    let port = wait_for_web_port(&stderr_path);
    let token = fs::read_to_string(home.join("token"))
        .expect("read server token")
        .trim()
        .to_string();

    // ---- voice: configured status and a real transcription subprocess ----
    let (status, body) = web_request(port, "GET", "/api/periphery/voice", &token, "", "");
    assert_eq!(status, 200, "{body}");
    assert_eq!(json_of(&body)["configured"], true, "{body}");
    let (status, body) = web_request(
        port,
        "POST",
        "/api/periphery/voice/transcribe",
        &token,
        "",
        r#"{"audioBase64":"aGVsbG8=","mimeType":"audio/wav"}"#,
    );
    assert_eq!(status, 200, "{body}");
    let voice = json_of(&body);
    assert!(
        voice["text"].as_str().unwrap_or("").contains("voiced-ok"),
        "{body}"
    );
    assert_eq!(voice["wroteSessionEvent"], false);

    // ---- voice: configurable cloud providers, preferences, transcription and TTS ----
    let canonical_wave = {
        // 0.25 s of silence as a canonical 16 kHz mono PCM16 WAV.
        let data_len = 8_000u32;
        let mut wave = Vec::with_capacity(44 + data_len as usize);
        wave.extend_from_slice(b"RIFF");
        wave.extend_from_slice(&(36 + data_len).to_le_bytes());
        wave.extend_from_slice(b"WAVEfmt ");
        wave.extend_from_slice(&16u32.to_le_bytes());
        wave.extend_from_slice(&1u16.to_le_bytes());
        wave.extend_from_slice(&1u16.to_le_bytes());
        wave.extend_from_slice(&16_000u32.to_le_bytes());
        wave.extend_from_slice(&32_000u32.to_le_bytes());
        wave.extend_from_slice(&2u16.to_le_bytes());
        wave.extend_from_slice(&16u16.to_le_bytes());
        wave.extend_from_slice(b"data");
        wave.extend_from_slice(&data_len.to_le_bytes());
        wave.resize(44 + data_len as usize, 0);
        h_agent_core::codec::base64_encode_padded(&wave)
    };
    let (status, body) = web_request(port, "GET", "/api/periphery/voice", &token, "", "");
    assert_eq!(status, 200, "{body}");
    let status_json = json_of(&body);
    assert!(
        status_json["stt"]["providers"]
            .as_array()
            .is_some_and(|list| list.len() >= 3),
        "{body}"
    );
    assert!(
        status_json["tts"]["providers"]
            .as_array()
            .is_some_and(|list| list.len() >= 2),
        "{body}"
    );
    assert!(body.contains("sensevoice-local"), "{body}");

    let custom_stt = serde_json::json!({
        "kind": "openai-transcription",
        "name": "Mock ASR",
        "enabled": true,
        "baseUrl": format!("{}/speech", external.base),
        "model": "whisper-1",
        "apiKey": "sk-voice-secret",
        "languages": ["auto", "en"],
        "maxBytes": 8_388_608,
        "maxDurationSeconds": 120,
        "timeoutMs": 5_000
    });
    let (status, body) = web_request(
        port,
        "PUT",
        "/api/periphery/voice/providers/stt/custom-asr",
        &token,
        "",
        &custom_stt.to_string(),
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("custom-asr"), "{body}");
    assert!(
        !body.contains("sk-voice-secret"),
        "API key must stay redacted: {body}"
    );

    let custom_tts = serde_json::json!({
        "kind": "openai-tts",
        "name": "Mock TTS",
        "enabled": true,
        "baseUrl": format!("{}/speech", external.base),
        "model": "tts-1",
        "apiKey": "sk-voice-secret",
        "voices": ["v1", "v2"],
        "maxCharacters": 100,
        "timeoutMs": 5_000
    });
    let (status, body) = web_request(
        port,
        "PUT",
        "/api/periphery/voice/providers/tts/mock-tts",
        &token,
        "",
        &custom_tts.to_string(),
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("mock-tts"), "{body}");
    assert!(
        !body.contains("sk-voice-secret"),
        "API key must stay redacted: {body}"
    );

    let preferences = serde_json::json!({
        "stt": {"providerId": "custom-asr", "language": "en"},
        "tts": {"providerId": "mock-tts", "voice": "v2"}
    });
    let (status, body) = web_request(
        port,
        "PUT",
        "/api/periphery/voice/preferences",
        &token,
        "",
        &preferences.to_string(),
    );
    assert_eq!(status, 200, "{body}");
    let (status, body) = web_request(port, "GET", "/api/periphery/voice", &token, "", "");
    assert_eq!(status, 200, "{body}");
    let refreshed = json_of(&body);
    assert_eq!(refreshed["stt"]["preference"], "custom-asr", "{body}");
    assert_eq!(refreshed["stt"]["language"], "en", "{body}");
    assert_eq!(refreshed["tts"]["preference"], "mock-tts", "{body}");
    assert_eq!(refreshed["tts"]["voice"], "v2", "{body}");
    assert_eq!(refreshed["tts"]["selected"], "mock-tts", "{body}");
    assert!(
        !body.contains("sk-voice-secret"),
        "status must not leak API keys: {body}"
    );

    let transcribe_body = serde_json::json!({
        "audioBase64": canonical_wave,
        "mimeType": "audio/wav",
        "providerId": "custom-asr",
        "language": "en"
    })
    .to_string();
    let (status, body) = web_request(
        port,
        "POST",
        "/api/periphery/voice/transcribe",
        &token,
        "",
        &transcribe_body,
    );
    assert_eq!(
        status,
        200,
        "{body}; external requests={:?}",
        external.requests()
    );
    let transcribed = json_of(&body);
    assert_eq!(transcribed["text"], "cloud transcript", "{body}");
    assert_eq!(transcribed["providerId"], "custom-asr", "{body}");
    assert_eq!(transcribed["wroteSessionEvent"], false, "{body}");
    let requests = external.requests();
    assert!(
        requests.iter().any(|request| {
            request.method == "POST"
                && request.path == "/speech/v1/audio/transcriptions"
                && request
                    .headers
                    .to_ascii_lowercase()
                    .contains("authorization: bearer sk-voice-secret")
                && request.body.contains("whisper-1")
        }),
        "expected cloud transcription request, saw {requests:?}"
    );

    let (status, body) = web_request(
        port,
        "POST",
        "/api/periphery/voice/transcribe",
        &token,
        "",
        r#"{"audioBase64":"aGVsbG8=","mimeType":"audio/wav","providerId":"custom-asr"}"#,
    );
    assert_eq!(status, 422, "{body}");
    let failed = json_of(&body);
    assert_eq!(failed["error"]["code"], "transcription_failed", "{body}");
    assert_eq!(
        failed["error"]["details"]["code"], "invalid-audio",
        "{body}"
    );
    assert_eq!(
        failed["error"]["details"]["providerId"], "custom-asr",
        "{body}"
    );

    let (status, body) = web_request(
        port,
        "POST",
        "/api/periphery/voice/transcribe",
        &token,
        "",
        r#"{"audioBase64":"aGVsbG8=","mimeType":"audio/wav","providerId":"missing-asr"}"#,
    );
    assert_eq!(status, 404, "{body}");

    let (status, body) = web_request(
        port,
        "POST",
        "/api/periphery/voice/tts",
        &token,
        "",
        r#"{"text":"hello **world**","voice":"v2"}"#,
    );
    assert_eq!(status, 200, "{body}");
    let tts = json_of(&body);
    assert_eq!(tts["providerId"], "mock-tts", "{body}");
    assert_eq!(tts["voice"], "v2", "{body}");
    assert_eq!(tts["sampleRate"], 24_000, "{body}");
    assert_eq!(tts["bytes"], 4, "{body}");
    assert_eq!(tts["wroteSessionEvent"], false, "{body}");
    let pcm = h_agent_core::codec::base64_decode(tts["audioBase64"].as_str().unwrap_or(""))
        .expect("tts audio base64");
    assert_eq!(pcm, vec![0u8, 1, 0, 2]);
    let requests = external.requests();
    assert!(
        requests.iter().any(|request| {
            request.method == "POST"
                && request.path == "/speech/v1/audio/speech"
                && request.body.contains("hello **world**")
                && request.body.contains("\"voice\":\"v2\"")
        }),
        "expected cloud TTS request, saw {requests:?}"
    );

    let (status, body) = web_request(
        port,
        "POST",
        "/api/periphery/voice/tts",
        &token,
        "",
        r#"{"text":"   "}"#,
    );
    assert_eq!(status, 400, "{body}");
    assert_eq!(json_of(&body)["error"]["code"], "bad_request", "{body}");

    let (status, body) = web_request(
        port,
        "DELETE",
        "/api/periphery/voice/providers/stt/custom-asr",
        &token,
        "",
        "",
    );
    assert_eq!(status, 200, "{body}");
    let (status, body) = web_request(
        port,
        "DELETE",
        "/api/periphery/voice/providers/tts/mock-tts",
        &token,
        "",
        "",
    );
    assert_eq!(status, 200, "{body}");
    let (status, body) = web_request(port, "GET", "/api/periphery/voice", &token, "", "");
    assert_eq!(status, 200, "{body}");
    assert!(!body.contains("custom-asr"), "{body}");
    assert!(!body.contains("mock-tts"), "{body}");

    // ---- connector install / report / remove over HTTP ----
    let (status, body) = web_request(
        port,
        "POST",
        "/api/periphery/connectors",
        &token,
        "",
        r#"{"name":"echo-cli","command":"echo","description":"e2e connector"}"#,
    );
    assert_eq!(status, 201, "{body}");
    let (status, body) = web_request(port, "GET", "/api/periphery/connectors", &token, "", "");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("echo-cli"), "{body}");
    let (status, _) = web_request(
        port,
        "DELETE",
        "/api/periphery/connectors/echo-cli",
        &token,
        "",
        "",
    );
    assert_eq!(status, 200);

    // ---- webhook: signature rejection, accepted delivery, dedupe, audit ----
    let webhook_source = serde_json::json!({
        "secret": "whsec-e2e",
        "deliveryHeader": "X-CI-Delivery",
        "model": "fake",
        "workspace": webhook_workspace
    });
    let (status, body) = web_request(
        port,
        "PUT",
        "/api/periphery/webhooks/sources/ci",
        &token,
        "",
        &webhook_source.to_string(),
    );
    assert_eq!(status, 200, "{body}");
    let webhook_body = r#"{"text":"hello from webhook"}"#;
    let (status, _) = raw_http(
        port,
        "POST",
        "/api/webhooks/ci",
        &[("X-Hub-Signature-256", "sha256=deadbeef")],
        webhook_body,
    );
    assert_eq!(status, 401);
    let signature = "sha256=25c437d5a60c266997275e7dc7a5123823215dd0e745422165b42f943de81b85";
    let (status, body) = raw_http(
        port,
        "POST",
        "/api/webhooks/ci",
        &[
            ("X-Hub-Signature-256", signature),
            ("X-CI-Delivery", "delivery-1"),
        ],
        webhook_body,
    );
    assert_eq!(status, 202, "{body}");
    let accepted = json_of(&body);
    assert_eq!(accepted["accepted"], true, "{body}");
    let webhook_session = accepted["sessionId"]
        .as_str()
        .expect("session id")
        .to_string();
    let (status, body) = raw_http(
        port,
        "POST",
        "/api/webhooks/ci",
        &[
            ("X-Hub-Signature-256", signature),
            ("X-CI-Delivery", "delivery-1"),
        ],
        webhook_body,
    );
    assert_eq!(status, 202, "{body}");
    assert_eq!(json_of(&body)["deduplicated"], true, "{body}");
    let (status, body) = web_request(port, "GET", "/api/periphery/webhooks", &token, "", "");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("\"status\":401"), "{body}");
    assert!(body.contains("\"status\":202"), "{body}");
    wait_turn_done(port, &token, &webhook_session);

    // ---- shares: view vs chat tier, public read, public post, dedupe, revoke ----
    let (status, body) = web_request(
        port,
        "POST",
        "/api/periphery/shares",
        &token,
        "",
        &format!(r#"{{"sessionId":"{webhook_session}","tier":"view","label":"e2e"}}"#),
    );
    assert_eq!(status, 201, "{body}");
    let view_share = json_of(&body);
    let view_token = view_share["token"]
        .as_str()
        .expect("view token")
        .to_string();
    let (status, body) = raw_http(port, "GET", &format!("/api/shares/{view_token}"), &[], "");
    assert_eq!(status, 200, "{body}");
    let snapshot = json_of(&body);
    assert_eq!(snapshot["readOnly"], true, "{body}");
    assert_eq!(snapshot["canChat"], false, "{body}");
    let (status, _) = raw_http(
        port,
        "POST",
        &format!("/api/shares/{view_token}/messages"),
        &[],
        r#"{"text":"should be refused"}"#,
    );
    assert_eq!(status, 403);

    let (status, body) = web_request(
        port,
        "POST",
        "/api/periphery/shares",
        &token,
        "",
        &format!(r#"{{"sessionId":"{webhook_session}","tier":"chat","label":"e2e-chat"}}"#),
    );
    assert_eq!(status, 201, "{body}");
    let chat_share = json_of(&body);
    let chat_token = chat_share["token"]
        .as_str()
        .expect("chat token")
        .to_string();
    let chat_share_id = chat_share["id"]
        .as_str()
        .expect("chat share id")
        .to_string();
    let first_post = r#"{"text":"from public visitor","messageId":"visitor-1"}"#;
    let (status, body) = raw_http(
        port,
        "POST",
        &format!("/api/shares/{chat_token}/messages"),
        &[],
        first_post,
    );
    assert_eq!(status, 202, "{body}");
    assert_eq!(json_of(&body)["deduplicated"], false, "{body}");
    let (status, body) = raw_http(
        port,
        "POST",
        &format!("/api/shares/{chat_token}/messages"),
        &[],
        first_post,
    );
    assert_eq!(status, 202, "{body}");
    assert_eq!(json_of(&body)["deduplicated"], true, "{body}");
    wait_until(
        "public message in shared snapshot",
        Duration::from_secs(10),
        || {
            let (status, body) =
                raw_http(port, "GET", &format!("/api/shares/{chat_token}"), &[], "");
            status == 200 && body.contains("from public visitor")
        },
    );
    let (status, body) = raw_http(port, "GET", &format!("/api/shares/{chat_token}"), &[], "");
    assert_eq!(status, 200, "{body}");
    assert_eq!(json_of(&body)["canChat"], true, "{body}");
    let (status, _) = web_request(
        port,
        "DELETE",
        &format!("/api/periphery/shares/{chat_share_id}"),
        &token,
        "",
        "",
    );
    assert_eq!(status, 200);
    let (status, _) = raw_http(port, "GET", &format!("/api/shares/{chat_token}"), &[], "");
    assert_eq!(status, 404);

    // ---- IM: nested field paths, secret auth, custom reply template, auto reply ----
    let im_config = serde_json::json!({
        "secret": "im-secret",
        "authMode": "secret",
        "replyUrl": format!("{}/im/reply", external.base),
        "replyToken": "reply-token",
        "replyTemplate": "{\"chat\":\"{{chatId}}\",\"text\":\"{{text}}\",\"connector\":\"{{connector}}\"}",
        "autoReply": true,
        "model": "fake",
        "workspace": im_workspace,
        "chatIdField": "chat.id",
        "textField": "message.text",
        "messageIdField": "message.id",
        "sessionIdField": "sessionId"
    });
    let (status, body) = web_request(
        port,
        "PUT",
        "/api/periphery/im/connectors/gateway",
        &token,
        "",
        &im_config.to_string(),
    );
    assert_eq!(status, 200, "{body}");
    let im_inbound = r#"{"chat":{"id":"chat-42"},"message":{"id":"im-1","text":"hello from im"}}"#;
    let (status, _) = raw_http(
        port,
        "POST",
        "/api/im/gateway/inbound",
        &[("X-H-Agent-Secret", "wrong")],
        im_inbound,
    );
    assert_eq!(status, 401);
    let (status, body) = raw_http(
        port,
        "POST",
        "/api/im/gateway/inbound",
        &[("X-H-Agent-Secret", "im-secret")],
        im_inbound,
    );
    assert_eq!(status, 202, "{body}");
    let im_accepted = json_of(&body);
    let im_session = im_accepted["sessionId"]
        .as_str()
        .expect("im session")
        .to_string();
    assert_eq!(im_accepted["accepted"], true, "{body}");
    wait_turn_done(port, &token, &im_session);
    let (status, body) = web_request(port, "POST", "/api/periphery/im/poll", &token, "", "");
    assert_eq!(status, 200, "{body}");
    wait_until(
        "IM auto reply outbound request",
        Duration::from_secs(10),
        || {
            external
                .requests()
                .iter()
                .any(|request| request.method == "POST" && request.path == "/im/reply")
        },
    );
    let outbound = external
        .requests()
        .into_iter()
        .find(|request| request.method == "POST" && request.path == "/im/reply")
        .expect("IM reply request");
    assert!(
        outbound
            .headers
            .to_ascii_lowercase()
            .contains("authorization: bearer reply-token"),
        "{}",
        outbound.headers
    );
    let outbound_body = json_of(&outbound.body);
    assert_eq!(outbound_body["chat"], "chat-42", "{}", outbound.body);
    assert_eq!(outbound_body["text"], "ok", "{}", outbound.body);
    assert_eq!(outbound_body["connector"], "gateway", "{}", outbound.body);
    let (status, body) = web_request(port, "GET", "/api/periphery/im", &token, "", "");
    assert_eq!(status, 200, "{body}");
    let im_report = json_of(&body);
    assert_eq!(im_report["connectors"][0]["hasSecret"], true, "{body}");
    assert_eq!(im_report["connectors"][0]["autoReply"], true, "{body}");
    assert_eq!(im_report["chats"][0]["chatId"], "chat-42", "{body}");
    assert_eq!(im_report["chats"][0]["sessionId"], im_session, "{body}");

    // ---- forge: GitHub open -> merged and GitLab nested project refresh ----
    let github_bind = serde_json::json!({
        "url": "https://github.example.test/acme/demo/pull/7",
        "provider": "github",
        "api": format!("{}/gh", external.base),
        "title": "initial"
    });
    let (status, body) = web_request(
        port,
        "POST",
        "/api/periphery/forge/bindings",
        &token,
        "",
        &github_bind.to_string(),
    );
    assert_eq!(status, 201, "{body}");
    let github_bound = json_of(&body);
    assert_eq!(github_bound["refreshed"], true, "{body}");
    let github_binding = &github_bound["binding"];
    assert_eq!(github_binding["state"], "open", "{body}");
    assert_eq!(github_binding["title"], "Add E2E coverage", "{body}");
    assert_eq!(github_binding["sourceBranch"], "feat/e2e", "{body}");
    assert_eq!(github_binding["targetBranch"], "main", "{body}");
    assert_eq!(github_binding["author"], "octo", "{body}");
    assert_eq!(github_binding["mergeable"], "mergeable", "{body}");
    let github_id = github_binding["id"]
        .as_str()
        .expect("github binding id")
        .to_string();
    *github_merged.lock().unwrap_or_else(|p| p.into_inner()) = true;
    let (status, body) = web_request(
        port,
        "POST",
        &format!("/api/periphery/forge/bindings/{github_id}/refresh"),
        &token,
        "",
        "",
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(json_of(&body)["binding"]["state"], "merged", "{body}");

    let gitlab_bind = serde_json::json!({
        "url": "https://gitlab.example.test/group/sub/app/-/merge_requests/3",
        "provider": "gitlab",
        "api": format!("{}/gl", external.base)
    });
    let (status, body) = web_request(
        port,
        "POST",
        "/api/periphery/forge/bindings",
        &token,
        "",
        &gitlab_bind.to_string(),
    );
    assert_eq!(status, 201, "{body}");
    let gitlab_bound = json_of(&body);
    assert_eq!(gitlab_bound["refreshed"], true, "{body}");
    let gitlab_binding = &gitlab_bound["binding"];
    assert_eq!(gitlab_binding["state"], "open", "{body}");
    assert_eq!(gitlab_binding["draft"], true, "{body}");
    assert_eq!(gitlab_binding["author"], "gluser", "{body}");
    assert_eq!(gitlab_binding["mergeable"], "mergeable", "{body}");
    let (status, body) = web_request(port, "GET", "/api/periphery/forge/bindings", &token, "", "");
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        json_of(&body)["bindings"].as_array().map(Vec::len),
        Some(2),
        "{body}"
    );

    let requests = external.requests();
    let gh_request = requests
        .iter()
        .find(|request| request.path == "/gh/repos/acme/demo/pulls/7")
        .expect("github request");
    assert!(
        gh_request
            .headers
            .to_ascii_lowercase()
            .contains("authorization: bearer ghp_test"),
        "{}",
        gh_request.headers
    );
    let gl_request = requests
        .iter()
        .find(|request| {
            request
                .path
                .to_ascii_lowercase()
                .contains("merge_requests/3")
        })
        .expect("gitlab request");
    assert!(
        gl_request
            .path
            .to_ascii_lowercase()
            .contains("/gl/projects/group%2fsub%2fapp/merge_requests/3"),
        "{}",
        gl_request.path
    );
    assert!(
        gl_request
            .headers
            .to_ascii_lowercase()
            .contains("private-token: glpat_test"),
        "{}",
        gl_request.headers
    );
    let (status, body) = web_request(
        port,
        "DELETE",
        &format!("/api/periphery/forge/bindings/{github_id}"),
        &token,
        "",
        "",
    );
    assert_eq!(status, 200, "{body}");
    assert_eq!(json_of(&body)["removed"], true, "{body}");
}

#[test]
fn voice_cli_status_and_argument_errors() {
    let dir = TempDir::new("voice-cli");
    let home = dir.path.to_string_lossy().to_string();
    let _env = EnvVars::set(&[
        ("H_AGENT_HOME", Some(home.as_str())),
        ("H_AGENT_ASR_CMD", None),
    ]);
    let (code, out, err) = run_cli(&["voice", "--status", "--json"]);
    assert_eq!(code, 0, "stderr: {err}");
    let status = json_of(&out);
    assert!(status["stt"]["providers"].is_array(), "{out}");
    assert!(status["tts"]["providers"].is_array(), "{out}");

    let (code, _out, err) = run_cli(&["voice", "--speak", "hello"]);
    assert_eq!(code, 2);
    assert!(err.contains("--out"), "{err}");

    let (code, _out, err) = run_cli(&["voice", "--bogus"]);
    assert_eq!(code, 2);
    assert!(err.contains("--bogus"), "{err}");
}
