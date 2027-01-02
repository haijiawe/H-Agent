//! Saved browser login profiles for `web_fetch` and `research`.
//!
//! `h-agent auth browser login` opens a real Chromium window with a persistent
//! profile, waits until the operator says the login is finished, exports the
//! cookies over CDP, and saves only those cookies under `<dataDir>/web-auth/`.
//! The tools load a named profile and add a matching `Cookie` header for the
//! target URL; values never appear in tool output or diagnostics.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::browser::{find_browser, find_firefox, node_program, write_helper};

/// Directory under the data directory that holds saved profiles.
pub const AUTH_DIR: &str = "web-auth";
/// Error code returned when a requested auth profile cannot be loaded.
pub const CODE_AUTH_UNAVAILABLE: &str = "web_auth_unavailable";
/// Error code for a failed interactive browser login helper.
pub const CODE_LOGIN_FAILED: &str = "browser_login_failed";

const PROFILE_VERSION: u32 = 1;
const MAX_PROFILE_BYTES: u64 = 2 << 20;
const MAX_PROFILE_NAME: usize = 64;
const MAX_COOKIES: usize = 500;
const MAX_COOKIE_HEADER_BYTES: usize = 8192;
const MIN_LOGIN_TIMEOUT_MS: u64 = 5_000;
const MAX_LOGIN_TIMEOUT_MS: u64 = 300_000;

fn default_cookie_path() -> String {
    "/".to_string()
}

/// One cookie exported from the login browser.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    #[serde(default = "default_cookie_path")]
    pub path: String,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub http_only: bool,
    #[serde(default)]
    pub expires: Option<f64>,
    #[serde(default)]
    pub same_site: Option<String>,
}

/// The on-disk shape of `<dataDir>/web-auth/<name>.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebAuthProfile {
    pub version: u32,
    pub name: String,
    pub saved_at: i64,
    pub source_url: String,
    pub cookies: Vec<BrowserCookie>,
}

/// What `auth browser list` may show: metadata only, never cookie values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSummary {
    pub name: String,
    pub saved_at: i64,
    pub source_url: String,
    pub cookie_count: usize,
}

/// Result of a completed interactive login.
#[derive(Clone, Debug)]
pub struct LoginResult {
    pub url: String,
    pub title: String,
    pub cookies: Vec<BrowserCookie>,
    pub skipped: usize,
}

/// Validate a profile name used as a file name.
pub fn validate_profile_name(name: &str) -> std::result::Result<(), String> {
    if name.is_empty() {
        return Err("profile name must not be empty".into());
    }
    if name.len() > MAX_PROFILE_NAME {
        return Err(format!(
            "profile name must be at most {MAX_PROFILE_NAME} characters"
        ));
    }
    if name == "." || name == ".." {
        return Err(format!("invalid profile name {name:?}"));
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(format!(
            "profile name {name:?} must use only letters, digits, '.', '_' or '-'"
        ));
    }
    Ok(())
}

/// Validate one cookie before saving or sending it.
pub fn validate_cookie(cookie: &BrowserCookie) -> std::result::Result<(), String> {
    if cookie.name.is_empty() || cookie.name.len() > 256 {
        return Err("cookie name must be 1-256 bytes".into());
    }
    if !cookie.name.bytes().all(|byte| {
        byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
            )
    }) {
        return Err(format!("invalid cookie name {:?}", cookie.name));
    }
    if cookie.value.len() > 4096 {
        return Err(format!("cookie {:?} value is too long", cookie.name));
    }
    if cookie
        .value
        .bytes()
        .any(|byte| byte < 0x20 || byte == 0x7f || byte == b';')
    {
        return Err(format!(
            "cookie {:?} value has invalid characters",
            cookie.name
        ));
    }
    let domain = cookie.domain.strip_prefix('.').unwrap_or(&cookie.domain);
    if domain.is_empty()
        || domain.len() > 255
        || domain.starts_with('.')
        || domain.ends_with('.')
        || !domain
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
    {
        return Err(format!("invalid cookie domain {:?}", cookie.domain));
    }
    if cookie.path.is_empty()
        || cookie.path.len() > 1024
        || !cookie.path.starts_with('/')
        || cookie
            .path
            .bytes()
            .any(|byte| byte < 0x20 || byte == 0x7f || byte == b';')
    {
        return Err(format!("invalid cookie path {:?}", cookie.path));
    }
    if let Some(expires) = cookie.expires {
        if !expires.is_finite() {
            return Err(format!("cookie {:?} has a non-finite expiry", cookie.name));
        }
    }
    if let Some(same_site) = &cookie.same_site {
        if same_site.len() > 32 || same_site.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
            return Err(format!(
                "cookie {:?} has an invalid sameSite value",
                cookie.name
            ));
        }
    }
    Ok(())
}

