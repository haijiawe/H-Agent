//! OAuth for HTTP MCP servers.
//!
//! The MCP crate deliberately knows only JSON-RPC; an HTTP server that wants a
//! bearer token is an operator concern. This module owns the three pieces that
//! make OAuth usable without embedding a browser stack in `haijiawe-mcp`:
//!
//! * RFC 9728 / RFC 8414 discovery (protected-resource metadata, then
//!   authorization-server metadata);
//! * an RFC 7591 dynamic registration and loopback authorization-code + PKCE
//!   login (`haijiawe mcp login`);
//! * a token file that is refreshed before it expires. Tokens are encrypted
//!   with DPAPI on Windows and mode 0600 elsewhere, the same policy as
//!   `haijiawe auth`.
//!
//! The access token is injected into the MCP request as an `Authorization`
//! header by the runtime wiring. It never enters `config.json` and is never printed by
//! `mcp status`.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use haijiawe_config::{Config, MCPOAuthConfig, MCPServerConfig};
use haijiawe_net::{Client, ClientOptions, Response, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::oauth::{
    base64url, form_encode, open_browser, percent_decode, protect, random_token,
    restrict_permissions, unprotect, url_encode, wait_for_code,
};

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(15);
const TOKEN_TIMEOUT: Duration = Duration::from_secs(30);
const TOKEN_LOCK_TIMEOUT: Duration = Duration::from_secs(30);
const TOKEN_LOCK_POLL: Duration = Duration::from_millis(25);
const MAX_METADATA_BYTES: usize = 1 << 20;

/// A token file is one JSON object. `expiresAt` is Unix seconds; zero means the
/// authorization server did not say, so the token is used until it is rejected.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct McpToken {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: i64,
    pub token_type: String,
    pub scope: String,
    pub client_id: String,
    pub client_secret: String,
    pub token_endpoint: String,
    pub resource: String,
}

/// The result of discovery. Fields may be filled by explicit config instead;
/// `login` merges the two.
#[derive(Debug, Clone, Default)]
struct Metadata {
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: String,
    resource: String,
    scopes: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct TokenPayload {
    access_token: String,
    refresh_token: String,
    expires_at: i64,
    token_type: String,
    scope: String,
}

/// Suffix separator in the token filename: server names are operator input and
/// must never become path components.
fn safe_name(server: &str) -> String {
    if server == "." || server == ".." {
        return "server".to_string();
    }
    let mut out = String::with_capacity(server.len());
    for ch in server.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "server".to_string()
    } else {
        out
    }
}

/// Where a server's token lives. An explicit absolute `tokenFile` wins; a
/// relative one is under `dataDir`; otherwise the default is
/// `<dataDir>/mcp-oauth/<safe server>.json`.
pub fn token_path(oauth: &MCPOAuthConfig, server: &str, data_dir: &str) -> PathBuf {
    if !oauth.token_file.trim().is_empty() {
        let named = PathBuf::from(oauth.token_file.trim());
        return if named.is_absolute() {
            named
        } else {
            Path::new(data_dir).join(named)
        };
    }
    Path::new(data_dir)
        .join("mcp-oauth")
        .join(format!("{}.json", safe_name(server)))
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn make_client(ca_file: Option<&str>, timeout: Duration) -> std::result::Result<Client, String> {
    Client::new(ClientOptions {
        timeout,
        max_bytes: MAX_METADATA_BYTES,
        ca_file: ca_file.map(PathBuf::from),
        ..ClientOptions::default()
    })
    .map_err(|err| err.to_string())
}

fn load_token(path: &Path) -> std::result::Result<McpToken, String> {
    match fs::read(path) {
        Ok(bytes) => {
            let bytes = unprotect(&bytes, path)?;
            serde_json::from_slice(&bytes).map_err(|err| format!("read {}: {err}", path.display()))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(McpToken::default()),
        Err(err) => Err(format!("read {}: {err}", path.display())),
    }
}

fn write_token(path: &Path, token: &McpToken) -> std::result::Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    let body = serde_json::to_vec_pretty(token).map_err(|err| format!("encode token: {err}"))?;
    let sealed = protect(&body, path)?;
    let temp = path.with_extension(format!("tmp-{}", std::process::id()));
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp)
            .map_err(|err| format!("write {}: {err}", temp.display()))?;
        file.write_all(&sealed)
            .map_err(|err| format!("write {}: {err}", temp.display()))?;
    }
    restrict_permissions(&temp)?;
    fs::rename(&temp, path).map_err(|err| {
        let _ = fs::remove_file(&temp);
        format!("replace {}: {err}", path.display())
    })?;
    // An authorization or a refresh changes which MCP calls can succeed. Drop
    // resident hosts on the next turn so they re-read the token file.
    crate::capabilities_epoch::bump();
    Ok(())
}

fn lock_token(path: &Path) -> std::result::Result<File, String> {
    lock_token_with_timeout(path, TOKEN_LOCK_TIMEOUT)
}

/// Acquire the refresh lock without an unbounded wait. A process that died
/// while holding it leaves a `.lock` file behind; the file itself is harmless
/// (the OS releases the lock), but a live holder can wedge every later refresh.
/// Poll so a dead holder cannot hang the harness forever, and say what was not
/// done rather than deleting a lock another process may still own.
fn lock_token_with_timeout(path: &Path, timeout: Duration) -> std::result::Result<File, String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    let lock_path = path.with_extension("lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|err| format!("open {}: {err}", lock_path.display()))?;
    let _ = restrict_permissions(&lock_path);
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(err)) => {
                return Err(format!("lock {}: {err}", lock_path.display()))
            }
        }
        if started.elapsed() >= timeout {
            return Err(format!(
                "timed out after {:?} waiting for {}; another process may be refreshing this \
                 token. The .lock file is left in place because it may still be owned; retry \
                 after the other refresh finishes",
                timeout,
                lock_path.display()
            ));
        }
        std::thread::sleep(TOKEN_LOCK_POLL.min(timeout));
    }
}

fn save_token(path: &Path, token: &McpToken) -> std::result::Result<(), String> {
    let _lock = lock_token(path)?;
    write_token(path, token)
}

fn parse_query(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        out.push((percent_decode(key), percent_decode(value)));
    }
    out
}

