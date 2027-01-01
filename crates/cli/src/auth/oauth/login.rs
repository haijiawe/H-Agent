//! `h-agent auth login`: the provider flows and their CLI dispatch.

use super::*;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct GlmFlow {
    pub(super) flow_id: String,
    pub(super) authorize_url: String,
    pub(super) expires_at: i64,
    pub(super) poll_interval_sec: i64,
    /// The bearer value this client sent at init. The poll endpoint requires the
    /// same value; it is not returned by the server.
    #[serde(skip)]
    pub(super) poll_token: String,
}

#[derive(Debug, Default)]
pub(super) struct GlmAuth {
    pub(super) access_token: String,
    pub(super) user_id: String,
    pub(super) email: String,
    pub(super) name: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct DeviceStart {
    pub(super) device_code: String,
    pub(super) user_code: String,
    pub(super) verification_uri: String,
    pub(super) verification_uri_complete: String,
    pub(super) interval: i64,
    pub(super) expires_in: i64,
    /// PKCE verifier this client generated before the device request. It is not
    /// part of the server's response, so it is skipped when deserialising.
    #[serde(skip)]
    pub(super) pkce_verifier: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub(super) struct TokenResponse {
    pub(super) access_token: Option<String>,
    pub(super) refresh_token: Option<String>,
    pub(super) id_token: Option<String>,
    pub(super) account_id: Option<String>,
    pub(super) expires_in: Option<i64>,
    pub(super) token_type: Option<String>,
    pub(super) scope: Option<String>,
    pub(super) error: Option<String>,
    pub(super) error_description: Option<String>,
}

/// GitHub Copilot's second-stage token response. It is deliberately not the
/// generic [`TokenResponse`]: the access token is named `token`, and expiry is
/// an absolute Unix second rather than a duration.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct CopilotTokenResponse {
    pub(super) token: String,
    pub(super) expires_at: i64,
    #[serde(rename = "proxy-ep")]
    pub(super) proxy_ep: String,
}

pub(super) fn copilot_base_from_token(proxy_ep: &str) -> String {
    let value = proxy_ep.trim().trim_end_matches('/');
    if value.is_empty() {
        return COPILOT_FALLBACK_BASE.to_string();
    }
    if let Some(rest) = value.strip_prefix("proxy.") {
        return format!("https://api.{rest}");
    }
    if value.starts_with("https://") || value.starts_with("http://") {
        return value.to_string();
    }
    format!("https://api.{value}")
}

/// `h-agent auth <login|status|logout>`.
pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let Some(command) = args.first().map(String::as_str) else {
        let _ = stderr.write_all(
            b"h-agent auth: want login, status, logout or browser\n\
              usage: h-agent auth login [--device|--code] [--no-browser] [--manual-code] [--account <name>]\n\
              \x20      h-agent auth status [--account <name>]\n\
              \x20      h-agent auth logout [--account <name>]\n\
              \x20      h-agent auth browser <login|list|logout> [flags]\n\
              For API-key lines set H_AGENT_API_KEY before login (run `h-agent auth status` to see the line).\n",
        );
        return EXIT_USAGE;
    };
    let mut cfg = match load_config() {
        Ok(cfg) => cfg,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent auth: {message}");
            return EXIT_FAILURE;
        }
    };
    if matches!(command, "login" | "status" | "logout") {
        match requested_account(&args[1..]) {
            Ok(Some(account)) => {
                cfg.oauth.account = account;
                if let Err(err) = cfg.validate() {
                    let _ = writeln!(stderr, "h-agent auth: {err}");
                    return EXIT_FAILURE;
                }
            }
            Ok(None) => {}
            Err(message) => {
                let _ = writeln!(stderr, "h-agent auth: {message}");
                return EXIT_USAGE;
            }
        }
    }
    let Some(runtime) = Runtime::from_config(&cfg) else {
        let _ = writeln!(
            stderr,
            "h-agent auth: oauth is not configured; set oauth.preset to a customProviders id or fill oauth.clientId/oauth.tokenUrl/oauth.authorizeUrl in config.json"
        );
        return EXIT_FAILURE;
    };
    match command {
        "login" => login(&runtime, &args[1..], stdout, stderr),
        "status" => status(&runtime, stdout, stderr),
        "logout" => logout(&runtime, stdout, stderr),
        "-h" | "--help" | "help" => {
            let _ = stdout.write_all(
                b"usage: h-agent auth login [--device|--code] [--no-browser] [--manual-code] [--account <name>]\n\
                  \x20      h-agent auth status [--account <name>]\n\
                  \x20      h-agent auth logout [--account <name>]\n\
                  \x20      h-agent auth browser <login|list|logout> [flags]\n",
            );
            EXIT_OK
        }
        other => {
            let _ = writeln!(stderr, "h-agent auth: unknown command {other:?}");
            EXIT_USAGE
        }
    }
}

