//! Webhook deliveries: HMAC-authenticated external events become ordinary
//! session messages. Configuration lives in `<dataDir>/webhooks.json`; a
//! delivery never queues or retries on its own (the sender owns delivery
//! semantics), and idempotency is delegated to the server's message key.
//! A bounded delivery log under `<dataDir>/webhooks/deliveries.jsonl` gives the
//! settings UI an audit trail without storing full request bodies.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use h_agent_protocol::{CreateSessionRequest, PostMessageRequest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::store::{
    clip, constant_time_eq, header, hmac_sha256_hex, now_ms, parse_json_body, read_json, write_json,
};
use crate::periphery::Response;

const MAX_DELIVERY_LOG_LINES: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WebhooksFile {
    #[serde(default)]
    pub sources: Vec<WebhookSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookSource {
    pub name: String,
    pub secret: String,
    #[serde(default = "default_signature_header")]
    pub header: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workbench: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

fn default_signature_header() -> String {
    "X-Hub-Signature-256".to_string()
}

fn default_true() -> bool {
    true
}

fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("webhooks.json")
}

fn log_path(data_dir: &Path) -> PathBuf {
    data_dir.join("webhooks").join("deliveries.jsonl")
}

pub fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

pub fn load(data_dir: &Path) -> WebhooksFile {
    read_json(&config_path(data_dir))
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

fn save(data_dir: &Path, file: &WebhooksFile) -> Result<(), String> {
    let value = serde_json::to_value(file).map_err(|err| format!("encode webhooks: {err}"))?;
    write_json(&config_path(data_dir), &value)
}

fn sanitized_source(source: &WebhookSource) -> Value {
    json!({
        "name": source.name,
        "header": source.header,
        "enabled": source.enabled,
        "deliveryHeader": source.delivery_header,
        "workspace": source.workspace,
        "model": source.model,
        "profile": source.profile,
        "workbench": source.workbench,
        "prompt": source.prompt,
        "hasSecret": !source.secret.is_empty(),
    })
}

pub fn list_report(data_dir: &Path) -> Value {
    let file = load(data_dir);
    let sources: Vec<Value> = file.sources.iter().map(sanitized_source).collect();
    json!({
        "sources": sources,
        "deliveries": recent_deliveries(data_dir, 50),
        "configPath": config_path(data_dir).to_string_lossy(),
    })
}

fn optional_text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// Create or update one source. An omitted/empty `secret` keeps the stored one
/// so the UI never has to echo a secret back to the browser.
pub fn upsert(data_dir: &Path, name: &str, payload: &Value) -> Result<WebhookSource, String> {
    if !valid_name(name) {
        return Err(format!(
            "webhook source name {name:?} is not ^[a-z0-9][a-z0-9._-]{{0,63}}$"
        ));
    }
    let mut file = load(data_dir);
    let existing = file.sources.iter().position(|source| source.name == name);
    let previous = existing.map(|index| file.sources[index].clone());
    let secret = optional_text(payload.get("secret"))
        .or_else(|| previous.as_ref().map(|source| source.secret.clone()))
        .filter(|secret| !secret.trim().is_empty())
        .ok_or_else(|| "a webhook source needs a non-empty secret".to_string())?;
    let header = optional_text(payload.get("header"))
        .or_else(|| previous.as_ref().map(|source| source.header.clone()))
        .unwrap_or_else(default_signature_header);
    let enabled = payload
        .get("enabled")
        .and_then(Value::as_bool)
        .or_else(|| previous.as_ref().map(|source| source.enabled))
        .unwrap_or(true);
    let delivery_header = match payload.get("deliveryHeader") {
        Some(Value::Null) => None,
        Some(value) => optional_text(Some(value)),
        None => previous
            .as_ref()
            .and_then(|source| source.delivery_header.clone()),
    };
    fn pick_text(payload: &Value, key: &str, old: Option<&String>) -> Option<String> {
        match payload.get(key) {
            Some(Value::Null) => None,
            Some(value) => optional_text(Some(value)),
            None => old.cloned(),
        }
    }
    let source = WebhookSource {
        name: name.to_string(),
        secret,
        header,
        enabled,
        delivery_header,
        workspace: pick_text(
            payload,
            "workspace",
            previous.as_ref().and_then(|s| s.workspace.as_ref()),
        ),
        model: pick_text(
            payload,
            "model",
            previous.as_ref().and_then(|s| s.model.as_ref()),
        ),
        profile: pick_text(
            payload,
            "profile",
            previous.as_ref().and_then(|s| s.profile.as_ref()),
        ),
        workbench: pick_text(
            payload,
            "workbench",
            previous.as_ref().and_then(|s| s.workbench.as_ref()),
        ),
        prompt: pick_text(
            payload,
            "prompt",
            previous.as_ref().and_then(|s| s.prompt.as_ref()),
        ),
    };
    if let Some(index) = existing {
        file.sources[index] = source.clone();
    } else {
        file.sources.push(source.clone());
    }
    save(data_dir, &file)?;
    Ok(source)
}

pub fn remove(data_dir: &Path, name: &str) -> Result<(), String> {
    let mut file = load(data_dir);
    let before = file.sources.len();
    file.sources.retain(|source| source.name != name);
    if file.sources.len() == before {
        return Err(format!("webhook source {name:?} does not exist"));
    }
    save(data_dir, &file)
}

fn truncate_log_if_needed(path: &Path) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= MAX_DELIVERY_LOG_LINES {
        return;
    }
    let keep = &lines[lines.len() - MAX_DELIVERY_LOG_LINES..];
    let _ = fs::write(path, format!("{}\n", keep.join("\n")));
}

fn append_delivery(data_dir: &Path, entry: &Value) {
    let path = log_path(data_dir);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(line) = serde_json::to_string(entry) else {
        return;
    };
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{line}");
    }
    truncate_log_if_needed(&path);
}