fn get_field<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn token_payload(body: &str) -> std::result::Result<TokenPayload, String> {
    let mut fields = Vec::new();
    let trimmed = body.trim();
    if trimmed.starts_with('{') {
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|err| format!("token endpoint returned invalid JSON: {err}"))?;
        let object = value
            .as_object()
            .ok_or_else(|| "token endpoint returned a non-object JSON value".to_string())?;
        for (key, value) in object {
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                Value::Bool(flag) => flag.to_string(),
                _ => continue,
            };
            fields.push((key.clone(), text));
        }
    } else {
        fields = parse_query(trimmed);
    }
    if let Some(error) = get_field(&fields, "error") {
        let detail = get_field(&fields, "error_description")
            .or_else(|| get_field(&fields, "error_description"))
            .unwrap_or("");
        return Err(if detail.is_empty() {
            format!("token endpoint refused the request: {error}")
        } else {
            format!("token endpoint refused the request: {error}: {detail}")
        });
    }
    let access_token = get_field(&fields, "access_token")
        .filter(|token| !token.is_empty())
        .ok_or_else(|| format!("token endpoint returned no access_token: {}", clip(body)))?
        .to_string();
    let expires_at = get_field(&fields, "expires_in")
        .and_then(|value| value.parse::<u64>().ok())
        .map(|seconds| unix_now().saturating_add(seconds as i64))
        .unwrap_or(0);
    Ok(TokenPayload {
        access_token,
        refresh_token: get_field(&fields, "refresh_token")
            .unwrap_or("")
            .to_string(),
        expires_at,
        token_type: get_field(&fields, "token_type")
            .unwrap_or("Bearer")
            .to_string(),
        scope: get_field(&fields, "scope").unwrap_or("").to_string(),
    })
}

fn clip(text: &str) -> String {
    let one_line = text.replace(['\r', '\n'], " ");
    let mut out: String = one_line.chars().take(300).collect();
    if one_line.chars().count() > 300 {
        out.push('…');
    }
    out
}

fn post_form(
    client: &Client,
    url: &str,
    fields: &[(&str, &str)],
) -> std::result::Result<Response, String> {
    let body = form_encode(fields);
    client
        .post_with_headers(
            url,
            "application/x-www-form-urlencoded",
            &[("Accept".to_string(), "application/json".to_string())],
            body.as_bytes(),
        )
        .map_err(|err| err.to_string())
}

fn post_json(client: &Client, url: &str, body: &Value) -> std::result::Result<Response, String> {
    let bytes = serde_json::to_vec(body).map_err(|err| format!("encode JSON: {err}"))?;
    client
        .post_json_with_headers(
            url,
            &[("Accept".to_string(), "application/json".to_string())],
            &bytes,
        )
        .map_err(|err| err.to_string())
}

fn success_body(response: &Response, what: &str) -> std::result::Result<String, String> {
    if response.is_success() {
        Ok(response.text())
    } else {
        Err(format!(
            "{what}: HTTP {}: {}",
            response.status,
            clip(&response.text())
        ))
    }
}

fn metadata_json(client: &Client, url: &str) -> Option<Value> {
    let response = client.get(url).ok()?;
    if !response.is_success() {
        return None;
    }
    serde_json::from_slice(&response.body).ok()
}

/// Read one `name=value` parameter out of a `WWW-Authenticate` header.
///
/// The header is a comma-separated auth scheme plus parameters; `realm` may
/// come first and the value may be quoted or bare. Matching is case-insensitive
/// on the name but preserves the value byte-for-byte.
fn header_parameter(header: &str, name: &str) -> Option<String> {
    let lower = header.to_ascii_lowercase();
    let mut start = 0;
    while let Some(offset) = lower[start..].find(name) {
        let at = start + offset;
        let before_ok = at == 0 || !lower.as_bytes()[at - 1].is_ascii_alphanumeric();
        let after = at + name.len();
        let rest = header.get(after..)?.trim_start();
        if before_ok {
            if let Some(value) = rest.strip_prefix('=') {
                let value = value.trim_start();
                if let Some(quoted) = value.strip_prefix('"') {
                    let value = quoted.split('"').next()?.trim();
                    if !value.is_empty() {
                        return Some(value.to_string());
                    }
                } else {
                    let value = value.split(',').next()?.trim();
                    if !value.is_empty() {
                        return Some(value.to_string());
                    }
                }
            }
        }
        start = after;
    }
    None
}

/// Ask the MCP endpoint itself for its metadata URL when it answers an
/// unauthenticated request with `401` and an RFC 9728 challenge.
///
/// Some servers publish no well-known document but do send
/// `WWW-Authenticate: Bearer resource_metadata="..."`. A 405 or a 200 is not a
/// challenge, and is ignored.
fn challenge_metadata_url(client: &Client, server_url: &str) -> Option<String> {
    let response = client.get(server_url).ok()?;
    if response.status != 401 {
        return None;
    }
    let header = response.header("www-authenticate")?;
    let raw = header_parameter(header, "resource_metadata")?;
    let url = Url::parse(&raw).ok()?;
    if url.scheme == "http" || url.scheme == "https" {
        Some(url.to_string())
    } else {
        None
    }
}

