//! OAuth refresh-token exchange for the local email tool.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{valid_oauth_scope, valid_oauth_token};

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

/// One saved interactive-login profile under `<dataDir>/email/oauth/<name>.json`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailOAuthProfile {
    pub v: u8,
    pub provider: String,
    pub token_url: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl std::fmt::Debug for EmailOAuthProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmailOAuthProfile")
            .field("v", &self.v)
            .field("provider", &self.provider)
            .field("token_url", &self.token_url)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("refresh_token", &"<redacted>")
            .field("scope", &self.scope)
            .finish()
    }
}

impl EmailOAuthProfile {
    pub fn validate(&self) -> Result<(), String> {
        if self.v != 1 {
            return Err(format!(
                "unsupported email OAuth profile version {}",
                self.v
            ));
        }
        if self.provider.is_empty()
            || self.provider.len() > 64
            || !self
                .provider
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err("email OAuth profile provider is invalid".to_string());
        }
        if !super::valid_http_url(&self.token_url) {
            return Err("email OAuth profile tokenUrl must be http(s)".to_string());
        }
        if !valid_oauth_token(&self.client_id) {
            return Err("email OAuth profile clientId is invalid".to_string());
        }
        if let Some(secret) = &self.client_secret {
            if !valid_oauth_token(secret) {
                return Err("email OAuth profile clientSecret is invalid".to_string());
            }
        }
        if !valid_oauth_token(&self.refresh_token) {
            return Err("email OAuth profile refreshToken is invalid".to_string());
        }
        if let Some(scope) = &self.scope {
            if !valid_oauth_scope(scope) {
                return Err("email OAuth profile scope is invalid".to_string());
            }
        }
        Ok(())
    }

    pub fn to_refresh_config(&self) -> OAuthRefreshConfig {
        OAuthRefreshConfig::new(
            self.token_url.clone(),
            self.client_id.clone(),
            self.client_secret.clone(),
            self.refresh_token.clone(),
            self.scope.clone(),
        )
    }
}

/// Validate a profile name: `[A-Za-z0-9._-]{1,64}`, not `.`/`..`, and no leading
/// `.` or `-` (so a profile can never be hidden or read as a flag).
pub fn validate_profile_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err("profile name must be 1..=64 characters".to_string());
    }
    if name == "." || name == ".." || name.starts_with('.') || name.starts_with('-') {
        return Err("profile name must not start with '.' or '-'".to_string());
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err("profile name may only use letters, digits, '.', '_' or '-'".to_string());
    }
    Ok(())
}

pub fn profile_path(data_dir: &Path, name: &str) -> Result<PathBuf, String> {
    validate_profile_name(name)?;
    Ok(data_dir
        .join("email")
        .join("oauth")
        .join(format!("{name}.json")))
}

pub fn load_profile(data_dir: &Path, name: &str) -> Result<Option<EmailOAuthProfile>, String> {
    let path = profile_path(data_dir, name)?;
    let metadata = match fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    };
    if metadata.len() > (1 << 20) {
        return Err(format!(
            "{} is too large for an email OAuth profile",
            path.display()
        ));
    }
    let bytes = fs::read(&path).map_err(|error| format!("read {}: {error}", path.display()))?;
    let bytes = h_agent_exec::dpapi::unprotect(&bytes, &path.display().to_string())?;
    let profile: EmailOAuthProfile = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "{} is not a valid email OAuth profile: {error}",
            path.display()
        )
    })?;
    profile.validate()?;
    Ok(Some(profile))
}

pub fn save_profile(
    data_dir: &Path,
    name: &str,
    profile: &EmailOAuthProfile,
) -> Result<(), String> {
    profile.validate()?;
    let path = profile_path(data_dir, name)?;
    let Some(parent) = path.parent() else {
        return Err("email OAuth profile path has no parent".to_string());
    };
    fs::create_dir_all(parent).map_err(|error| format!("create {}: {error}", parent.display()))?;
    let body = serde_json::to_vec_pretty(profile)
        .map_err(|error| format!("encode email OAuth profile: {error}"))?;
    let body = h_agent_exec::dpapi::protect(&body)
        .map_err(|error| format!("seal {}: {error}", path.display()))?;
    let temp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    fs::write(&temp, &body).map_err(|error| format!("write {}: {error}", temp.display()))?;
    restrict_profile_permissions(&temp);
    #[cfg(windows)]
    let _ = fs::remove_file(&path);
    if let Err(error) = fs::rename(&temp, &path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("save {}: {error}", path.display()));
    }
    restrict_profile_permissions(&path);
    Ok(())
}

pub fn remove_profile(data_dir: &Path, name: &str) -> Result<bool, String> {
    let path = profile_path(data_dir, name)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("remove {}: {error}", path.display())),
    }
}

fn restrict_profile_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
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