pub fn recent_deliveries(data_dir: &Path, limit: usize) -> Vec<Value> {
    let limit = limit.clamp(1, MAX_DELIVERY_LOG_LINES);
    let Ok(text) = fs::read_to_string(log_path(data_dir)) else {
        return Vec::new();
    };
    text.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .take(limit)
        .collect()
}

/// Verify a signature header (`<hex>` or `sha256=<hex>`) against `body`.
pub fn verify_signature(secret: &str, header_value: Option<&str>, body: &[u8]) -> bool {
    let Some(raw) = header_value else {
        return false;
    };
    let value = raw.trim();
    let candidate = value
        .strip_prefix("sha256=")
        .or_else(|| value.strip_prefix("SHA256="))
        .unwrap_or(value)
        .trim();
    if candidate.is_empty() || secret.is_empty() {
        return false;
    }
    let expected = hmac_sha256_hex(secret.as_bytes(), body);
    constant_time_eq(
        candidate.to_ascii_lowercase().as_bytes(),
        expected.as_bytes(),
    )
}

fn delivery_key(source: &WebhookSource, headers: &[(String, String)], body: &[u8]) -> String {
    let mut names: Vec<&str> = vec!["X-H-Agent-Delivery", "X-GitHub-Delivery"];
    if let Some(custom) = source.delivery_header.as_deref() {
        if !custom.trim().is_empty() {
            names.insert(0, custom.trim());
        }
    }
    for name in names {
        if let Some(value) = header(headers, name) {
            let value = value.trim();
            if !value.is_empty() {
                return clip(value, 200);
            }
        }
    }
    clip(&h_agent_core::sha256_hex(body), 200)
}

fn text_from_payload(source: &WebhookSource, payload: &Value, raw: &[u8]) -> String {
    for key in ["text", "message", "prompt", "content"] {
        if let Some(text) = payload.get(key).and_then(Value::as_str) {
            if !text.trim().is_empty() {
                return text.to_string();
            }
        }
    }
    if let Some(prompt) = source.prompt.as_deref() {
        if !prompt.trim().is_empty() {
            return format!(
                "{prompt}\n\n{}",
                clip(&String::from_utf8_lossy(raw), 16 << 10)
            );
        }
    }
    format!(
        "Webhook event from {}:\n\n{}",
        source.name,
        clip(&String::from_utf8_lossy(raw), 16 << 10)
    )
}

