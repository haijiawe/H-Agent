//! Share links (read-only view and interactive chat tiers).
//!
//! A share is a capability token bound to one session, one tier, an expiry and
//! a revoke flag. `view` can only read snapshots through
//! `GET /api/shares/{token}`. `chat` can additionally post messages through
//! `POST /api/shares/{token}/messages`, which runs the same guarded delivery
//! path as the owner's browser without handing out the process bearer token or
//! arbitrary API access.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use h_agent_protocol::PostMessageRequest;
use h_agent_server::Server;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::store::{constant_time_eq, now_ms, random_token, read_json, write_json};
use crate::periphery::Response;

const DEFAULT_TTL_SECS: i64 = 86_400;
const MAX_TTL_SECS: i64 = 30 * 86_400;
const MAX_CHAT_CHARS: usize = 16_000;

pub const TIER_VIEW: &str = "view";
pub const TIER_CHAT: &str = "chat";

fn default_tier() -> String {
    TIER_VIEW.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Share {
    pub id: String,
    pub token: String,
    pub session_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_tier")]
    pub tier: String,
    pub created_at: i64,
    pub expires_at: i64,
    #[serde(default)]
    pub revoked: bool,
}

impl Share {
    pub fn expired(&self, now: i64) -> bool {
        now >= self.expires_at
    }

    pub fn url(&self) -> String {
        format!("/api/shares/{}", self.token)
    }
}

fn shares_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("shares")
}

pub fn normalize_tier(tier: &str) -> Result<String, String> {
    let tier = tier.trim().to_ascii_lowercase();
    if tier == TIER_VIEW || tier == TIER_CHAT {
        Ok(tier)
    } else {
        Err(format!(
            "tier must be {TIER_VIEW:?} or {TIER_CHAT:?}; got {tier:?}"
        ))
    }
}

pub fn create_tier(
    data_dir: &Path,
    session_id: &str,
    ttl_secs: Option<i64>,
    label: Option<&str>,
    tier: &str,
) -> Result<Share, String> {
    if !h_agent_core::SessionId::is_valid(session_id) {
        return Err(format!("invalid session id {session_id:?}"));
    }
    let tier = normalize_tier(tier)?;
    let ttl = ttl_secs.unwrap_or(DEFAULT_TTL_SECS);
    if !(1..=MAX_TTL_SECS).contains(&ttl) {
        return Err(format!("ttlSecs must be within 1..{MAX_TTL_SECS}"));
    }
    let created_at = now_ms();
    let share = Share {
        id: format!("share_{}", random_token(8)?),
        token: random_token(32)?,
        session_id: session_id.to_string(),
        label: label.unwrap_or("").trim().to_string(),
        tier,
        created_at,
        expires_at: created_at.saturating_add(ttl.saturating_mul(1000)),
        revoked: false,
    };
    let value = serde_json::to_value(&share).map_err(|err| format!("encode share: {err}"))?;
    write_json(
        &shares_dir(data_dir).join(format!("{}.json", share.id)),
        &value,
    )?;
    Ok(share)
}

pub fn list(data_dir: &Path) -> Vec<Share> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(shares_dir(data_dir)) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Some(value) = read_json(&path) else {
            continue;
        };
        if let Ok(share) = serde_json::from_value::<Share>(value) {
            out.push(share);
        }
    }
    out.sort_by_key(|share| std::cmp::Reverse(share.created_at));
    out
}

fn share_view(share: &Share, now: i64) -> Value {
    json!({
        "id": share.id,
        "sessionId": share.session_id,
        "label": share.label,
        "createdAt": share.created_at,
        "expiresAt": share.expires_at,
        "revoked": share.revoked,
        "expired": share.expired(now),
        "url": share.url(),
        "tier": share.tier,
        "readOnly": share.tier != TIER_CHAT,
        "canChat": share.tier == TIER_CHAT,
    })
}

pub fn list_report(data_dir: &Path) -> Value {
    let now = now_ms();
    let rows: Vec<Value> = list(data_dir)
        .iter()
        .map(|share| share_view(share, now))
        .collect();
    json!({ "shares": rows })
}

pub fn revoke(data_dir: &Path, id_or_token: &str) -> Result<Share, String> {
    let shares = list(data_dir);
    let Some(mut share) = shares.into_iter().find(|share| {
        share.id == id_or_token || constant_time_eq(share.token.as_bytes(), id_or_token.as_bytes())
    }) else {
        return Err(format!("no share matches {id_or_token:?}"));
    };
    if !share.revoked {
        share.revoked = true;
        let value = serde_json::to_value(&share).map_err(|err| format!("encode share: {err}"))?;
        write_json(
            &shares_dir(data_dir).join(format!("{}.json", share.id)),
            &value,
        )?;
    }
    Ok(share)
}

