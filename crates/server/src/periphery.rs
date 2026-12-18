//! The product-level periphery surface owned by the CLI.
//!
//! Layer L3. Webhooks, IM bridges, read-only share links, voice transcription,
//! connector discovery and dynamic UI plugin assets all need crates this one
//! must not depend on (`h-agent-net`, the plugin host, process spawning), so
//! the server owns only the routing and wire shapes here. The CLI installs one
//! [`Admin`] handle through [`crate::api::Options::periphery_admin`].
//!
//! Public routes (webhook signature, IM secret, share token, static UI assets)
//! are dispatched before the bearer-token check; every other `/api/periphery/*`
//! route goes through the normal authenticated path.

use serde::Serialize;
use serde_json::{json, Value};

/// One request handed to the periphery handle, already split into path segments
/// below `/api`.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub segments: Vec<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// One response from the periphery handle. Bytes are already encoded so the
/// server can forward them without knowing the content type's origin.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn json(status: u16, value: &impl Serialize) -> Self {
        match serde_json::to_vec(value) {
            Ok(body) => Self {
                status,
                headers: vec![(
                    "Content-Type".to_string(),
                    "application/json; charset=utf-8".to_string(),
                )],
                body,
            },
            Err(_) => Self::json(
                500,
                &json!({ "error": { "code": "internal_error", "message": "could not encode response" } }),
            ),
        }
    }

    pub fn error(status: u16, code: &str, message: impl Into<String>) -> Self {
        Self::json(
            status,
            &json!({ "error": { "code": code, "message": message.into() } }),
        )
    }

    pub fn with_header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    pub fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: vec![
                ("Content-Type".to_string(), content_type.to_string()),
                ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
                ("Cache-Control".to_string(), "no-store".to_string()),
            ],
            body,
        }
    }

    pub fn from_value(status: u16, value: Value) -> Self {
        Self::json(status, &value)
    }
}

/// The CLI-owned implementation behind the periphery routes.
pub trait Admin: Send + Sync {
    fn handle(&self, request: Request) -> Response;
}