/// Pull `--account <name>` out of a command tail. Empty is the default account;
/// an empty flag value is a usage error rather than a silent default.
pub(super) fn requested_account(args: &[String]) -> std::result::Result<Option<String>, String> {
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--account" {
            let value = args
                .get(index + 1)
                .ok_or_else(|| "--account needs a name".to_string())?;
            let value = value.trim();
            if value.is_empty() {
                return Err("--account needs a non-empty name".to_string());
            }
            return Ok(Some(value.to_string()));
        }
        index += 1;
    }
    Ok(None)
}

pub(super) fn load_config() -> std::result::Result<Config, String> {
    let path = h_agent_config::default_path().map_err(|err| err.to_string())?;
    let cfg = Config::load(&path).map_err(|err| err.to_string())?;
    cfg.validate().map_err(|err| err.to_string())?;
    Ok(cfg)
}

pub(super) fn login(
    runtime: &Runtime,
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        let _ = stdout.write_all(
            b"usage: h-agent auth login [--device|--code] [--no-browser] [--manual-code]\n\
              \n\
              --device       use RFC 8628 device authorization\n\
              --code         use loopback authorization code + PKCE\n\
              --no-browser   print the URL instead of opening a browser\n\
              --manual-code  paste the provider's code#state instead of binding a loopback port\n\
              \n\
              For API-key lines set H_AGENT_API_KEY before login.\n\
              WorkBuddy uses its own browser state/poll flow; the flags above do not apply.\n",
        );
        return EXIT_OK;
    }
    let force_device = args.iter().any(|a| a == "--device");
    let force_code = args.iter().any(|a| a == "--code");
    let manual_code = args.iter().any(|a| a == "--manual-code");
    let glm_login = runtime.line().is_some_and(|line| {
        line.id.starts_with("glm-coding-plan")
            && line.auth == h_agent_config::subscription::AuthKind::OAuth
    });
    if (runtime.preset() == "workbuddy" || glm_login) && (force_device || force_code || manual_code)
    {
        let _ = writeln!(
            stderr,
            "h-agent auth: this subscription uses its own browser flow; --device, --code and --manual-code do not apply"
        );
        return EXIT_USAGE;
    }
    if runtime
        .line()
        .is_some_and(h_agent_config::subscription::SubscriptionLine::is_api_key)
    {
        return match login_api_key(runtime, stdout) {
            Ok(token) => save_login(runtime, token, stdout, stderr),
            Err(message) => {
                let _ = writeln!(stderr, "h-agent auth: {message}");
                EXIT_FAILURE
            }
        };
    }
    if force_device && force_code {
        let _ = writeln!(stderr, "h-agent auth: choose --device or --code, not both");
        return EXIT_USAGE;
    }
    if manual_code && force_device {
        let _ = writeln!(
            stderr,
            "h-agent auth: --manual-code is an authorization-code flow; it cannot be combined with --device"
        );
        return EXIT_USAGE;
    }
    let open = !args.iter().any(|a| a == "--no-browser");
    if runtime.preset() == "github-copilot" && (force_code || manual_code) {
        let _ = writeln!(
            stderr,
            "h-agent auth: github-copilot uses GitHub device authorization; use --device"
        );
        return EXIT_USAGE;
    }
    match login_flow(runtime, force_device, force_code, manual_code, open, stdout) {
        Ok(token) => save_login(runtime, token, stdout, stderr),
        Err(message) => {
            let _ = writeln!(stderr, "h-agent auth: {message}");
            EXIT_FAILURE
        }
    }
}

/// Run the interactive half of `h-agent auth login` for a web-created runtime.
/// The caller watches the lines this writes for `open:` and `code:`; the token
/// is returned but not stored, so a failed config write can be reported before
/// the old token is replaced.
pub fn login_oauth(
    cfg: &Config,
    stdout: &mut dyn Write,
) -> std::result::Result<StoredToken, String> {
    let runtime = Runtime::from_config(cfg)
        .ok_or_else(|| "oauth is not configured for this line".to_string())?;
    if runtime
        .line()
        .is_some_and(h_agent_config::subscription::SubscriptionLine::is_api_key)
    {
        return Err("this line takes an API key, not a browser login".to_string());
    }
    login_flow(&runtime, false, false, false, false, stdout)
}

/// Store a token returned by [`login_oauth`]. The target config must already
/// name the preset whose token file should be written.
pub fn save_token_for(cfg: &Config, token: &StoredToken) -> std::result::Result<(), String> {
    let runtime = Runtime::from_config(cfg)
        .ok_or_else(|| "oauth is not configured for this line".to_string())?;
    runtime.save_token(token)
}