pub fn handle_create(data_dir: &Path, body: &[u8]) -> Response {
    let payload: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(err) => {
            return Response::error(400, "bad_request", format!("body is not valid JSON: {err}"))
        }
    };
    let Some(session_id) = payload
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return Response::error(400, "bad_request", "creating a share requires sessionId");
    };
    let tier = payload
        .get("tier")
        .and_then(Value::as_str)
        .unwrap_or(TIER_VIEW);
    if let Err(message) = normalize_tier(tier) {
        return Response::error(422, "unprocessable", message);
    }
    let ttl = payload.get("ttlSecs").and_then(Value::as_i64);
    let label = payload.get("label").and_then(Value::as_str);
    match create_tier(data_dir, session_id, ttl, label, tier) {
        Ok(share) => {
            let mut view = share_view(&share, now_ms());
            view["token"] = json!(share.token);
            Response::json(201, &view)
        }
        Err(message) => Response::error(422, "unprocessable", message),
    }
}

fn active_share(data_dir: &Path, token: &str, now: i64) -> Result<Share, Response> {
    let Some(share) = list(data_dir)
        .into_iter()
        .find(|share| constant_time_eq(share.token.as_bytes(), token.as_bytes()))
    else {
        return Err(Response::error(
            404,
            "not_found",
            "unknown or revoked share",
        ));
    };
    if share.revoked {
        return Err(Response::error(
            404,
            "not_found",
            "unknown or revoked share",
        ));
    }
    if share.expired(now) {
        return Err(Response::error(410, "gone", "this share link has expired"));
    }
    Ok(share)
}

/// Viewer snapshot. The process token is supplied by the admin handle for the
/// in-process `Server::call` only and is never returned.
pub fn handle_view(data_dir: &Path, token: &str, server: &Server, process_token: &str) -> Response {
    let now = now_ms();
    let share = match active_share(data_dir, token, now) {
        Ok(share) => share,
        Err(response) => return response,
    };
    let process_token = process_token.trim();
    if process_token.is_empty() {
        return Response::error(503, "not_configured", "the server token is unavailable");
    }
    let auth = format!("Bearer {process_token}");
    let session = server.call(
        h_agent_server::api::Call::get(format!("/api/sessions/{}", share.session_id))
            .header("Authorization", &auth)
            .header("X-H-Agent-Protocol", "1"),
    );
    if session.status != 200 {
        return Response::error(
            session.status,
            "not_found",
            "the shared session is no longer available",
        );
    }
    let events = server.call(
        h_agent_server::api::Call::get(format!("/api/sessions/{}/events", share.session_id))
            .query("limit", "1000")
            .header("Authorization", &auth)
            .header("X-H-Agent-Protocol", "1"),
    );
    if events.status != 200 {
        return Response::from_value(
            events.status,
            events.json().unwrap_or_else(|| {
                json!({ "error": { "code": "unavailable", "message": "could not read the shared session" } })
            }),
        );
    }
    let session_value = session.json().unwrap_or(Value::Null);
    let events_value = events.json().unwrap_or(Value::Null);
    Response::json(
        200,
        &json!({
            "tier": share.tier,
            "readOnly": share.tier != TIER_CHAT,
            "canChat": share.tier == TIER_CHAT,
            "share": share_view(&share, now),
            "session": session_value,
            "events": events_value.get("events").cloned().unwrap_or(Value::Array(Vec::new())),
            "lastSeq": events_value.get("lastSeq").cloned().unwrap_or(json!(0)),
            "servedAt": now,
        }),
    )
}

