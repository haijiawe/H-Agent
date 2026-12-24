//! Generic IM bridge: authenticated inbound messages map a `(connector, chat)`
//! pair to a durable session, outbound sends post to the connector's configured
//! `replyUrl`, and optional `autoReply` polling forwards each completed
//! assistant message back to the chat. Connector configuration is generic
//! (auth mode, payload field paths, outbound JSON template), so vendor
//! protocols stay at a gateway/adapter instead of being hard-coded here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use h_agent_net::{Client, ClientOptions};
use h_agent_protocol::{CreateSessionRequest, PostMessageRequest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::store::{
    clip, constant_time_eq, header, hmac_sha256_hex, now_ms, parse_json_body, read_json, write_json,
};
use crate::periphery::Response;

pub const AUTH_SECRET: &str = "secret";
pub const AUTH_HMAC: &str = "hmac";
pub const AUTH_NONE: &str = "none";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ImFile {
    #[serde(default)]
    pub connectors: Vec<ImConnector>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImConnector {
    pub name: String,
    #[serde(default)]
    pub secret: String,
    #[serde(default = "default_secret_header")]
    pub secret_header: String,
    #[serde(default = "default_auth_mode")]
    pub auth_mode: String,
    #[serde(default = "default_signature_header")]
    pub signature_header: String,
    #[serde(default = "default_signature_prefix")]
    pub signature_prefix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_header: Option<String>,
    #[serde(default = "default_max_skew")]
    pub max_skew_secs: u64,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workbench: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_template: Option<String>,
    #[serde(default)]
    pub auto_reply: bool,
    #[serde(default = "default_chat_id_field")]
    pub chat_id_field: String,
    #[serde(default = "default_text_field")]
    pub text_field: String,
    #[serde(default = "default_message_id_field")]
    pub message_id_field: String,
    #[serde(default = "default_session_id_field")]
    pub session_id_field: String,
}

fn default_secret_header() -> String {
    "X-H-Agent-Secret".to_string()
}
fn default_auth_mode() -> String {
    AUTH_SECRET.to_string()
}
fn default_signature_header() -> String {
    "X-Hub-Signature-256".to_string()
}
fn default_signature_prefix() -> String {
    "sha256=".to_string()
}
fn default_max_skew() -> u64 {
    300
}
fn default_true() -> bool {
    true
}
fn default_chat_id_field() -> String {
    "chatId".to_string()
}
fn default_text_field() -> String {
    "text".to_string()
}
fn default_message_id_field() -> String {
    "messageId".to_string()
}
fn default_session_id_field() -> String {
    "sessionId".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatState {
    pub session_id: String,
    #[serde(default)]
    pub last_delivered_seq: u64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredChat {
    Legacy(String),
    State(ChatState),
}

impl From<StoredChat> for ChatState {
    fn from(value: StoredChat) -> Self {
        match value {
            StoredChat::Legacy(session_id) => ChatState {
                session_id,
                last_delivered_seq: 0,
            },
            StoredChat::State(state) => state,
        }
    }
}

fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("im.json")
}

fn chats_path(data_dir: &Path) -> PathBuf {
    data_dir.join("im").join("chats.json")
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

pub fn load(data_dir: &Path) -> ImFile {
    read_json(&config_path(data_dir))
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

fn save(data_dir: &Path, file: &ImFile) -> Result<(), String> {
    let value = serde_json::to_value(file).map_err(|err| format!("encode IM config: {err}"))?;
    write_json(&config_path(data_dir), &value)
}

fn load_chats(data_dir: &Path) -> BTreeMap<String, ChatState> {
    let raw: BTreeMap<String, StoredChat> = read_json(&chats_path(data_dir))
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    raw.into_iter()
        .map(|(key, state)| (key, state.into()))
        .collect()
}

fn save_chats(data_dir: &Path, chats: &BTreeMap<String, ChatState>) -> Result<(), String> {
    let value = serde_json::to_value(chats).map_err(|err| format!("encode chats: {err}"))?;
    write_json(&chats_path(data_dir), &value)
}

fn sanitized_connector(connector: &ImConnector, chat_count: usize) -> Value {
    json!({
        "name": connector.name,
        "enabled": connector.enabled,
        "authMode": connector.auth_mode,
        "secretHeader": connector.secret_header,
        "signatureHeader": connector.signature_header,
        "signaturePrefix": connector.signature_prefix,
        "timestampHeader": connector.timestamp_header,
        "maxSkewSecs": connector.max_skew_secs,
        "workspace": connector.workspace,
        "model": connector.model,
        "profile": connector.profile,
        "workbench": connector.workbench,
        "hasSecret": !connector.secret.is_empty(),
        "hasReplyUrl": connector.reply_url.as_deref().is_some_and(|url| !url.trim().is_empty()),
        "hasReplyToken": connector.reply_token.as_deref().is_some_and(|token| !token.trim().is_empty()),
        "replyTemplate": connector.reply_template,
        "autoReply": connector.auto_reply,
        "chatIdField": connector.chat_id_field,
        "textField": connector.text_field,
        "messageIdField": connector.message_id_field,
        "sessionIdField": connector.session_id_field,
        "chats": chat_count,
    })
}

pub fn list_report(data_dir: &Path) -> Value {
    let file = load(data_dir);
    let chats = load_chats(data_dir);
    let connectors: Vec<Value> = file
        .connectors
        .iter()
        .map(|connector| {
            let prefix = format!("{}:", connector.name);
            let chat_count = chats.keys().filter(|key| key.starts_with(&prefix)).count();
            sanitized_connector(connector, chat_count)
        })
        .collect();
    let chat_rows: Vec<Value> = chats
        .iter()
        .map(|(key, state)| {
            let (connector, chat_id) = key.split_once(':').unwrap_or((key.as_str(), ""));
            json!({
                "connector": connector,
                "chatId": chat_id,
                "sessionId": state.session_id,
                "lastDeliveredSeq": state.last_delivered_seq,
            })
        })
        .collect();
    json!({
        "connectors": connectors,
        "chats": chat_rows,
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

fn pick_text(payload: &Value, key: &str, old: Option<&String>) -> Option<String> {
    match payload.get(key) {
        Some(Value::Null) => None,
        Some(value) => optional_text(Some(value)),
        None => old.cloned(),
    }
}

fn pick_bool(payload: &Value, key: &str, old: bool) -> bool {
    payload.get(key).and_then(Value::as_bool).unwrap_or(old)
}

/// Create or update one connector without echoing secrets back to the browser.
pub fn upsert(data_dir: &Path, name: &str, payload: &Value) -> Result<ImConnector, String> {
    if !valid_name(name) {
        return Err(format!(
            "IM connector name {name:?} is not ^[a-z0-9][a-z0-9._-]{{0,63}}$"
        ));
    }
    let mut file = load(data_dir);
    let existing = file
        .connectors
        .iter()
        .position(|connector| connector.name == name);
    let previous = existing.map(|index| file.connectors[index].clone());
    let secret = optional_text(payload.get("secret"))
        .or_else(|| previous.as_ref().map(|item| item.secret.clone()))
        .unwrap_or_default();
    let auth_mode = optional_text(payload.get("authMode"))
        .or_else(|| previous.as_ref().map(|item| item.auth_mode.clone()))
        .unwrap_or_else(default_auth_mode)
        .to_ascii_lowercase();
    if !matches!(auth_mode.as_str(), AUTH_SECRET | AUTH_HMAC | AUTH_NONE) {
        return Err(format!(
            "authMode must be one of {AUTH_SECRET:?}, {AUTH_HMAC:?} or {AUTH_NONE:?}"
        ));
    }
    if matches!(auth_mode.as_str(), AUTH_SECRET | AUTH_HMAC) && secret.trim().is_empty() {
        return Err(format!(
            "authMode {auth_mode:?} requires a non-empty secret"
        ));
    }
    let reply_token = match payload.get("replyToken") {
        Some(Value::Null) => None,
        Some(Value::String(text)) if text.trim().is_empty() => {
            previous.as_ref().and_then(|item| item.reply_token.clone())
        }
        Some(value) => optional_text(Some(value)),
        None => previous.as_ref().and_then(|item| item.reply_token.clone()),
    };
    let reply_template = pick_text(
        payload,
        "replyTemplate",
        previous
            .as_ref()
            .and_then(|item| item.reply_template.as_ref()),
    );
    if let Some(template) = reply_template.as_deref() {
        // Validate by rendering with representative values.
        if render_payload(template, "connector", "chat", "text", Some("session")).is_err() {
            return Err("replyTemplate is not valid JSON after placeholder expansion".into());
        }
    }
    let auto_reply = pick_bool(
        payload,
        "autoReply",
        previous.as_ref().is_some_and(|item| item.auto_reply),
    );
    let reply_url = pick_text(
        payload,
        "replyUrl",
        previous.as_ref().and_then(|item| item.reply_url.as_ref()),
    );
    if auto_reply && reply_url.is_none() {
        return Err("autoReply requires a replyUrl".into());
    }
    let secret_header = optional_text(payload.get("secretHeader"))
        .or_else(|| previous.as_ref().map(|item| item.secret_header.clone()))
        .unwrap_or_else(default_secret_header);
    let signature_header = optional_text(payload.get("signatureHeader"))
        .or_else(|| previous.as_ref().map(|item| item.signature_header.clone()))
        .unwrap_or_else(default_signature_header);
    let signature_prefix = payload
        .get("signaturePrefix")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| previous.as_ref().map(|item| item.signature_prefix.clone()))
        .unwrap_or_else(default_signature_prefix);
    let timestamp_header = match payload.get("timestampHeader") {
        Some(Value::Null) => None,
        Some(value) => optional_text(Some(value)),
        None => previous
            .as_ref()
            .and_then(|item| item.timestamp_header.clone()),
    };
    let max_skew_secs = payload
        .get("maxSkewSecs")
        .and_then(Value::as_u64)
        .or_else(|| previous.as_ref().map(|item| item.max_skew_secs))
        .unwrap_or_else(default_max_skew)
        .clamp(1, 86_400);
    let chat_id_field = match payload.get("chatIdField") {
        Some(Value::String(text)) if !text.trim().is_empty() => text.trim().to_string(),
        Some(Value::String(_)) => return Err("chatIdField must not be empty".into()),
        _ => previous
            .as_ref()
            .map(|item| item.chat_id_field.clone())
            .unwrap_or_else(default_chat_id_field),
    };
    let text_field = match payload.get("textField") {
        Some(Value::String(text)) if !text.trim().is_empty() => text.trim().to_string(),
        Some(Value::String(_)) => return Err("textField must not be empty".into()),
        _ => previous
            .as_ref()
            .map(|item| item.text_field.clone())
            .unwrap_or_else(default_text_field),
    };
    let message_id_field = match payload.get("messageIdField") {
        Some(Value::String(text)) => text.trim().to_string(),
        _ => previous
            .as_ref()
            .map(|item| item.message_id_field.clone())
            .unwrap_or_else(default_message_id_field),
    };
    let session_id_field = match payload.get("sessionIdField") {
        Some(Value::String(text)) if !text.trim().is_empty() => text.trim().to_string(),
        Some(Value::String(_)) => return Err("sessionIdField must not be empty".into()),
        _ => previous
            .as_ref()
            .map(|item| item.session_id_field.clone())
            .unwrap_or_else(default_session_id_field),
    };
    let connector = ImConnector {
        name: name.to_string(),
        secret,
        secret_header,
        auth_mode,
        signature_header,
        signature_prefix,
        timestamp_header,
        max_skew_secs,
        enabled: pick_bool(
            payload,
            "enabled",
            previous.as_ref().is_none_or(|item| item.enabled),
        ),
        workspace: pick_text(
            payload,
            "workspace",
            previous.as_ref().and_then(|item| item.workspace.as_ref()),
        ),
        model: pick_text(
            payload,
            "model",
            previous.as_ref().and_then(|item| item.model.as_ref()),
        ),
        profile: pick_text(
            payload,
            "profile",
            previous.as_ref().and_then(|item| item.profile.as_ref()),
        ),
        workbench: pick_text(
            payload,
            "workbench",
            previous.as_ref().and_then(|item| item.workbench.as_ref()),
        ),
        reply_url,
        reply_token,
        reply_template,
        auto_reply,
        chat_id_field,
        text_field,
        message_id_field,
        session_id_field,
    };
    if let Some(index) = existing {
        file.connectors[index] = connector.clone();
    } else {
        file.connectors.push(connector.clone());
    }
    save(data_dir, &file)?;
    Ok(connector)
}

pub fn remove(data_dir: &Path, name: &str) -> Result<(), String> {
    let mut file = load(data_dir);
    let before = file.connectors.len();
    file.connectors.retain(|connector| connector.name != name);
    if file.connectors.len() == before {
        return Err(format!("IM connector {name:?} does not exist"));
    }
    save(data_dir, &file)?;
    let mut chats = load_chats(data_dir);
    let prefix = format!("{name}:");
    chats.retain(|key, _| !key.starts_with(&prefix));
    save_chats(data_dir, &chats)?;
    Ok(())
}

fn create_chat_session(
    connector: &ImConnector,
    default_workspace: &str,
    server: &h_agent_server::Server,
) -> Result<String, Response> {
    let workspace = connector
        .workspace
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| default_workspace.to_string());
    if workspace.trim().is_empty() {
        return Err(Response::error(
            400,
            "bad_request",
            "no workspace configured for this IM connector and no default workspace is available",
        ));
    }
    let request = CreateSessionRequest {
        workspace,
        model: connector.model.clone(),
        profile: connector.profile.clone(),
        workbench: connector.workbench.clone(),
        approve: None,
    };
    server
        .create_session(&request)
        .map(|created| created.session.id)
        .map_err(|error| {
            Response::error(
                409,
                "conflict",
                format!("could not create IM session: {}", error.message()),
            )
        })
}

fn lookup_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = value;
    for part in path.split('.') {
        if part.is_empty() {
            continue;
        }
        if let Ok(index) = part.parse::<usize>() {
            current = current.as_array()?.get(index)?;
        } else {
            current = current.get(part)?;
        }
    }
    Some(current)
}

fn extract_text(payload: &Value, field: &str) -> Option<String> {
    lookup_path(payload, field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

pub fn verify_request(
    connector: &ImConnector,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<(), Response> {
    match connector.auth_mode.as_str() {
        AUTH_NONE => Ok(()),
        AUTH_SECRET => {
            let supplied = header(headers, &connector.secret_header).unwrap_or("");
            if !constant_time_eq(supplied.trim().as_bytes(), connector.secret.as_bytes()) {
                return Err(Response::error(
                    401,
                    "unauthorized",
                    format!("missing or invalid {}", connector.secret_header),
                ));
            }
            Ok(())
        }
        AUTH_HMAC => {
            if let Some(timestamp_header) = connector
                .timestamp_header
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
            {
                let Some(raw_ts) = header(headers, timestamp_header) else {
                    return Err(Response::error(
                        401,
                        "unauthorized",
                        format!("missing {timestamp_header} timestamp"),
                    ));
                };
                let Ok(stamp) = raw_ts.trim().parse::<i64>() else {
                    return Err(Response::error(
                        401,
                        "unauthorized",
                        format!("{timestamp_header} is not an integer timestamp"),
                    ));
                };
                let stamp_ms = if stamp > 10_000_000_000 {
                    stamp
                } else {
                    stamp * 1000
                };
                let skew = (now_ms() - stamp_ms).abs();
                if skew > (connector.max_skew_secs as i64) * 1000 {
                    return Err(Response::error(
                        401,
                        "unauthorized",
                        "request timestamp is outside the allowed clock skew",
                    ));
                }
            }
            let Some(raw_signature) = header(headers, &connector.signature_header) else {
                return Err(Response::error(
                    401,
                    "unauthorized",
                    format!("missing {}", connector.signature_header),
                ));
            };
            let candidate = raw_signature
                .trim()
                .strip_prefix(&connector.signature_prefix)
                .unwrap_or(raw_signature.trim())
                .trim();
            let mut signed = Vec::new();
            if let Some(timestamp_header) = connector
                .timestamp_header
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
            {
                if let Some(ts) = header(headers, timestamp_header) {
                    signed.extend_from_slice(ts.trim().as_bytes());
                    signed.push(b'.');
                }
            }
            signed.extend_from_slice(body);
            let expected = hmac_sha256_hex(connector.secret.as_bytes(), &signed);
            if candidate.is_empty()
                || !constant_time_eq(
                    candidate.to_ascii_lowercase().as_bytes(),
                    expected.as_bytes(),
                )
            {
                return Err(Response::error(
                    401,
                    "unauthorized",
                    format!(
                        "missing or invalid {} signature",
                        connector.signature_header
                    ),
                ));
            }
            Ok(())
        }
        other => Err(Response::error(
            503,
            "not_configured",
            format!("IM connector has unknown authMode {other:?}"),
        )),
    }
}

pub fn handle_inbound(
    data_dir: &Path,
    default_workspace: &str,
    server: &h_agent_server::Server,
    connector_name: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Response {
    let file = load(data_dir);
    let Some(connector) = file
        .connectors
        .into_iter()
        .find(|item| item.name == connector_name)
    else {
        return Response::error(
            404,
            "not_found",
            format!("unknown IM connector {connector_name:?}"),
        );
    };
    if !connector.enabled {
        return Response::error(
            403,
            "disabled",
            format!("IM connector {connector_name:?} is disabled"),
        );
    }
    if connector.auth_mode != AUTH_NONE && connector.secret.is_empty() {
        return Response::error(
            503,
            "not_configured",
            format!("IM connector {connector_name:?} has no secret configured"),
        );
    }
    if let Err(response) = verify_request(&connector, headers, body) {
        return response;
    }
    let payload = match parse_json_body(body) {
        Ok(value) => value,
        Err(message) => return Response::error(400, "bad_request", message),
    };
    let Some(chat_id) = extract_text(&payload, &connector.chat_id_field) else {
        return Response::error(
            400,
            "bad_request",
            format!(
                "IM inbound requires a non-empty chat id at {:?}",
                connector.chat_id_field
            ),
        );
    };
    let Some(text) = extract_text(&payload, &connector.text_field) else {
        return Response::error(
            400,
            "bad_request",
            format!(
                "IM inbound requires non-empty text at {:?}",
                connector.text_field
            ),
        );
    };
    let message_id = if connector.message_id_field.trim().is_empty() {
        None
    } else {
        extract_text(&payload, &connector.message_id_field)
    };
    let key = message_id
        .map(|value| clip(&format!("{connector_name}:{value}"), 200))
        .unwrap_or_else(|| format!("im:{}", clip(&h_agent_core::sha256_hex(body), 190)));
    let chat_key = format!("{}:{}", connector.name, chat_id);
    let mut chats = load_chats(data_dir);
    let mut session_id = chats.get(&chat_key).map(|state| state.session_id.clone());
    let message = PostMessageRequest {
        text,
        attachments: None,
        plan: false,
        mode: None,
    };
    let mut result = None;
    if let Some(existing) = session_id.as_ref() {
        match server.deliver_message(existing, &message, &key) {
            Ok(reply) => result = Some(reply),
            Err((409 | 404, _)) => {
                // The mapped session ended or vanished; the chat starts a fresh
                // session instead of failing forever on a stale mapping.
                session_id = None;
            }
            Err((status, message)) => {
                return Response::error(
                    status,
                    "delivery_failed",
                    format!("IM delivery failed: {message}"),
                )
            }
        }
    }
    if result.is_none() {
        let created = match create_chat_session(&connector, default_workspace, server) {
            Ok(id) => id,
            Err(response) => return response,
        };
        match server.deliver_message(&created, &message, &key) {
            Ok(reply) => {
                session_id = Some(created.clone());
                chats.insert(
                    chat_key.clone(),
                    ChatState {
                        session_id: created,
                        last_delivered_seq: reply.seq,
                    },
                );
                if let Err(message) = save_chats(data_dir, &chats) {
                    return Response::error(500, "internal_error", message);
                }
                result = Some(reply);
            }
            Err((status, message)) => {
                return Response::error(
                    status,
                    "delivery_failed",
                    format!("IM delivery failed: {message}"),
                )
            }
        }
    }
    let Some(reply) = result else {
        return Response::error(
            500,
            "internal_error",
            "IM delivery produced no result".to_string(),
        );
    };
    if let Some(state) = chats.get_mut(&chat_key) {
        if reply.seq > state.last_delivered_seq {
            state.last_delivered_seq = reply.seq;
            let _ = save_chats(data_dir, &chats);
        }
    }
    Response::json(
        202,
        &json!({
            "accepted": true,
            "connector": connector_name,
            "chatId": chat_id,
            "sessionId": session_id,
            "seq": reply.seq,
            "deduplicated": reply.deduplicated,
            "receivedAt": now_ms(),
        }),
    )
}

fn escape_json_fragment(text: &str) -> String {
    let quoted = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
    quoted[1..quoted.len() - 1].to_string()
}

/// Render a JSON outbound payload template. Placeholders are replaced inside
/// JSON string context (`{{connector}}`, `{{chatId}}`, `{{text}}`, `{{sessionId}}`).
pub fn render_payload(
    template: &str,
    connector: &str,
    chat_id: &str,
    text: &str,
    session_id: Option<&str>,
) -> Result<Vec<u8>, String> {
    let rendered = template
        .replace("{{connector}}", &escape_json_fragment(connector))
        .replace("{{chatId}}", &escape_json_fragment(chat_id))
        .replace("{{text}}", &escape_json_fragment(text))
        .replace(
            "{{sessionId}}",
            &escape_json_fragment(session_id.unwrap_or("")),
        );
    let value: Value =
        serde_json::from_str(&rendered).map_err(|err| format!("invalid JSON template: {err}"))?;
    serde_json::to_vec(&value).map_err(|err| format!("encode outbound payload: {err}"))
}

fn send_outbound(
    connector: &ImConnector,
    chat_id: &str,
    text: &str,
    session_id: Option<&str>,
) -> Result<u16, String> {
    let url = connector
        .reply_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| {
            format!(
                "IM connector {:?} has no replyUrl configured",
                connector.name
            )
        })?;
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("replyUrl must start with http:// or https://".into());
    }
    let outbound = match connector
        .reply_template
        .as_deref()
        .map(str::trim)
        .filter(|template| !template.is_empty())
    {
        Some(template) => render_payload(template, &connector.name, chat_id, text, session_id)?,
        None => serde_json::to_vec(&json!({
            "connector": connector.name,
            "chatId": chat_id,
            "text": text,
            "sessionId": session_id,
        }))
        .unwrap_or_default(),
    };
    let client = Client::new(ClientOptions {
        timeout: Duration::from_secs(15),
        max_bytes: 1 << 20,
        ..Default::default()
    })
    .map_err(|error| format!("IM HTTP client: {}", error.message()))?;
    let mut headers = Vec::new();
    if let Some(token) = connector
        .reply_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        headers.push(("Authorization".to_string(), format!("Bearer {token}")));
    }
    match client.post_json_with_headers(url, &headers, &outbound) {
        Ok(response) if response.is_success() => Ok(response.status),
        Ok(response) => Err(format!(
            "IM reply endpoint returned {}",
            response.error_summary()
        )),
        Err(error) => Err(format!("IM reply request failed: {}", error.message())),
    }
}

pub fn handle_send(data_dir: &Path, body: &[u8]) -> Response {
    let payload = match parse_json_body(body) {
        Ok(value) => value,
        Err(message) => return Response::error(400, "bad_request", message),
    };
    let Some(connector_name) = payload.get("connector").and_then(Value::as_str) else {
        return Response::error(400, "bad_request", "IM send requires connector");
    };
    let Some(chat_id) = payload
        .get("chatId")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
    else {
        return Response::error(400, "bad_request", "IM send requires chatId");
    };
    let Some(text) = payload
        .get("text")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
    else {
        return Response::error(400, "bad_request", "IM send requires text");
    };
    let file = load(data_dir);
    let Some(connector) = file
        .connectors
        .into_iter()
        .find(|item| item.name == connector_name)
    else {
        return Response::error(
            404,
            "not_found",
            format!("unknown IM connector {connector_name:?}"),
        );
    };
    if connector
        .reply_url
        .as_deref()
        .is_none_or(|url| url.trim().is_empty())
    {
        return Response::error(
            503,
            "not_configured",
            format!("IM connector {connector_name:?} has no replyUrl configured"),
        );
    }
    let session_id = chats_session_for(data_dir, connector_name, chat_id);
    match send_outbound(&connector, chat_id, text, session_id.as_deref()) {
        Ok(status) => Response::json(
            200,
            &json!({
                "delivered": true,
                "connector": connector_name,
                "chatId": chat_id,
                "status": status,
            }),
        ),
        Err(message) => Response::error(502, "upstream_failed", message),
    }
}

fn chats_session_for(data_dir: &Path, connector_name: &str, chat_id: &str) -> Option<String> {
    load_chats(data_dir)
        .get(&format!("{connector_name}:{chat_id}"))
        .map(|state| state.session_id.clone())
}

pub fn handle_upsert(data_dir: &Path, name: &str, body: &[u8]) -> Response {
    let payload = match parse_json_body(body) {
        Ok(Value::Object(map)) => Value::Object(map),
        Ok(_) => return Response::error(400, "bad_request", "body must be a JSON object"),
        Err(message) => return Response::error(400, "bad_request", message),
    };
    match upsert(data_dir, name, &payload) {
        Ok(connector) => {
            let chats = load_chats(data_dir);
            let prefix = format!("{}:", connector.name);
            let count = chats.keys().filter(|key| key.starts_with(&prefix)).count();
            Response::json(
                200,
                &json!({ "connector": sanitized_connector(&connector, count) }),
            )
        }
        Err(message) => Response::error(422, "unprocessable", message),
    }
}

pub fn handle_remove(data_dir: &Path, name: &str) -> Response {
    match remove(data_dir, name) {
        Ok(()) => Response::json(200, &json!({ "removed": true, "name": name })),
        Err(message) => Response::error(404, "not_found", message),
    }
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PollReport {
    pub delivered: usize,
    pub chats_checked: usize,
    pub errors: Vec<String>,
}

/// One polling pass over chats whose connector enabled `autoReply`: completed
/// assistant messages are forwarded through the connector's `replyUrl`.
pub fn poll_deliveries(data_dir: &Path, server: &h_agent_server::Server) -> PollReport {
    let file = load(data_dir);
    let mut chats = load_chats(data_dir);
    let mut report = PollReport::default();
    let mut dirty = false;
    let token = server.token().to_string();
    for connector in file.connectors.iter().filter(|connector| {
        connector.enabled && connector.auto_reply && connector.reply_url.is_some()
    }) {
        let prefix = format!("{}:", connector.name);
        let keys: Vec<String> = chats
            .keys()
            .filter(|key| key.starts_with(&prefix))
            .cloned()
            .collect();
        for key in keys {
            report.chats_checked += 1;
            let Some(state) = chats.get(&key).cloned() else {
                continue;
            };
            let call = h_agent_server::api::Call::get(format!(
                "/api/sessions/{}/events",
                state.session_id
            ))
            .query("after", state.last_delivered_seq.to_string())
            .query("limit", "100")
            .bearer(&token)
            .header("X-H-Agent-Protocol", "1");
            let reply = server.call(call);
            if reply.status != 200 {
                report.errors.push(format!(
                    "{}: events for {} returned {}",
                    key, state.session_id, reply.status
                ));
                continue;
            }
            let Some(page) = reply.json() else {
                report
                    .errors
                    .push(format!("{key}: events response was not JSON"));
                continue;
            };
            let Some(events) = page.get("events").and_then(Value::as_array) else {
                continue;
            };
            let chat_id = key.strip_prefix(&prefix).unwrap_or(&key).to_string();
            let mut cursor = state.last_delivered_seq;
            for event in events {
                let seq = event.get("seq").and_then(Value::as_u64).unwrap_or(cursor);
                if seq <= cursor {
                    continue;
                }
                let is_assistant =
                    event.get("type").and_then(Value::as_str) == Some("assistant/message");
                if is_assistant {
                    let payload = event.get("payload").cloned().unwrap_or(Value::Null);
                    let text = payload
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    let partial = payload
                        .get("partial")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let stop_reason = payload.get("stopReason").and_then(Value::as_str);
                    let final_message = !partial
                        && !text.is_empty()
                        && matches!(stop_reason, None | Some("end_turn"));
                    if final_message {
                        match send_outbound(connector, &chat_id, text, Some(&state.session_id)) {
                            Ok(_) => report.delivered += 1,
                            Err(message) => {
                                report.errors.push(format!("{key}: {message}"));
                                break;
                            }
                        }
                    }
                }
                cursor = seq;
            }
            if cursor != state.last_delivered_seq {
                if let Some(entry) = chats.get_mut(&key) {
                    entry.last_delivered_seq = cursor;
                    dirty = true;
                }
            }
        }
    }
    if dirty {
        if let Err(message) = save_chats(data_dir, &chats) {
            report.errors.push(message);
        }
    }
    report
}

pub fn handle_poll(data_dir: &Path, server: &h_agent_server::Server) -> Response {
    let report = poll_deliveries(data_dir, server);
    Response::json(
        200,
        &json!({
            "delivered": report.delivered,
            "chatsChecked": report.chats_checked,
            "errors": report.errors,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-im-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn inbound_rejects_wrong_secret_and_unknown_connector() {
        let dir = temp_dir("auth");
        let connector = upsert(
            &dir,
            "feishu",
            &json!({"secret": "s3cret", "workspace": null}),
        )
        .expect("upsert");
        assert_eq!(connector.auth_mode, AUTH_SECRET);
        let server = h_agent_server::Server::new(h_agent_server::api::Options {
            data_dir: dir.join("data"),
            token: "test-token".into(),
            ..Default::default()
        })
        .expect("server");
        let response = handle_inbound(&dir, "", &server, "missing", &[], b"{}");
        assert_eq!(response.status, 404);
        let headers = vec![("X-H-Agent-Secret".to_string(), "wrong".to_string())];
        let response = handle_inbound(&dir, "", &server, "feishu", &headers, b"{}");
        assert_eq!(response.status, 401);
        let headers = vec![("X-H-Agent-Secret".to_string(), "s3cret".to_string())];
        let response = handle_inbound(&dir, "", &server, "feishu", &headers, b"{}");
        assert_eq!(response.status, 400);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hmac_auth_checks_signature_and_timestamp_skew() {
        let dir = temp_dir("hmac");
        let connector = upsert(
            &dir,
            "chat",
            &json!({
                "secret": "top-secret",
                "authMode": "hmac",
                "signatureHeader": "X-Signature",
                "timestampHeader": "X-Timestamp",
                "maxSkewSecs": 60,
                "chatIdField": "data.chat.id",
                "textField": "data.message.text"
            }),
        )
        .expect("upsert");
        let body = br#"{"data":{"chat":{"id":"c1"},"message":{"text":"hi"}}}"#;
        let stamp = (now_ms() / 1000).to_string();
        let mac = hmac_sha256_hex(
            b"top-secret",
            format!("{stamp}.{}", String::from_utf8_lossy(body)).as_bytes(),
        );
        let headers = vec![
            ("X-Timestamp".to_string(), stamp.clone()),
            ("X-Signature".to_string(), format!("sha256={mac}")),
        ];
        assert!(verify_request(&connector, &headers, body).is_ok());
        let stale = (now_ms() / 1000 - 3600).to_string();
        let stale_mac = hmac_sha256_hex(
            b"top-secret",
            format!("{stale}.{}", String::from_utf8_lossy(body)).as_bytes(),
        );
        let headers = vec![
            ("X-Timestamp".to_string(), stale),
            ("X-Signature".to_string(), stale_mac),
        ];
        assert!(verify_request(&connector, &headers, body).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nested_field_paths_and_outbound_template_render() {
        let payload = json!({"data":{"chat":{"id":"c1"},"message":{"text":"hi"}}});
        assert_eq!(
            extract_text(&payload, "data.chat.id").as_deref(),
            Some("c1")
        );
        assert_eq!(
            extract_text(&payload, "data.message.text").as_deref(),
            Some("hi")
        );
        let bytes = render_payload(
            r#"{"chat":"{{chatId}}","body":{"text":"{{text}}"},"session":"{{sessionId}}"}"#,
            "feishu",
            "c1",
            "a \"quote\"\nline",
            Some("s1"),
        )
        .expect("render");
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["chat"], "c1");
        assert_eq!(value["body"]["text"], "a \"quote\"\nline");
        assert_eq!(value["session"], "s1");
    }

    #[test]
    fn upsert_preserves_secret_removes_connector_and_filters_chats() {
        let dir = temp_dir("crud");
        let created = upsert(&dir, "x", &json!({"secret": "abc"})).unwrap();
        assert_eq!(created.secret, "abc");
        let updated = upsert(&dir, "x", &json!({"enabled": false})).unwrap();
        assert_eq!(updated.secret, "abc");
        assert!(!updated.enabled);
        let report = list_report(&dir);
        assert_eq!(report["connectors"][0]["hasSecret"], true);
        assert!(report["connectors"][0].get("secret").is_none());
        remove(&dir, "x").unwrap();
        assert!(remove(&dir, "x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