/// Validate a whole profile.
pub fn validate_profile(profile: &WebAuthProfile) -> std::result::Result<(), String> {
    if profile.version != PROFILE_VERSION {
        return Err(format!("unsupported profile version {}", profile.version));
    }
    validate_profile_name(&profile.name)?;
    if profile.saved_at < 0 {
        return Err("savedAt must not be negative".into());
    }
    let parsed = h_agent_net::Url::parse(&profile.source_url)
        .map_err(|error| format!("invalid sourceUrl: {}", error.message()))?;
    if parsed.scheme != "http" && parsed.scheme != "https" {
        return Err("sourceUrl must be http(s)".into());
    }
    if profile.cookies.len() > MAX_COOKIES {
        return Err(format!("at most {MAX_COOKIES} cookies are allowed"));
    }
    for (index, cookie) in profile.cookies.iter().enumerate() {
        validate_cookie(cookie).map_err(|reason| format!("cookie {index}: {reason}"))?;
    }
    Ok(())
}

/// `<dataDir>/web-auth`.
pub fn auth_root(data_dir: &Path) -> PathBuf {
    data_dir.join(AUTH_DIR)
}

/// `<dataDir>/web-auth/<name>.json`.
pub fn profile_path(data_dir: &Path, name: &str) -> std::result::Result<PathBuf, String> {
    validate_profile_name(name)?;
    Ok(auth_root(data_dir).join(format!("{name}.json")))
}

/// Persistent Chromium user-data directory for one profile.
pub fn browser_profile_dir(data_dir: &Path, name: &str) -> std::result::Result<PathBuf, String> {
    validate_profile_name(name)?;
    Ok(auth_root(data_dir).join("browsers").join(name))
}

/// Save a profile atomically with owner-only permissions where supported.
pub fn save_profile(
    data_dir: &Path,
    profile: &WebAuthProfile,
) -> std::result::Result<PathBuf, String> {
    validate_profile(profile)?;
    let dir = auth_root(data_dir);
    fs::create_dir_all(&dir).map_err(|error| format!("create {}: {error}", dir.display()))?;
    let path = profile_path(data_dir, &profile.name)?;
    let text = serde_json::to_string_pretty(profile)
        .map_err(|error| format!("encode profile: {error}"))?;
    let sealed = h_agent_exec::dpapi::protect(text.as_bytes())
        .map_err(|error| format!("seal {}: {error}", path.display()))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp = dir.join(format!(
        ".{}.json.tmp-{}-{nanos}",
        profile.name,
        std::process::id()
    ));
    fs::write(&temp, &sealed).map_err(|error| format!("write {}: {error}", temp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&temp, fs::Permissions::from_mode(0o600));
    }
    match fs::rename(&temp, &path) {
        Ok(()) => {}
        Err(_) if path.exists() => {
            fs::remove_file(&path)
                .map_err(|error| format!("replace {}: {error}", path.display()))?;
            fs::rename(&temp, &path).map_err(|error| {
                let _ = fs::remove_file(&temp);
                format!("replace {}: {error}", path.display())
            })?;
        }
        Err(error) => {
            let _ = fs::remove_file(&temp);
            return Err(format!("write {}: {error}", path.display()));
        }
    }
    Ok(path)
}

/// Load one saved profile by name.
pub fn load_profile(data_dir: &Path, name: &str) -> std::result::Result<WebAuthProfile, String> {
    let path = profile_path(data_dir, name)?;
    let meta = fs::metadata(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!("profile {name:?} is not saved; run `h-agent auth browser login <url> --profile {name}`")
        } else {
            format!("read {}: {error}", path.display())
        }
    })?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > MAX_PROFILE_BYTES {
        return Err(format!(
            "profile {name:?} exceeds {MAX_PROFILE_BYTES} bytes"
        ));
    }
    let bytes = fs::read(&path).map_err(|error| format!("read {}: {error}", path.display()))?;
    let bytes = h_agent_exec::dpapi::unprotect(&bytes, &path.display().to_string())?;
    let profile: WebAuthProfile = serde_json::from_slice(&bytes)
        .map_err(|error| format!("profile {name:?} is not valid JSON: {error}"))?;
    validate_profile(&profile)?;
    if profile.name != name {
        return Err(format!(
            "profile file {name:?} names {:?} inside",
            profile.name
        ));
    }
    Ok(profile)
}