/// Store an API key as the active token for one API-key line. The key lives in
/// the same protected token file as a browser token; it is never written to
/// `config.json`, returned by a route, or included in an error.
pub fn save_api_key(cfg: &Config, provider: &str, key: &str) -> std::result::Result<(), String> {
    let line = h_agent_config::subscription::find(provider)
        .ok_or_else(|| format!("{provider} is not a configured custom provider"))?;
    if !line.is_api_key() {
        return Err(format!("{} is not an API-key line", line.id));
    }
    let runtime = Runtime::from_config(cfg)
        .ok_or_else(|| "oauth is not configured for this line".to_string())?;
    runtime.save_token(&StoredToken {
        access_token: key.to_string(),
        token_type: "Bearer".to_string(),
        preset: line.id.to_string(),
        base_url: line.base_url.to_string(),
        ..StoredToken::default()
    })
}

/// Store a key for an operator-defined platform. Unlike a compiled-in line,
/// the platform has no static `SubscriptionLine`; its id and endpoint come from
/// config. The token file still records the endpoint so a later edit of the
/// platform cannot silently reuse this key against a different host.
pub fn save_custom_api_key(
    cfg: &Config,
    provider: &str,
    key: &str,
    base_url: &str,
) -> std::result::Result<(), String> {
    let provider = provider.trim();
    if provider.is_empty() {
        return Err("custom provider id is empty".to_string());
    }
    if key.trim().is_empty() {
        return Err("API key is empty".to_string());
    }
    if key.len() > 16_384 {
        return Err("API key is too long".to_string());
    }
    if key.chars().any(char::is_control) {
        return Err("API key contains a control character".to_string());
    }
    let runtime = Runtime::from_config(cfg)
        .ok_or_else(|| "oauth is not configured for this line".to_string())?;
    runtime.save_token(&StoredToken {
        access_token: key.to_string(),
        token_type: "Bearer".to_string(),
        preset: provider.to_string(),
        base_url: base_url.trim().to_string(),
        ..StoredToken::default()
    })
}

/// Remove the token file for a custom provider. This is deliberately separate
/// from deleting the config row: a failed config write must not erase a working
/// credential first.
pub fn remove_custom_api_key(cfg: &Config, _provider: &str) -> std::result::Result<usize, String> {
    let runtime = Runtime::from_config(cfg)
        .ok_or_else(|| "oauth is not configured for this line".to_string())?;
    runtime.remove_tokens()
}

/// The preset recorded in the current token file, if it holds a token. This
/// never returns the token itself; it exists so a switch can refuse to send a
/// credential that belongs to a different line.
pub fn stored_preset(cfg: &Config) -> std::result::Result<Option<String>, String> {
    let Some(runtime) = Runtime::from_config(cfg) else {
        return Ok(None);
    };
    let token = runtime.load_token()?;
    if token.access_token.trim().is_empty() {
        return Ok(None);
    }
    let preset = token.preset.trim().to_string();
    if preset.is_empty() {
        return Ok(None);
    }
    Ok(Some(preset))
}

/// One stored account inside a built-in line. `id` is the suffix in
/// `<dataDir>/oauth/<line>.<id>.json`; empty is the historical default file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountCredential {
    pub id: String,
    pub label: String,
}

/// List accounts that have a readable, non-empty token for `line_id`.
///
/// This is discovery only: it never returns a token. A file whose recorded
/// preset belongs to another line is skipped, and an explicit `oauth.tokenFile`
/// disables account separation because all accounts would share that one file.
pub fn accounts_for_line(cfg: &Config, line_id: &str) -> Vec<AccountCredential> {
    if !cfg.oauth.token_file.trim().is_empty() {
        return Vec::new();
    }
    let Some(line) = h_agent_config::subscription::find(line_id) else {
        return Vec::new();
    };
    let dir = Path::new(&cfg.data_dir).join("oauth");
    let own_name = format!("{}.json", line.id);
    let prefix = format!("{}.", line.id);
    let mut ids = vec![String::new()];
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == own_name {
                continue;
            }
            let Some(rest) = name.strip_prefix(&prefix) else {
                continue;
            };
            let Some(account) = rest.strip_suffix(".json") else {
                continue;
            };
            if h_agent_config::valid_account_name(account) {
                ids.push(account.to_string());
            }
        }
    }
    ids.sort();
    ids.dedup();
    let mut out = Vec::new();
    for id in ids {
        let mut target = cfg.clone();
        target.provider = line.id.to_string();
        target.oauth.preset = line.id.to_string();
        target.oauth.account = id.clone();
        target.oauth.token_file.clear();
        let Some(runtime) = Runtime::from_config(&target) else {
            continue;
        };
        let Ok(token) = runtime.load_token() else {
            continue;
        };
        if token.access_token.trim().is_empty() || !runtime.token_matches_preset(&token) {
            continue;
        }
        let label = if id.is_empty() {
            let account = token.account_id.trim();
            if account.is_empty() {
                "默认".to_string()
            } else {
                account.to_string()
            }
        } else {
            id.clone()
        };
        out.push(AccountCredential { id, label });
    }
    out
}