fn metadata_urls(base: &Url, well_known: &str) -> Vec<String> {
    let origin = base.origin();
    let path = base
        .path
        .split('?')
        .next()
        .unwrap_or("")
        .trim_start_matches('/');
    let mut out = vec![format!("{origin}/.well-known/{well_known}")];
    if !path.is_empty() {
        out.push(format!("{origin}/.well-known/{well_known}/{path}"));
    }
    out
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Read protected-resource metadata and then authorization-server metadata.
/// A server that publishes neither is not silently treated as anonymous.
fn discover(server_url: &str, ca_file: Option<&str>) -> std::result::Result<Metadata, String> {
    let server = Url::parse(server_url).map_err(|err| format!("discover {server_url}: {err}"))?;
    let client = make_client(ca_file, DISCOVERY_TIMEOUT)?;
    let mut resource = server_url.to_string();
    let mut scopes = Vec::new();
    let mut authorization_servers = Vec::new();

    for url in metadata_urls(&server, "oauth-protected-resource") {
        let Some(value) = metadata_json(&client, &url) else {
            continue;
        };
        if let Some(text) = value.get("resource").and_then(Value::as_str) {
            if !text.trim().is_empty() {
                resource = text.trim().to_string();
            }
        }
        authorization_servers = string_list(value.get("authorization_servers"));
        scopes = string_list(value.get("scopes_supported"));
        if !authorization_servers.is_empty() {
            break;
        }
    }
    if authorization_servers.is_empty() {
        // A server may publish no well-known document but still answer an
        // unauthenticated request with an RFC 9728 challenge. This is a second
        // discovery surface, not a reason to treat authorization as optional.
        if let Some(url) = challenge_metadata_url(&client, server_url) {
            if let Some(value) = metadata_json(&client, &url) {
                if let Some(text) = value.get("resource").and_then(Value::as_str) {
                    if !text.trim().is_empty() {
                        resource = text.trim().to_string();
                    }
                }
                authorization_servers = string_list(value.get("authorization_servers"));
                scopes = string_list(value.get("scopes_supported"));
            }
        }
    }
    if authorization_servers.is_empty() {
        // Some implementations publish only RFC 8414 metadata at the MCP
        // origin. Treating the server as its own authorization server is a
        // bounded fallback, not an assumption that authorization is optional.
        authorization_servers.push(server.origin());
    }

    for authorization_server in authorization_servers.iter().take(4) {
        let Ok(base) = Url::parse(authorization_server) else {
            continue;
        };
        let mut candidates = metadata_urls(&base, "oauth-authorization-server");
        candidates.extend(metadata_urls(&base, "openid-configuration"));
        let mut seen = std::collections::BTreeSet::new();
        for url in candidates {
            if !seen.insert(url.clone()) {
                continue;
            }
            let Some(value) = metadata_json(&client, &url) else {
                continue;
            };
            let authorization_endpoint = value
                .get("authorization_endpoint")
                .and_then(Value::as_str)
                .unwrap_or("");
            let token_endpoint = value
                .get("token_endpoint")
                .and_then(Value::as_str)
                .unwrap_or("");
            if authorization_endpoint.trim().is_empty() || token_endpoint.trim().is_empty() {
                continue;
            }
            let advertised = string_list(value.get("scopes_supported"));
            if !advertised.is_empty() {
                scopes = advertised;
            }
            return Ok(Metadata {
                authorization_endpoint: authorization_endpoint.to_string(),
                token_endpoint: token_endpoint.to_string(),
                registration_endpoint: value
                    .get("registration_endpoint")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                resource,
                scopes,
            });
        }
    }
    Err(format!(
        "no OAuth authorization-server metadata at {server_url}; publish RFC 9728 metadata or set mcp.servers[].oauth.authorizationUrl and tokenUrl"
    ))
}

fn bind_redirect(configured: &str) -> std::result::Result<(TcpListener, String, String), String> {
    let raw = if configured.trim().is_empty() {
        "http://127.0.0.1:0/callback"
    } else {
        configured.trim()
    };
    let url = Url::parse(raw).map_err(|err| format!("redirectUri {raw:?}: {err}"))?;
    if url.scheme != "http" {
        return Err(
            "redirectUri must be http:// on loopback; this client does not serve TLS".into(),
        );
    }
    let host = url
        .host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    if !matches!(host.as_str(), "127.0.0.1" | "::1" | "localhost") {
        return Err("redirectUri must use 127.0.0.1, ::1 or localhost".into());
    }
    let explicit_port = haijiawe_net::url::port_from_authority(&url.authority);
    let Some(port) = explicit_port else {
        return Err(
            "redirectUri must include an explicit port (use http://127.0.0.1:0/callback for an ephemeral one)"
                .into(),
        );
    };
    let listener = TcpListener::bind((host.as_str(), port))
        .map_err(|err| format!("bind redirect {host}:{port}: {err}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|err| format!("redirect listener: {err}"))?;
    let actual = listener
        .local_addr()
        .map_err(|err| format!("redirect address: {err}"))?
        .port();
    let path = url
        .path
        .split('?')
        .next()
        .filter(|path| !path.is_empty())
        .unwrap_or("/callback");
    let host_for_uri = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    Ok((
        listener,
        format!("http://{host_for_uri}:{actual}{path}"),
        path.to_string(),
    ))
}

fn authorize_url(
    endpoint: &str,
    client_id: &str,
    redirect_uri: &str,
    scope: &str,
    resource: &str,
    state: &str,
    challenge: &str,
) -> String {
    let mut fields = vec![
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("state", state),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
    ];
    if !scope.is_empty() {
        fields.push(("scope", scope));
    }
    if !resource.is_empty() {
        fields.push(("resource", resource));
    }
    let query = fields
        .iter()
        .map(|(key, value)| format!("{}={}", url_encode(key), url_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let separator = if endpoint.contains('?') { '&' } else { '?' };
    format!("{endpoint}{separator}{query}")
}

fn register_client(
    client: &Client,
    endpoint: &str,
    redirect_uri: &str,
    scope: &str,
) -> std::result::Result<(String, String), String> {
    if endpoint.trim().is_empty() {
        return Err(
            "no dynamic registration endpoint; set mcp.servers[].oauth.clientId or registrationUrl"
                .into(),
        );
    }
    let body = json!({
        "redirect_uris": [redirect_uri],
        "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "client_name": haijiawe_core::identity::NAME,
        "scope": scope,
    });
    let response = post_json(client, endpoint, &body)?;
    let text = success_body(&response, "dynamic client registration")?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|err| format!("registration returned invalid JSON: {err}"))?;
    let client_id = value
        .get("client_id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| format!("registration returned no client_id: {}", clip(&text)))?;
    Ok((
        client_id.to_string(),
        value
            .get("client_secret")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    ))
}

fn token_endpoint(config: &MCPOAuthConfig, metadata: &Metadata, stored: &McpToken) -> String {
    if !config.token_url.trim().is_empty() {
        return config.token_url.trim().to_string();
    }
    if !metadata.token_endpoint.trim().is_empty() {
        return metadata.token_endpoint.trim().to_string();
    }
    stored.token_endpoint.trim().to_string()
}

// Every argument is a distinct OAuth protocol parameter; bundling them into a
// struct here would only move the same eight values one line up.
#[allow(clippy::too_many_arguments)]
fn exchange_code(
    client: &Client,
    endpoint: &str,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
    client_id: &str,
    client_secret: &str,
    resource: &str,
) -> std::result::Result<TokenPayload, String> {
    let mut fields = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id),
        ("code_verifier", verifier),
    ];
    if !client_secret.is_empty() {
        fields.push(("client_secret", client_secret));
    }
    if !resource.is_empty() {
        fields.push(("resource", resource));
    }
    let response = post_form(client, endpoint, &fields)?;
    token_payload(&success_body(&response, "code exchange")?)
}

fn refresh_token(
    client: &Client,
    endpoint: &str,
    refresh: &str,
    client_id: &str,
    client_secret: &str,
    scope: &str,
    resource: &str,
) -> std::result::Result<TokenPayload, String> {
    let mut fields = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh),
        ("client_id", client_id),
    ];
    if !client_secret.is_empty() {
        fields.push(("client_secret", client_secret));
    }
    if !scope.is_empty() {
        fields.push(("scope", scope));
    }
    if !resource.is_empty() {
        fields.push(("resource", resource));
    }
    let response = post_form(client, endpoint, &fields)?;
    token_payload(&success_body(&response, "token refresh")?)
}

/// Read a token for a status panel. A missing file is `None`; an unreadable or
/// corrupt file is an error, because the UI must not report "not logged in"
/// when the truth is "the token store cannot be opened".
pub fn read_token(
    oauth: &MCPOAuthConfig,
    server: &str,
    data_dir: &str,
) -> std::result::Result<Option<McpToken>, String> {
    let path = token_path(oauth, server, data_dir);
    let token = load_token(&path)?;
    if token.access_token.trim().is_empty()
        && token.refresh_token.trim().is_empty()
        && token.token_endpoint.trim().is_empty()
    {
        return Ok(None);
    }
    Ok(Some(token))
}

/// Delete a token file without failing when it is already absent.
pub fn remove_token(path: &Path) -> std::result::Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => {
            crate::capabilities_epoch::bump();
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("delete {}: {err}", path.display())),
    }
}