/// Chat-tier write path: accept one bounded message for the shared session
/// through the same delivery guard the owner's browser uses.
pub fn handle_post_message(
    data_dir: &Path,
    token: &str,
    server: &Server,
    process_token: &str,
    body: &[u8],
) -> Response {
    let now = now_ms();
    let share = match active_share(data_dir, token, now) {
        Ok(share) => share,
        Err(response) => return response,
    };
    if share.tier != TIER_CHAT {
        return Response::error(
            403,
            "read_only",
            "this share link is view-only; create a chat-tier share to post messages",
        );
    }
    let process_token = process_token.trim();
    if process_token.is_empty() {
        return Response::error(503, "not_configured", "the server token is unavailable");
    }
    let payload: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(err) => {
            return Response::error(400, "bad_request", format!("body is not valid JSON: {err}"))
        }
    };
    let Some(text) = payload
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
    else {
        return Response::error(400, "bad_request", "share message requires non-empty text");
    };
    if text.chars().count() > MAX_CHAT_CHARS {
        return Response::error(
            422,
            "unprocessable",
            format!("share message exceeds {MAX_CHAT_CHARS} characters"),
        );
    }
    let key = payload
        .get("messageId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| format!("share:{}:{}", share.id, id))
        .unwrap_or_else(|| format!("share:{}:{}", share.id, h_agent_core::sha256_hex(body)));
    let message = PostMessageRequest {
        text: text.to_string(),
        attachments: None,
        plan: false,
        mode: None,
    };
    let _ = process_token; // delivery goes through the in-process Server handle
    match server.deliver_message(&share.session_id, &message, &key) {
        Ok(reply) => Response::json(
            202,
            &json!({
                "accepted": true,
                "shareId": share.id,
                "sessionId": share.session_id,
                "seq": reply.seq,
                "deduplicated": reply.deduplicated,
                "receivedAt": now,
            }),
        ),
        Err((status, message)) => Response::error(
            status,
            "delivery_failed",
            format!("share delivery failed: {message}"),
        ),
    }
}

pub fn run_cli(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        let _ = stdout.write_all(USAGE.as_bytes());
        return 0;
    }
    let Some(command) = args.first().map(String::as_str) else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return 2;
    };
    let mut data_dir: Option<PathBuf> = None;
    let mut json = false;
    let mut ttl: Option<i64> = None;
    let mut label: Option<String> = None;
    let mut tier = TIER_VIEW.to_string();
    let mut words: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        if let Some(value) = arg.strip_prefix("--data-dir=") {
            data_dir = Some(PathBuf::from(value));
        } else if arg == "--data-dir" {
            i += 1;
            match args.get(i) {
                Some(value) => data_dir = Some(PathBuf::from(value)),
                None => {
                    let _ = writeln!(stderr, "share: --data-dir needs a value");
                    return 2;
                }
            }
        } else if arg == "--json" {
            json = true;
        } else if let Some(value) = arg.strip_prefix("--ttl=") {
            ttl = value.parse().ok();
        } else if arg == "--ttl" {
            i += 1;
            ttl = args.get(i).and_then(|value| value.parse().ok());
            if ttl.is_none() {
                let _ = writeln!(
                    stderr,
                    "share: --ttl needs a positive integer number of seconds"
                );
                return 2;
            }
        } else if let Some(value) = arg.strip_prefix("--label=") {
            label = Some(value.to_string());
        } else if arg == "--label" {
            i += 1;
            match args.get(i) {
                Some(value) => label = Some(value.clone()),
                None => {
                    let _ = writeln!(stderr, "share: --label needs a value");
                    return 2;
                }
            }
        } else if let Some(value) = arg.strip_prefix("--tier=") {
            tier = value.to_string();
        } else if arg == "--tier" {
            i += 1;
            match args.get(i) {
                Some(value) => tier = value.clone(),
                None => {
                    let _ = writeln!(stderr, "share: --tier needs view or chat");
                    return 2;
                }
            }
        } else if arg.starts_with("--") {
            let _ = writeln!(stderr, "share: unknown flag {arg}");
            return 2;
        } else {
            words.push(arg.clone());
        }
        i += 1;
    }
    let dir = match data_dir.or_else(|| crate::default_data_dir().ok()) {
        Some(dir) => dir,
        None => {
            let _ = writeln!(stderr, "share: no data directory resolved; pass --data-dir");
            return 1;
        }
    };
    match command {
        "create" => {
            let Some(session_id) = words.first() else {
                let _ = writeln!(stderr, "share create: sessionId is required");
                return 2;
            };
            match create_tier(&dir, session_id, ttl, label.as_deref(), &tier) {
                Ok(share) => {
                    let mut view = share_view(&share, now_ms());
                    view["token"] = json!(share.token);
                    if json {
                        let _ = writeln!(stdout, "{view}");
                    } else {
                        let _ = writeln!(
                            stdout,
                            "{}\thttp://127.0.0.1:<port>{}",
                            share.id,
                            share.url()
                        );
                    }
                    0
                }
                Err(message) => {
                    let _ = writeln!(stderr, "share create: {message}");
                    1
                }
            }
        }
        "list" => {
            let report = list_report(&dir);
            if json {
                let _ = writeln!(stdout, "{report}");
            } else {
                let rows = report["shares"].as_array().cloned().unwrap_or_default();
                if rows.is_empty() {
                    let _ = writeln!(stdout, "no share links");
                }
                for row in rows {
                    let state = if row["revoked"].as_bool().unwrap_or(false) {
                        "revoked"
                    } else if row["expired"].as_bool().unwrap_or(false) {
                        "expired"
                    } else {
                        "active"
                    };
                    let _ = writeln!(
                        stdout,
                        "{}\t{}\t{}\t{}",
                        row["id"].as_str().unwrap_or(""),
                        row["sessionId"].as_str().unwrap_or(""),
                        state,
                        row["url"].as_str().unwrap_or("")
                    );
                }
            }
            0
        }
        "revoke" => {
            let Some(target) = words.first() else {
                let _ = writeln!(stderr, "share revoke: share id or token is required");
                return 2;
            };
            match revoke(&dir, target) {
                Ok(share) => {
                    if json {
                        let _ = writeln!(
                            stdout,
                            "{}",
                            json!({ "revoked": true, "id": share.id, "sessionId": share.session_id })
                        );
                    } else {
                        let _ = writeln!(stdout, "revoked share {}", share.id);
                    }
                    0
                }
                Err(message) => {
                    let _ = writeln!(stderr, "share revoke: {message}");
                    1
                }
            }
        }
        other => {
            let _ = writeln!(stderr, "share: unknown command {other:?}\n\n{USAGE}");
            2
        }
    }
}

