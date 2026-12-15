//! Status/logout, the loopback callback server, provider helpers and encoding.

use super::*;

pub(super) fn status(runtime: &Runtime, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    match runtime.load_token() {
        Ok(token) if token.access_token.is_empty() => {
            let _ = writeln!(stdout, "not logged in ({})", runtime.token_file().display());
            EXIT_OK
        }
        Ok(token) => {
            let expiry = if token.expires_at == 0 {
                "no stated expiry".to_string()
            } else if token.expires_at <= unix_now() {
                format!("expired at {}", format_unix(token.expires_at))
            } else {
                format!("expires at {}", format_unix(token.expires_at))
            };
            let scope = if token.scope.is_empty() {
                String::new()
            } else {
                format!(" scope={}", token.scope)
            };
            let _ = writeln!(
                stdout,
                "logged in; {expiry}{scope}; token {}",
                runtime.token_file().display()
            );
            EXIT_OK
        }
        Err(message) => {
            let _ = writeln!(stderr, "haijiawe auth: {message}");
            EXIT_FAILURE
        }
    }
}

pub(super) fn logout(runtime: &Runtime, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let shown = runtime.token_file().to_path_buf();
    match runtime.remove_tokens() {
        Ok(0) => {
            let _ = writeln!(stdout, "not logged in");
            EXIT_OK
        }
        Ok(_) => {
            let _ = writeln!(stdout, "logged out; removed {}", shown.display());
            EXIT_OK
        }
        Err(err) => {
            let _ = writeln!(stderr, "haijiawe auth: {err}");
            EXIT_FAILURE
        }
    }
}

pub(super) struct Redirect {
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) path: String,
}

impl Redirect {
    pub(super) fn parse(value: &str) -> std::result::Result<Self, String> {
        let rest = value
            .strip_prefix("http://")
            .ok_or_else(|| "oauth.redirectUri must start with http://".to_string())?;
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (host, port) = authority
            .rsplit_once(':')
            .ok_or_else(|| "oauth.redirectUri needs an explicit port".to_string())?;
        if host != "127.0.0.1" && host != "localhost" {
            return Err("oauth.redirectUri host must be 127.0.0.1 or localhost".to_string());
        }
        let port = port
            .parse::<u16>()
            .map_err(|_| "oauth.redirectUri port is invalid".to_string())?;
        Ok(Self {
            host: host.to_string(),
            port,
            path: format!("/{path}"),
        })
    }

    pub(super) fn to_uri(&self) -> String {
        format!("http://{}:{}{}", self.host, self.port, self.path)
    }
}

impl std::fmt::Display for Redirect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.to_uri())
    }
}

pub(super) fn workbuddy_backend_for_domain(domain: &str) -> String {
    let value = domain.trim().to_ascii_lowercase();
    let intl = value.ends_with(".workbuddy.ai") || value.ends_with(".codebuddy.ai");
    if !intl {
        return WORKBUDDY_CN_BACKEND.to_string();
    }
    let parts: Vec<&str> = value.split('.').collect();
    if parts.len() < 2 {
        return WORKBUDDY_INTL_BACKEND.to_string();
    }
    format!(
        "https://www.{}.{}",
        parts[parts.len() - 2],
        parts[parts.len() - 1]
    )
}

pub(super) fn workbuddy_backend_and_domain(token: &StoredToken) -> (String, String) {
    let domain = if token.domain.trim().is_empty() {
        WORKBUDDY_CN_DOMAIN.to_string()
    } else {
        token.domain.trim().to_ascii_lowercase()
    };
    let backend = if token.backend.trim().is_empty() {
        workbuddy_backend_for_domain(&domain)
    } else {
        token.backend.trim().trim_end_matches('/').to_string()
    };
    (backend, domain)
}

pub(super) fn workbuddy_refresh_source(domain: &str) -> &'static str {
    if domain
        .trim()
        .to_ascii_lowercase()
        .ends_with(".workbuddy.ai")
    {
        "workbuddy"
    } else {
        "plugin"
    }
}