/// Entry point for the settings page. It opens the browser and waits for the
/// loopback callback, so callers must run it off the HTTP request thread.
pub fn login_server(server: &str) -> std::result::Result<(), String> {
    let path = haijiawe_config::default_path().map_err(|error| error.message().to_string())?;
    let cfg = haijiawe_config::Config::load(&path).map_err(|error| error.message().to_string())?;
    let entry = cfg
        .mcp
        .servers
        .iter()
        .find(|entry| entry.name == server)
        .ok_or_else(|| format!("no MCP server named {server:?}"))?;
    let mut out = Vec::new();
    let mut err = Vec::new();
    login(&cfg, entry, false, false, &mut out, &mut err)
}

/// The token the MCP transport should send, refreshed first when it is about to
/// expire. A missing token is an error rather than an anonymous request: the
/// operator asked for OAuth by writing the section.
pub fn access_token(
    oauth: &MCPOAuthConfig,
    server: &str,
    data_dir: &str,
    ca_file: Option<&str>,
) -> std::result::Result<String, String> {
    let path = token_path(oauth, server, data_dir);
    // A rotating authorization server rejects two refreshes with the same old
    // refresh token. Serialize both threads and processes sharing this file,
    // then re-read it under the lock so a refresh that just happened wins.
    let _lock = lock_token(&path)?;
    let mut token = load_token(&path)?;
    if token.access_token.trim().is_empty() {
        return Err(format!(
            "not logged in; run `haijiawe mcp login {server}` (token file {})",
            path.display()
        ));
    }
    if token.expires_at > 0 && token.expires_at <= unix_now().saturating_add(60) {
        if token.refresh_token.trim().is_empty() {
            return Err(format!(
                "access token expired and no refresh token was stored; run `haijiawe mcp login {server}`"
            ));
        }
        let endpoint = if !oauth.token_url.trim().is_empty() {
            oauth.token_url.trim().to_string()
        } else {
            token.token_endpoint.trim().to_string()
        };
        if endpoint.is_empty() {
            return Err(
                "access token expired and no token endpoint was stored; run `haijiawe mcp login`"
                    .into(),
            );
        }
        let client = make_client(ca_file, TOKEN_TIMEOUT)?;
        let client_id = if !oauth.client_id.trim().is_empty() {
            oauth.client_id.trim()
        } else {
            token.client_id.trim()
        };
        let client_secret = if !oauth.client_secret.is_empty() {
            oauth.client_secret.as_str()
        } else {
            token.client_secret.as_str()
        };
        let resource = if !oauth.resource.trim().is_empty() {
            oauth.resource.trim()
        } else {
            token.resource.trim()
        };
        let refreshed = refresh_token(
            &client,
            &endpoint,
            token.refresh_token.trim(),
            client_id,
            client_secret,
            token.scope.trim(),
            resource,
        )?;
        token.access_token = refreshed.access_token;
        if !refreshed.refresh_token.is_empty() {
            token.refresh_token = refreshed.refresh_token;
        }
        token.expires_at = refreshed.expires_at;
        if !refreshed.token_type.is_empty() {
            token.token_type = refreshed.token_type;
        }
        if !refreshed.scope.is_empty() {
            token.scope = refreshed.scope;
        }
        if !client_id.is_empty() {
            token.client_id = client_id.to_string();
        }
        token.token_endpoint = endpoint;
        token.resource = resource.to_string();
        write_token(&path, &token)?;
    }
    Ok(token.access_token)
}

/// Read the redirect URL an operator copied back from a browser on another
/// machine. A bare code is refused: without `state` this process cannot tell
/// the response from a cross-site request aimed at its loopback listener.
fn read_manual_code(
    expected_state: &str,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> std::result::Result<String, String> {
    let _ = writeln!(
        stderr,
        "haijiawe mcp: paste the full redirect URL (including code and state) and press Enter"
    );
    let _ = stdout.flush();
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|err| format!("read the redirect URL: {err}"))?;
    parse_manual_redirect(&line, expected_state)
}