pub(super) fn login_flow(
    runtime: &Runtime,
    force_device: bool,
    force_code: bool,
    manual_code: bool,
    open: bool,
    stdout: &mut dyn Write,
) -> std::result::Result<StoredToken, String> {
    let glm_login = runtime.line().is_some_and(|line| {
        line.id.starts_with("glm-coding-plan")
            && line.auth == h_agent_config::subscription::AuthKind::OAuth
    });
    if runtime.preset() == "github-copilot" && (force_code || manual_code) {
        return Err("github-copilot uses GitHub device authorization; use --device".to_string());
    }
    let device =
        force_device || (!force_code && !runtime.config.device_authorization_url.trim().is_empty());
    if runtime.preset() == "openai-codex" && !force_code {
        login_codex_device(runtime, open, stdout)
    } else if runtime.preset() == "github-copilot" && !force_code {
        login_github_copilot(runtime, open, stdout)
    } else if runtime.preset() == "workbuddy" {
        login_workbuddy(runtime, open, stdout)
    } else if glm_login {
        login_glm(runtime, open, stdout)
    } else if device {
        login_device(runtime, open, stdout)
    } else {
        login_code(runtime, open, manual_code, stdout)
    }
}

pub(super) fn save_login(
    runtime: &Runtime,
    token: StoredToken,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    if let Err(err) = runtime.save_token(&token) {
        let _ = writeln!(stderr, "h-agent auth: save token: {err}");
        return EXIT_FAILURE;
    }
    let _ = writeln!(
        stdout,
        "logged in; token stored in {}",
        runtime.token_file().display()
    );
    EXIT_OK
}

pub(super) fn login_api_key(
    runtime: &Runtime,
    stdout: &mut dyn Write,
) -> std::result::Result<StoredToken, String> {
    let key = std::env::var("H_AGENT_API_KEY").unwrap_or_default();
    login_api_key_value(runtime, key.trim(), stdout)
}

pub(super) fn login_api_key_value(
    runtime: &Runtime,
    key: &str,
    stdout: &mut dyn Write,
) -> std::result::Result<StoredToken, String> {
    if key.is_empty() {
        return Err(
            "API-key line: set H_AGENT_API_KEY to the provider key, then rerun `h-agent auth login`"
                .to_string(),
        );
    }
    let preset = runtime.preset();
    let Some(line) = h_agent_config::subscription::find(&preset) else {
        return Err(format!("{preset} is not a configured custom provider"));
    };
    if !line.is_api_key() {
        return Err(format!(
            "{preset} is not an API-key line; use its browser/device login or import its token"
        ));
    }
    let _ = writeln!(stdout, "storing API key for {}", line.id);
    Ok(StoredToken {
        access_token: key.to_string(),
        token_type: "Bearer".to_string(),
        preset: line.id.to_string(),
        base_url: line.base_url.to_string(),
        ..StoredToken::default()
    })
}

/// Print the verification URI (and user code, when the server returned one)
/// for a device-authorization flow, then optionally open it. Shared by the
/// plain RFC 8628 flow and the GitHub Copilot wrapper around it.
fn show_device_prompt(
    start: &DeviceStart,
    open: bool,
    stdout: &mut dyn Write,
) -> std::result::Result<(), String> {
    let url = if start.verification_uri_complete.is_empty() {
        start.verification_uri.clone()
    } else {
        start.verification_uri_complete.clone()
    };
    if url.is_empty() {
        return Err("device authorization returned no verification URI".to_string());
    }
    let _ = writeln!(stdout, "open: {url}");
    if !start.user_code.is_empty() {
        let _ = writeln!(stdout, "code: {}", start.user_code);
    }
    let _ = stdout.flush();
    if open {
        let _ = open_browser(&url);
    }
    Ok(())
}

pub(super) fn login_device(
    runtime: &Runtime,
    open: bool,
    stdout: &mut dyn Write,
) -> std::result::Result<StoredToken, String> {
    let start = runtime.device_start()?;
    show_device_prompt(&start, open, stdout)?;
    runtime.poll_device(&start)
}