pub(super) fn workbuddy_headers(
    token: &StoredToken,
    domain: &str,
    backend: &str,
) -> Vec<(String, String)> {
    let intl = domain.ends_with(".workbuddy.ai") || domain.ends_with(".codebuddy.ai");
    let mut headers = vec![
        ("Accept".to_string(), "application/json".to_string()),
        (
            "Authorization".to_string(),
            format!("Bearer {}", token.access_token.trim()),
        ),
        ("x-domain".to_string(), domain.to_string()),
        ("x-product".to_string(), "SaaS".to_string()),
        ("x-ide-name".to_string(), "CodeBuddyIDE".to_string()),
        ("x-requested-with".to_string(), "XMLHttpRequest".to_string()),
        ("user-agent".to_string(), WORKBUDDY_UA.to_string()),
    ];
    if !token.account_id.trim().is_empty() {
        headers.push(("x-user-id".to_string(), token.account_id.clone()));
    }
    if intl {
        headers.push(("origin".to_string(), backend.to_string()));
        headers.push(("referer".to_string(), format!("{backend}/")));
    }
    headers
}

/// The static identity headers a WorkBuddy chat request needs. The bearer
/// token is supplied separately by `token_source`.
pub(crate) fn workbuddy_chat_headers(region: &str) -> Vec<(String, String)> {
    let intl = region.trim().eq_ignore_ascii_case("intl");
    let domain = if intl {
        WORKBUDDY_INTL_DOMAIN
    } else {
        WORKBUDDY_CN_DOMAIN
    };
    let backend = workbuddy_backend_for_domain(domain);
    let mut headers = vec![
        ("x-domain".to_string(), domain.to_string()),
        ("x-product".to_string(), "SaaS".to_string()),
        ("x-ide-name".to_string(), "CodeBuddyIDE".to_string()),
        ("x-requested-with".to_string(), "XMLHttpRequest".to_string()),
        ("user-agent".to_string(), WORKBUDDY_UA.to_string()),
    ];
    if intl {
        headers.push(("origin".to_string(), backend.clone()));
        headers.push(("referer".to_string(), format!("{backend}/")));
        // The international gateway answers 11128 without this group. The
        // values are identifiers, not credentials; a client build gets one
        // stable set.
        headers.extend([
            ("x-conversation-id".to_string(), random_uuid()),
            ("x-conversation-request-id".to_string(), random_uuid()),
            ("x-conversation-message-id".to_string(), random_uuid()),
            ("x-request-id".to_string(), random_uuid()),
            ("acp-connection-id".to_string(), random_uuid()),
        ]);
    }
    headers
}

pub(super) fn random_uuid() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes[..16].copy_from_slice(&now.to_le_bytes()[..16]);
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

pub(super) fn workbuddy_login_headers(domain: &str, backend: &str) -> Vec<(String, String)> {
    let intl = domain.ends_with(".workbuddy.ai") || domain.ends_with(".codebuddy.ai");
    let mut headers = vec![
        ("Accept".to_string(), "application/json".to_string()),
        ("x-domain".to_string(), domain.to_string()),
        ("x-product".to_string(), "SaaS".to_string()),
        ("x-ide-name".to_string(), "CodeBuddyIDE".to_string()),
        ("x-requested-with".to_string(), "XMLHttpRequest".to_string()),
        ("user-agent".to_string(), WORKBUDDY_UA.to_string()),
    ];
    if intl {
        headers.push(("origin".to_string(), backend.to_string()));
        headers.push(("referer".to_string(), format!("{backend}/")));
    }
    headers
}

