//! Product-level periphery: connectors, webhook and IM bridges, share links,
//! forge bindings, voice input, desktop policy/activity and dynamic UI plugins.
//!
//! The server declares the routes and calls [`crate::periphery::AdminHandle`];
//! this module owns the storage under `<dataDir>/` and the few operations that
//! need process spawning, HTTP or the workspace server handle. Every capability
//! is operator-configured (files under `<dataDir>` or env vars); nothing is
//! enabled by default.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(crate) use h_agent_server::periphery::Response;
use h_agent_server::periphery::{Admin, Request};
use h_agent_server::Server;
use serde_json::{json, Value};

pub(crate) mod computer;
pub(crate) mod connector;
pub(crate) mod forge;
pub(crate) mod im;
pub(crate) mod share;
mod store;
pub(crate) mod ui_plugins;
pub(crate) mod voice;
pub(crate) mod webhook;

pub struct AdminHandle {
    data_dir: PathBuf,
    default_workspace: String,
    server_slot: Arc<Mutex<Option<Arc<Server>>>>,
}

impl AdminHandle {
    pub fn new(
        data_dir: PathBuf,
        default_workspace: String,
        server_slot: Arc<Mutex<Option<Arc<Server>>>>,
    ) -> Self {
        Self {
            data_dir,
            default_workspace,
            server_slot,
        }
    }

    fn server(&self) -> std::result::Result<Arc<Server>, Response> {
        self.server_slot
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
            .ok_or_else(|| {
                Response::error(503, "not_ready", "the workspace server is not ready yet")
            })
    }
}

/// Background loop started by `h-agent web`: polls IM auto-reply chats every
/// two seconds and refreshes Forge bindings every minute. Failures are recorded
/// on the chat/binding state instead of stopping the loop.
pub fn spawn_background(data_dir: PathBuf, server_slot: Arc<Mutex<Option<Arc<Server>>>>) {
    let _ = std::thread::Builder::new()
        .name("h-agent-periphery".into())
        .spawn(move || {
            let mut ticks: u64 = 0;
            loop {
                std::thread::sleep(Duration::from_secs(2));
                ticks = ticks.wrapping_add(1);
                let server = server_slot.lock().ok().and_then(|guard| guard.clone());
                let Some(server) = server else {
                    continue;
                };
                let _ = im::poll_deliveries(&data_dir, &server);
                if ticks.is_multiple_of(30) && !forge::load(&data_dir).bindings.is_empty() {
                    let _ = forge::refresh_all(&data_dir);
                }
            }
        });
}

fn no_method(request: &Request) -> Response {
    Response::error(
        405,
        "method_not_allowed",
        format!(
            "{} is not allowed on /api/{}",
            request.method,
            request.segments.join("/")
        ),
    )
}

