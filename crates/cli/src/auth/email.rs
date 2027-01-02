//! `h-agent auth email`: interactive OAuth authorization-code login (PKCE) for
//! the local `email` tool. Saves only metadata plus refresh token under
//! `<dataDir>/email/oauth/<profile>.json`; tokens and client secrets never
//! appear in stdout, stderr or JSON summaries.

use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use h_agent_tool::builtin::email::{
    load_profile, profile_path, remove_profile, save_profile, valid_oauth_scope, valid_oauth_token,
    validate_profile_name, EmailOAuthProfile,
};

use super::oauth::{base64url, form_encode, open_browser, random_token, wait_for_code};

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;
const DEFAULT_PROFILE: &str = "default";
const DEFAULT_TENANT: &str = "common";

type BrowserOpener<'a> = &'a mut dyn FnMut(&str) -> Result<(), String>;

const USAGE: &str = "usage: h-agent auth email login --provider <google|microsoft> [--client-id <id>] [--client-secret <secret>] [--profile <name>] [--tenant <name>] [--device] [--no-browser] [--json]\n\
       h-agent auth email status [--profile <name>] [--json]\n\
       h-agent auth email logout [--profile <name>] [--json]\n\
       Run an interactive OAuth authorization-code (PKCE) login for the local\n\
       email tool and save the refresh token as a named profile under\n\
       <dataDir>/email/oauth/. The tool reads the profile when no credential\n\
       environment variables are set (H_AGENT_EMAIL_PROFILE selects the name).\n";

struct Endpoints {
    auth_url: String,
    token_url: String,
    device_url: String,
    scope: String,
    extra: Vec<(&'static str, &'static str)>,
}

fn endpoints_for(provider: &str, tenant: &str) -> Result<Endpoints, String> {
    match provider {
        "google" => Ok(Endpoints {
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
            token_url: "https://oauth2.googleapis.com/token".to_string(),
            device_url: "https://oauth2.googleapis.com/device/code".to_string(),
            scope: "https://mail.google.com/".to_string(),
            extra: vec![("access_type", "offline"), ("prompt", "consent")],
        }),
        "microsoft" => {
            validate_tenant(tenant)?;
            Ok(Endpoints {
                auth_url: format!(
                    "https://login.microsoftonline.com/{tenant}/oauth2/v2.0/authorize"
                ),
                token_url: format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token"),
                device_url: format!(
                    "https://login.microsoftonline.com/{tenant}/oauth2/v2.0/devicecode"
                ),
                scope: "offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send".to_string(),
                extra: vec![("response_mode", "query")],
            })
        }
        other => Err(format!(
            "unsupported --provider {other:?}; use google or microsoft"
        )),
    }
}

fn validate_tenant(tenant: &str) -> Result<(), String> {
    if tenant.is_empty()
        || tenant.len() > 64
        || !tenant
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        || tenant.starts_with('.')
        || tenant.starts_with('-')
    {
        return Err("--tenant must be 1..=64 letters, digits, '.', '-' or '_'".to_string());
    }
    Ok(())
}

/// Entry point used by `crates/cli/src/lib.rs`.
pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if matches!(
        args.first().map(String::as_str),
        Some("-h" | "--help" | "help")
    ) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let data_dir = match crate::default_data_dir() {
        Ok(dir) => dir,
        Err(error) => {
            let _ = writeln!(stderr, "h-agent auth email: {}", error.message());
            return EXIT_FAILURE;
        }
    };
    run_in_with(&data_dir, args, stdout, stderr, None)
}

/// Testable entry point with an explicit data directory and optional browser
/// opener override.
pub fn run_in_with(
    data_dir: &Path,
    args: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    opener: Option<BrowserOpener<'_>>,
) -> i32 {
    let Some(command) = args.first().map(String::as_str) else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    };
    match command {
        "login" => match parse_login(&args[1..]) {
            Ok(parsed) if parsed.help => {
                let _ = stdout.write_all(USAGE.as_bytes());
                EXIT_OK
            }
            Ok(parsed) => run_login(data_dir, &parsed, stdout, stderr, opener),
            Err(message) => {
                let _ = writeln!(stderr, "h-agent auth email: {message}");
                let _ = stderr.write_all(USAGE.as_bytes());
                EXIT_USAGE
            }
        },
        "status" => match parse_profile_args(&args[1..]) {
            Ok(parsed) if parsed.help => {
                let _ = stdout.write_all(USAGE.as_bytes());
                EXIT_OK
            }
            Ok(parsed) => run_status(data_dir, &parsed, stdout, stderr),
            Err(message) => {
                let _ = writeln!(stderr, "h-agent auth email: {message}");
                let _ = stderr.write_all(USAGE.as_bytes());
                EXIT_USAGE
            }
        },
        "logout" => match parse_profile_args(&args[1..]) {
            Ok(parsed) if parsed.help => {
                let _ = stdout.write_all(USAGE.as_bytes());
                EXIT_OK
            }
            Ok(parsed) => run_logout(data_dir, &parsed, stdout, stderr),
            Err(message) => {
                let _ = writeln!(stderr, "h-agent auth email: {message}");
                let _ = stderr.write_all(USAGE.as_bytes());
                EXIT_USAGE
            }
        },
        "-h" | "--help" | "help" => {
            let _ = stdout.write_all(USAGE.as_bytes());
            EXIT_OK
        }
        other => {
            let _ = writeln!(stderr, "h-agent auth email: unknown command {other:?}");
            let _ = stderr.write_all(USAGE.as_bytes());
            EXIT_USAGE
        }
    }
}