pub(super) fn login_workbuddy(
    runtime: &Runtime,
    open: bool,
    stdout: &mut dyn Write,
) -> std::result::Result<StoredToken, String> {
    let intl = runtime.config.region.trim().eq_ignore_ascii_case("intl");
    let (backend, domain) = if intl {
        (
            WORKBUDDY_INTL_BACKEND.to_string(),
            WORKBUDDY_INTL_DOMAIN.to_string(),
        )
    } else {
        (
            WORKBUDDY_CN_BACKEND.to_string(),
            WORKBUDDY_CN_DOMAIN.to_string(),
        )
    };
    let headers = workbuddy_login_headers(&domain, &backend);
    let response = runtime.post_json_with_headers(
        &format!("{backend}/v2/plugin/auth/state?platform=cli"),
        b"{}",
        &headers,
    )?;
    let text = response.text();
    if !response.is_success() {
        return Err(format!(
            "WorkBuddy login start HTTP {}: {}",
            response.status,
            clip(&text)
        ));
    }
    let root: serde_json::Value = serde_json::from_str(&text)
        .map_err(|_| format!("WorkBuddy login returned non-JSON: {}", clip(&text)))?;
    let code = root.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
    if code != 0 {
        return Err(format!(
            "WorkBuddy login start failed ({code}): {}",
            root.get("msg")
                .and_then(|v| v.as_str())
                .unwrap_or("no detail")
        ));
    }
    let data = root.get("data").unwrap_or(&root);
    let state = string_field(data, &["state"]);
    let auth_url = string_field(data, &["authUrl", "auth_url", "url"]);
    if state.is_empty() || auth_url.is_empty() {
        return Err("WorkBuddy login start returned no state/authUrl".to_string());
    }
    let _ = writeln!(stdout, "open: {auth_url}");
    let _ = writeln!(stdout, "region: {}", if intl { "intl" } else { "cn" });
    let _ = stdout.flush();
    if open {
        let _ = open_browser(auth_url);
    }
    let deadline = Instant::now() + WORKBUDDY_LOGIN_TIMEOUT;
    let token_url = format!(
        "{backend}/v2/plugin/auth/token?platform=cli&state={}",
        encode_query(state)
    );
    loop {
        if Instant::now() >= deadline {
            return Err("WorkBuddy authorization timed out".to_string());
        }
        std::thread::sleep(WORKBUDDY_POLL_INTERVAL);
        let response = match runtime.get_with_headers(&token_url, &headers) {
            Ok(response) => response,
            Err(_) => continue,
        };
        let text = response.text();
        let root: serde_json::Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let code = root.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
        // 11217 is the plugin's "authorization not finished yet"; every
        // transport hiccup above is retried the same way.
        if code == 11217 {
            continue;
        }
        if !response.is_success() {
            return Err(format!(
                "WorkBuddy token poll HTTP {}: {}",
                response.status,
                clip(&text)
            ));
        }
        if code != 0 {
            return Err(format!(
                "WorkBuddy token poll failed ({code}): {}",
                root.get("msg")
                    .and_then(|v| v.as_str())
                    .unwrap_or("no detail")
            ));
        }
        let mut token = parse_workbuddy_credential(&text, &backend, &domain)?;
        if token.expires_at == 0 {
            token.expires_at = unix_now() + 3600;
        }
        if token.account_id.is_empty() {
            if let Some((uid, nickname)) = runtime.workbuddy_account(&token) {
                if !uid.is_empty() {
                    token.account_id = uid;
                } else if !nickname.is_empty() {
                    token.account_id = nickname;
                }
            }
        }
        if !token.account_id.is_empty() {
            let _ = writeln!(stdout, "account: {}", token.account_id);
        }
        return Ok(token);
    }
}

pub(super) fn login_glm(
    runtime: &Runtime,
    open: bool,
    stdout: &mut dyn Write,
) -> std::result::Result<StoredToken, String> {
    let region = if runtime.config.region.trim().eq_ignore_ascii_case("intl") {
        "intl"
    } else {
        "cn"
    };
    let flow = runtime.glm_init(GLM_OAUTH_BASE, region)?;
    let _ = writeln!(stdout, "open: {}", flow.authorize_url);
    let _ = stdout.flush();
    if open {
        let _ = open_browser(&flow.authorize_url);
    }

    let now = Instant::now();
    let upstream_deadline = flow.expires_at.saturating_sub(unix_now()).max(1) as u64;
    let deadline = now + GLM_LOGIN_TIMEOUT.min(Duration::from_secs(upstream_deadline));
    let interval = Duration::from_secs(flow.poll_interval_sec.max(1) as u64);
    let auth = loop {
        if Instant::now() >= deadline {
            return Err("GLM browser authorization timed out".to_string());
        }
        std::thread::sleep(interval);
        if let Some(auth) = runtime.glm_poll(GLM_OAUTH_BASE, &flow, region)? {
            break auth;
        }
    };
    let _ = writeln!(stdout, "browser: authorized; exchanging Coding Plan key");
    let _ = stdout.flush();

    let business = if region == "intl" {
        GLM_INTL_BUSINESS
    } else {
        GLM_CN_BUSINESS
    };
    let coding_plan_key = runtime.glm_exchange(business, region, &auth.access_token)?;
    let base_url = h_agent_config::subscription::find(&runtime.preset())
        .map(|line| line.base_url)
        .unwrap_or("");
    let account = if !auth.email.is_empty() {
        auth.email.as_str()
    } else if !auth.name.is_empty() {
        auth.name.as_str()
    } else {
        auth.user_id.as_str()
    };
    if !account.is_empty() {
        let _ = writeln!(stdout, "account: {account}");
    }
    Ok(StoredToken {
        access_token: coding_plan_key,
        // Keep the OAuth token so a future re-exchange does not need the
        // browser again. It is not an RFC 6749 refresh token.
        refresh_token: auth.access_token,
        expires_at: 0,
        token_type: "Bearer".to_string(),
        scope: "glm-coding-plan".to_string(),
        preset: runtime.preset(),
        account_id: account.to_string(),
        client_id: String::new(),
        base_url: base_url.to_string(),
        domain: String::new(),
        backend: String::new(),
    })
}