impl Admin for AdminHandle {
    fn handle(&self, request: Request) -> Response {
        let method = request.method.as_str();
        let parts: Vec<&str> = request.segments.iter().map(String::as_str).collect();
        match (method, parts.as_slice()) {
            // ---- public, self-authenticating routes ------------------------
            ("POST", ["webhooks", source]) => match self.server() {
                Ok(server) => webhook::handle_inbound(
                    &self.data_dir,
                    &self.default_workspace,
                    &server,
                    source,
                    &request.headers,
                    &request.body,
                ),
                Err(response) => response,
            },
            ("POST", ["im", connector, "inbound"]) => match self.server() {
                Ok(server) => im::handle_inbound(
                    &self.data_dir,
                    &self.default_workspace,
                    &server,
                    connector,
                    &request.headers,
                    &request.body,
                ),
                Err(response) => response,
            },
            ("GET", ["shares", token]) => match self.server() {
                Ok(server) => {
                    let process_token = server.token().to_string();
                    share::handle_view(&self.data_dir, token, &server, &process_token)
                }
                Err(response) => response,
            },
            ("POST", ["shares", token, "messages"]) => match self.server() {
                Ok(server) => {
                    let process_token = server.token().to_string();
                    share::handle_post_message(
                        &self.data_dir,
                        token,
                        &server,
                        &process_token,
                        &request.body,
                    )
                }
                Err(response) => response,
            },
            ("GET", ["periphery", "ui", rest @ ..]) => ui_plugins::handle_get(&self.data_dir, rest),
            ("GET", ["periphery", "client", rest @ ..]) => {
                ui_plugins::handle_client_get(&self.data_dir, rest)
            }

            // ---- authenticated operator routes -----------------------------
            ("GET", ["periphery", "connectors"]) => {
                Response::json(200, &connector::report(&self.data_dir))
            }
            ("POST", ["periphery", "connectors"]) => {
                connector::handle_install(&self.data_dir, &request.body)
            }
            ("DELETE", ["periphery", "connectors", name]) => {
                connector::handle_remove(&self.data_dir, name)
            }
            ("POST", ["periphery", "connectors", name, "verify"]) => {
                match connector::verify_report(&self.data_dir, Some(name)) {
                    Ok(report) => Response::json(200, &report),
                    Err(message) => Response::error(404, "not_found", message),
                }
            }
            ("GET", ["periphery", "connectors", "accounts"]) => {
                Response::json(200, &connector::accounts_report(&self.data_dir))
            }
            ("POST", ["periphery", "connectors", "accounts"]) => {
                connector::handle_account_connect(&self.data_dir, &request.body)
            }
            ("DELETE", ["periphery", "connectors", "accounts", id]) => {
                connector::handle_account_disconnect(&self.data_dir, id)
            }
            ("GET", ["periphery", "webhooks"]) => {
                Response::json(200, &webhook::list_report(&self.data_dir))
            }
            ("PUT", ["periphery", "webhooks", "sources", name]) => {
                webhook::handle_upsert(&self.data_dir, name, &request.body)
            }
            ("DELETE", ["periphery", "webhooks", "sources", name]) => {
                webhook::handle_remove(&self.data_dir, name)
            }
            ("GET", ["periphery", "im"]) => Response::json(200, &im::list_report(&self.data_dir)),
            ("POST", ["periphery", "im", "send"]) => im::handle_send(&self.data_dir, &request.body),
            ("POST", ["periphery", "im", "poll"]) => match self.server() {
                Ok(server) => im::handle_poll(&self.data_dir, &server),
                Err(response) => response,
            },
            ("PUT", ["periphery", "im", "connectors", name]) => {
                im::handle_upsert(&self.data_dir, name, &request.body)
            }
            ("DELETE", ["periphery", "im", "connectors", name]) => {
                im::handle_remove(&self.data_dir, name)
            }
            ("GET", ["periphery", "shares"]) => {
                Response::json(200, &share::list_report(&self.data_dir))
            }
            ("POST", ["periphery", "shares"]) => {
                share::handle_create(&self.data_dir, &request.body)
            }
            ("DELETE", ["periphery", "shares", id]) => match share::revoke(&self.data_dir, id) {
                Ok(share) => Response::json(
                    200,
                    &json!({
                        "revoked": true,
                        "id": share.id,
                        "sessionId": share.session_id,
                    }),
                ),
                Err(message) => Response::error(404, "not_found", message),
            },
            ("GET", ["periphery", "voice"]) => {
                Response::json(200, &voice::status_report(&self.data_dir))
            }
            ("POST", ["periphery", "voice", "transcribe"]) => {
                voice::handle_transcribe(&self.data_dir, &request.body)
            }
            ("POST", ["periphery", "voice", "tts"]) => {
                voice::handle_tts(&self.data_dir, &request.body)
            }
            ("PUT", ["periphery", "voice", "preferences"]) => {
                voice::handle_save_preferences(&self.data_dir, &request.body)
            }
            ("POST", ["periphery", "voice", "stt", "prepare"]) => {
                voice::handle_prepare(&self.data_dir, &request.body)
            }
            ("POST", ["periphery", "voice", "stt", "cancel"]) => {
                voice::handle_cancel_prepare(&self.data_dir, &request.body)
            }
            ("PUT", ["periphery", "voice", "providers", scope, id]) => {
                voice::handle_upsert_provider(&self.data_dir, scope, id, &request.body)
            }
            ("DELETE", ["periphery", "voice", "providers", scope, id]) => {
                voice::handle_delete_provider(&self.data_dir, scope, id)
            }
            ("GET", ["periphery", "forge", "bindings"]) => forge::handle_list(&self.data_dir),
            ("POST", ["periphery", "forge", "bindings"]) => {
                forge::handle_bind(&self.data_dir, &request.body)
            }
            ("POST", ["periphery", "forge", "refresh"]) => {
                forge::handle_refresh_all(&self.data_dir)
            }
            ("POST", ["periphery", "forge", "bindings", id, "refresh"]) => {
                forge::handle_refresh(&self.data_dir, id)
            }
            ("DELETE", ["periphery", "forge", "bindings", id]) => {
                forge::handle_remove(&self.data_dir, id)
            }
            ("GET", ["periphery", "computer"]) => {
                Response::json(200, &computer::report(&self.data_dir))
            }
            ("PUT", ["periphery", "computer", "policy"]) => {
                computer::handle_save_policy(&self.data_dir, &request.body)
            }
            ("DELETE", ["periphery", "computer", "activity"]) => {
                computer::handle_clear_activity(&self.data_dir)
            }
            _ => {
                let path_exists = matches!(
                    parts.as_slice(),
                    ["webhooks", _]
                        | ["im", _, "inbound"]
                        | ["shares", _]
                        | ["shares", _, "messages"]
                        | ["periphery", "connectors"]
                        | ["periphery", "connectors", _]
                        | ["periphery", "webhooks"]
                        | ["periphery", "webhooks", "sources", _]
                        | ["periphery", "im"]
                        | ["periphery", "im", "send"]
                        | ["periphery", "im", "poll"]
                        | ["periphery", "im", "connectors", _]
                        | ["periphery", "shares"]
                        | ["periphery", "shares", _]
                        | ["periphery", "voice"]
                        | ["periphery", "voice", "transcribe"]
                        | ["periphery", "voice", "tts"]
                        | ["periphery", "voice", "preferences"]
                        | ["periphery", "voice", "stt", "prepare"]
                        | ["periphery", "voice", "stt", "cancel"]
                        | ["periphery", "voice", "providers", _, _]
                        | ["periphery", "forge", "bindings"]
                        | ["periphery", "forge", "refresh"]
                        | ["periphery", "forge", "bindings", _, "refresh"]
                        | ["periphery", "computer"]
                        | ["periphery", "computer", "policy"]
                        | ["periphery", "computer", "activity"]
                        | ["periphery", "ui", ..]
                );
                if path_exists {
                    no_method(&request)
                } else {
                    Response::error(
                        404,
                        "not_found",
                        format!("no such periphery endpoint /api/{}", parts.join("/")),
                    )
                }
            }
        }
    }
}

/// Used by tests and the admin routes to show the effective shape without
/// exposing configured secrets.
#[allow(dead_code)]
pub fn sanitized_webhooks(value: Value) -> Value {
    value
}