struct LoginArgs {
    provider: String,
    client_id: String,
    client_secret: Option<String>,
    profile: String,
    tenant: Option<String>,
    device: bool,
    no_browser: bool,
    json: bool,
    help: bool,
}

struct ProfileArgs {
    profile: String,
    json: bool,
    help: bool,
}

fn flag_value<'a>(args: &'a [String], index: &mut usize, flag: &str) -> Result<&'a str, String> {
    *index += 1;
    args.get(*index)
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} needs a value"))
}

fn parse_login(args: &[String]) -> Result<LoginArgs, String> {
    let mut provider = None;
    let mut client_id = None;
    let mut client_secret = None;
    let mut profile = DEFAULT_PROFILE.to_string();
    let mut tenant = None;
    let mut device = false;
    let mut no_browser = false;
    let mut json = false;
    let mut help = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--provider" => {
                provider = Some(flag_value(args, &mut index, "--provider")?.to_string())
            }
            "--client-id" => {
                client_id = Some(flag_value(args, &mut index, "--client-id")?.to_string())
            }
            "--client-secret" => {
                client_secret = Some(flag_value(args, &mut index, "--client-secret")?.to_string())
            }
            "--profile" => {
                let value = flag_value(args, &mut index, "--profile")?;
                validate_profile_name(value).map_err(|reason| format!("--profile: {reason}"))?;
                profile = value.to_string();
            }
            "--tenant" => tenant = Some(flag_value(args, &mut index, "--tenant")?.to_string()),
            "--device" => device = true,
            "--no-browser" => no_browser = true,
            "--json" => json = true,
            "-h" | "--help" => help = true,
            other => return Err(format!("unknown flag {other:?}")),
        }
        index += 1;
    }
    if help {
        return Ok(LoginArgs {
            provider: String::new(),
            client_id: String::new(),
            client_secret: None,
            profile,
            tenant,
            device,
            no_browser,
            json,
            help,
        });
    }
    let provider = provider
        .or_else(|| std::env::var("H_AGENT_EMAIL_OAUTH_PROVIDER").ok())
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "--provider is required (google or microsoft)".to_string())?;
    if !matches!(provider.as_str(), "google" | "microsoft") {
        return Err(format!(
            "unsupported --provider {provider:?}; use google or microsoft"
        ));
    }
    let client_id = client_id
        .or_else(|| std::env::var("H_AGENT_EMAIL_OAUTH_CLIENT_ID").ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            "--client-id is required (or set H_AGENT_EMAIL_OAUTH_CLIENT_ID)".to_string()
        })?;
    if !valid_oauth_token(&client_id) {
        return Err("client id must be a single-line printable ASCII token".to_string());
    }
    let client_secret = client_secret
        .or_else(|| std::env::var("H_AGENT_EMAIL_OAUTH_CLIENT_SECRET").ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if let Some(secret) = &client_secret {
        if !valid_oauth_token(secret) {
            return Err("client secret must be single-line printable ASCII".to_string());
        }
    }
    if provider == "google" && tenant.is_some() {
        return Err("--tenant is only supported with --provider microsoft".to_string());
    }
    if let Some(tenant) = &tenant {
        validate_tenant(tenant).map_err(|reason| format!("--tenant: {reason}"))?;
    }
    Ok(LoginArgs {
        provider,
        client_id,
        client_secret,
        profile,
        tenant,
        device,
        no_browser,
        json,
        help,
    })
}

fn parse_profile_args(args: &[String]) -> Result<ProfileArgs, String> {
    let mut profile = DEFAULT_PROFILE.to_string();
    let mut json = false;
    let mut help = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--profile" => {
                let value = flag_value(args, &mut index, "--profile")?;
                validate_profile_name(value).map_err(|reason| format!("--profile: {reason}"))?;
                profile = value.to_string();
            }
            "--json" => json = true,
            "-h" | "--help" => help = true,
            other => return Err(format!("unknown flag {other:?}")),
        }
        index += 1;
    }
    Ok(ProfileArgs {
        profile,
        json,
        help,
    })
}

