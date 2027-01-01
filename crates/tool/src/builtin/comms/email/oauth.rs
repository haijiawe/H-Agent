//! OAuth refresh-token exchange for the local email tool.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::valid_oauth_token;

#[derive(Clone)]
pub struct OAuthRefreshConfig {
    pub token_url: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub refresh_token: String,
    pub scope: Option<String>,
    pub timeout_secs: u64,
    cache: Arc<Mutex<Option<CachedOAuthToken>>>,
}

#[derive(Clone)]
struct CachedOAuthToken {
    access_token: String,
    expires_at: Instant,
}

impl OAuthRefreshConfig {
    pub fn new(
        token_url: String,
        client_id: String,
        client_secret: Option<String>,
        refresh_token: String,
        scope: Option<String>,
    ) -> Self {
        Self {
            token_url,
            client_id,
            client_secret,
            refresh_token,
            scope,
            timeout_secs: 20,
            cache: Arc::new(Mutex::new(None)),
        }
    }
}

impl std::fmt::Debug for OAuthRefreshConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthRefreshConfig")
            .field("token_url", &self.token_url)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("refresh_token", &"<redacted>")
            .field("scope", &self.scope)
            .field("timeout_secs", &self.timeout_secs)
            .finish()
    }
}

impl OAuthRefreshConfig {
    pub(super) fn access_token(&self, ca_file: Option<&Path>) -> Result<String, String> {
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cached) = cache.as_ref() {
            if Instant::now() + Duration::from_secs(60) < cached.expires_at {
                return Ok(cached.access_token.clone());
            }
        }
        let token = self.request_token(ca_file)?;
        let access_token = token.access_token.clone();
        *cache = Some(token);
        Ok(access_token)
    }

    fn request_token(&self, ca_file: Option<&Path>) -> Result<CachedOAuthToken, String> {
        let timeout = Duration::from_secs(self.timeout_secs.clamp(1, 300));
        let client = h_agent_net::Client::new(h_agent_net::ClientOptions {
            timeout,
            max_bytes: 1 << 20,
            ca_file: ca_file.map(Path::to_path_buf),
            ..h_agent_net::ClientOptions::default()
        })
        .map_err(|error| format!("oauth token client: {}", error.message()))?;
        let mut fields: Vec<(&str, &str)> = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", self.refresh_token.as_str()),
            ("client_id", self.client_id.as_str()),
        ];
        if let Some(secret) = &self.client_secret {
            fields.push(("client_secret", secret.as_str()));
        }
        if let Some(scope) = &self.scope {
            fields.push(("scope", scope.as_str()));
        }
        let body = oauth_form_encode(&fields);
        let response = client
            .post_with_headers(
                &self.token_url,
                "application/x-www-form-urlencoded",
                &[],
                body.as_bytes(),
            )
            .map_err(|error| format!("oauth token request: {}", error.message()))?;
        let value: Value = serde_json::from_slice(&response.body)
            .map_err(|error| format!("oauth token response is not JSON: {error}"))?;
        if !response.is_success() {
            let error = value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("token endpoint rejected the refresh");
            let description = value
                .get("error_description")
                .and_then(Value::as_str)
                .map(|text| format!(": {}", text.chars().take(200).collect::<String>()))
                .unwrap_or_default();
            return Err(format!(
                "oauth token endpoint {}: {error}{description}",
                response.status
            ));
        }
        let token_type = value
            .get("token_type")
            .and_then(Value::as_str)
            .unwrap_or("Bearer");
        if !token_type.eq_ignore_ascii_case("Bearer") {
            return Err(format!(
                "oauth token endpoint returned unsupported token_type {token_type:?}"
            ));
        }
        let access_token = value
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|token| valid_oauth_token(token))
            .ok_or_else(|| "oauth token response has no valid access_token".to_string())?
            .to_string();
        let expires_in = value
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(3600)
            .clamp(1, 7 * 24 * 3600);
        Ok(CachedOAuthToken {
            access_token,
            expires_at: Instant::now() + Duration::from_secs(expires_in),
        })
    }
}

pub(super) fn oauth_form_encode(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(name, value)| format!("{}={}", percent_encode(name), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*byte as char);
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}