fn parse_manual_redirect(input: &str, expected_state: &str) -> std::result::Result<String, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("no redirect URL was pasted".into());
    }
    let (_, query) = input.split_once('?').ok_or_else(|| {
        "paste the full redirect URL, not a bare code; it must carry state".to_string()
    })?;
    let query = query.split('#').next().unwrap_or(query);
    let mut code = String::new();
    let mut state = String::new();
    let mut error = String::new();
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let value = percent_decode(value);
        match percent_decode(key).as_str() {
            "code" => code = value,
            "state" => state = value,
            "error" => error = value,
            "error_description" if error.is_empty() => error = value,
            _ => {}
        }
    }
    if !error.is_empty() {
        return Err(format!("the authorization server returned {error}"));
    }
    if code.is_empty() {
        return Err("the redirect URL has no code parameter".into());
    }
    if state.is_empty() {
        return Err("the redirect URL has no state parameter; refuse a response without it".into());
    }
    if state != expected_state {
        return Err("the redirect URL state does not match this login; paste the URL from the login you just started".into());
    }
    Ok(code)
}

fn login(
    cfg: &Config,
    server: &MCPServerConfig,
    no_browser: bool,
    manual: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> std::result::Result<(), String> {
    let oauth = server.oauth.as_ref().ok_or_else(|| {
        "this MCP server has no oauth section; add \"oauth\": {} to opt in".to_string()
    })?;
    let ca_file = cfg.ca_file.as_deref();
    let need_discovery = oauth.authorization_url.trim().is_empty()
        || oauth.token_url.trim().is_empty()
        || (oauth.client_id.trim().is_empty() && oauth.registration_url.trim().is_empty());
    let metadata = if need_discovery {
        discover(&server.url, ca_file)?
    } else {
        Metadata::default()
    };
    let authorization_endpoint = if !oauth.authorization_url.trim().is_empty() {
        oauth.authorization_url.trim().to_string()
    } else {
        metadata.authorization_endpoint.clone()
    };
    let token_url = token_endpoint(oauth, &metadata, &McpToken::default());
    if authorization_endpoint.is_empty() || token_url.is_empty() {
        return Err("OAuth endpoints are incomplete; set authorizationUrl and tokenUrl".into());
    }
    let (listener, redirect_uri, callback_path) = bind_redirect(&oauth.redirect_uri)?;
    let scope = if !oauth.scopes.is_empty() {
        oauth.scopes.join(" ")
    } else {
        metadata.scopes.join(" ")
    };
    let resource = if !oauth.resource.trim().is_empty() {
        oauth.resource.trim().to_string()
    } else if !metadata.resource.trim().is_empty() {
        metadata.resource.trim().to_string()
    } else {
        server.url.trim().to_string()
    };
    let client = make_client(ca_file, TOKEN_TIMEOUT)?;
    let (client_id, client_secret) = if !oauth.client_id.trim().is_empty() {
        (
            oauth.client_id.trim().to_string(),
            oauth.client_secret.clone(),
        )
    } else {
        let registration = if !oauth.registration_url.trim().is_empty() {
            oauth.registration_url.trim()
        } else {
            metadata.registration_endpoint.trim()
        };
        register_client(&client, registration, &redirect_uri, &scope)?
    };
    if client_id.is_empty() {
        return Err("OAuth client id is empty after registration".into());
    }
    let verifier = random_token(32)?;
    let challenge = base64url(&haijiawe_core::sha256_bytes(verifier.as_bytes()));
    let state = random_token(24)?;
    let url = authorize_url(
        &authorization_endpoint,
        &client_id,
        &redirect_uri,
        &scope,
        &resource,
        &state,
        &challenge,
    );
    let _ = writeln!(stdout, "authorize this MCP server in a browser:");
    let _ = writeln!(stdout, "{url}");
    let _ = writeln!(
        stdout,
        "waiting for the loopback callback at {redirect_uri}"
    );
    if !no_browser {
        match open_browser(&url) {
            Ok(()) => {}
            Err(err) => {
                let _ = writeln!(
                    stderr,
                    "haijiawe mcp: could not open a browser ({err}); open the URL above manually"
                );
            }
        }
    }
    let code = if manual {
        // The loopback listener is only there to reserve the redirect URI's
        // port for the browser flow. A remote shell cannot reach it; free the
        // port and read the redirect URL the operator copied instead.
        drop(listener);
        read_manual_code(&state, stdout, stderr)?
    } else {
        wait_for_code(&listener, &callback_path, &state)?
    };
    let exchanged = exchange_code(
        &client,
        &token_url,
        &code,
        &redirect_uri,
        &verifier,
        &client_id,
        &client_secret,
        &resource,
    )?;
    let path = token_path(oauth, &server.name, &cfg.data_dir);
    let token = McpToken {
        access_token: exchanged.access_token,
        refresh_token: exchanged.refresh_token,
        expires_at: exchanged.expires_at,
        token_type: exchanged.token_type,
        scope: if exchanged.scope.is_empty() {
            scope
        } else {
            exchanged.scope
        },
        client_id,
        client_secret,
        token_endpoint: token_url,
        resource,
    };
    save_token(&path, &token)?;
    let _ = writeln!(stdout, "logged in: {}", path.display());
    if token.expires_at > 0 {
        let _ = writeln!(stdout, "expires at {}", token.expires_at);
    }
    Ok(())
}

fn status(
    cfg: &Config,
    server: &MCPServerConfig,
    stdout: &mut dyn Write,
) -> std::result::Result<(), String> {
    let oauth = server
        .oauth
        .as_ref()
        .ok_or_else(|| "this MCP server has no oauth section".to_string())?;
    let path = token_path(oauth, &server.name, &cfg.data_dir);
    let token = load_token(&path)?;
    if token.access_token.is_empty() {
        let _ = writeln!(stdout, "not logged in ({})", path.display());
        return Ok(());
    }
    let _ = writeln!(stdout, "server: {}", server.name);
    let _ = writeln!(stdout, "token file: {}", path.display());
    let _ = writeln!(stdout, "access token: present (not printed)");
    let _ = writeln!(
        stdout,
        "expires at: {}",
        if token.expires_at > 0 {
            token.expires_at.to_string()
        } else {
            "not stated".to_string()
        }
    );
    if !token.scope.is_empty() {
        let _ = writeln!(stdout, "scope: {}", token.scope);
    }
    Ok(())
}

fn logout(
    cfg: &Config,
    server: &MCPServerConfig,
    stdout: &mut dyn Write,
) -> std::result::Result<(), String> {
    let oauth = server
        .oauth
        .as_ref()
        .ok_or_else(|| "this MCP server has no oauth section".to_string())?;
    let path = token_path(oauth, &server.name, &cfg.data_dir);
    let _lock = lock_token(&path)?;
    match fs::remove_file(&path) {
        Ok(()) => {
            let _ = writeln!(stdout, "removed {}", path.display());
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let _ = writeln!(stdout, "not logged in ({})", path.display());
        }
        Err(err) => return Err(format!("remove {}: {err}", path.display())),
    }
    Ok(())
}

fn load_config() -> std::result::Result<Config, String> {
    let path = haijiawe_config::default_path().map_err(|err| err.to_string())?;
    let cfg = Config::load(&path).map_err(|err| err.to_string())?;
    cfg.validate().map_err(|err| err.to_string())?;
    Ok(cfg)
}

fn find_server<'a>(
    cfg: &'a Config,
    name: &str,
) -> std::result::Result<&'a MCPServerConfig, String> {
    cfg.mcp
        .servers
        .iter()
        .find(|server| server.name == name)
        .ok_or_else(|| {
            let known: Vec<&str> = cfg.mcp.servers.iter().map(|s| s.name.as_str()).collect();
            if known.is_empty() {
                format!("unknown MCP server {name:?}; no servers are configured")
            } else {
                format!(
                    "unknown MCP server {name:?}; configured: {}",
                    known.join(", ")
                )
            }
        })
}