/// List saved profiles (valid ones plus names of files that failed to load).
pub fn list_profiles(
    data_dir: &Path,
) -> std::result::Result<(Vec<ProfileSummary>, Vec<String>), String> {
    let dir = auth_root(data_dir);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Vec::new(), Vec::new()))
        }
        Err(error) => return Err(format!("read {}: {error}", dir.display())),
    };
    let mut summaries = Vec::new();
    let mut invalid = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
            continue;
        };
        if validate_profile_name(stem).is_err() {
            continue;
        }
        match load_profile(data_dir, stem) {
            Ok(profile) => summaries.push(ProfileSummary {
                name: profile.name,
                saved_at: profile.saved_at,
                source_url: profile.source_url,
                cookie_count: profile.cookies.len(),
            }),
            Err(reason) => invalid.push(format!("{stem}: {reason}")),
        }
    }
    summaries.sort_by(|a, b| a.name.cmp(&b.name));
    invalid.sort();
    Ok((summaries, invalid))
}

/// Remove the saved cookie profile and the persistent browser profile directory.
/// Returns `(cookie_file_removed, browser_profile_removed)`.
pub fn remove_profile(data_dir: &Path, name: &str) -> std::result::Result<(bool, bool), String> {
    let path = profile_path(data_dir, name)?;
    let cookie_removed = match fs::remove_file(&path) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(format!("remove {}: {error}", path.display())),
    };
    let browser_dir = browser_profile_dir(data_dir, name)?;
    let browser_removed = if browser_dir.exists() {
        fs::remove_dir_all(&browser_dir)
            .map_err(|error| format!("remove {}: {error}", browser_dir.display()))?;
        true
    } else {
        false
    };
    Ok((cookie_removed, browser_removed))
}

fn domain_matches(cookie_domain: &str, host: &str) -> bool {
    let domain = cookie_domain.to_ascii_lowercase();
    let host = host.to_ascii_lowercase();
    if let Some(rest) = domain.strip_prefix('.') {
        !rest.is_empty() && (host == rest || host.ends_with(&format!(".{rest}")))
    } else {
        host == domain
    }
}

fn path_matches(cookie_path: &str, request_path: &str) -> bool {
    if request_path == cookie_path {
        return true;
    }
    if !request_path.starts_with(cookie_path) {
        return false;
    }
    if cookie_path.ends_with('/') {
        return true;
    }
    request_path.as_bytes().get(cookie_path.len()) == Some(&b'/')
}