fn log_result(data_dir: &Path, source_name: &str, delivery_key: Option<&str>, response: &Response) {
    let body: Option<Value> = serde_json::from_slice(&response.body).ok();
    let mut entry = json!({
        "ts": now_ms(),
        "source": source_name,
        "status": response.status,
        "accepted": response.status == 202,
    });
    if response.status == 202 {
        if let Some(key) = delivery_key {
            entry["deliveryKey"] = json!(key);
        }
    }
    if let Some(body) = body {
        if let Some(error) = body.get("error").and_then(|error| error.get("message")) {
            entry["error"] = error.clone();
        }
        for key in ["sessionId", "seq", "deduplicated"] {
            if let Some(value) = body.get(key) {
                entry[key] = value.clone();
            }
        }
    }
    append_delivery(data_dir, &entry);
}

/// A previously accepted delivery with the same idempotency key stays bound
/// to its original session even when the payload did not name one; otherwise a
/// retried webhook would mint a second session once the first turn finishes.
/// The key is scoped to the source: two webhook sources may legitimately reuse
/// a provider delivery id or send the same body, and they must never inherit
/// each other's session.
fn accepted_session_for_key(data_dir: &Path, source_name: &str, key: &str) -> Option<String> {
    recent_deliveries(data_dir, MAX_DELIVERY_LOG_LINES)
        .into_iter()
        .find_map(|entry| {
            let accepted = entry.get("accepted").and_then(Value::as_bool) == Some(true);
            let same_source = entry.get("source").and_then(Value::as_str) == Some(source_name);
            let same_key = entry.get("deliveryKey").and_then(Value::as_str) == Some(key);
            if accepted && same_source && same_key {
                entry
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            } else {
                None
            }
        })
}

/// Whether `session_id` has already been accepted for this webhook source.
/// An explicit `sessionId` in a payload is only honoured for a session this
/// source already owns; otherwise a signed source could inject messages into
/// any session in the data directory just by naming its id.
fn session_belongs_to_source(data_dir: &Path, source_name: &str, session_id: &str) -> bool {
    recent_deliveries(data_dir, MAX_DELIVERY_LOG_LINES)
        .into_iter()
        .any(|entry| {
            entry.get("accepted").and_then(Value::as_bool) == Some(true)
                && entry.get("source").and_then(Value::as_str) == Some(source_name)
                && entry.get("sessionId").and_then(Value::as_str) == Some(session_id)
        })
}

/// The workspace a webhook source creates sessions in. A payload can never
/// widen or redirect the source's configured scope.
fn webhook_workspace(source: &WebhookSource, default_workspace: &str) -> String {
    source
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(default_workspace)
        .to_string()
}

fn create_webhook_session(
    source: &WebhookSource,
    default_workspace: &str,
    server: &h_agent_server::Server,
) -> std::result::Result<String, Response> {
    let workspace = webhook_workspace(source, default_workspace);
    if workspace.trim().is_empty() {
        return Err(Response::error(
            400,
            "bad_request",
            "no workspace configured for this webhook source",
        ));
    }
    let request = CreateSessionRequest {
        workspace,
        model: source.model.clone(),
        profile: source.profile.clone(),
        workbench: source.workbench.clone(),
        approve: None,
    };
    match server.create_session(&request) {
        Ok(created) => Ok(created.session.id),
        Err(error) => Err(Response::error(
            409,
            "conflict",
            format!("could not create webhook session: {}", error.message()),
        )),
    }
}