pub(super) fn workbuddy_expiry(value: &serde_json::Value) -> i64 {
    let raw = value
        .get("expiresAt")
        .or_else(|| value.get("expires_at"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if raw > 0 {
        // The browser response carries milliseconds; tolerate seconds too.
        return if raw > 10_000_000_000 {
            raw / 1000
        } else {
            raw
        };
    }
    let seconds = value
        .get("expiresIn")
        .or_else(|| value.get("expires_in"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if seconds > 0 {
        unix_now() + seconds
    } else {
        0
    }
}

pub(super) fn string_field<'a>(value: &'a serde_json::Value, names: &[&str]) -> &'a str {
    for name in names {
        if let Some(text) = value.get(*name).and_then(|v| v.as_str()) {
            if !text.trim().is_empty() {
                return text.trim();
            }
        }
    }
    ""
}

pub(super) fn glm_headers(poll_token: &str) -> Vec<(String, String)> {
    let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
    if !poll_token.trim().is_empty() {
        headers.push((
            "Authorization".to_string(),
            format!("Bearer {}", poll_token.trim()),
        ));
    }
    headers
}

pub(super) fn glm_auth_headers(authorization: &str) -> Vec<(String, String)> {
    vec![
        ("Authorization".to_string(), authorization.to_string()),
        ("Accept".to_string(), "application/json".to_string()),
    ]
}

/// ZCode wraps successful bodies in `{code,msg,data}` but some deployments put
/// the fields at the top level. Prefer `data` when it is an object.
pub(super) fn glm_body(root: &serde_json::Value) -> Option<&serde_json::Value> {
    root.get("data")
        .filter(|value| value.is_object())
        .or(Some(root))
}

pub(super) fn glm_display_name(value: &serde_json::Value) -> &str {
    string_field(
        value,
        &["name", "organizationName", "projectName", "displayName"],
    )
}

/// ZCode's business plane reports some auth failures as HTTP 200 with
/// `code: 401` (or `success: false`). Treat any non-zero code as an error.
pub(super) fn glm_business_error(root: &serde_json::Value) -> Option<String> {
    let code = match root.get("code") {
        Some(serde_json::Value::Number(n)) => n.as_i64(),
        Some(serde_json::Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    };
    if matches!(code, Some(0) | Some(200)) || code.is_none() {
        return None;
    }
    let message = string_field(root, &["msg", "message"]);
    Some(format!(
        "code {} {}",
        code.expect("checked non-zero"),
        message
    ))
}

/// Parse the WorkBuddy browser-login or refresh payload. Both wrap the auth
/// block under `data`; older builds put it at the top level.
pub(super) fn parse_workbuddy_credential(
    text: &str,
    fallback_backend: &str,
    fallback_domain: &str,
) -> std::result::Result<StoredToken, String> {
    let root: serde_json::Value = serde_json::from_str(text)
        .map_err(|_| format!("WorkBuddy returned non-JSON: {}", clip(text)))?;
    let code = root.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
    if code != 0 {
        let message = root
            .get("msg")
            .and_then(|v| v.as_str())
            .unwrap_or("no detail");
        return Err(format!(
            "WorkBuddy rejected the token request ({code}): {message}"
        ));
    }
    let data = root.get("data").unwrap_or(&root);
    let auth = data.get("auth").unwrap_or(data);
    let access_token = string_field(auth, &["accessToken", "access_token", "token"]);
    let access_token = if access_token.is_empty() {
        string_field(data, &["accessToken", "access_token", "token"])
    } else {
        access_token
    };
    if access_token.is_empty() {
        return Err("WorkBuddy response has no access token".to_string());
    }
    let refresh_token = string_field(auth, &["refreshToken", "refresh_token"]);
    let refresh_token = if refresh_token.is_empty() {
        string_field(data, &["refreshToken", "refresh_token"])
    } else {
        refresh_token
    };
    let domain = string_field(auth, &["domain"]);
    let domain = if domain.is_empty() {
        let from_data = string_field(data, &["domain"]);
        if from_data.is_empty() {
            fallback_domain
        } else {
            from_data
        }
    } else {
        domain
    };
    let backend = if domain == fallback_domain {
        fallback_backend.trim_end_matches('/').to_string()
    } else {
        workbuddy_backend_for_domain(domain)
    };
    let account = data
        .get("account")
        .or_else(|| auth.get("account"))
        .or_else(|| data.get("user"))
        .or_else(|| auth.get("user"));
    let account_id = account
        .map(|value| string_field(value, &["uid", "uin"]))
        .unwrap_or("");
    let account_id = if account_id.is_empty() {
        string_field(data, &["uid", "uin"])
    } else {
        account_id
    };
    Ok(StoredToken {
        access_token: access_token.to_string(),
        refresh_token: refresh_token.to_string(),
        expires_at: workbuddy_expiry(auth).max(workbuddy_expiry(data)),
        token_type: "Bearer".to_string(),
        preset: "workbuddy".to_string(),
        account_id: account_id.to_string(),
        base_url: format!("{}/v2", backend.trim_end_matches('/')),
        domain: domain.to_string(),
        backend,
        ..StoredToken::default()
    })
}

pub(super) fn encode_query(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub(crate) fn open_browser(url: &str) -> std::result::Result<(), String> {
    #[cfg(windows)]
    let status = {
        // `cmd /C` parses `&` as a command separator even when it is part of a
        // URL, so the URL must arrive quoted.
        let quoted = format!("\"{url}\"");
        std::process::Command::new("cmd")
            .args(["/C", "start", "", quoted.as_str()])
            .status()
    };
    #[cfg(target_os = "macos")]
    let status = std::process::Command::new("open").arg(url).status();
    #[cfg(all(unix, not(target_os = "macos")))]
    let status = std::process::Command::new("xdg-open").arg(url).status();
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("browser opener exited {status}")),
        Err(err) => Err(format!("start browser: {err}")),
    }
}

pub(crate) fn random_token(bytes: usize) -> std::result::Result<String, String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|err| format!("random: {err}"))?;
    Ok(base64url(&buf))
}