/// Entry point for `haijiawe mcp ...`. Returns a process exit code so the caller
/// can keep the command table in one place.
pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(command) = args.first().map(String::as_str) else {
        usage(stderr);
        return EXIT_USAGE;
    };
    if matches!(command, "help" | "--help" | "-h") {
        usage(stdout);
        return EXIT_OK;
    }
    if !matches!(command, "login" | "status" | "logout") {
        let _ = writeln!(stderr, "haijiawe mcp: unknown command {command:?}");
        usage(stderr);
        return EXIT_USAGE;
    }
    let mut name = None;
    let mut no_browser = false;
    let mut manual = false;
    for arg in &args[1..] {
        match arg.as_str() {
            "--no-browser" if command == "login" => no_browser = true,
            "--manual" if command == "login" => manual = true,
            value if value.starts_with('-') => {
                let _ = writeln!(stderr, "haijiawe mcp: unknown option {value:?}");
                return EXIT_USAGE;
            }
            value => {
                if name.is_some() {
                    let _ = writeln!(stderr, "haijiawe mcp: only one server name is allowed");
                    return EXIT_USAGE;
                }
                name = Some(value.to_string());
            }
        }
    }
    let Some(name) = name else {
        usage(stderr);
        return EXIT_USAGE;
    };
    let cfg = match load_config() {
        Ok(cfg) => cfg,
        Err(err) => {
            let _ = writeln!(stderr, "haijiawe mcp: {err}");
            return EXIT_FAILURE;
        }
    };
    let server = match find_server(&cfg, &name) {
        Ok(server) => server,
        Err(err) => {
            let _ = writeln!(stderr, "haijiawe mcp: {err}");
            return EXIT_FAILURE;
        }
    };
    let result = match command {
        "login" => login(&cfg, server, no_browser, manual, stdout, stderr),
        "status" => status(&cfg, server, stdout),
        "logout" => logout(&cfg, server, stdout),
        _ => unreachable!(),
    };
    match result {
        Ok(()) => EXIT_OK,
        Err(err) => {
            let _ = writeln!(stderr, "haijiawe mcp: {err}");
            EXIT_FAILURE
        }
    }
}