struct TokenReply {
    refresh_token: String,
    scope: Option<String>,
}

fn exchange_code(
    token_url: &str,
    client_id: &str,
    client_secret: Option<&str>,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
) -> Result<TokenReply, String> {
    let timeout = Duration::from_secs(20);
    let client = h_agent_net::Client::new(h_agent_net::ClientOptions {
        timeout,
        max_bytes: 1 << 20,
        ..h_agent_net::ClientOptions::default()
    })
    .map_err(|error| format!("oauth client: {}", error.message()))?;
    let mut fields: Vec<(&str, &str)> = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id),
        ("code_verifier", code_verifier),
    ];
    if let Some(secret) = client_secret {
        fields.push(("client_secret", secret));
    }
    let body = form_encode(&fields);
    let response = client
        .post_with_headers(
            token_url,
            "application/x-www-form-urlencoded",
            &[],
            body.as_bytes(),
        )
        .map_err(|error| format!("token request failed: {}", error.message()))?;
    let value: serde_json::Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("token response is not JSON: {error}"))?;
    if !response.is_success() {
        let error = value
            .get("error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("token endpoint rejected the code exchange");
        let description = value
            .get("error_description")
            .and_then(serde_json::Value::as_str)
            .map(|text| format!(": {}", text.chars().take(200).collect::<String>()))
            .unwrap_or_default();
        return Err(format!(
            "token endpoint {}: {error}{description}",
            response.status
        ));
    }
    parse_token_reply(&value)
}

fn parse_token_reply(value: &serde_json::Value) -> Result<TokenReply, String> {
    let refresh_token = value
        .get("refresh_token")
        .and_then(serde_json::Value::as_str)
        .filter(|token| valid_oauth_token(token))
        .ok_or_else(|| {
            "the provider returned no valid refresh_token; request offline access and consent and try again"
                .to_string()
        })?
        .to_string();
    let scope = value
        .get("scope")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|scope| !scope.is_empty())
        .filter(|scope| valid_oauth_scope(scope))
        .map(str::to_string);
    Ok(TokenReply {
        refresh_token,
        scope,
    })
}

fn build_profile(args: &LoginArgs, endpoints: &Endpoints, reply: TokenReply) -> EmailOAuthProfile {
    EmailOAuthProfile {
        v: 1,
        provider: args.provider.clone(),
        token_url: endpoints.token_url.clone(),
        client_id: args.client_id.clone(),
        client_secret: args.client_secret.clone(),
        refresh_token: reply.refresh_token,
        scope: reply.scope.or_else(|| Some(endpoints.scope.clone())),
    }
}

struct DeviceStart {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: u64,
    message: Option<String>,
}

enum DevicePoll {
    Token(TokenReply),
    Pending,
    SlowDown,
    Error(String),
}

fn request_device_code(endpoints: &Endpoints, client_id: &str) -> Result<DeviceStart, String> {
    let client = h_agent_net::Client::new(h_agent_net::ClientOptions {
        timeout: Duration::from_secs(20),
        max_bytes: 1 << 20,
        ..h_agent_net::ClientOptions::default()
    })
    .map_err(|error| format!("oauth client: {}", error.message()))?;
    let body = form_encode(&[
        ("client_id", client_id),
        ("scope", endpoints.scope.as_str()),
    ]);
    let response = client
        .post_with_headers(
            &endpoints.device_url,
            "application/x-www-form-urlencoded",
            &[],
            body.as_bytes(),
        )
        .map_err(|error| format!("device authorization request failed: {}", error.message()))?;
    let value: serde_json::Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("device authorization response is not JSON: {error}"))?;
    if !response.is_success() {
        let error = value
            .get("error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("device authorization endpoint rejected the request");
        let description = value
            .get("error_description")
            .and_then(serde_json::Value::as_str)
            .map(|text| format!(": {}", text.chars().take(200).collect::<String>()))
            .unwrap_or_default();
        return Err(format!(
            "device authorization endpoint {}: {error}{description}",
            response.status
        ));
    }
    let device_code = value
        .get("device_code")
        .and_then(serde_json::Value::as_str)
        .filter(|code| valid_oauth_token(code))
        .ok_or_else(|| "device authorization response has no valid device_code".to_string())?
        .to_string();
    let user_code = value
        .get("user_code")
        .and_then(serde_json::Value::as_str)
        .filter(|code| valid_oauth_token(code))
        .ok_or_else(|| "device authorization response has no valid user_code".to_string())?
        .to_string();
    let verification_uri = value
        .get("verification_uri")
        .or_else(|| value.get("verification_url"))
        .and_then(serde_json::Value::as_str)
        .filter(|uri| {
            (uri.starts_with("https://") || uri.starts_with("http://"))
                && h_agent_net::Url::parse(uri).is_ok()
        })
        .ok_or_else(|| "device authorization response has no valid verification_uri".to_string())?
        .to_string();
    let expires_in = value
        .get("expires_in")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(900)
        .clamp(1, 3600);
    let interval = value
        .get("interval")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(5)
        .min(60);
    let message = value
        .get("message")
        .and_then(serde_json::Value::as_str)
        .map(|text| text.chars().take(500).collect::<String>());
    Ok(DeviceStart {
        device_code,
        user_code,
        verification_uri,
        expires_in,
        interval,
        message,
    })
}

