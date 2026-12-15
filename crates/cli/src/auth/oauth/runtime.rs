//! Token storage, the resolved `Runtime`, and lazy token refresh.

use super::*;

/// The on-disk token. `expiresAt` is Unix seconds; zero means the provider did
/// not say, so the token is used until the provider rejects it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StoredToken {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: i64,
    pub token_type: String,
    pub scope: String,
    /// Which subscription preset issued this token. Empty for a custom client.
    pub preset: String,
    /// OpenAI's `chatgpt_account_id` claim, used as a request header.
    pub account_id: String,
    /// The OAuth client id that issued the token. OpenAI's ChatGPT dynamic
    /// registration returns a per-login client id, so it must travel with the
    /// refresh token.
    pub client_id: String,
    /// Provider-specific API base carried by the token. GitHub Copilot's
    /// short-lived token names the account's API host in `proxy-ep`; an empty
    /// value means the provider default.
    #[serde(default)]
    pub base_url: String,
    /// WorkBuddy's auth domain (for example `www.codebuddy.cn`). Empty for
    /// every other preset.
    #[serde(default)]
    pub domain: String,
    /// WorkBuddy's deployment root (for example `https://copilot.tencent.com`).
    /// `base_url` is this root plus the `/v2` chat prefix.
    #[serde(default)]
    pub backend: String,
}

/// Resolve the writable token path and the optional legacy fallback.
///
/// A built-in line gets its own file under `<dataDir>/oauth/`; a custom OAuth
/// client keeps the historical `<dataDir>/oauth.json` because it has no stable
/// line id. An explicit `oauth.tokenFile` is an exact single-file override and
/// deliberately disables the per-line fallback.
pub(super) fn token_paths(cfg: &Config, oauth: &OAuthConfig) -> (PathBuf, Option<PathBuf>) {
    let data_dir = Path::new(&cfg.data_dir);
    let explicit = oauth.token_file.trim();
    if !explicit.is_empty() {
        let named = PathBuf::from(explicit);
        let path = if named.is_absolute() {
            named
        } else {
            data_dir.join(named)
        };
        return (path, None);
    }
    if let Some(line) = haijiawe_config::subscription::find(&oauth.preset_name()) {
        let account = oauth.account.trim();
        let file = if account.is_empty() {
            format!("{}.json", line.id)
        } else {
            format!("{}.{}.json", line.id, account)
        };
        let own = data_dir.join("oauth").join(file);
        let legacy = if account.is_empty() {
            Some(data_dir.join("oauth.json"))
        } else {
            None
        };
        return (own, legacy);
    }
    // A custom platform is operator data, not a compiled catalog entry, but its
    // id is just as stable. It gets its own file for the same reason a built-in
    // line does: two platforms must never overwrite each other's key.
    let preset = oauth.preset_name();
    if cfg.custom_provider(&preset).is_some() {
        let account = oauth.account.trim();
        let file = if account.is_empty() {
            format!("{preset}.json")
        } else {
            format!("{preset}.{account}.json")
        };
        let own = data_dir.join("oauth").join(file);
        let legacy = if account.is_empty() {
            Some(data_dir.join("oauth.json"))
        } else {
            None
        };
        return (own, legacy);
    }
    (data_dir.join("oauth.json"), None)
}

/// A resolved OAuth client: config plus where its token lives.
#[derive(Clone)]
pub struct Runtime {
    pub(super) config: OAuthConfig,
    /// The file this runtime writes. For a built-in line this is
    /// `<dataDir>/oauth/<canonical-line>.json`; `oauth.tokenFile` overrides it.
    pub(super) token_file: PathBuf,
    /// The pre-multi-line `<dataDir>/oauth.json`. It is a read-only fallback
    /// for the same preset, never a second writable location.
    pub(super) legacy_file: Option<PathBuf>,
    pub(super) ca_file: Option<PathBuf>,
    /// Serializes refresh inside this process. `haijiawe web` serves one thread per
    /// connection, and a rotating provider rejects two refreshes with the same
    /// old refresh token. The lock is per `Runtime`, and every clone shares it.
    pub(super) refresh_lock: Arc<Mutex<()>>,
}

impl Runtime {
    /// `None` when OAuth is not configured, so callers keep API-key behaviour.
    pub fn from_config(cfg: &Config) -> Option<Self> {
        if !cfg.oauth.is_configured() {
            return None;
        }
        let oauth = cfg.oauth.resolved();
        let (token_file, legacy_file) = token_paths(cfg, &oauth);
        Some(Self {
            config: oauth,
            token_file,
            legacy_file,
            ca_file: cfg.ca_file.as_deref().map(PathBuf::from),
            refresh_lock: Arc::new(Mutex::new(())),
        })
    }

    pub fn preset(&self) -> String {
        self.config.preset_name()
    }

    /// The account name inside the configured line; empty is the default.
    pub fn account(&self) -> &str {
        self.config.account.trim()
    }