/// Build the `Cookie` header for a URL from a saved profile.
pub fn cookie_header_for(profile: &WebAuthProfile, url: &str, now_secs: i64) -> Option<String> {
    let parsed = h_agent_net::Url::parse(url).ok()?;
    let request_target = parsed.request_target();
    let request_path = request_target
        .split_once('?')
        .map(|(path, _)| path)
        .unwrap_or(&request_target);
    let mut matching: Vec<&BrowserCookie> = profile
        .cookies
        .iter()
        .filter(|cookie| {
            if cookie.secure && parsed.scheme != "https" {
                return false;
            }
            if let Some(expires) = cookie.expires {
                if expires > 0.0 && expires <= now_secs as f64 {
                    return false;
                }
            }
            domain_matches(&cookie.domain, &parsed.host) && path_matches(&cookie.path, request_path)
        })
        .collect();
    matching.sort_by(|a, b| {
        b.path
            .len()
            .cmp(&a.path.len())
            .then_with(|| b.domain.len().cmp(&a.domain.len()))
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut header = String::new();
    let mut seen: Vec<(&str, &str, &str)> = Vec::new();
    for cookie in matching {
        let key = (
            cookie.name.as_str(),
            cookie.domain.as_str(),
            cookie.path.as_str(),
        );
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let pair = format!("{}={}", cookie.name, cookie.value);
        let extra = if header.is_empty() { 0 } else { 2 };
        if header.len() + extra + pair.len() > MAX_COOKIE_HEADER_BYTES {
            continue;
        }
        if !header.is_empty() {
            header.push_str("; ");
        }
        header.push_str(&pair);
    }
    if header.is_empty() {
        None
    } else {
        Some(header)
    }
}

/// Append `Cookie` from `profile` (when one matches `url`) to explicit headers.
pub fn headers_with_auth(
    explicit: &[(String, String)],
    profile: Option<&WebAuthProfile>,
    url: &str,
    now_secs: i64,
) -> Vec<(String, String)> {
    let mut headers = explicit.to_vec();
    if let Some(profile) = profile {
        if let Some(cookie) = cookie_header_for(profile, url, now_secs) {
            headers.push(("Cookie".to_string(), cookie));
        }
    }
    headers
}

/// An interactive login browser waiting for the operator to finish.
pub struct BrowserLogin {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<std::io::Result<String>>,
    stderr: std::sync::Arc<std::sync::Mutex<String>>,
    helper_path: PathBuf,
    browser: String,
    url: String,
    finished: bool,
}

impl BrowserLogin {
    /// The browser executable the helper opened.
    pub fn browser(&self) -> &str {
        &self.browser
    }

    /// The URL the helper was asked to open.
    pub fn url(&self) -> &str {
        &self.url
    }

    fn stderr_tail(&self) -> String {
        let text = self
            .stderr
            .lock()
            .map(|value| value.clone())
            .unwrap_or_default();
        let trimmed = text.trim();
        if trimmed.len() > 800 {
            trimmed[trimmed.len() - 800..].to_string()
        } else {
            trimmed.to_string()
        }
    }

    fn shutdown(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        let _ = self.stdin.write_all(b"{\"action\":\"close\"}\n");
        let _ = self.stdin.flush();
        if let Ok(Some(_)) = self.child.try_wait() {
            let _ = fs::remove_file(&self.helper_path);
            return;
        }
        thread::sleep(Duration::from_millis(120));
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let _ = fs::remove_file(&self.helper_path);
    }

    fn recv_response(&self, wait: Duration) -> std::result::Result<Value, String> {
        let line = match self.lines.recv_timeout(wait) {
            Ok(Ok(line)) => line,
            Ok(Err(error)) => return Err(format!("browser login helper read: {error}")),
            Err(RecvTimeoutError::Timeout) => {
                return Err(format!(
                    "browser login helper did not answer within {wait:?}"
                ))
            }
            Err(RecvTimeoutError::Disconnected) => {
                let tail = self.stderr_tail();
                return Err(format!(
                    "browser login helper stopped{}",
                    if tail.is_empty() {
                        String::new()
                    } else {
                        format!(": {tail}")
                    }
                ));
            }
        };
        let response: Value = serde_json::from_str(line.trim()).map_err(|error| {
            format!(
                "browser login helper returned non-JSON: {error}: {}",
                line.trim().chars().take(200).collect::<String>()
            )
        })?;
        if response.get("ok").and_then(Value::as_bool) != Some(true) {
            let code = response
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or(CODE_LOGIN_FAILED);
            let message = response
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("browser login failed");
            return Err(format!("{code}: {message}"));
        }
        Ok(response)
    }

    /// Tell the helper the operator is done, export cookies and close the
    /// browser.
    pub fn finish(mut self) -> std::result::Result<LoginResult, String> {
        self.stdin
            .write_all(b"{\"action\":\"finish\"}\n")
            .and_then(|_| self.stdin.flush())
            .map_err(|error| format!("browser login helper stdin: {error}"))?;
        let response = self.recv_response(Duration::from_secs(60))?;
        if response.get("status").and_then(Value::as_str) != Some("done") {
            return Err("browser login helper finished without exporting cookies".into());
        }
        let title = response
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let url = response
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or(&self.url)
            .to_string();
        let raw = response
            .get("cookies")
            .cloned()
            .unwrap_or_else(|| json!([]));
        let cookies: Vec<BrowserCookie> = serde_json::from_value(raw)
            .map_err(|error| format!("browser login helper returned bad cookies: {error}"))?;
        let mut valid = Vec::new();
        let mut skipped = 0usize;
        for cookie in cookies {
            if valid.len() >= MAX_COOKIES {
                skipped += 1;
                continue;
            }
            if validate_cookie(&cookie).is_ok() {
                valid.push(cookie);
            } else {
                skipped += 1;
            }
        }
        let _ = self.child.wait();
        self.finished = true;
        let _ = fs::remove_file(&self.helper_path);
        Ok(LoginResult {
            url,
            title,
            cookies: valid,
            skipped,
        })
    }
}

impl Drop for BrowserLogin {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Open a visible browser window (Chromium, Firefox or Safari) on `url`.
///
/// `engine` is `chromium` (default), `firefox` or `safari` (macOS only; uses the
/// shared Safari cookie jar). Returns after the helper has navigated; the caller
/// prompts the operator and then calls [`BrowserLogin::finish`] to export cookies
/// and close the browser.
pub fn begin_browser_login(
    url: &str,
    browser_profile: &Path,
    timeout_ms: u64,
    engine: &str,
) -> std::result::Result<BrowserLogin, String> {
    let parsed = h_agent_net::Url::parse(url)
        .map_err(|error| format!("invalid URL: {}", error.message()))?;
    if parsed.scheme != "http" && parsed.scheme != "https" {
        return Err("URL must start with http:// or https://".into());
    }
    if !(MIN_LOGIN_TIMEOUT_MS..=MAX_LOGIN_TIMEOUT_MS).contains(&timeout_ms) {
        return Err(format!(
            "timeout must be between {} and {} ms",
            MIN_LOGIN_TIMEOUT_MS, MAX_LOGIN_TIMEOUT_MS
        ));
    }
    let engine = match engine {
        "chromium" => "chromium",
        "firefox" => "firefox",
        "safari" => "safari",
        other => {
            return Err(format!(
                "unsupported browser engine {other:?}; use chromium, firefox or safari"
            ))
        }
    };
    if engine == "safari" && !cfg!(target_os = "macos") {
        return Err("Safari browser login is only available on macOS".into());
    }
    let browser = match engine {
        "firefox" => find_firefox().ok_or_else(|| {
            "no Firefox browser found; install Firefox or set H_AGENT_FIREFOX".to_string()
        })?,
        "safari" => PathBuf::from("Safari"),
        _ => find_browser().ok_or_else(|| {
            "no Chromium browser found; install Edge/Chrome/Chromium or set H_AGENT_BROWSER"
                .to_string()
        })?,
    };
    fs::create_dir_all(browser_profile)
        .map_err(|error| format!("create {}: {error}", browser_profile.display()))?;
    let canonical_profile = fs::canonicalize(browser_profile)
        .map_err(|error| format!("resolve {}: {error}", browser_profile.display()))?;
    let helper_path = write_helper("agent-browser-login")
        .map_err(|error| format!("cannot write Node helper: {error}"))?;
    let mut child = Command::new(node_program())
        .arg(&helper_path)
        .arg("--login")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            let _ = fs::remove_file(&helper_path);
            format!("cannot start Node helper: {error}")
        })?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "browser login helper stdin was not piped".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "browser login helper stdout was not piped".to_string())?;
    let stderr = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    if let Some(mut pipe) = child.stderr.take() {
        let sink = std::sync::Arc::clone(&stderr);
        let _ = thread::Builder::new()
            .name("agent-browser-login-stderr".into())
            .spawn(move || {
                let mut reader = BufReader::new(&mut pipe);
                let mut line = String::new();
                while matches!(reader.read_line(&mut line), Ok(count) if count > 0) {
                    if let Ok(mut text) = sink.lock() {
                        text.push_str(&line);
                        if text.len() > 16_000 {
                            let keep = text.len() - 16_000;
                            text.drain(..keep);
                        }
                    }
                    line.clear();
                }
            });
    }
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("agent-browser-login-stdout".into())
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = tx.send(Err(std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "browser login helper closed stdout",
                        )));
                        return;
                    }
                    Ok(_) => {
                        if tx.send(Ok(line)).is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error));
                        return;
                    }
                }
            }
        });
    let request = json!({
        "action": "login",
        "url": url,
        "profileDir": canonical_profile.to_string_lossy(),
        "browser": browser.to_string_lossy(),
        "engine": engine,
        "timeoutMs": timeout_ms,
    });
    if let Err(error) = writeln!(stdin, "{}", request).and_then(|_| stdin.flush()) {
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_file(&helper_path);
        return Err(format!("cannot send login request to helper: {error}"));
    }
    let login = BrowserLogin {
        child,
        stdin,
        lines: rx,
        stderr,
        helper_path,
        browser: browser.to_string_lossy().to_string(),
        url: url.to_string(),
        finished: false,
    };
    let response = login.recv_response(Duration::from_millis(timeout_ms.saturating_add(15_000)))?;
    if response.get("status").and_then(Value::as_str) != Some("ready") {
        return Err("browser login helper did not report ready".into());
    }
    Ok(login)
}