fn poll_device_token(
    token_url: &str,
    client_id: &str,
    client_secret: Option<&str>,
    device_code: &str,
) -> Result<DevicePoll, String> {
    let client = h_agent_net::Client::new(h_agent_net::ClientOptions {
        timeout: Duration::from_secs(20),
        max_bytes: 1 << 20,
        ..h_agent_net::ClientOptions::default()
    })
    .map_err(|error| format!("oauth client: {}", error.message()))?;
    let mut fields: Vec<(&str, &str)> = vec![
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ("device_code", device_code),
        ("client_id", client_id),
    ];
    if let Some(secret) = client_secret {
        fields.push(("client_secret", secret));
    }
    let body = form_encode(&fields);
    let response = client
        .post_with_headers(
            token_url,
            "application/x-www-form-urlencoded",
            &[],
            body.as_bytes(),
        )
        .map_err(|error| format!("device token request failed: {}", error.message()))?;
    let value: serde_json::Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("device token response is not JSON: {error}"))?;
    if response.is_success() {
        return Ok(match parse_token_reply(&value) {
            Ok(reply) => DevicePoll::Token(reply),
            Err(message) => DevicePoll::Error(message),
        });
    }
    let error = value
        .get("error")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let description = value
        .get("error_description")
        .and_then(serde_json::Value::as_str)
        .map(|text| format!(": {}", text.chars().take(200).collect::<String>()))
        .unwrap_or_default();
    match error {
        "authorization_pending" => Ok(DevicePoll::Pending),
        "slow_down" => Ok(DevicePoll::SlowDown),
        "expired_token" => Ok(DevicePoll::Error(
            "device code expired before authorization".to_string(),
        )),
        "access_denied" => Ok(DevicePoll::Error("authorization denied".to_string())),
        other => Ok(DevicePoll::Error(format!(
            "device token endpoint {}: {}{description}",
            response.status,
            if other.is_empty() {
                "token endpoint rejected the device code"
            } else {
                other
            }
        ))),
    }
}

fn device_login_flow(
    data_dir: &Path,
    args: &LoginArgs,
    endpoints: &Endpoints,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    opener: Option<BrowserOpener<'_>>,
) -> Result<(EmailOAuthProfile, std::path::PathBuf), String> {
    let start = request_device_code(endpoints, &args.client_id)?;
    if let Some(message) = &start.message {
        let _ = writeln!(stdout, "{message}");
    } else {
        let _ = writeln!(
            stdout,
            "Open this URL to authorize {} mail access:\n{}\nEnter code: {}\nWaiting for authorization...",
            args.provider, start.verification_uri, start.user_code
        );
    }
    let _ = stdout.flush();
    if !args.no_browser {
        if let Some(opener) = opener {
            if let Err(error) = opener(&start.verification_uri) {
                let _ = writeln!(stderr, "h-agent auth email: browser opener: {error}");
            }
        } else if let Err(error) = open_browser(&start.verification_uri) {
            let _ = writeln!(
                stderr,
                "h-agent auth email: could not open a browser ({error}); open the URL above manually"
            );
        }
    }
    let deadline = Instant::now() + Duration::from_secs(start.expires_in);
    let mut interval = start.interval;
    loop {
        if Instant::now() >= deadline {
            return Err("device code expired before authorization".to_string());
        }
        if interval > 0 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            std::thread::sleep(Duration::from_secs(interval).min(remaining));
        }
        if Instant::now() >= deadline {
            return Err("device code expired before authorization".to_string());
        }
        match poll_device_token(
            &endpoints.token_url,
            &args.client_id,
            args.client_secret.as_deref(),
            &start.device_code,
        )? {
            DevicePoll::Token(reply) => {
                let profile = build_profile(args, endpoints, reply);
                save_profile(data_dir, &args.profile, &profile)?;
                let path = profile_path(data_dir, &args.profile)?;
                return Ok((profile, path));
            }
            DevicePoll::Pending => {}
            DevicePoll::SlowDown => interval = (interval + 5).min(60),
            DevicePoll::Error(message) => return Err(message),
        }
    }
}