/// Lowercase hex. ZCode's poll token is validated as 64 hex characters; a
/// 43-character base64url value is rejected as `invalid_flow`.
pub(super) fn random_hex(bytes: usize) -> std::result::Result<String, String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|err| format!("random: {err}"))?;
    let mut out = String::with_capacity(bytes * 2);
    for byte in buf {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

pub(crate) fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        out.push(char::from(ALPHABET[usize::from(a >> 2)]));
        out.push(char::from(
            ALPHABET[usize::from(((a & 0x03) << 4) | (b >> 4))],
        ));
        if chunk.len() > 1 {
            out.push(char::from(
                ALPHABET[usize::from(((b & 0x0f) << 2) | (c >> 6))],
            ));
        }
        if chunk.len() > 2 {
            out.push(char::from(ALPHABET[usize::from(c & 0x3f)]));
        }
    }
    out
}

/// Decode the unpadded base64url payload of a JWT.
pub(crate) fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => u32::from(byte - b'A'),
            b'a'..=b'z' => u32::from(byte - b'a') + 26,
            b'0'..=b'9' => u32::from(byte - b'0') + 52,
            b'-' => 62,
            b'_' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// OpenAI Codex puts the ChatGPT account id in an id/access-token claim rather
/// than in the token response body.
pub(super) fn jwt_chatgpt_account(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64url_decode(payload)?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value
        .get(CHATGPT_AUTH_CLAIM)?
        .get("chatgpt_account_id")?
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

pub(crate) fn form_encode(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(key, value)| format!("{}={}", url_encode(key), url_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

pub(crate) fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub(crate) fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_digit(bytes[i + 1]), hex_digit(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(super) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub(super) fn format_unix(secs: i64) -> String {
    let (year, month, day, hour, minute, second) = crate::civil_from_epoch(secs);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

pub(super) fn clip(text: &str) -> String {
    let one_line = text.replace(['\r', '\n'], " ");
    let mut out: String = one_line.chars().take(300).collect();
    if one_line.chars().count() > 300 {
        out.push('…');
    }
    out
}

#[cfg(unix)]
pub(crate) fn restrict_permissions(path: &Path) -> std::result::Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .map_err(|err| format!("chmod {}: {err}", path.display()))
}

#[cfg(not(unix))]
pub(crate) fn restrict_permissions(_path: &Path) -> std::result::Result<(), String> {
    Ok(())
}

/// Encrypt token bytes with the current Windows user's DPAPI key. On other
/// platforms the bytes are stored as-is and protected by file mode 0600.
#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn protect(data: &[u8], _path: &Path) -> std::result::Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: both blobs point at live buffers for the duration of the call;
    // DPAPI allocates `output.pbData` and we copy it before LocalFree.
    let ok = unsafe {
        CryptProtectData(
            &input,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(format!(
            "DPAPI CryptProtectData failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let mut sealed = DPAPI_MAGIC.to_vec();
    // SAFETY: DPAPI returned a buffer of `cbData` bytes.
    sealed.extend_from_slice(unsafe {
        std::slice::from_raw_parts(output.pbData, output.cbData as usize)
    });
    unsafe {
        LocalFree(output.pbData as *mut core::ffi::c_void);
    }
    Ok(sealed)
}

#[cfg(not(windows))]
pub(crate) fn protect(data: &[u8], _path: &Path) -> std::result::Result<Vec<u8>, String> {
    Ok(data.to_vec())
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn unprotect(data: &[u8], path: &Path) -> std::result::Result<Vec<u8>, String> {
    if !data.starts_with(DPAPI_MAGIC) {
        // Pre-DPAPI files are plain JSON; keep reading them.
        return Ok(data.to_vec());
    }
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    let sealed = &data[DPAPI_MAGIC.len()..];
    let input = CRYPT_INTEGER_BLOB {
        cbData: sealed.len() as u32,
        pbData: sealed.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: same contract as CryptProtectData above.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(format!(
            "cannot decrypt {} with this Windows account: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: DPAPI returned a buffer of `cbData` bytes.
    let plain =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec();
    unsafe {
        LocalFree(output.pbData as *mut core::ffi::c_void);
    }
    Ok(plain)
}

#[cfg(not(windows))]
pub(crate) fn unprotect(data: &[u8], path: &Path) -> std::result::Result<Vec<u8>, String> {
    if data.starts_with(DPAPI_MAGIC) {
        return Err(format!(
            "{} is DPAPI-encrypted and can only be read by the Windows account that wrote it",
            path.display()
        ));
    }
    Ok(data.to_vec())
}

pub(crate) fn wait_for_code(
    listener: &TcpListener,
    path: &str,
    expected_state: &str,
) -> std::result::Result<String, String> {
    let deadline = Instant::now() + CALLBACK_TIMEOUT;
    while Instant::now() < deadline {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let request = read_http_head(&mut stream);
                let first = request.lines().next().unwrap_or("");
                let target = first.split_whitespace().nth(1).unwrap_or("");
                let (got_path, query) = target.split_once('?').unwrap_or((target, ""));
                if got_path != path {
                    respond(&mut stream, 404, "Not found");
                    continue;
                }
                let mut code = None;
                let mut state = None;
                let mut error = None;
                for pair in query.split('&') {
                    let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                    match key {
                        "code" => code = Some(percent_decode(value)),
                        "state" => state = Some(percent_decode(value)),
                        "error" => error = Some(percent_decode(value)),
                        _ => {}
                    }
                }
                if error.is_some() {
                    respond(&mut stream, 400, "Authorization was denied.");
                    return Err(format!(
                        "authorization denied: {}",
                        error.unwrap_or_default()
                    ));
                }
                if !expected_state.is_empty() && state.as_deref() != Some(expected_state) {
                    respond(&mut stream, 400, "State mismatch.");
                    return Err("callback state did not match; refusing the code".to_string());
                }
                let Some(code) = code.filter(|c| !c.is_empty()) else {
                    respond(&mut stream, 400, "No code in callback.");
                    continue;
                };
                respond(&mut stream, 200, "You can close this window.");
                return Ok(code);
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(err) => return Err(format!("accept callback: {err}")),
        }
    }
    Err("timed out waiting for the browser callback".to_string())
}

pub(crate) fn read_http_head(stream: &mut TcpStream) -> String {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut bytes = Vec::new();
    let mut buf = [0u8; 1024];
    while bytes.len() < 16 * 1024 {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                bytes.extend_from_slice(&buf[..n]);
                if bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

pub(crate) fn respond(stream: &mut TcpStream, status: u16, message: &str) {
    let body = format!("<!doctype html><meta charset=\"utf-8\"><p>{message}</p>");
    let reason = if status == 200 { "OK" } else { "Bad Request" };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}