pub fn handle_inbound(
    data_dir: &Path,
    default_workspace: &str,
    server: &h_agent_server::Server,
    source_name: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Response {
    let delivery_key = load(data_dir)
        .sources
        .into_iter()
        .find(|source| source.name == source_name)
        .map(|source| delivery_key(&source, headers, body));
    let response = handle_inbound_inner(
        data_dir,
        default_workspace,
        server,
        source_name,
        headers,
        body,
    );
    log_result(data_dir, source_name, delivery_key.as_deref(), &response);
    response
}

fn handle_inbound_inner(
    data_dir: &Path,
    default_workspace: &str,
    server: &h_agent_server::Server,
    source_name: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Response {
    let file = load(data_dir);
    let Some(source) = file
        .sources
        .iter()
        .find(|item| item.name == source_name)
        .cloned()
    else {
        return Response::error(
            404,
            "not_found",
            format!("unknown webhook source {source_name:?}"),
        );
    };
    if !source.enabled {
        return Response::error(
            403,
            "disabled",
            format!("webhook source {source_name:?} is disabled"),
        );
    }
    if source.secret.is_empty() {
        return Response::error(
            503,
            "not_configured",
            format!("webhook source {source_name:?} has no secret configured"),
        );
    }
    let header_name = source.header.clone();
    if !verify_signature(&source.secret, header(headers, &header_name), body) {
        return Response::error(
            401,
            "unauthorized",
            format!("missing or invalid {header_name} signature"),
        );
    }
    let payload = match parse_json_body(body) {
        Ok(value) => value,
        Err(_) => Value::Null,
    };
    let text = text_from_payload(&source, &payload, body);
    if text.trim().is_empty() {
        return Response::error(400, "bad_request", "webhook payload has no text");
    }
    let key = delivery_key(&source, headers, body);
    let message = PostMessageRequest {
        text,
        attachments: None,
        plan: false,
        mode: None,
    };
    let explicit_session = payload
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    if let Some(id) = explicit_session.as_deref() {
        if !session_belongs_to_source(data_dir, source_name, id) {
            return Response::error(
                403,
                "forbidden",
                format!("session {id:?} is not bound to webhook source {source_name:?}"),
            );
        }
    }
    let prior_session = accepted_session_for_key(data_dir, source_name, &key);
    let reused_prior = explicit_session.is_none() && prior_session.is_some();
    let mut session_id = match explicit_session.or_else(|| prior_session.clone()) {
        Some(id) => id,
        None => match create_webhook_session(&source, default_workspace, server) {
            Ok(id) => id,
            Err(response) => return response,
        },
    };
    let message_key = format!("webhook:{source_name}:{key}");
    let mut delivered = server.deliver_message(&session_id, &message, &message_key);
    if reused_prior && matches!(&delivered, Err((404, _))) {
        // The remembered session vanished (for example its log was deleted):
        // mint a fresh one and deliver there instead of failing the retry.
        session_id = match create_webhook_session(&source, default_workspace, server) {
            Ok(id) => id,
            Err(response) => return response,
        };
        delivered = server.deliver_message(&session_id, &message, &message_key);
    }
    match delivered {
        Ok(result) => Response::json(
            202,
            &json!({
                "accepted": true,
                "sessionId": session_id,
                "seq": result.seq,
                "deduplicated": result.deduplicated,
                "source": source_name,
                "receivedAt": now_ms(),
            }),
        ),
        Err((status, message)) => Response::error(
            status,
            "delivery_failed",
            format!("webhook delivery to {session_id} failed: {message}"),
        ),
    }
}

pub fn handle_upsert(data_dir: &Path, name: &str, body: &[u8]) -> Response {
    let payload = match parse_json_body(body) {
        Ok(Value::Object(map)) => Value::Object(map),
        Ok(_) => return Response::error(400, "bad_request", "body must be a JSON object"),
        Err(message) => return Response::error(400, "bad_request", message),
    };
    match upsert(data_dir, name, &payload) {
        Ok(source) => Response::json(200, &json!({ "source": sanitized_source(&source) })),
        Err(message) => Response::error(422, "unprocessable", message),
    }
}

pub fn handle_remove(data_dir: &Path, name: &str) -> Response {
    match remove(data_dir, name) {
        Ok(()) => Response::json(200, &json!({ "removed": true, "name": name })),
        Err(message) => Response::error(404, "not_found", message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source_named(name: &str) -> WebhookSource {
        WebhookSource {
            name: name.into(),
            secret: "s".into(),
            header: default_signature_header(),
            enabled: true,
            delivery_header: None,
            workspace: None,
            model: None,
            profile: None,
            workbench: None,
            prompt: None,
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-webhook-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn signature_accepts_hex_and_sha256_prefix_and_rejects_tampering() {
        let body = br#"{"text":"hello"}"#;
        let digest = hmac_sha256_hex(b"top-secret", body);
        assert!(verify_signature("top-secret", Some(&digest), body));
        assert!(verify_signature(
            "top-secret",
            Some(&format!("sha256={digest}")),
            body
        ));
        assert!(!verify_signature("wrong", Some(&digest), body));
        assert!(!verify_signature("top-secret", None, body));
        assert!(!verify_signature("top-secret", Some(&digest), b"tampered"));
    }

    #[test]
    fn text_prefers_known_fields_and_falls_back_to_raw_body() {
        let source = source_named("ci");
        assert_eq!(
            text_from_payload(&source, &json!({"text": "run it"}), b"{}"),
            "run it"
        );
        let fallback = text_from_payload(
            &source,
            &json!({"ref": "refs/heads/main"}),
            b"{\"ref\":\"refs/heads/main\"}",
        );
        assert!(fallback.contains("refs/heads/main"));
    }

    #[test]
    fn upsert_keeps_secret_updates_fields_and_removes() {
        let dir = temp_dir("crud");
        let created = upsert(
            &dir,
            "ci",
            &json!({"secret": "s3cret", "workspace": "/tmp/ws", "prompt": "build"}),
        )
        .unwrap();
        assert_eq!(created.secret, "s3cret");
        let updated = upsert(&dir, "ci", &json!({"enabled": false, "prompt": "x"})).unwrap();
        assert_eq!(updated.secret, "s3cret");
        assert!(!updated.enabled);
        let report = list_report(&dir);
        assert_eq!(report["sources"][0]["hasSecret"], true);
        assert!(report["sources"][0].get("secret").is_none());
        remove(&dir, "ci").unwrap();
        assert!(remove(&dir, "ci").is_err());
        assert_eq!(list_report(&dir)["sources"].as_array().unwrap().len(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn delivery_log_captures_accepted_and_rejected_entries() {
        let dir = temp_dir("log");
        let response = Response::json(202, &json!({"accepted": true, "sessionId": "s1", "seq": 1}));
        log_result(&dir, "ci", Some("delivery-1"), &response);
        let rejected = Response::error(401, "unauthorized", "bad signature");
        log_result(&dir, "ci", None, &rejected);
        let rows = recent_deliveries(&dir, 10);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["accepted"], false);
        assert!(rows[0].get("deliveryKey").is_none());
        assert_eq!(rows[1]["sessionId"], "s1");
        assert_eq!(rows[1]["deliveryKey"], "delivery-1");
        assert_eq!(
            accepted_session_for_key(&dir, "ci", "delivery-1").as_deref(),
            Some("s1")
        );
        assert_eq!(accepted_session_for_key(&dir, "ci", "other"), None);
        assert_eq!(
            accepted_session_for_key(&dir, "other-source", "delivery-1"),
            None
        );
        assert!(session_belongs_to_source(&dir, "ci", "s1"));
        assert!(!session_belongs_to_source(&dir, "other-source", "s1"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn idempotency_and_explicit_sessions_are_scoped_to_the_source() {
        let dir = temp_dir("source-scope");
        let response_a = Response::json(
            202,
            &json!({"accepted": true, "sessionId": "session-a", "seq": 1}),
        );
        log_result(&dir, "source-a", Some("shared-delivery"), &response_a);
        let response_b = Response::json(
            202,
            &json!({"accepted": true, "sessionId": "session-b", "seq": 1}),
        );
        log_result(&dir, "source-b", Some("shared-delivery"), &response_b);

        assert_eq!(
            accepted_session_for_key(&dir, "source-a", "shared-delivery").as_deref(),
            Some("session-a")
        );
        assert_eq!(
            accepted_session_for_key(&dir, "source-b", "shared-delivery").as_deref(),
            Some("session-b")
        );
        assert_eq!(
            accepted_session_for_key(&dir, "source-c", "shared-delivery"),
            None
        );
        assert!(session_belongs_to_source(&dir, "source-a", "session-a"));
        assert!(!session_belongs_to_source(&dir, "source-b", "session-a"));
        assert!(session_belongs_to_source(&dir, "source-b", "session-b"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn webhook_workspace_only_comes_from_the_source_or_host_default() {
        let mut source = source_named("ci");
        assert_eq!(webhook_workspace(&source, "/default"), "/default");
        source.workspace = Some("   ".into());
        assert_eq!(webhook_workspace(&source, "/default"), "/default");
        source.workspace = Some(" /configured/ws ".into());
        assert_eq!(webhook_workspace(&source, "/default"), "/configured/ws");
    }

    #[test]
    fn unknown_source_is_a_404_without_touching_signatures() {
        let dir = temp_dir("missing");
        let options = h_agent_server::api::Options {
            data_dir: dir.join("data"),
            token: "test-token".into(),
            ..Default::default()
        };
        let server = h_agent_server::Server::new(options).expect("server");
        let response = handle_inbound(&dir, "", &server, "missing", &[], b"{}");
        assert_eq!(response.status, 404);
        assert_eq!(recent_deliveries(&dir, 10).len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