/// Measure how long a login operation has been waiting; exposed for callers
/// that want to log or cap the operator wait without touching internals.
pub fn login_elapsed(started: Instant) -> Duration {
    started.elapsed()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-web-auth-{tag}-{}-{}",
            std::process::id(),
            h_agent_core::now_millis()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn cookie(name: &str, value: &str, domain: &str, path: &str, secure: bool) -> BrowserCookie {
        BrowserCookie {
            name: name.into(),
            value: value.into(),
            domain: domain.into(),
            path: path.into(),
            secure,
            http_only: false,
            expires: None,
            same_site: None,
        }
    }

    fn profile(cookies: Vec<BrowserCookie>) -> WebAuthProfile {
        WebAuthProfile {
            version: PROFILE_VERSION,
            name: "work".into(),
            saved_at: 1_700_000_000_000,
            source_url: "https://app.example.com/login".into(),
            cookies,
        }
    }

    #[test]
    fn profile_round_trips_and_selects_matching_cookies() {
        let dir = temp_dir("roundtrip");
        let profile = profile(vec![
            cookie("host", "one", "app.example.com", "/", false),
            cookie("site", "two", ".example.com", "/", false),
            cookie("docs", "three", ".example.com", "/docs", false),
            cookie("secure", "four", "app.example.com", "/", true),
            cookie("other-path", "five", "app.example.com", "/other", false),
            BrowserCookie {
                expires: Some(1_600_000_000.0),
                ..cookie("expired", "six", "app.example.com", "/", false)
            },
        ]);
        save_profile(&dir, &profile).expect("save");
        let saved_path = profile_path(&dir, "work").expect("saved path");
        let raw = fs::read(&saved_path).expect("read saved profile");
        #[cfg(windows)]
        {
            assert!(raw.starts_with(b"H_AGENT_DPAPI_1\n"));
            assert!(!String::from_utf8_lossy(&raw).contains("app.example.com"));
        }
        #[cfg(not(windows))]
        {
            assert!(String::from_utf8_lossy(&raw).contains("app.example.com"));
        }
        let loaded = load_profile(&dir, "work").expect("load");
        assert_eq!(loaded, profile);

        let legacy_path = profile_path(&dir, "legacy").expect("legacy path");
        fs::write(
            &legacy_path,
            serde_json::to_vec(&WebAuthProfile {
                name: "legacy".into(),
                ..profile.clone()
            })
            .expect("legacy json"),
        )
        .expect("write legacy");
        let legacy = load_profile(&dir, "legacy").expect("load legacy");
        assert_eq!(legacy.name, "legacy");
        assert_eq!(legacy.cookies.len(), profile.cookies.len());
        fs::remove_file(&legacy_path).expect("remove legacy fixture");

        let https = cookie_header_for(
            &loaded,
            "https://app.example.com/docs/page?x=1",
            1_800_000_000,
        )
        .expect("header");
        assert_eq!(https, "docs=three; host=one; secure=four; site=two");
        let http = cookie_header_for(&loaded, "http://app.example.com/docs/page", 1_800_000_000)
            .expect("header");
        assert_eq!(http, "docs=three; host=one; site=two");
        let sub =
            cookie_header_for(&loaded, "https://sub.example.com/", 1_800_000_000).expect("header");
        assert_eq!(sub, "site=two");
        assert!(cookie_header_for(&loaded, "https://other.example.org/", 1_800_000_000).is_none());
        let other = cookie_header_for(&loaded, "https://app.example.com/other/page", 1_800_000_000)
            .expect("other");
        assert!(other.starts_with("other-path=five; "), "{other}");
        let near = cookie_header_for(&loaded, "https://app.example.com/other-old", 1_800_000_000)
            .expect("near");
        assert!(!near.contains("other-path"), "{near}");

        let (summaries, invalid) = list_profiles(&dir).expect("list");
        assert!(invalid.is_empty());
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].cookie_count, 6);
        assert_eq!(summaries[0].name, "work");
        assert_eq!(remove_profile(&dir, "work").expect("remove"), (true, false));
        assert_eq!(
            remove_profile(&dir, "work").expect("remove again"),
            (false, false)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_name_cookie_and_file_validation_rejects_bad_input() {
        for bad in ["", ".", "..", "../x", "a/b", "a b", &"x".repeat(65)] {
            assert!(validate_profile_name(bad).is_err(), "{bad:?}");
        }
        let bad_cookie = cookie("bad;name", "v", "example.com", "/", false);
        assert!(validate_cookie(&bad_cookie).is_err());
        let bad_value = cookie("ok", "line\nbreak", "example.com", "/", false);
        assert!(validate_cookie(&bad_value).is_err());
        let bad_domain = cookie("ok", "v", "..example.com", "/", false);
        assert!(validate_cookie(&bad_domain).is_err());
        let bad_path = cookie("ok", "v", "example.com", "relative", false);
        assert!(validate_cookie(&bad_path).is_err());
        let bad_expiry = BrowserCookie {
            expires: Some(f64::NAN),
            ..cookie("ok", "v", "example.com", "/", false)
        };
        assert!(validate_cookie(&bad_expiry).is_err());

        let dir = temp_dir("validation");
        let path = profile_path(&dir, "broken").expect("path");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{not json").unwrap();
        assert!(load_profile(&dir, "broken")
            .unwrap_err()
            .contains("not valid JSON"));
        let mismatched = WebAuthProfile {
            name: "other".into(),
            ..profile(vec![])
        };
        fs::write(&path, serde_json::to_string(&mismatched).unwrap()).unwrap();
        assert!(load_profile(&dir, "broken").unwrap_err().contains("names"));
        fs::write(
            &path,
            serde_json::to_string(&profile(vec![bad_value])).unwrap(),
        )
        .unwrap();
        assert!(load_profile(&dir, "broken")
            .unwrap_err()
            .contains("cookie 0"));
        assert!(load_profile(&dir, "missing")
            .unwrap_err()
            .contains("not saved"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn firefox_cookie_fixture_exports_rows_and_rejects_missing_database() {
        let dir = temp_dir("firefox-fixture");
        let create = r#"
import { DatabaseSync } from 'node:sqlite';
const db = new DatabaseSync(process.env.FIXTURE_DIR + '/cookies.sqlite');
db.exec('CREATE TABLE moz_cookies (name TEXT, value TEXT, host TEXT, path TEXT, isSecure INTEGER, isHttpOnly INTEGER, expiry INTEGER)');
const insert = db.prepare('INSERT INTO moz_cookies VALUES (?, ?, ?, ?, ?, ?, ?)');
insert.run('sid', 'secret', '.example.com', '/', 1, 1, 1900000000);
insert.run('session', 'v2', 'app.example.com', '/docs', 0, 0, 0);
db.close();
"#;
        let status = std::process::Command::new(super::node_program())
            .arg("-e")
            .arg(create)
            .env("FIXTURE_DIR", &dir)
            .status()
            .expect("create cookies.sqlite fixture");
        assert!(status.success());
        let helper = super::write_helper("agent-firefox-cookies-test").expect("write helper");
        let output = std::process::Command::new(super::node_program())
            .arg(&helper)
            .arg("--firefox-cookies")
            .arg(&dir)
            .output()
            .expect("run helper");
        let _ = fs::remove_file(&helper);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).expect("helper json");
        assert_eq!(report["ok"], true);
        let cookies = report["cookies"].as_array().expect("cookie rows");
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies[0]["name"], "sid");
        assert_eq!(cookies[0]["value"], "secret");
        assert_eq!(cookies[0]["domain"], ".example.com");
        assert_eq!(cookies[0]["path"], "/");
        assert_eq!(cookies[0]["secure"], true);
        assert_eq!(cookies[0]["httpOnly"], true);
        assert_eq!(cookies[0]["expires"], 1900000000.0);
        assert_eq!(cookies[1]["secure"], false);
        assert!(cookies[1]["expires"].is_null());
        let missing = temp_dir("firefox-empty");
        let helper = super::write_helper("agent-firefox-cookies-test").expect("write helper");
        let output = std::process::Command::new(super::node_program())
            .arg(&helper)
            .arg("--firefox-cookies")
            .arg(&missing)
            .output()
            .expect("run helper");
        let _ = fs::remove_file(&helper);
        assert!(!output.status.success());
        let report: Value = serde_json::from_slice(&output.stdout).expect("error json");
        assert_eq!(report["ok"], false);
        assert!(report["message"]
            .as_str()
            .unwrap_or("")
            .contains("cookies.sqlite"));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&missing);
    }

    #[test]
    fn safari_cookie_fixture_exports_rows_and_rejects_bad_file() {
        fn record(
            domain: &str,
            name: &str,
            path: &str,
            value: &str,
            flags: u32,
            expires_mac: f64,
        ) -> Vec<u8> {
            let mut strings = Vec::new();
            let domain_offset = 56u32;
            strings.extend_from_slice(domain.as_bytes());
            strings.push(0);
            let name_offset = 56 + strings.len() as u32;
            strings.extend_from_slice(name.as_bytes());
            strings.push(0);
            let path_offset = 56 + strings.len() as u32;
            strings.extend_from_slice(path.as_bytes());
            strings.push(0);
            let value_offset = 56 + strings.len() as u32;
            strings.extend_from_slice(value.as_bytes());
            strings.push(0);
            let size = 56 + strings.len() as u32;
            let mut record = vec![0u8; 56];
            record[0..4].copy_from_slice(&size.to_le_bytes());
            record[8..12].copy_from_slice(&flags.to_le_bytes());
            record[16..20].copy_from_slice(&domain_offset.to_le_bytes());
            record[20..24].copy_from_slice(&name_offset.to_le_bytes());
            record[24..28].copy_from_slice(&path_offset.to_le_bytes());
            record[28..32].copy_from_slice(&value_offset.to_le_bytes());
            record[40..48].copy_from_slice(&expires_mac.to_le_bytes());
            record.extend_from_slice(&strings);
            record
        }
        let dir = temp_dir("safari-fixture");
        let first = record(
            ".example.com",
            "sid",
            "/",
            "secret",
            0x1 | 0x4,
            1900000000.0 - 978307200.0,
        );
        let second = record("app.example.com", "session", "/docs", "v2", 0, 0.0);
        let header_len = 20u32;
        let second_offset = header_len + first.len() as u32;
        let mut page = vec![0x00, 0x00, 0x01, 0x00];
        page.extend_from_slice(&2u32.to_le_bytes());
        page.extend_from_slice(&header_len.to_le_bytes());
        page.extend_from_slice(&second_offset.to_le_bytes());
        page.extend_from_slice(&0u32.to_le_bytes());
        page.extend_from_slice(&first);
        page.extend_from_slice(&second);
        let mut jar = b"cook".to_vec();
        jar.extend_from_slice(&1u32.to_be_bytes());
        jar.extend_from_slice(&(page.len() as u32).to_be_bytes());
        jar.extend_from_slice(&page);
        let path = dir.join("Cookies.binarycookies");
        fs::write(&path, jar).unwrap();
        let helper = super::write_helper("agent-safari-cookies-test").expect("write helper");
        let output = std::process::Command::new(super::node_program())
            .arg(&helper)
            .arg("--safari-cookies")
            .arg(&path)
            .output()
            .expect("run helper");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let report: Value = serde_json::from_slice(&output.stdout).expect("helper json");
        assert_eq!(report["ok"], true);
        let cookies = report["cookies"].as_array().expect("cookie rows");
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies[0]["name"], "sid");
        assert_eq!(cookies[0]["value"], "secret");
        assert_eq!(cookies[0]["domain"], ".example.com");
        assert_eq!(cookies[0]["path"], "/");
        assert_eq!(cookies[0]["secure"], true);
        assert_eq!(cookies[0]["httpOnly"], true);
        assert_eq!(cookies[0]["expires"], 1900000000.0);
        assert_eq!(cookies[1]["name"], "session");
        assert_eq!(cookies[1]["domain"], "app.example.com");
        assert_eq!(cookies[1]["path"], "/docs");
        assert_eq!(cookies[1]["secure"], false);
        assert_eq!(cookies[1]["httpOnly"], false);
        assert!(cookies[1]["expires"].is_null());
        let bad = dir.join("bad.binarycookies");
        fs::write(&bad, b"not cookies").unwrap();
        let output = std::process::Command::new(super::node_program())
            .arg(&helper)
            .arg("--safari-cookies")
            .arg(&bad)
            .output()
            .expect("run helper");
        let _ = fs::remove_file(&helper);
        assert!(!output.status.success());
        let report: Value = serde_json::from_slice(&output.stdout).expect("error json");
        assert_eq!(report["ok"], false);
        assert!(report["message"]
            .as_str()
            .unwrap_or("")
            .contains("binarycookies"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn begin_browser_login_rejects_unknown_engine_before_spawning() {
        let dir = temp_dir("engine");
        let error = begin_browser_login("https://example.com", &dir, 5_000, "opera")
            .err()
            .expect("unknown engine must fail");
        assert!(error.contains("unsupported browser engine"), "{error}");
        #[cfg(not(target_os = "macos"))]
        {
            let error = begin_browser_login("https://example.com", &dir, 5_000, "safari")
                .err()
                .expect("safari on non-macOS must fail");
            assert!(error.contains("only available on macOS"), "{error}");
        }
        let error = begin_browser_login("ftp://example.com", &dir, 5_000, "firefox")
            .err()
            .expect("bad scheme must fail");
        assert!(error.contains("invalid URL"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }
}