    /// The catalog entry this runtime was configured from.
    pub fn line(&self) -> Option<&'static haijiawe_config::subscription::SubscriptionLine> {
        haijiawe_config::subscription::find(&self.preset())
    }

    /// The token file an operator should see: the line's own file, or the
    /// matching legacy file while the line has not been written since the
    /// migration. A foreign legacy file is never reported as this line's.
    pub fn token_file(&self) -> &Path {
        if self.token_file.exists() {
            return &self.token_file;
        }
        if let Some(legacy) = &self.legacy_file {
            if let Ok(Some(token)) = self.read_token_file(legacy) {
                if self.token_matches_preset(&token) {
                    return legacy;
                }
            }
        }
        &self.token_file
    }

    /// The access token for one request, refreshing first when it is about to
    /// expire. The token provider runs inside the LLM send path, so a failure
    /// here becomes a provider error rather than a process abort.
    pub fn access_token(&self) -> std::result::Result<String, String> {
        // Re-check the file after taking the lock: another thread may have
        // refreshed while this one was waiting.
        let _guard = self
            .refresh_lock
            .lock()
            .map_err(|_| "oauth token lock poisoned".to_string())?;
        // The process mutex makes this cheap; the file lock makes it correct
        // across `haijiawe web`, `haijiawe chat`, and any other process sharing the
        // same data directory.
        let _file_lock = self.lock_token()?;
        let mut token = self.load_token()?;
        let now = unix_now();
        if token.access_token.is_empty() {
            return Err(format!(
                "not logged in; run `haijiawe auth login` (token file {})",
                self.token_file().display()
            ));
        }
        // The file is the last word on which line a credential belongs to.
        // Config can be edited by another process between a switch's check and
        // its rename; refusing here means that race cannot send one line's
        // bearer to another line's host.
        let token_preset = token.preset.trim();
        if haijiawe_config::subscription::canonical_alias(&token_preset.to_ascii_lowercase())
            != haijiawe_config::subscription::canonical_alias(&self.preset().to_ascii_lowercase())
        {
            return Err(format!(
                "the token in {} belongs to {:?}, not {:?}; log in or write a key for this line",
                self.token_file().display(),
                token_preset,
                self.preset()
            ));
        }
        if token.expires_at > 0 && token.expires_at <= now + 60 {
            if token.refresh_token.is_empty() {
                return Err(
                    "access token expired and no refresh token was stored; run `haijiawe auth login`"
                        .to_string(),
                );
            }
            token = self.refresh(&token.refresh_token, &token)?;
            self.write_token(&token)?;
        }
        Ok(token.access_token)
    }

    /// The API base the stored access token belongs to. Copilot's token names
    /// an account-specific host; every other preset uses the operator's
    /// `baseUrl` and never calls this.
    pub fn base_url(&self) -> std::result::Result<String, String> {
        let token = self.load_token()?;
        if !token.base_url.trim().is_empty() {
            return Ok(token.base_url.trim().to_string());
        }
        if self.preset() == "github-copilot" {
            return Ok(COPILOT_FALLBACK_BASE.to_string());
        }
        if self.preset() == "workbuddy" {
            let backend = if token
                .domain
                .trim()
                .eq_ignore_ascii_case(WORKBUDDY_INTL_DOMAIN)
            {
                WORKBUDDY_INTL_BACKEND
            } else {
                WORKBUDDY_CN_BACKEND
            };
            return Ok(format!("{backend}/v2"));
        }
        Ok(String::new())
    }

    pub(super) fn load_token(&self) -> std::result::Result<StoredToken, String> {
        if let Some(token) = self.read_token_file(&self.token_file)? {
            return Ok(token);
        }
        if let Some(legacy) = &self.legacy_file {
            if let Some(token) = self.read_token_file(legacy)? {
                // The old single file may belong to another line. Only its
                // recorded preset can make it this runtime's credential; a
                // foreign token is ignored rather than reported as ours.
                if self.token_matches_preset(&token) {
                    return Ok(token);
                }
            }
        }
        Ok(StoredToken::default())
    }

    pub(super) fn read_token_file(
        &self,
        path: &Path,
    ) -> std::result::Result<Option<StoredToken>, String> {
        match fs::read(path) {
            Ok(bytes) => {
                let bytes = unprotect(&bytes, path)?;
                let token = serde_json::from_slice(&bytes)
                    .map_err(|err| format!("read {}: {err}", path.display()))?;
                Ok(Some(token))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("read {}: {err}", path.display())),
        }
    }

    pub(super) fn token_matches_preset(&self, token: &StoredToken) -> bool {
        let token_preset = token.preset.trim().to_ascii_lowercase();
        let wanted = self.preset();
        if token_preset.is_empty() {
            return wanted.is_empty();
        }
        haijiawe_config::subscription::canonical_alias(&token_preset)
            == haijiawe_config::subscription::canonical_alias(&wanted.to_ascii_lowercase())
    }

    /// Remove this line's writable file and the legacy file only when the
    /// legacy file records the same line. A legacy file belonging to another
    /// line is someone else's credential and is left alone.
    pub(super) fn remove_tokens(&self) -> std::result::Result<usize, String> {
        let _guard = self.lock_token()?;
        let mut removed = 0;
        match fs::remove_file(&self.token_file) {
            Ok(()) => removed += 1,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("remove {}: {err}", self.token_file.display())),
        }
        if let Some(legacy) = &self.legacy_file {
            match self.read_token_file(legacy) {
                Ok(Some(token)) if self.token_matches_preset(&token) => {
                    match fs::remove_file(legacy) {
                        Ok(()) => removed += 1,
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                        Err(err) => return Err(format!("remove {}: {err}", legacy.display())),
                    }
                }
                // A foreign or unreadable legacy file is not this line's to
                // delete. The operator can still remove it explicitly.
                Ok(_) | Err(_) => {}
            }
        }
        Ok(removed)
    }

    /// Take an OS file lock shared by every process using this token file.
    /// `std::fs::File::lock` is advisory and released when the handle drops,
    /// including when the process dies, so a crashed refresh cannot wedge the
    /// next one.
    pub(super) fn lock_token(&self) -> std::result::Result<File, String> {
        if let Some(parent) = self.token_file.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        let lock_path = self.token_file.with_extension("lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .map_err(|err| format!("open {}: {err}", lock_path.display()))?;
        let _ = restrict_permissions(&lock_path);
        file.lock()
            .map_err(|err| format!("lock {}: {err}", lock_path.display()))?;
        Ok(file)
    }

    pub(super) fn save_token(&self, token: &StoredToken) -> std::result::Result<(), String> {
        let _guard = self.lock_token()?;
        self.write_token(token)
    }

    pub(super) fn write_token(&self, token: &StoredToken) -> std::result::Result<(), String> {
        let text =
            serde_json::to_vec_pretty(token).map_err(|err| format!("encode token: {err}"))?;
        let payload = protect(&text, &self.token_file)?;
        let temp = self.token_file.with_extension(format!(
            "json.{}.{}.tmp",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // The file is private from its first byte, not only after chmod.
            options.mode(0o600);
        }
        let mut file = options
            .open(&temp)
            .map_err(|err| format!("create {}: {err}", temp.display()))?;
        // `create_new` refuses a pre-existing symlink, so the write cannot be
        // redirected outside the token directory by a planted temp file.
        restrict_permissions(&temp)?;
        if let Err(err) = file.write_all(&payload).and_then(|()| file.sync_all()) {
            let _ = fs::remove_file(&temp);
            return Err(format!("write {}: {err}", temp.display()));
        }
        drop(file);
        if let Err(err) = fs::rename(&temp, &self.token_file) {
            let _ = fs::remove_file(&temp);
            return Err(format!("rename {}: {err}", self.token_file.display()));
        }
        Ok(())
    }

    pub(super) fn refresh(
        &self,
        refresh_token: &str,
        old: &StoredToken,
    ) -> std::result::Result<StoredToken, String> {
        if self.preset() == "workbuddy" {
            return self.refresh_workbuddy(old);
        }
        if self.preset() == "openrouter" {
            return Err(
                "OpenRouter OAuth returns a permanent API key; there is nothing to refresh"
                    .to_string(),
            );
        }
        if self.preset() == "github-copilot" {
            return self.exchange_copilot_token(refresh_token, old);
        }
        if self.config.token_style() == "json" {
            let mut body = json!({
                "grant_type": "refresh_token",
                "refresh_token": refresh_token,
                "client_id": self.client_id(old),
            });
            if !self.config.client_secret.trim().is_empty() {
                body["client_secret"] = json!(self.config.client_secret.trim());
            }
            return self.exchange_json(body, refresh_token, old);
        }
        let mut fields = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", self.client_id(old)),
        ];
        if !self.config.client_secret.trim().is_empty() {
            fields.push(("client_secret", self.config.client_secret.trim()));
        }
        if !self.config.scope.trim().is_empty() {
            fields.push(("scope", self.config.scope.trim()));
        }
        if !self.config.audience.trim().is_empty() {
            fields.push(("audience", self.config.audience.trim()));
        }
        self.exchange_form(&fields, refresh_token, old)
    }

    pub(super) fn client_id<'a>(&'a self, old: &'a StoredToken) -> &'a str {
        if old.client_id.trim().is_empty() {
            self.config.client_id.trim()
        } else {
            old.client_id.trim()
        }
    }

    pub(super) fn http_client(&self) -> std::result::Result<haijiawe_net::Client, String> {
        haijiawe_net::Client::new(haijiawe_net::ClientOptions {
            timeout: TOKEN_TIMEOUT,
            ca_file: self.ca_file.clone(),
            ..haijiawe_net::ClientOptions::default()
        })
        .map_err(|err| err.to_string())
    }

    pub(super) fn get_with_headers(
        &self,
        url: &str,
        headers: &[(String, String)],
    ) -> std::result::Result<haijiawe_net::Response, String> {
        self.http_client()?
            .get_with_headers(url, headers)
            .map_err(|err| err.to_string())
    }

    pub(super) fn post_json_with_headers(
        &self,
        url: &str,
        body: &[u8],
        headers: &[(String, String)],
    ) -> std::result::Result<haijiawe_net::Response, String> {
        self.http_client()?
            .post_with_headers(url, "application/json", headers, body)
            .map_err(|err| err.to_string())
    }

    /// Refresh a WorkBuddy browser-authorized token. Its endpoint returns a
    /// whole new `auth` block, not an RFC 6749 token response.
    pub(super) fn refresh_workbuddy(
        &self,
        old: &StoredToken,
    ) -> std::result::Result<StoredToken, String> {
        if old.refresh_token.trim().is_empty() {
            return Err("workbuddy refresh token is empty; run `haijiawe auth login`".to_string());
        }
        let (backend, domain) = workbuddy_backend_and_domain(old);
        let url = format!("{backend}/v2/plugin/auth/token/refresh");
        let mut headers = workbuddy_headers(old, &domain, &backend);
        headers.push((
            "x-refresh-token".to_string(),
            old.refresh_token.trim().to_string(),
        ));
        headers.push((
            "x-auth-refresh-source".to_string(),
            workbuddy_refresh_source(&domain).to_string(),
        ));
        let response = self
            .post_json_with_headers(&url, b"{}", &headers)
            .map_err(|err| format!("workbuddy refresh: {err}"))?;
        let text = response.text();
        if !response.is_success() {
            return Err(format!(
                "workbuddy refresh HTTP {}: {}",
                response.status,
                clip(&text)
            ));
        }
        parse_workbuddy_credential(&text, &backend, &domain).map(|mut token| {
            // The refresh surface returns only a token block; keep the
            // identity and the previous refresh token when it omits them.
            if token.refresh_token.is_empty() {
                token.refresh_token = old.refresh_token.clone();
            }
            if token.account_id.is_empty() {
                token.account_id = old.account_id.clone();
            }
            if token.expires_at == 0 {
                token.expires_at = old.expires_at;
            }
            token
        })
    }

    /// Read the signed-in WorkBuddy account. A failure is not fatal: the token
    /// itself is usable, and the identity only labels the stored account.
    pub(super) fn workbuddy_account(&self, token: &StoredToken) -> Option<(String, String)> {
        let (backend, domain) = workbuddy_backend_and_domain(token);
        let headers = workbuddy_headers(token, &domain, &backend);
        let response = self
            .get_with_headers(&format!("{backend}/v2/plugin/account"), &headers)
            .ok()?;
        if !response.is_success() {
            return None;
        }
        let root: serde_json::Value = serde_json::from_str(&response.text()).ok()?;
        let data = root.get("data")?.as_object()?;
        let account = data
            .get("account")
            .and_then(|v| v.as_object())
            .unwrap_or(data);
        let uid = account
            .get("uid")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let nickname = account
            .get("nickname")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        Some((uid, nickname))
    }

    pub(super) fn exchange_form(
        &self,
        fields: &[(&str, &str)],
        old_refresh: &str,
        old: &StoredToken,
    ) -> std::result::Result<StoredToken, String> {
        let body = form_encode(fields);
        let response = self
            .post_form_raw(self.config.token_url.trim(), &body)
            .map_err(|err| format!("token endpoint: {err}"))?;
        self.token_from_json(&response.text(), old_refresh, old)
    }

    pub(super) fn exchange_json(
        &self,
        body: serde_json::Value,
        old_refresh: &str,
        old: &StoredToken,
    ) -> std::result::Result<StoredToken, String> {
        let bytes = serde_json::to_vec(&body).map_err(|err| format!("encode token body: {err}"))?;
        let response = self
            .post_json_raw(self.config.token_url.trim(), &bytes)
            .map_err(|err| format!("token endpoint: {err}"))?;
        self.token_from_json(&response.text(), old_refresh, old)
    }

    pub(super) fn post_form(
        &self,
        url: &str,
        body: &str,
    ) -> std::result::Result<haijiawe_net::Response, String> {
        let response = self.post_form_raw(url, body)?;
        if !response.is_success() {
            return Err(format!(
                "HTTP {}: {}",
                response.status,
                clip(&response.text())
            ));
        }
        Ok(response)
    }

    /// Like [`Runtime::post_form`] but a non-2xx body is returned to the caller.
    /// Device polling uses this: `authorization_pending` arrives as HTTP 400 and
    /// is a state, not a failure.
    pub(super) fn post_form_raw(
        &self,
        url: &str,
        body: &str,
    ) -> std::result::Result<haijiawe_net::Response, String> {
        self.post_raw(url, "application/x-www-form-urlencoded", body.as_bytes())
    }

    pub(super) fn post_json_raw(
        &self,
        url: &str,
        body: &[u8],
    ) -> std::result::Result<haijiawe_net::Response, String> {
        self.post_raw(url, "application/json", body)
    }

    pub(super) fn post_raw(
        &self,
        url: &str,
        content_type: &str,
        body: &[u8],
    ) -> std::result::Result<haijiawe_net::Response, String> {
        let client = haijiawe_net::Client::new(haijiawe_net::ClientOptions {
            timeout: TOKEN_TIMEOUT,
            ca_file: self.ca_file.clone(),
            ..haijiawe_net::ClientOptions::default()
        })
        .map_err(|err| err.to_string())?;
        client
            .post_with_headers(
                url,
                content_type,
                &[("Accept".to_string(), "application/json".to_string())],
                body,
            )
            .map_err(|err| err.to_string())
    }

    pub(super) fn device_start(&self) -> std::result::Result<DeviceStart, String> {
        let mut fields = vec![("client_id", self.config.client_id.trim())];
        if !self.config.scope.trim().is_empty() {
            fields.push(("scope", self.config.scope.trim()));
        }
        if !self.config.audience.trim().is_empty() {
            fields.push(("audience", self.config.audience.trim()));
        }
        if self.preset() == "xai" {
            // DSH's xAI client identifies itself this way; the device endpoint
            // accepts the extra parameter as an attribution hint.
            fields.push(("referrer", "pi"));
        }
        let pkce_verifier = if self.preset().starts_with("minimax-code") {
            // MiniMax Code's public device client requires PKCE: the challenge
            // rides on the device request, the verifier on every token poll.
            random_token(32)?
        } else {
            String::new()
        };
        let pkce_challenge = if pkce_verifier.is_empty() {
            String::new()
        } else {
            base64url(&haijiawe_core::sha256_bytes(pkce_verifier.as_bytes()))
        };
        if !pkce_challenge.is_empty() {
            fields.push(("code_challenge", pkce_challenge.as_str()));
            fields.push(("code_challenge_method", "S256"));
        }
        let body = form_encode(&fields);
        let response = self
            .post_form(self.config.device_authorization_url.trim(), &body)
            .map_err(|err| format!("device authorization: {err}"))?;
        let mut start: DeviceStart = serde_json::from_str(&response.text()).map_err(|_| {
            format!(
                "device authorization returned non-JSON: {}",
                clip(&response.text())
            )
        })?;
        start.pkce_verifier = pkce_verifier;
        Ok(start)
    }

    pub(super) fn poll_device(
        &self,
        start: &DeviceStart,
    ) -> std::result::Result<StoredToken, String> {
        let expires = if start.expires_in > 0 {
            start.expires_in
        } else {
            600
        };
        let deadline = Instant::now() + Duration::from_secs(expires as u64);
        let mut interval = start.interval.max(1) as u64;
        loop {
            if Instant::now() >= deadline {
                return Err("device authorization expired before it was approved".to_string());
            }
            std::thread::sleep(Duration::from_secs(interval));
            let mut fields = vec![
                ("grant_type", DEVICE_GRANT),
                ("device_code", start.device_code.as_str()),
                ("client_id", self.config.client_id.trim()),
            ];
            if !start.pkce_verifier.is_empty() {
                fields.push(("code_verifier", start.pkce_verifier.as_str()));
            }
            let body = form_encode(&fields);
            let response = self
                .post_form_raw(self.config.token_url.trim(), &body)
                .map_err(|err| format!("device token poll: {err}"))?;
            let text = response.text();
            let parsed: TokenResponse = serde_json::from_str(&text).unwrap_or_default();
            match parsed.error.as_deref() {
                Some("authorization_pending") => continue,
                Some("slow_down") => {
                    interval = interval.saturating_add(5);
                    continue;
                }
                Some("access_denied") => {
                    return Err("authorization was denied".to_string());
                }
                Some("expired_token") => {
                    return Err("device code expired".to_string());
                }
                Some(error) if !error.is_empty() => {
                    let detail = parsed.error_description.unwrap_or_default();
                    return Err(if detail.is_empty() {
                        error.to_string()
                    } else {
                        format!("{error}: {detail}")
                    });
                }
                _ => {}
            }
            if !response.is_success() {
                return Err(format!(
                    "token endpoint HTTP {}: {}",
                    response.status,
                    clip(&text)
                ));
            }
            return self.token_from_json(&text, "", &StoredToken::default());
        }
    }

    /// Exchange a GitHub access token for a short-lived Copilot token.
    ///
    /// The GitHub token stays in `refresh_token`: it is the long-lived
    /// credential, and a Copilot refresh is just this exchange again.
    pub(super) fn exchange_copilot_token(
        &self,
        github_token: &str,
        old: &StoredToken,
    ) -> std::result::Result<StoredToken, String> {
        let url = self.config.copilot_token_url.trim();
        if url.is_empty() {
            return Err("oauth.copilotTokenUrl is empty".to_string());
        }
        let client = haijiawe_net::Client::new(haijiawe_net::ClientOptions {
            timeout: TOKEN_TIMEOUT,
            ca_file: self.ca_file.clone(),
            ..haijiawe_net::ClientOptions::default()
        })
        .map_err(|err| err.to_string())?;
        let response = client
            .get_with_headers(url, &self.copilot_token_headers(github_token))
            .map_err(|err| format!("copilot token endpoint: {err}"))?;
        if !response.is_success() {
            return Err(format!(
                "copilot token endpoint HTTP {}: {}",
                response.status,
                clip(&response.text())
            ));
        }
        let text = response.text();
        let parsed: CopilotTokenResponse = serde_json::from_str(&text)
            .map_err(|_| format!("copilot token endpoint returned non-JSON: {}", clip(&text)))?;
        if parsed.token.trim().is_empty() {
            return Err("copilot token endpoint returned no token".to_string());
        }
        let expires_at = if parsed.expires_at > 0 {
            parsed.expires_at.saturating_sub(REFRESH_SKEW_SECS)
        } else {
            0
        };
        Ok(StoredToken {
            access_token: parsed.token,
            refresh_token: github_token.to_string(),
            expires_at,
            token_type: "Bearer".to_string(),
            scope: self.config.scope.clone(),
            preset: self.preset(),
            account_id: old.account_id.clone(),
            client_id: self.client_id(old).to_string(),
            base_url: copilot_base_from_token(&parsed.proxy_ep),
            domain: String::new(),
            backend: String::new(),
        })
    }

    pub(super) fn copilot_token_headers(&self, github_token: &str) -> Vec<(String, String)> {
        vec![
            ("Accept".to_string(), "application/json".to_string()),
            (
                "Authorization".to_string(),
                format!("Bearer {github_token}"),
            ),
            ("User-Agent".to_string(), COPILOT_UA.to_string()),
            ("Editor-Version".to_string(), COPILOT_EDITOR.to_string()),
            (
                "Editor-Plugin-Version".to_string(),
                COPILOT_PLUGIN.to_string(),
            ),
            (
                "Copilot-Integration-Id".to_string(),
                "vscode-chat".to_string(),
            ),
        ]
    }

    pub(super) fn token_from_json(
        &self,
        text: &str,
        old_refresh: &str,
        old: &StoredToken,
    ) -> std::result::Result<StoredToken, String> {
        let parsed: TokenResponse = serde_json::from_str(text)
            .map_err(|_| format!("token endpoint returned non-JSON: {}", clip(text)))?;
        if let Some(error) = parsed.error.as_deref().filter(|e| !e.is_empty()) {
            let detail = parsed.error_description.unwrap_or_default();
            return Err(if detail.is_empty() {
                error.to_string()
            } else {
                format!("{error}: {detail}")
            });
        }
        let access_token = parsed
            .access_token
            .filter(|t| !t.is_empty())
            .ok_or_else(|| "token endpoint returned no access_token".to_string())?;
        let expires_at = match parsed.expires_in {
            Some(seconds) if seconds > 0 => {
                unix_now().saturating_add(seconds.saturating_sub(REFRESH_SKEW_SECS))
            }
            _ => 0,
        };
        let account_id = parsed
            .account_id
            .filter(|id| !id.is_empty())
            .or_else(|| jwt_chatgpt_account(&access_token))
            .or_else(|| parsed.id_token.as_deref().and_then(jwt_chatgpt_account))
            .unwrap_or_else(|| old.account_id.clone());
        Ok(StoredToken {
            access_token,
            refresh_token: parsed
                .refresh_token
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| old_refresh.to_string()),
            expires_at,
            token_type: parsed.token_type.unwrap_or_else(|| "Bearer".to_string()),
            scope: parsed.scope.unwrap_or_else(|| self.config.scope.clone()),
            preset: self.preset(),
            account_id,
            client_id: self.client_id(old).to_string(),
            base_url: old.base_url.clone(),
            domain: String::new(),
            backend: String::new(),
        })
    }

    /// Start a ZCode CLI authorization flow. `provider` selects the deployment
    /// (`bigmodel` for the CN site, `zai` for the international one).
    pub(super) fn glm_init(
        &self,
        base: &str,
        region: &str,
    ) -> std::result::Result<GlmFlow, String> {
        let provider = if region == "intl" { "zai" } else { "bigmodel" };
        let poll_token = random_hex(32)?;
        let body = serde_json::to_vec(&json!({ "provider": provider }))
            .map_err(|err| format!("encode GLM init: {err}"))?;
        let url = format!("{}/oauth/cli/init", base.trim_end_matches('/'));
        let response = self
            .post_json_with_headers(&url, &body, &glm_headers(&poll_token))
            .map_err(|err| format!("GLM init: {err}"))?;
        let text = response.text();
        if !response.is_success() {
            return Err(format!(
                "GLM init HTTP {}: {}",
                response.status,
                clip(&text)
            ));
        }
        let root: serde_json::Value = serde_json::from_str(&text)
            .map_err(|_| format!("GLM init returned non-JSON: {}", clip(&text)))?;
        let data = glm_body(&root)
            .ok_or_else(|| format!("GLM init response has no flow fields: {}", clip(&text)))?;
        let mut flow = GlmFlow {
            flow_id: string_field(data, &["flow_id", "flowId"]).to_string(),
            authorize_url: string_field(data, &["authorize_url", "authorizeUrl"]).to_string(),
            expires_at: data.get("expires_at").and_then(|v| v.as_i64()).unwrap_or(0),
            poll_interval_sec: data
                .get("poll_interval_sec")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            poll_token,
        };
        if flow.flow_id.is_empty() || flow.authorize_url.is_empty() {
            return Err(format!(
                "GLM init response is missing flow_id or authorize_url: {}",
                clip(&text)
            ));
        }
        if flow.expires_at <= 0 {
            return Err("GLM init response has no positive expires_at".to_string());
        }
        if flow.poll_interval_sec <= 0 {
            flow.poll_interval_sec = 1;
        }
        Ok(flow)
    }

    /// Poll one ZCode flow. `None` means the browser has not approved it yet;
    /// `Some` carries the provider token block.
    pub(super) fn glm_poll(
        &self,
        base: &str,
        flow: &GlmFlow,
        region: &str,
    ) -> std::result::Result<Option<GlmAuth>, String> {
        let url = format!(
            "{}/oauth/cli/poll/{}",
            base.trim_end_matches('/'),
            flow.flow_id
        );
        let response = self
            .get_with_headers(&url, &glm_headers(&flow.poll_token))
            .map_err(|err| format!("GLM poll: {err}"))?;
        let text = response.text();
        if response.status >= 500 || response.status == 408 || response.status == 429 {
            return Ok(None);
        }
        if !response.is_success() {
            return Err(format!(
                "GLM poll HTTP {}: {}",
                response.status,
                clip(&text)
            ));
        }
        let root: serde_json::Value = serde_json::from_str(&text)
            .map_err(|_| format!("GLM poll returned non-JSON: {}", clip(&text)))?;
        if let Some(code) = root.get("code") {
            let success = match code {
                serde_json::Value::Number(n) => n.as_i64() == Some(0),
                serde_json::Value::String(s) => s.trim() == "0",
                _ => false,
            };
            if !success {
                let message = string_field(&root, &["msg", "message"]);
                return Err(format!("GLM poll rejected with code {} {}", code, message));
            }
        }
        let data = glm_body(&root)
            .ok_or_else(|| format!("GLM poll response has no body: {}", clip(&text)))?;
        match string_field(data, &["status"]) {
            "pending" => Ok(None),
            "ready" => {
                let key = if region == "intl" { "zai" } else { "bigmodel" };
                let provider = data
                    .get(key)
                    .ok_or_else(|| format!("GLM poll is ready but has no {key} block"))?;
                let access_token = string_field(provider, &["access_token", "accessToken"]);
                if access_token.is_empty() {
                    return Ok(None);
                }
                let user = data.get("user").unwrap_or(&serde_json::Value::Null);
                Ok(Some(GlmAuth {
                    access_token: access_token.to_string(),
                    user_id: string_field(user, &["user_id", "userId"]).to_string(),
                    email: string_field(user, &["email"]).to_string(),
                    name: string_field(user, &["name"]).to_string(),
                }))
            }
            other => Err(format!("GLM poll returned unknown status {other:?}")),
        }
    }

    /// Exchange a ZCode OAuth access token for a Coding Plan key
    /// (`{apiKeyId}.{secretKey}`). The CN business plane accepts the raw access
    /// token; the international one first exchanges it for a business JWT.
    pub(super) fn glm_exchange(
        &self,
        business: &str,
        region: &str,
        oauth_access: &str,
    ) -> std::result::Result<String, String> {
        let authorization = if region == "intl" {
            let url = format!("{}/api/auth/z/login", business.trim_end_matches('/'));
            let body = serde_json::to_vec(&json!({ "token": oauth_access }))
                .map_err(|err| format!("encode GLM business login: {err}"))?;
            let response = self
                .post_json_with_headers(&url, &body, &glm_headers(""))
                .map_err(|err| format!("GLM business login: {err}"))?;
            let text = response.text();
            if !response.is_success() {
                return Err(format!(
                    "GLM business login HTTP {}: {}",
                    response.status,
                    clip(&text)
                ));
            }
            let root: serde_json::Value = serde_json::from_str(&text)
                .map_err(|_| format!("GLM business login returned non-JSON: {}", clip(&text)))?;
            let data = glm_body(&root).unwrap_or(&root);
            let token = string_field(data, &["access_token", "accessToken"]);
            if token.is_empty() {
                return Err(format!(
                    "GLM business login returned no access_token: {}",
                    clip(&text)
                ));
            }
            format!("Bearer {token}")
        } else {
            oauth_access.to_string()
        };

        let customer_url = format!(
            "{}/api/biz/customer/getCustomerInfo",
            business.trim_end_matches('/')
        );
        let customer = self.glm_get_json(&customer_url, &authorization)?;
        let data = glm_body(&customer).unwrap_or(&customer);
        let orgs = data
            .get("organizations")
            .or_else(|| data.get("orgs"))
            .and_then(|v| v.as_array())
            .ok_or_else(|| "GLM customer info has no organizations list".to_string())?;
        if orgs.is_empty() {
            return Err("GLM account has no organization".to_string());
        }
        let org = orgs
            .iter()
            .find(|v| glm_display_name(v).contains("默认机构"))
            .unwrap_or(&orgs[0]);
        let org_id = string_field(org, &["organizationId", "id", "orgId"]);
        if org_id.is_empty() {
            return Err("GLM customer info has no organization id".to_string());
        }
        let projects = org
            .get("projects")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "GLM organization has no projects list".to_string())?;
        if projects.is_empty() {
            return Err("GLM organization has no project".to_string());
        }
        let project = projects
            .iter()
            .find(|v| glm_display_name(v).contains("默认项目"))
            .unwrap_or(&projects[0]);
        let project_id = string_field(project, &["projectId", "id"]);
        if project_id.is_empty() {
            return Err("GLM customer info has no project id".to_string());
        }
        let keys_url = format!(
            "{}/api/biz/v1/organization/{}/projects/{}/api_keys",
            business.trim_end_matches('/'),
            url_encode(org_id),
            url_encode(project_id)
        );
        let mut api_key_id = String::new();
        if let Ok(listed) = self.glm_get_json(&keys_url, &authorization) {
            let listed = glm_body(&listed).unwrap_or(&listed);
            let items = if let Some(items) = listed.as_array() {
                Some(items.as_slice())
            } else {
                listed
                    .get("apiKeys")
                    .or_else(|| listed.get("list"))
                    .and_then(|v| v.as_array())
                    .map(Vec::as_slice)
            };
            if let Some(items) = items {
                for item in items {
                    if string_field(item, &["name"]) == GLM_KEY_NAME {
                        api_key_id = string_field(item, &["apiKey", "apiKeyId", "id"]).to_string();
                        if !api_key_id.is_empty() {
                            break;
                        }
                    }
                }
            }
        }
        if api_key_id.is_empty() {
            let body = serde_json::to_vec(&json!({ "name": GLM_KEY_NAME }))
                .map_err(|err| format!("encode GLM key create: {err}"))?;
            let response = self
                .post_json_with_headers(&keys_url, &body, &glm_auth_headers(&authorization))
                .map_err(|err| format!("GLM key create: {err}"))?;
            let text = response.text();
            if !response.is_success() {
                return Err(format!(
                    "GLM key create HTTP {}: {}",
                    response.status,
                    clip(&text)
                ));
            }
            let root: serde_json::Value = serde_json::from_str(&text)
                .map_err(|_| format!("GLM key create returned non-JSON: {}", clip(&text)))?;
            let data = glm_body(&root).unwrap_or(&root);
            api_key_id = string_field(data, &["apiKey", "apiKeyId", "id"]).to_string();
            if api_key_id.is_empty() {
                return Err(format!(
                    "GLM key create returned no apiKey: {}",
                    clip(&text)
                ));
            }
        }
        let copy_url = format!(
            "{}/api/biz/v1/organization/{}/projects/{}/api_keys/copy/{}",
            business.trim_end_matches('/'),
            url_encode(org_id),
            url_encode(project_id),
            url_encode(&api_key_id)
        );
        let copied = self.glm_get_json(&copy_url, &authorization)?;
        let copied = glm_body(&copied).unwrap_or(&copied);
        let secret = string_field(copied, &["secretKey", "secret_key"]);
        if secret.is_empty() {
            return Err("GLM key copy returned no secretKey".to_string());
        }
        Ok(format!("{api_key_id}.{secret}"))
    }

    pub(super) fn glm_get_json(
        &self,
        url: &str,
        authorization: &str,
    ) -> std::result::Result<serde_json::Value, String> {
        let mut headers = glm_auth_headers(authorization);
        headers.push(("Accept".to_string(), "application/json".to_string()));
        let response = self
            .get_with_headers(url, &headers)
            .map_err(|err| format!("GLM GET {url}: {err}"))?;
        let text = response.text();
        if !response.is_success() {
            return Err(format!(
                "GLM GET {url} HTTP {}: {}",
                response.status,
                clip(&text)
            ));
        }
        let root: serde_json::Value = serde_json::from_str(&text)
            .map_err(|_| format!("GLM GET {url} returned non-JSON: {}", clip(&text)))?;
        if let Some(error) = glm_business_error(&root) {
            return Err(format!("GLM GET {url} rejected: {error}"));
        }
        Ok(root)
    }
}

/// A per-request token provider for `haijiawe_llm::Options`.
pub fn token_source(
    cfg: &Config,
) -> Option<Arc<dyn Fn() -> std::result::Result<String, String> + Send + Sync>> {
    let runtime = Runtime::from_config(cfg)?;
    Some(Arc::new(move || runtime.access_token()))
}

/// A per-request base URL provider for providers whose token names its host.
/// GitHub Copilot carries an account-specific API host and WorkBuddy carries
/// its deployment; every other preset has a stable `baseUrl` and gets `None`.
pub fn base_url_source(
    cfg: &Config,
) -> Option<Arc<dyn Fn() -> std::result::Result<String, String> + Send + Sync>> {
    let runtime = Runtime::from_config(cfg)?;
    if !matches!(runtime.preset().as_str(), "github-copilot" | "workbuddy") {
        return None;
    }
    Some(Arc::new(move || runtime.base_url()))
}