fn authorize_url(
    endpoints: &Endpoints,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> String {
    let mut fields: Vec<(&str, &str)> = vec![
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("scope", &endpoints.scope),
        ("state", state),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
    ];
    fields.extend(endpoints.extra.iter().copied());
    format!("{}?{}", endpoints.auth_url, form_encode(&fields))
}

fn login_flow(
    data_dir: &Path,
    args: &LoginArgs,
    endpoints: &Endpoints,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    opener: Option<BrowserOpener<'_>>,
) -> Result<(EmailOAuthProfile, std::path::PathBuf), String> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
        .map_err(|error| format!("bind loopback callback: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("loopback address: {error}"))?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("loopback listener: {error}"))?;
    let redirect_uri = format!("http://127.0.0.1:{port}/");
    let state = random_token(16).map_err(|error| format!("state: {error}"))?;
    let verifier = random_token(32).map_err(|error| format!("PKCE verifier: {error}"))?;
    let challenge = base64url(&h_agent_core::sha256_bytes(verifier.as_bytes()));
    let auth_url = authorize_url(
        endpoints,
        &args.client_id,
        &redirect_uri,
        &state,
        &challenge,
    );
    let _ = writeln!(
        stdout,
        "Open this URL to authorize {} mail access:\n{auth_url}\nWaiting for the browser callback...",
        args.provider
    );
    let _ = stdout.flush();
    if !args.no_browser {
        if let Some(opener) = opener {
            if let Err(error) = opener(&auth_url) {
                let _ = writeln!(stderr, "h-agent auth email: browser opener: {error}");
            }
        } else if let Err(error) = open_browser(&auth_url) {
            let _ = writeln!(
                stderr,
                "h-agent auth email: could not open a browser ({error}); paste the URL above manually"
            );
        }
    }
    let code = wait_for_code(&listener, "/", &state)?;
    let reply = exchange_code(
        &endpoints.token_url,
        &args.client_id,
        args.client_secret.as_deref(),
        &code,
        &redirect_uri,
        &verifier,
    )?;
    let profile = build_profile(args, endpoints, reply);
    save_profile(data_dir, &args.profile, &profile)?;
    let path = profile_path(data_dir, &args.profile)?;
    Ok((profile, path))
}

fn run_login(
    data_dir: &Path,
    args: &LoginArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    opener: Option<BrowserOpener<'_>>,
) -> i32 {
    let tenant = args.tenant.as_deref().unwrap_or(DEFAULT_TENANT);
    let endpoints = match endpoints_for(&args.provider, tenant) {
        Ok(endpoints) => endpoints,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent auth email: {message}");
            return EXIT_USAGE;
        }
    };
    let result = if args.device {
        device_login_flow(data_dir, args, &endpoints, stdout, stderr, opener)
    } else {
        login_flow(data_dir, args, &endpoints, stdout, stderr, opener)
    };
    match result {
        Ok((profile, path)) => {
            if args.json {
                let value = serde_json::json!({
                    "profile": args.profile,
                    "provider": profile.provider,
                    "tokenUrl": profile.token_url,
                    "clientId": profile.client_id,
                    "hasClientSecret": profile.client_secret.is_some(),
                    "scope": profile.scope,
                    "path": path.display().to_string(),
                });
                let _ = writeln!(stdout, "{value}");
            } else {
                let _ = writeln!(
                    stdout,
                    "saved email OAuth profile {} for {} at {}; set H_AGENT_EMAIL_ADDRESS and the IMAP/SMTP host variables to use it",
                    args.profile,
                    profile.provider,
                    path.display()
                );
            }
            EXIT_OK
        }
        Err(message) => {
            let _ = writeln!(stderr, "h-agent auth email login failed: {message}");
            EXIT_FAILURE
        }
    }
}

fn run_status(
    data_dir: &Path,
    args: &ProfileArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let path = match profile_path(data_dir, &args.profile) {
        Ok(path) => path,
        Err(message) => {
            let _ = writeln!(stderr, "h-agent auth email: {message}");
            return EXIT_FAILURE;
        }
    };
    match load_profile(data_dir, &args.profile) {
        Ok(None) => {
            if args.json {
                let value = serde_json::json!({"profile": args.profile, "loggedIn": false});
                let _ = writeln!(stdout, "{value}");
            } else {
                let _ = writeln!(stdout, "not logged in (profile {})", args.profile);
            }
            EXIT_OK
        }
        Ok(Some(profile)) => {
            if args.json {
                let value = serde_json::json!({
                    "profile": args.profile,
                    "loggedIn": true,
                    "provider": profile.provider,
                    "tokenUrl": profile.token_url,
                    "clientId": profile.client_id,
                    "hasClientSecret": profile.client_secret.is_some(),
                    "scope": profile.scope,
                    "path": path.display().to_string(),
                });
                let _ = writeln!(stdout, "{value}");
            } else {
                let _ = writeln!(
                    stdout,
                    "logged in; profile {} provider {}; token {}",
                    args.profile,
                    profile.provider,
                    path.display()
                );
            }
            EXIT_OK
        }
        Err(message) => {
            let _ = writeln!(stderr, "h-agent auth email: {message}");
            EXIT_FAILURE
        }
    }
}

fn run_logout(
    data_dir: &Path,
    args: &ProfileArgs,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    match remove_profile(data_dir, &args.profile) {
        Ok(removed) => {
            if args.json {
                let value = serde_json::json!({"profile": args.profile, "removed": removed});
                let _ = writeln!(stdout, "{value}");
            } else if removed {
                let _ = writeln!(stdout, "logged out; removed profile {}", args.profile);
            } else {
                let _ = writeln!(stdout, "not logged in (profile {})", args.profile);
            }
            EXIT_OK
        }
        Err(message) => {
            let _ = writeln!(stderr, "h-agent auth email: {message}");
            EXIT_FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::oauth::percent_decode;
    use super::*;
    use std::io::Read;

    fn spawn_token_endpoint(
        status: u16,
        body: &'static str,
    ) -> (
        String,
        std::sync::Arc<std::sync::Mutex<String>>,
        std::thread::JoinHandle<()>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind token");
        let address = listener.local_addr().expect("addr").to_string();
        let captured = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let log = std::sync::Arc::clone(&captured);
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept token");
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            let head_end = loop {
                let read = stream.read(&mut chunk).expect("read token");
                assert!(read > 0);
                buffer.extend_from_slice(&chunk[..read]);
                if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                    break position + 4;
                }
            };
            let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
            let length = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|value| value.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            while buffer.len() < head_end + length {
                let read = stream.read(&mut chunk).expect("read token body");
                assert!(read > 0);
                buffer.extend_from_slice(&chunk[..read]);
            }
            *log.lock().expect("token log") = format!(
                "{head}\n{}",
                String::from_utf8_lossy(&buffer[head_end..head_end + length])
            );
            let reason = if status == 200 { "OK" } else { "Bad Request" };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).expect("write token");
        });
        (format!("http://{address}/token"), captured, server)
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "h-agent-auth-email-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn spawn_token_sequence(
        responses: Vec<(u16, &'static str)>,
    ) -> (
        String,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        std::thread::JoinHandle<()>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind sequence");
        let address = listener.local_addr().expect("addr").to_string();
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = std::sync::Arc::clone(&captured);
        let server = std::thread::spawn(move || {
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().expect("accept sequence");
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 1024];
                let head_end = loop {
                    let read = stream.read(&mut chunk).expect("read request");
                    assert!(read > 0);
                    buffer.extend_from_slice(&chunk[..read]);
                    if let Some(position) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                        break position + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
                let length = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                while buffer.len() < head_end + length {
                    let read = stream.read(&mut chunk).expect("read body");
                    assert!(read > 0);
                    buffer.extend_from_slice(&chunk[..read]);
                }
                log.lock().expect("sequence log").push(format!(
                    "{head}\n{}",
                    String::from_utf8_lossy(&buffer[head_end..head_end + length])
                ));
                let reason = if status == 200 { "OK" } else { "Bad Request" };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .write_all(response.as_bytes())
                    .expect("write sequence");
            }
        });
        (format!("http://{address}"), captured, server)
    }

    #[test]
    fn device_login_polls_pending_and_slow_down_then_saves_profile() {
        let dir = temp_dir("device");
        let (base, requests, server) = spawn_token_sequence(vec![
            (
                200,
                r#"{"device_code":"dev-secret-1","user_code":"ABCD-EFGH","verification_uri":"https://example.test/device","expires_in":30,"interval":0}"#,
            ),
            (400, r#"{"error":"authorization_pending"}"#),
            (400, r#"{"error":"slow_down"}"#),
            (
                200,
                r#"{"access_token":"access","refresh_token":"refresh-device-1","scope":"offline_access","token_type":"Bearer"}"#,
            ),
        ]);
        let endpoints = Endpoints {
            auth_url: String::new(),
            token_url: format!("{base}/token"),
            device_url: format!("{base}/device"),
            scope: "offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send".to_string(),
            extra: vec![("response_mode", "query")],
        };
        let args = LoginArgs {
            provider: "microsoft".to_string(),
            client_id: "client-id".to_string(),
            client_secret: None,
            profile: "device-work".to_string(),
            tenant: None,
            device: true,
            no_browser: true,
            json: false,
            help: false,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let (profile, path) =
            device_login_flow(&dir, &args, &endpoints, &mut stdout, &mut stderr, None)
                .expect("device login");
        server.join().expect("device server");
        assert_eq!(profile.refresh_token, "refresh-device-1");
        assert_eq!(profile.provider, "microsoft");
        assert!(path.is_file());
        let shown = String::from_utf8_lossy(&stdout);
        assert!(shown.contains("ABCD-EFGH"), "{shown}");
        assert!(shown.contains("https://example.test/device"), "{shown}");
        assert!(!shown.contains("dev-secret-1"), "{shown}");
        assert!(!shown.contains("refresh-device-1"), "{shown}");
        let requests = requests.lock().expect("device requests");
        assert_eq!(requests.len(), 4, "{requests:?}");
        assert!(
            requests[0].starts_with("POST /device HTTP/1.1"),
            "{}",
            requests[0]
        );
        assert!(
            requests[0].contains("client_id=client-id"),
            "{}",
            requests[0]
        );
        assert!(
            requests[1]
                .contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"),
            "{}",
            requests[1]
        );
        assert!(
            requests[1].contains("device_code=dev-secret-1"),
            "{}",
            requests[1]
        );
        let loaded = load_profile(&dir, "device-work")
            .expect("load")
            .expect("profile");
        assert_eq!(loaded, profile);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn device_login_rejects_access_denied_without_saving_profile() {
        let dir = temp_dir("device-denied");
        let (base, _requests, server) = spawn_token_sequence(vec![
            (
                200,
                r#"{"device_code":"dev-secret-2","user_code":"WXYZ-1234","verification_uri":"https://example.test/device","expires_in":30,"interval":0}"#,
            ),
            (
                400,
                r#"{"error":"access_denied","error_description":"declined"}"#,
            ),
        ]);
        let endpoints = Endpoints {
            auth_url: String::new(),
            token_url: format!("{base}/token"),
            device_url: format!("{base}/device"),
            scope: "offline_access".to_string(),
            extra: Vec::new(),
        };
        let args = LoginArgs {
            provider: "microsoft".to_string(),
            client_id: "client-id".to_string(),
            client_secret: None,
            profile: "denied".to_string(),
            tenant: None,
            device: true,
            no_browser: true,
            json: false,
            help: false,
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let error = device_login_flow(&dir, &args, &endpoints, &mut stdout, &mut stderr, None)
            .expect_err("denied device flow must fail");
        server.join().expect("device server");
        assert!(error.contains("authorization denied"), "{error}");
        assert!(load_profile(&dir, "denied").expect("load").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn provider_endpoints_and_authorize_url_include_pkce_and_offline_access() {
        let google = endpoints_for("google", "common").expect("google endpoints");
        assert_eq!(google.scope, "https://mail.google.com/");
        let url = authorize_url(
            &google,
            "client-id",
            "http://127.0.0.1:5555/",
            "state-1",
            "challenge-1",
        );
        assert!(
            url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"),
            "{url}"
        );
        assert!(url.contains("response_type=code"), "{url}");
        assert!(url.contains("client_id=client-id"), "{url}");
        assert!(url.contains("state=state-1"), "{url}");
        assert!(url.contains("code_challenge=challenge-1"), "{url}");
        assert!(url.contains("code_challenge_method=S256"), "{url}");
        assert!(url.contains("access_type=offline"), "{url}");
        assert!(url.contains("prompt=consent"), "{url}");
        let microsoft = endpoints_for("microsoft", "contoso").expect("microsoft endpoints");
        assert!(
            microsoft
                .auth_url
                .contains("/contoso/oauth2/v2.0/authorize"),
            "{}",
            microsoft.auth_url
        );
        assert!(
            microsoft.scope.contains("offline_access"),
            "{}",
            microsoft.scope
        );
        assert!(endpoints_for("yahoo", "common").is_err());
    }

    #[test]
    fn interactive_login_saves_profile_and_never_prints_tokens() {
        let (token_url, request, token_server) = spawn_token_endpoint(
            200,
            r#"{"access_token":"access-1","refresh_token":"refresh-secret-1","scope":"https://mail.google.com/","token_type":"Bearer","expires_in":3600}"#,
        );
        let dir = temp_dir("login");
        let endpoints = Endpoints {
            auth_url: "https://accounts.example.test/auth".to_string(),
            token_url,
            device_url: String::new(),
            scope: "https://mail.google.com/".to_string(),
            extra: vec![("prompt", "consent")],
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let callback =
            std::sync::Arc::new(std::sync::Mutex::new(None::<std::thread::JoinHandle<()>>));
        let callback_slot = std::sync::Arc::clone(&callback);
        let mut opener = move |url: &str| -> Result<(), String> {
            let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
            let mut redirect_uri = String::new();
            let mut state = String::new();
            for pair in query.split('&') {
                let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                match key {
                    "redirect_uri" => redirect_uri = percent_decode(value),
                    "state" => state = percent_decode(value),
                    _ => {}
                }
            }
            let authority = redirect_uri
                .trim_start_matches("http://")
                .trim_end_matches('/')
                .to_string();
            let handle = std::thread::spawn(move || {
                let mut stream =
                    std::net::TcpStream::connect(&authority).expect("connect callback listener");
                write!(
                    stream,
                    "GET /?code=auth-code-1&state={state} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
                )
                .expect("write callback");
                stream.flush().expect("flush callback");
                let mut response = String::new();
                stream.read_to_string(&mut response).expect("read callback");
                assert!(response.contains("200 OK"), "{response}");
            });
            *callback_slot.lock().expect("callback slot") = Some(handle);
            Ok(())
        };
        let args = LoginArgs {
            provider: "google".to_string(),
            client_id: "client-id".to_string(),
            client_secret: Some("client-secret".to_string()),
            profile: "work".to_string(),
            tenant: None,
            device: false,
            no_browser: false,
            json: false,
            help: false,
        };
        let (profile, path) = login_flow(
            &dir,
            &args,
            &endpoints,
            &mut stdout,
            &mut stderr,
            Some(&mut opener),
        )
        .expect("login flow");
        callback
            .lock()
            .expect("callback slot")
            .take()
            .expect("callback thread")
            .join()
            .expect("callback");
        assert_eq!(profile.refresh_token, "refresh-secret-1");
        assert_eq!(profile.provider, "google");
        assert!(path.is_file());
        let shown = String::from_utf8_lossy(&stdout);
        assert!(
            shown.contains("https://accounts.example.test/auth?"),
            "{shown}"
        );
        assert!(!shown.contains("refresh-secret-1"), "{shown}");
        assert!(!shown.contains("client-secret"), "{shown}");
        assert!(!shown.contains("auth-code-1"), "{shown}");
        let request = request.lock().expect("token request");
        assert!(
            request.contains("grant_type=authorization_code"),
            "{request}"
        );
        assert!(request.contains("code=auth-code-1"), "{request}");
        assert!(request.contains("code_verifier="), "{request}");
        assert!(request.contains("client_secret=client-secret"), "{request}");
        token_server.join().expect("token server");
        let loaded = load_profile(&dir, "work")
            .expect("load")
            .expect("saved profile");
        assert_eq!(loaded, profile);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn token_exchange_rejects_missing_refresh_token_and_provider_errors() {
        let (token_url, _request, server) = spawn_token_endpoint(
            200,
            r#"{"access_token":"access-only","token_type":"Bearer"}"#,
        );
        let error = exchange_code(
            &token_url,
            "client-id",
            None,
            "code",
            "http://127.0.0.1:5/",
            "verifier",
        )
        .err()
        .expect("missing refresh token must fail");
        assert!(error.contains("refresh_token"), "{error}");
        server.join().expect("server");

        let (token_url, _request, server) = spawn_token_endpoint(
            400,
            r#"{"error":"invalid_grant","error_description":"code expired"}"#,
        );
        let error = exchange_code(
            &token_url,
            "client-id",
            None,
            "code",
            "http://127.0.0.1:5/",
            "verifier",
        )
        .err()
        .expect("provider error must fail");
        assert!(error.contains("invalid_grant"), "{error}");
        assert!(error.contains("code expired"), "{error}");
        server.join().expect("server");
    }

    #[test]
    fn status_and_logout_never_print_profile_secrets() {
        let dir = temp_dir("status");
        let profile = EmailOAuthProfile {
            v: 1,
            provider: "microsoft".to_string(),
            token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token".to_string(),
            client_id: "client-id".to_string(),
            client_secret: Some("client-secret".to_string()),
            refresh_token: "refresh-secret-2".to_string(),
            scope: Some("offline_access".to_string()),
        };
        save_profile(&dir, "work", &profile).expect("save");
        for json in [false, true] {
            let mut args = vec![
                "status".to_string(),
                "--profile".to_string(),
                "work".to_string(),
            ];
            if json {
                args.push("--json".to_string());
            }
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let code = run_in_with(&dir, &args, &mut stdout, &mut stderr, None);
            assert_eq!(code, EXIT_OK, "{}", String::from_utf8_lossy(&stderr));
            let shown = String::from_utf8_lossy(&stdout);
            assert!(!shown.contains("refresh-secret-2"), "{shown}");
            assert!(!shown.contains("client-secret"), "{shown}");
            assert!(shown.contains("work"), "{shown}");
        }
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_in_with(
            &dir,
            &[
                "logout".to_string(),
                "--profile".to_string(),
                "work".to_string(),
            ],
            &mut stdout,
            &mut stderr,
            None,
        );
        assert_eq!(code, EXIT_OK);
        assert!(!profile_path(&dir, "work").expect("path").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