pub(super) fn login_github_copilot(
    runtime: &Runtime,
    open: bool,
    stdout: &mut dyn Write,
) -> std::result::Result<StoredToken, String> {
    let start = runtime.device_start()?;
    show_device_prompt(&start, open, stdout)?;
    let github = runtime.poll_device(&start)?;
    let _ = writeln!(stdout, "github: authorized; exchanging Copilot token");
    let _ = stdout.flush();
    runtime.exchange_copilot_token(&github.access_token, &github)
}

pub(super) fn login_codex_device(
    runtime: &Runtime,
    open: bool,
    stdout: &mut dyn Write,
) -> std::result::Result<StoredToken, String> {
    // OpenAI's device flow is not RFC 8628: it returns `{device_auth_id,
    // user_code, interval}` and the poll hands back an authorization code plus
    // verifier, which is then exchanged with a server-side redirect URI.
    let start_url = if runtime.config.device_authorization_url.trim().is_empty() {
        "https://auth.openai.com/api/accounts/deviceauth/usercode"
    } else {
        runtime.config.device_authorization_url.trim()
    };
    let verify_url = if runtime.config.device_verification_url.trim().is_empty() {
        "https://auth.openai.com/codex/device".to_string()
    } else {
        runtime.config.device_verification_url.trim().to_string()
    };
    let bytes = serde_json::to_vec(&json!({
        "client_id": runtime.config.client_id.trim(),
    }))
    .map_err(|err| format!("encode device request: {err}"))?;
    let response = runtime
        .post_json_raw(start_url, &bytes)
        .map_err(|err| format!("device authorization: {err}"))?;
    let text = response.text();
    if !response.is_success() {
        return Err(format!(
            "device authorization HTTP {}: {}",
            response.status,
            clip(&text)
        ));
    }
    let start: serde_json::Value = serde_json::from_str(&text)
        .map_err(|_| format!("device authorization returned non-JSON: {}", clip(&text)))?;
    let device_id = start
        .get("device_auth_id")
        .and_then(|v| v.as_str())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            format!(
                "device authorization missing device_auth_id: {}",
                clip(&text)
            )
        })?;
    let user_code = start
        .get("user_code")
        .and_then(|v| v.as_str())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("device authorization missing user_code: {}", clip(&text)))?;
    let interval = start
        .get("interval")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(5)
        .max(1) as u64;
    let _ = writeln!(stdout, "open: {verify_url}");
    let _ = writeln!(stdout, "code: {user_code}");
    let _ = stdout.flush();
    if open {
        let _ = open_browser(&verify_url);
    }

    let token_url = if runtime.config.device_token_url.trim().is_empty() {
        "https://auth.openai.com/api/accounts/deviceauth/token"
    } else {
        runtime.config.device_token_url.trim()
    };
    let deadline = Instant::now() + Duration::from_secs(15 * 60);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_secs(interval));
        let bytes = serde_json::to_vec(&json!({
            "device_auth_id": device_id,
            "user_code": user_code,
        }))
        .map_err(|err| format!("encode device poll: {err}"))?;
        let response = runtime
            .post_json_raw(token_url, &bytes)
            .map_err(|err| format!("device token poll: {err}"))?;
        let text = response.text();
        if response.status == 403 || response.status == 404 {
            continue;
        }
        if !response.is_success() {
            let pending = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| {
                    v.get("error")
                        .and_then(|e| e.get("code").or(Some(e)))
                        .and_then(|c| c.as_str().map(str::to_string))
                })
                .is_some_and(|code| code == "deviceauth_authorization_pending");
            if !pending {
                return Err(format!(
                    "device token poll HTTP {}: {}",
                    response.status,
                    clip(&text)
                ));
            }
            continue;
        }
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|_| format!("device token poll returned non-JSON: {}", clip(&text)))?;
        let code = value
            .get("authorization_code")
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                format!(
                    "device token poll missing authorization_code: {}",
                    clip(&text)
                )
            })?;
        let verifier = value
            .get("code_verifier")
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("device token poll missing code_verifier: {}", clip(&text)))?;
        return runtime.exchange_codex(
            code,
            verifier,
            "https://auth.openai.com/deviceauth/callback",
        );
    }
    Err("device authorization timed out".to_string())
}