pub const USAGE: &str = "usage: h-agent share <command> [flags]

Create, list or revoke share links. `view` grants GET /api/shares/{token}
(read-only snapshot + live polling); `chat` additionally grants
POST /api/shares/{token}/messages to send bounded messages to the session.
Neither tier hands out the process bearer token or arbitrary API access.

commands:
  create <sessionId>   mint a link (flags: --ttl <secs>, --label <text>, --tier view|chat)
  list                 show every share with active/expired/revoked state
  revoke <id|token>    revoke one link

flags: --data-dir <dir>, --json, -h/--help
";

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "h-agent-share-{tag}-{}-{}",
            std::process::id(),
            random_token(4).unwrap_or_else(|_| "test".into())
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp dir");
        path
    }

    #[test]
    fn create_list_expire_and_revoke() {
        let dir = temp_dir("roundtrip");
        let share = create_tier(
            &dir,
            "s_abcdefghij0123456789",
            Some(60),
            Some("demo"),
            TIER_VIEW,
        )
        .expect("create");
        assert_eq!(list(&dir).len(), 1);
        assert!(!share.expired(share.created_at));
        assert!(share.expired(share.expires_at + 1));
        assert!(create_tier(&dir, "../bad", None, None, TIER_VIEW).is_err());
        assert!(create_tier(&dir, "s_abcdefghij0123456789", Some(0), None, TIER_VIEW).is_err());
        let revoked = revoke(&dir, &share.id).expect("revoke");
        assert!(revoked.revoked);
        assert!(revoke(&dir, &share.token).expect("revoke by token").revoked);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_tier_is_refused_by_the_http_shaper() {
        let dir = temp_dir("tier");
        let body = json!({"sessionId": "s_abcdefghij0123456789", "tier": "write"}).to_string();
        let response = handle_create(&dir, body.as_bytes());
        assert_eq!(response.status, 422);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn chat_tier_validates_body_and_view_tier_rejects_messages() {
        let dir = temp_dir("chat");
        let view =
            create_tier(&dir, "s_abcdefghij0123456789", None, None, TIER_VIEW).expect("view");
        let server = Server::new(h_agent_server::api::Options {
            data_dir: dir.join("data"),
            token: "test-token".into(),
            ..Default::default()
        })
        .expect("server");
        let response = handle_post_message(
            &dir,
            &view.token,
            &server,
            "test-token",
            br#"{"text":"hi"}"#,
        );
        assert_eq!(response.status, 403);
        let chat =
            create_tier(&dir, "s_abcdefghij0123456789", None, None, TIER_CHAT).expect("chat");
        let response = handle_post_message(&dir, &chat.token, &server, "test-token", b"{}");
        assert_eq!(response.status, 400);
        let response = handle_post_message(&dir, "missing", &server, "test-token", b"{}");
        assert_eq!(response.status, 404);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn view_rejects_unknown_token() {
        let dir = temp_dir("view");
        let server = Server::new(h_agent_server::api::Options {
            data_dir: dir.join("data"),
            token: "test-token".into(),
            ..Default::default()
        })
        .expect("server");
        let response = handle_view(&dir, "nope", &server, "test-token");
        assert_eq!(response.status, 404);
        let _ = fs::remove_dir_all(&dir);
    }
}