fn usage(write: &mut dyn Write) {
    let _ = write.write_all(
        b"usage: haijiawe mcp login <server> [--no-browser] [--manual]\n\
          \x20      haijiawe mcp status <server>\n\
          \x20      haijiawe mcp logout <server>\n\
          \n\
          OAuth settings live in mcp.servers[].oauth. An empty object asks for\n\
          RFC 9728/8414 discovery; set clientId for a pre-registered client.\n\
          --manual reads the redirect URL from stdin when the browser runs on\n\
          another machine and cannot reach the loopback callback.\n",
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    fn temp_dir(label: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("haijiawe-mcp-oauth-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp dir");
        path
    }

    #[test]
    fn server_names_cannot_escape_the_token_directory() {
        assert_eq!(safe_name("../x"), "___x");
        assert_eq!(safe_name(".."), "server");
        assert_eq!(safe_name("a/b"), "a_b");
        let dir = temp_dir("names");
        let path = token_path(
            &MCPOAuthConfig::default(),
            "../../etc",
            &dir.to_string_lossy(),
        );
        assert!(path.starts_with(&dir));
        assert!(!path.to_string_lossy().contains(".."));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_held_lock_times_out_instead_of_waiting_forever() {
        let dir = temp_dir("lock-timeout");
        let path = dir.join("token.json");
        let first = lock_token(&path).expect("first lock");
        let err = lock_token_with_timeout(&path, Duration::from_millis(60))
            .expect_err("a held lock must not wait forever");
        assert!(err.contains("timed out after"), "{err}");
        assert!(err.contains("token.lock"), "{err}");
        drop(first);
        lock_token_with_timeout(&path, Duration::from_secs(1))
            .expect("released lock is acquireable");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn pkce_challenge_matches_rfc7636() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            base64url(&haijiawe_core::sha256_bytes(verifier.as_bytes())),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn token_payload_accepts_json_and_form_and_reports_errors() {
        let json = token_payload(
            r#"{"access_token":"a","refresh_token":"r","expires_in":3600,"token_type":"Bearer"}"#,
        )
        .expect("json token");
        assert_eq!(json.access_token, "a");
        assert_eq!(json.refresh_token, "r");
        assert!(json.expires_at > 0);
        let form =
            token_payload("access_token=a&refresh_token=r&expires_in=60").expect("form token");
        assert_eq!(form.access_token, "a");
        assert!(form.expires_at > 0);
        let err = token_payload(r#"{"error":"invalid_grant","error_description":"expired"}"#)
            .expect_err("error");
        assert!(err.contains("invalid_grant"));
        assert!(err.contains("expired"));
    }

    #[test]
    fn an_explicit_token_file_is_used_and_a_relative_one_is_under_data_dir() {
        let oauth = MCPOAuthConfig {
            token_file: "tokens/x.json".into(),
            ..MCPOAuthConfig::default()
        };
        assert_eq!(
            token_path(&oauth, "s", "/data"),
            PathBuf::from("/data/tokens/x.json")
        );
        let absolute = std::env::temp_dir().join("haijiawe-mcp-oauth-absolute.json");
        let oauth = MCPOAuthConfig {
            token_file: absolute.to_string_lossy().into_owned(),
            ..MCPOAuthConfig::default()
        };
        assert_eq!(token_path(&oauth, "s", "/data"), absolute);
    }

    #[test]
    fn a_saved_token_round_trips_and_is_not_plaintext_on_windows() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("token.json");
        let token = McpToken {
            access_token: "access-1".into(),
            refresh_token: "refresh-1".into(),
            expires_at: 1,
            ..McpToken::default()
        };
        save_token(&path, &token).expect("save");
        let loaded = load_token(&path).expect("load");
        assert_eq!(loaded.access_token, "access-1");
        #[cfg(windows)]
        assert!(!fs::read(&path)
            .expect("bytes")
            .windows(9)
            .any(|w| w == b"access-1"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn expired_tokens_refresh_at_their_stored_endpoint() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("fake token server");
        let address = listener.local_addr().expect("address");
        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_for_server = Arc::clone(&seen);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut bytes = [0u8; 8192];
            let n = stream.read(&mut bytes).expect("read");
            let request = String::from_utf8_lossy(&bytes[..n]).into_owned();
            seen_for_server.lock().expect("seen").push(request);
            let body = r#"{"access_token":"new-access","refresh_token":"new-refresh","expires_in":3600,"token_type":"Bearer"}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        });
        let dir = temp_dir("refresh");
        let path = dir.join("token.json");
        let token = McpToken {
            access_token: "old-access".into(),
            refresh_token: "old-refresh".into(),
            expires_at: unix_now() - 10,
            client_id: "client-1".into(),
            token_endpoint: format!("http://{address}/token"),
            ..McpToken::default()
        };
        save_token(&path, &token).expect("save");
        let oauth = MCPOAuthConfig {
            token_file: path.to_string_lossy().into_owned(),
            ..MCPOAuthConfig::default()
        };
        let access = access_token(&oauth, "s", &dir.to_string_lossy(), None).expect("refresh");
        assert_eq!(access, "new-access");
        let saved = load_token(&path).expect("saved");
        assert_eq!(saved.refresh_token, "new-refresh");
        let request = seen.lock().expect("seen").join("\n");
        assert!(request.contains("grant_type=refresh_token"), "{request}");
        assert!(request.contains("old-refresh"), "{request}");
        server.join().expect("server");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn manual_redirect_requires_code_and_the_matching_state() {
        let state = "expected-state";
        assert_eq!(
            parse_manual_redirect(
                "http://127.0.0.1:7777/callback?code=abc%2Fdef&state=expected-state",
                state
            )
            .expect("valid redirect"),
            "abc/def"
        );
        for (input, needle) in [
            ("", "no redirect"),
            ("abc123", "bare code"),
            ("http://127.0.0.1/callback?code=abc", "no state"),
            (
                "http://127.0.0.1/callback?code=abc&state=other",
                "does not match",
            ),
            (
                "http://127.0.0.1/callback?error=access_denied&state=expected-state",
                "access_denied",
            ),
        ] {
            let error = parse_manual_redirect(input, state).expect_err(input);
            assert!(error.contains(needle), "{input}: {error}");
        }
    }

    #[test]
    fn concurrent_refreshes_share_one_file_lock_and_one_rotation() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("fake token server");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let address = listener.local_addr().expect("address");
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let requests_for_server = Arc::clone(&requests);
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut bytes = [0u8; 8192];
                        let n = stream.read(&mut bytes).expect("read");
                        let request = String::from_utf8_lossy(&bytes[..n]).into_owned();
                        assert!(request.contains("grant_type=refresh_token"), "{request}");
                        requests_for_server.fetch_add(1, Ordering::SeqCst);
                        let body = r#"{"access_token":"new-access","refresh_token":"new-refresh","expires_in":3600,"token_type":"Bearer"}"#;
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(err) => panic!("accept: {err}"),
                }
            }
        });
        let dir = temp_dir("refresh-race");
        let path = dir.join("token.json");
        let token = McpToken {
            access_token: "old-access".into(),
            refresh_token: "old-refresh".into(),
            expires_at: unix_now() - 10,
            client_id: "client-1".into(),
            token_endpoint: format!("http://{address}/token"),
            ..McpToken::default()
        };
        save_token(&path, &token).expect("save");
        let oauth = MCPOAuthConfig {
            token_file: path.to_string_lossy().into_owned(),
            ..MCPOAuthConfig::default()
        };
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let oauth = oauth.clone();
            let dir = dir.to_string_lossy().into_owned();
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                access_token(&oauth, "s", &dir, None)
            }));
        }
        barrier.wait();
        for handle in handles {
            assert_eq!(
                handle.join().expect("thread").expect("refresh"),
                "new-access"
            );
        }
        server.join().expect("server");
        assert_eq!(
            requests.load(Ordering::SeqCst),
            1,
            "the second thread must see the token the first one rotated into the file"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_challenge_parameter_is_read_from_a_bearer_header() {
        assert_eq!(
            header_parameter(
                "Bearer realm=\"mcp\", resource_metadata=\"https://example.invalid/prm\"",
                "resource_metadata"
            ),
            Some("https://example.invalid/prm".to_string())
        );
        assert_eq!(
            header_parameter(
                "Bearer resource_metadata=https://example.invalid/prm",
                "resource_metadata"
            ),
            Some("https://example.invalid/prm".to_string())
        );
        assert_eq!(
            header_parameter("Bearer realm=\"mcp\"", "resource_metadata"),
            None
        );
    }

    #[test]
    fn a_401_challenge_points_at_protected_resource_metadata() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("fake mcp server");
        let address = listener.local_addr().expect("address");
        let base = format!("http://{address}");
        let header_for_server = format!("Bearer realm=\"mcp\", resource_metadata=\"{base}/prm\"");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut bytes = [0u8; 8192];
            let n = stream.read(&mut bytes).expect("read");
            let request = String::from_utf8_lossy(&bytes[..n]).into_owned();
            let response = format!(
                "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: {header_for_server}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(response.as_bytes());
            request
        });
        let client = make_client(None, DISCOVERY_TIMEOUT).expect("client");
        let url = challenge_metadata_url(&client, &format!("{base}/mcp")).expect("challenge");
        assert_eq!(url, format!("{base}/prm"));
        let request = server.join().expect("server");
        assert!(request.starts_with("GET /mcp "), "{request}");
    }

    #[test]
    fn discovery_reads_protected_resource_then_authorization_server() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("fake metadata server");
        let address = listener.local_addr().expect("address");
        let base = format!("http://{address}");
        let base_for_server = base.clone();
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut bytes = [0u8; 8192];
                let n = stream.read(&mut bytes).expect("read");
                let request = String::from_utf8_lossy(&bytes[..n]);
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("");
                let (body, content_type) = if path.ends_with("oauth-protected-resource") {
                    (
                        format!(
                            r#"{{"resource":"{base_for_server}/mcp","authorization_servers":["{base_for_server}"],"scopes_supported":["mcp.read"]}}"#
                        ),
                        "application/json",
                    )
                } else {
                    (
                        format!(
                            r#"{{"authorization_endpoint":"{base_for_server}/authorize","token_endpoint":"{base_for_server}/token","registration_endpoint":"{base_for_server}/register","scopes_supported":["mcp.read","mcp.write"]}}"#
                        ),
                        "application/json",
                    )
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        let metadata = discover(&format!("{base}/mcp"), None).expect("discover");
        assert_eq!(metadata.token_endpoint, format!("{base}/token"));
        assert_eq!(metadata.registration_endpoint, format!("{base}/register"));
        assert_eq!(metadata.resource, format!("{base}/mcp"));
        assert!(metadata.scopes.contains(&"mcp.read".to_string()));
        server.join().expect("server");
    }

    #[derive(Clone, Default)]
    struct SharedSink(Arc<std::sync::Mutex<Vec<u8>>>);

    impl Write for SharedSink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("sink").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl SharedSink {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("sink")).into_owned()
        }
    }

    #[test]
    fn a_full_discovery_login_registers_exchanges_and_stores_a_token() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("fake oauth server");
        let address = listener.local_addr().expect("address");
        let base = format!("http://{address}");
        let base_for_server = base.clone();
        let server = thread::spawn(move || {
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut bytes = [0u8; 16384];
                let n = stream.read(&mut bytes).expect("read");
                let request = String::from_utf8_lossy(&bytes[..n]);
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("");
                let body = if path.starts_with("/.well-known/oauth-protected-resource") {
                    format!(
                        r#"{{"resource":"{base_for_server}/mcp","authorization_servers":["{base_for_server}"]}}"#
                    )
                } else if path.starts_with("/.well-known/oauth-authorization-server") {
                    format!(
                        r#"{{"authorization_endpoint":"{base_for_server}/authorize","token_endpoint":"{base_for_server}/token","registration_endpoint":"{base_for_server}/register"}}"#
                    )
                } else if path.starts_with("/register") {
                    r#"{"client_id":"dynamic-client","token_endpoint_auth_method":"none"}"#
                        .to_string()
                } else if path.starts_with("/token") {
                    r#"{"access_token":"login-access","refresh_token":"login-refresh","expires_in":3600,"token_type":"Bearer"}"#.to_string()
                } else {
                    r#"{"error":"not_found"}"#.to_string()
                };
                let status = if path.starts_with("/register")
                    || path.starts_with("/token")
                    || path.starts_with("/.well-known")
                {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        let dir = temp_dir("full-login");
        let mut cfg = Config::defaults();
        cfg.data_dir = dir.to_string_lossy().into_owned();
        cfg.ca_file = None;
        let server_config = MCPServerConfig {
            name: "oauth-server".into(),
            transport: "http".into(),
            url: format!("{base}/mcp"),
            oauth: Some(MCPOAuthConfig::default()),
            ..MCPServerConfig::default()
        };
        let output = SharedSink::default();
        let out_for_thread = output.clone();
        let server_config_for_thread = server_config.clone();
        let handle = thread::spawn(move || {
            let mut stdout = out_for_thread;
            let mut stderr = std::io::sink();
            login(
                &cfg,
                &server_config_for_thread,
                true,
                false,
                &mut stdout,
                &mut stderr,
            )
        });
        let mut url = String::new();
        for _ in 0..200 {
            let text = output.text();
            if let Some(line) = text
                .lines()
                .find(|line| line.contains("/authorize?") || line.contains("/authorize/?"))
            {
                url = line.trim().to_string();
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !url.is_empty(),
            "login never printed an authorization URL: {}",
            output.text()
        );
        let parsed = Url::parse(&url).expect("authorize URL");
        let fields = parse_query(parsed.path.split_once('?').map(|(_, q)| q).unwrap_or(""));
        let state = get_field(&fields, "state").expect("state").to_string();
        let redirect = get_field(&fields, "redirect_uri")
            .expect("redirect_uri")
            .to_string();
        let callback = Url::parse(&redirect).expect("redirect URL");
        let mut stream = std::net::TcpStream::connect((callback.host.as_str(), callback.port))
            .expect("connect callback");
        let request = format!(
            "GET {}?code=test-code&state={} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            callback.path,
            url_encode(&state),
            callback.authority
        );
        stream.write_all(request.as_bytes()).expect("callback");
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response);
        let result = handle.join().expect("login thread");
        assert!(
            result.is_ok(),
            "login failed: {result:?}\n{}",
            output.text()
        );
        assert!(response.contains("200"), "{response}");
        let path = token_path(
            server_config.oauth.as_ref().expect("oauth"),
            &server_config.name,
            &dir.to_string_lossy(),
        );
        let token = load_token(&path).expect("token file");
        assert_eq!(token.access_token, "login-access");
        assert_eq!(token.client_id, "dynamic-client");
        assert_eq!(token.refresh_token, "login-refresh");
        server.join().expect("fake server");
        let _ = fs::remove_dir_all(dir);
    }
}