impl Runtime {
    pub(super) fn exchange_codex(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> std::result::Result<StoredToken, String> {
        let fields = [
            ("grant_type", "authorization_code"),
            ("client_id", self.config.client_id.trim()),
            ("code", code),
            ("code_verifier", verifier),
            ("redirect_uri", redirect_uri),
        ];
        let body = form_encode(&fields);
        let response = self
            .post_form_raw(self.config.token_url.trim(), &body)
            .map_err(|err| format!("code exchange: {err}"))?;
        self.token_from_json(&response.text(), "", &StoredToken::default())
    }
}

pub(super) fn login_code(
    runtime: &Runtime,
    open: bool,
    manual: bool,
    stdout: &mut dyn Write,
) -> std::result::Result<StoredToken, String> {
    if manual {
        return login_manual_code(runtime, open, stdout);
    }
    let redirect = if runtime.config.redirect_uri.trim().is_empty() {
        "http://127.0.0.1:0/callback".to_string()
    } else {
        runtime.config.redirect_uri.trim().to_string()
    };
    let mut redirect_url = Redirect::parse(&redirect)?;
    if runtime.preset() == "openrouter" {
        // OpenRouter sends no state; an unguessable path is what keeps a stray
        // local request from completing the sign-in.
        redirect_url.path = format!("/oauth/callback/{}", random_token(12)?);
    }
    let listener = TcpListener::bind((redirect_url.host.as_str(), redirect_url.port))
        .map_err(|err| format!("bind {redirect}: {err}"))?;
    let actual = listener
        .local_addr()
        .map_err(|err| format!("local address: {err}"))?;
    redirect_url.port = actual.port();
    let redirect_uri = redirect_url.to_string();
    listener
        .set_nonblocking(true)
        .map_err(|err| format!("nonblocking listener: {err}"))?;

    let verifier = random_token(32)?;
    let challenge = base64url(&h_agent_core::sha256_bytes(verifier.as_bytes()));
    // Anthropic's flow uses the PKCE verifier as `state`; the token endpoint
    // expects that exact value back. Other providers use an independent state.
    let state = if runtime.preset() == "anthropic" {
        verifier.clone()
    } else {
        random_token(16)?
    };
    let url = authorize_url(runtime, &redirect_uri, &state, &challenge);
    let _ = writeln!(stdout, "open: {url}");
    let _ = stdout.flush();
    if open {
        let _ = open_browser(&url);
    }

    let expected_state = if runtime.preset() == "openrouter" {
        ""
    } else {
        state.as_str()
    };
    let code = wait_for_code(&listener, &redirect_url.path, expected_state)?;
    runtime.exchange_code(&code, &redirect_uri, &verifier, &state)
}

/// Build the provider's authorization URL. Both the loopback and copy-code
/// flows use the same parameters; only `redirect_uri` differs.
pub(super) fn authorize_url(
    runtime: &Runtime,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> String {
    let mut url = if runtime.preset() == "openrouter" {
        // OpenRouter uses `callback_url`, sends no `state`, and has no client
        // id; the PKCE verifier is the proof that the callback belongs to us.
        format!(
            "{}?callback_url={}&code_challenge={}&code_challenge_method=S256",
            runtime.config.authorize_url.trim(),
            url_encode(redirect_uri),
            url_encode(challenge)
        )
    } else {
        let mut url = format!(
            "{}?response_type=code&redirect_uri={}&state={}&code_challenge={}&code_challenge_method=S256",
            runtime.config.authorize_url.trim(),
            url_encode(redirect_uri),
            url_encode(state),
            url_encode(challenge)
        );
        if !runtime.config.client_id.trim().is_empty() {
            url.push_str("&client_id=");
            url.push_str(&url_encode(runtime.config.client_id.trim()));
        }
        if runtime.preset() == "anthropic" {
            url.push_str("&code=true");
        }
        if runtime.preset() == "openai-codex" {
            url.push_str(
                "&id_token_add_organizations=true&codex_cli_simplified_flow=true&originator=h",
            );
        }
        url
    };
    if !runtime.config.scope.trim().is_empty() && runtime.preset() != "openrouter" {
        url.push_str(&format!(
            "&scope={}",
            url_encode(runtime.config.scope.trim())
        ));
    }
    if !runtime.config.audience.trim().is_empty() {
        url.push_str(&format!(
            "&audience={}",
            url_encode(runtime.config.audience.trim())
        ));
    }
    url
}

pub(super) fn login_manual_code(
    runtime: &Runtime,
    open: bool,
    stdout: &mut dyn Write,
) -> std::result::Result<StoredToken, String> {
    if runtime.preset() == "openrouter" {
        return Err("OpenRouter does not use the authorization-code copy flow".to_string());
    }
    let redirect_uri = if runtime.preset() == "anthropic" {
        ANTHROPIC_MANUAL_REDIRECT.to_string()
    } else if runtime.config.redirect_uri.trim().is_empty() {
        return Err("--manual-code needs oauth.redirectUri for a non-Anthropic preset".to_string());
    } else {
        runtime.config.redirect_uri.trim().to_string()
    };
    let verifier = random_token(32)?;
    let challenge = base64url(&h_agent_core::sha256_bytes(verifier.as_bytes()));
    // Anthropic uses the verifier as `state`, exactly as in the loopback flow.
    let state = if runtime.preset() == "anthropic" {
        verifier.clone()
    } else {
        random_token(16)?
    };
    let url = authorize_url(runtime, &redirect_uri, &state, &challenge);
    let _ = writeln!(stdout, "open: {url}");
    let _ = writeln!(
        stdout,
        "paste: the code shown by the provider, as code#state or a full callback URL"
    );
    let _ = stdout.flush();
    if open {
        let _ = open_browser(&url);
    }
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|err| format!("read pasted code: {err}"))?;
    let (code, pasted_state) = parse_manual_authorization(line.trim())?;
    if !state.is_empty() && !pasted_state.is_empty() && pasted_state != state {
        return Err("pasted state did not match; refusing the code".to_string());
    }
    runtime.exchange_code(&code, &redirect_uri, &verifier, &state)
}

/// Parse the several shapes providers show after a copy-code login:
/// `code`, `code#state`, `code=...&state=...`, or a full callback URL.
pub(super) fn parse_manual_authorization(
    input: &str,
) -> std::result::Result<(String, String), String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("no code pasted".to_string());
    }
    if input.contains("code=") || input.contains("state=") || input.contains('?') {
        let query = input.split_once('?').map(|(_, q)| q).unwrap_or(input);
        let mut code = String::new();
        let mut state = String::new();
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            match key {
                "code" => code = percent_decode(value),
                "state" => state = percent_decode(value),
                _ => {}
            }
        }
        if code.is_empty() {
            return Err("the pasted callback has no code".to_string());
        }
        return Ok((code, state));
    }
    if let Some((code, state)) = input.split_once('#') {
        let code = code.trim();
        if !code.is_empty() {
            return Ok((percent_decode(code), percent_decode(state.trim())));
        }
    }
    Ok((percent_decode(input), String::new()))
}

impl Runtime {
    pub(super) fn exchange_code(
        &self,
        code: &str,
        redirect_uri: &str,
        verifier: &str,
        state: &str,
    ) -> std::result::Result<StoredToken, String> {
        if self.preset() == "openrouter" {
            let body = json!({
                "code": code,
                "code_verifier": verifier,
                "code_challenge_method": "S256",
            });
            let bytes =
                serde_json::to_vec(&body).map_err(|err| format!("encode token body: {err}"))?;
            let response = self
                .post_json_raw(self.config.token_url.trim(), &bytes)
                .map_err(|err| format!("code exchange: {err}"))?;
            let text = response.text();
            let value: serde_json::Value = serde_json::from_str(&text)
                .map_err(|_| format!("token endpoint returned non-JSON: {}", clip(&text)))?;
            let key = value
                .get("key")
                .and_then(|key| key.as_str())
                .filter(|key| !key.is_empty())
                .ok_or_else(|| format!("token endpoint returned no key: {}", clip(&text)))?;
            return Ok(StoredToken {
                access_token: key.to_string(),
                token_type: "Bearer".to_string(),
                preset: "openrouter".to_string(),
                ..StoredToken::default()
            });
        }
        if self.config.token_style() == "json" {
            let mut body = json!({
                "grant_type": "authorization_code",
                "code": code,
                "redirect_uri": redirect_uri,
                "client_id": self.config.client_id.trim(),
                "code_verifier": verifier,
                "state": state,
            });
            if !self.config.client_secret.trim().is_empty() {
                body["client_secret"] = json!(self.config.client_secret.trim());
            }
            return self.exchange_json(body, "", &StoredToken::default());
        }
        let fields = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", self.config.client_id.trim()),
            ("code_verifier", verifier),
        ];
        let mut body = form_encode(&fields);
        if !self.config.client_secret.trim().is_empty() {
            body.push_str("&client_secret=");
            body.push_str(&url_encode(self.config.client_secret.trim()));
        }
        let response = self
            .post_form_raw(self.config.token_url.trim(), &body)
            .map_err(|err| format!("code exchange: {err}"))?;
        self.token_from_json(&response.text(), "", &StoredToken::default())
    }
}
