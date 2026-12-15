//! OAuth 2.0 login for providers that issue bearer access tokens.
//!
//! Two flows are supported, both configured by the operator rather than by a
//! vendor name: RFC 8628 device authorization (`deviceAuthorizationUrl`) and
//! loopback authorization-code + PKCE (`authorizeUrl`). A `preset` fills the
//! public client registration for known subscriptions; without one the operator
//! registers an application and fills the section. GitHub Copilot adds a second
//! token exchange on top of its device flow, and Anthropic's copy-code flow is
//! reachable through `--manual-code`.
//!
//! Tokens live in `<dataDir>/oauth/<canonical-line>.json`, one file per built-in line;
//! an explicit `oauth.tokenFile` still names a single file. The file holds the
//! refresh token, so it is written atomically and, on Unix, mode 0600. A legacy
//! `<dataDir>/oauth.json` is read only when its recorded preset matches the
//! active line, so an old single-file login keeps working without becoming a
//! credential another line can borrow. The access token is refreshed lazily by
//! [`token_source`], which is called once per LLM request: a long-lived
//! `haijiawe web` process does not pin an expired token.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use haijiawe_config::{Config, OAuthConfig};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
const TOKEN_TIMEOUT: Duration = Duration::from_secs(30);
/// Refresh five minutes before the reported expiry so a token cannot die
/// between the expiry check and the provider receiving the request.
const REFRESH_SKEW_SECS: i64 = 5 * 60;
/// Header of the DPAPI blob this CLI has always written. It keeps its old
/// spelling because it is a file format marker, not the product name: changing
/// it would make every credential file on disk unreadable, and the reader below
/// distinguishes an encrypted blob from plaintext by exactly these bytes.
const DPAPI_MAGIC: &[u8] = b"AGENT_EVOLUTION-DPAPI-1\n";
const CHATGPT_AUTH_CLAIM: &str = "https://api.openai.com/auth";
/// GitHub Copilot names an account host in the short-lived token's `proxy-ep`
/// parameter. This is the documented individual fallback when it does not.
const COPILOT_FALLBACK_BASE: &str = "https://api.individual.githubcopilot.com";
const COPILOT_UA: &str = "GitHubCopilotChat/0.35.0";
const COPILOT_EDITOR: &str = "vscode/1.107.0";
const COPILOT_PLUGIN: &str = "copilot-chat/0.35.0";
/// Anthropic's copy-code flow redirects to a page the CLI never owns; the user
/// copies the resulting `code#state` back into the terminal.
const ANTHROPIC_MANUAL_REDIRECT: &str = "https://platform.claude.com/oauth/code/callback";
/// WorkBuddy / CodeBuddy subscription backend. Its browser authorization is a
/// state + poll pair, not RFC 8628; the CLI presents the CodeBuddy identity.
const WORKBUDDY_CN_BACKEND: &str = "https://copilot.tencent.com";
const WORKBUDDY_CN_DOMAIN: &str = "www.codebuddy.cn";
const WORKBUDDY_INTL_BACKEND: &str = "https://www.workbuddy.ai";
const WORKBUDDY_INTL_DOMAIN: &str = "www.workbuddy.ai";
const WORKBUDDY_UA: &str = "CLI/2.63.2 CodeBuddy/2.63.2";
const WORKBUDDY_POLL_INTERVAL: Duration = Duration::from_millis(1500);
const WORKBUDDY_LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
/// ZCode's CLI OAuth control plane. It is not RFC 6749: `init` returns a flow
/// id and an authorize URL, and `poll` returns the provider's own token block
/// once the browser has approved the flow.
const GLM_OAUTH_BASE: &str = "https://zcode.z.ai/api/v1";
const GLM_CN_BUSINESS: &str = "https://bigmodel.cn";
const GLM_INTL_BUSINESS: &str = "https://api.z.ai";
/// The key this CLI creates on the account. It is deliberately different from
/// DSH's `dsh-glm-coding-plan` so the two clients do not rotate each other's
/// key.
const GLM_KEY_NAME: &str = "haijiawe-glm-coding-plan";
const GLM_LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

mod login;
mod runtime;
mod support;

use login::*;
use support::*;

pub use login::{
    accounts_for_line, login_oauth, remove_custom_api_key, run, save_api_key, save_custom_api_key,
    save_token_for, stored_preset, AccountCredential,
};
pub use runtime::{base_url_source, token_source, Runtime, StoredToken};
pub(crate) use support::{
    base64url, form_encode, open_browser, percent_decode, protect, random_token,
    restrict_permissions, unprotect, url_encode, wait_for_code, workbuddy_chat_headers,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::thread::JoinHandle;

    fn config(token_url: &str) -> Config {
        let mut cfg = Config::defaults();
        cfg.data_dir = std::env::temp_dir().to_string_lossy().into_owned();
        cfg.oauth = OAuthConfig {
            client_id: "client-1".to_string(),
            token_url: token_url.to_string(),
            authorize_url: "http://127.0.0.1:9/authorize".to_string(),
            scope: "read write".to_string(),
            ..OAuthConfig::default()
        };
        cfg
    }

    /// Serves exactly one request and returns its body to the caller.
    fn serve_once(response: String) -> (String, JoinHandle<String>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("timeout");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut request = String::new();
            let mut content_length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                if let Some(value) = line
                    .strip_prefix("content-length:")
                    .or_else(|| line.strip_prefix("Content-Length:"))
                {
                    content_length = value.trim().parse().unwrap_or(0);
                }
                request.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0u8; content_length];
            let _ = reader.read_exact(&mut body);
            let body = String::from_utf8_lossy(&body).into_owned();
            let _ = stream.write_all(response.as_bytes());
            body
        });
        (format!("http://{addr}/token"), handle)
    }

    fn response(json: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
            json.len()
        )
    }

    /// Serve one request per response and return the raw request heads plus
    /// bodies, so a test can assert paths and form fields.
    fn serve_script(responses: Vec<String>) -> (String, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for response in responses {
                let (mut stream, _) = listener.accept().expect("accept");
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .expect("timeout");
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut request = String::new();
                let mut content_length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    if let Some(value) = line
                        .strip_prefix("content-length:")
                        .or_else(|| line.strip_prefix("Content-Length:"))
                    {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                    request.push_str(&line);
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut body = vec![0u8; content_length];
                let _ = reader.read_exact(&mut body);
                request.push_str(&String::from_utf8_lossy(&body));
                let _ = stream.write_all(response.as_bytes());
                requests.push(request);
            }
            requests
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn openai_codex_device_flow_extracts_the_account_claim() {
        let jwt = format!(
            "{}.{}.sig",
            base64url(br#"{"alg":"none"}"#),
            base64url(
                r#"{"https://api.openai.com/auth":{"chatgpt_account_id":"acct-42"}}"#.as_bytes()
            )
        );
        let responses = vec![
            response(r#"{"device_auth_id":"dev-1","user_code":"CODE-1","interval":0}"#),
            response(r#"{"authorization_code":"auth-code","code_verifier":"verifier-1"}"#),
            response(&format!(
                r#"{{"access_token":"{jwt}","refresh_token":"refresh-1","expires_in":3600}}"#
            )),
        ];
        let (base, server) = serve_script(responses);
        let mut cfg = config(&format!("{base}/oauth-token"));
        cfg.oauth = OAuthConfig {
            preset: "openai-codex".to_string(),
            device_authorization_url: format!("{base}/usercode"),
            device_token_url: format!("{base}/device-token"),
            token_url: format!("{base}/oauth-token"),
            ..OAuthConfig::default()
        };
        let runtime = Runtime::from_config(&cfg).expect("runtime");
        let mut out = Vec::new();
        let token = login_codex_device(&runtime, false, &mut out).expect("device login");
        assert_eq!(token.access_token, jwt);
        assert_eq!(token.refresh_token, "refresh-1");
        assert_eq!(token.preset, "openai-codex");
        assert_eq!(token.account_id, "acct-42");
        assert_eq!(token.client_id, "app_EMoamEEZ73f0CkXaXp7hrann");
        let stdout = String::from_utf8(out).expect("utf8");
        assert!(stdout.contains("code: CODE-1"), "{stdout}");
        assert!(stdout.contains("auth.openai.com/codex/device"), "{stdout}");
        let requests = server.join().expect("server");
        assert_eq!(requests.len(), 3);
        assert!(requests[0].contains("/usercode"), "{}", requests[0]);
        assert!(requests[0].contains("app_EMoamEEZ73f0CkXaXp7hrann"));
        assert!(requests[1].contains("/device-token"), "{}", requests[1]);
        assert!(requests[1].contains("dev-1"));
        assert!(requests[1].contains("CODE-1"));
        assert!(requests[2].contains("/oauth-token"), "{}", requests[2]);
        assert!(requests[2]
            .contains("redirect_uri=https%3A%2F%2Fauth.openai.com%2Fdeviceauth%2Fcallback"));
    }

    #[test]
    fn minimax_code_device_flow_sends_pkce_and_reuses_the_verifier() {
        let responses = vec![
            response(
                r#"{"device_code":"mm-dev","user_code":"MM-CODE","verification_uri":"https://account.minimax.cn/device","interval":0,"expires_in":600}"#,
            ),
            response(
                r#"{"access_token":"mm-token","refresh_token":"mm-refresh","expires_in":3600,"token_type":"Bearer"}"#,
            ),
        ];
        let (base, server) = serve_script(responses);
        let mut cfg = config(&format!("{base}/token"));
        cfg.oauth = OAuthConfig {
            preset: "minimax-code".to_string(),
            device_authorization_url: format!("{base}/device"),
            token_url: format!("{base}/token"),
            ..OAuthConfig::default()
        };
        let runtime = Runtime::from_config(&cfg).expect("runtime");
        let start = runtime.device_start().expect("device start");
        assert_eq!(start.user_code, "MM-CODE");
        let token = runtime.poll_device(&start).expect("device poll");
        assert_eq!(token.access_token, "mm-token");
        let requests = server.join().expect("server");
        assert_eq!(requests.len(), 2);
        assert!(
            requests[0].contains("code_challenge_method=S256"),
            "{}",
            requests[0]
        );
        assert!(requests[1].contains("code_verifier="), "{}", requests[1]);
        let challenge = requests[0]
            .split("code_challenge=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .expect("challenge");
        let verifier = requests[1]
            .split("code_verifier=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .expect("verifier");
        assert_eq!(
            challenge,
            base64url(&haijiawe_core::sha256_bytes(verifier.as_bytes()))
        );
    }

    #[test]
    fn glm_coding_plan_walks_the_zcode_flow_and_exchanges_a_key() {
        let expires = unix_now() + 600;
        let responses = vec![
            response(&format!(
                r#"{{"code":0,"data":{{"flow_id":"flow-1","authorize_url":"https://bigmodel.cn/login?appId=zcode","expires_at":{expires},"poll_interval_sec":1}}}}"#
            )),
            response(
                r#"{"code":0,"data":{"status":"ready","bigmodel":{"access_token":"oauth-1"},"user":{"email":"glm@example.com","user_id":"u-1"}}}"#,
            ),
            response(
                r#"{"code":0,"data":{"organizations":[{"id":"org-1","name":"默认机构","projects":[{"id":"proj-1","name":"默认项目"}]}]}}"#,
            ),
            response(
                r#"{"code":0,"data":{"apiKeys":[{"name":"haijiawe-glm-coding-plan","apiKey":"key-1"}]}}"#,
            ),
            response(r#"{"code":0,"data":{"secretKey":"secret-1"}}"#),
        ];
        let (base, server) = serve_script(responses);
        let mut cfg = config(&format!("{base}/token"));
        cfg.oauth = OAuthConfig {
            preset: "glm-coding-plan".to_string(),
            ..OAuthConfig::default()
        };
        let runtime = Runtime::from_config(&cfg).expect("runtime");
        let flow = runtime.glm_init(&base, "cn").expect("init");
        assert_eq!(flow.flow_id, "flow-1");
        assert_eq!(flow.poll_token.len(), 64);
        let auth = runtime
            .glm_poll(&base, &flow, "cn")
            .expect("poll")
            .expect("ready");
        assert_eq!(auth.access_token, "oauth-1");
        assert_eq!(auth.email, "glm@example.com");
        let key = runtime
            .glm_exchange(&base, "cn", &auth.access_token)
            .expect("exchange");
        assert_eq!(key, "key-1.secret-1");
        let requests = server.join().expect("server");
        assert_eq!(requests.len(), 5);
        assert!(
            requests[0].starts_with("POST /oauth/cli/init"),
            "{}",
            requests[0]
        );
        assert!(
            requests[0].contains(r#""provider":"bigmodel""#),
            "{}",
            requests[0]
        );
        assert!(
            requests[0].contains("Authorization: Bearer "),
            "{}",
            requests[0]
        );
        assert!(
            requests[1].starts_with("GET /oauth/cli/poll/flow-1"),
            "{}",
            requests[1]
        );
        assert!(
            requests[1].contains("Authorization: Bearer "),
            "{}",
            requests[1]
        );
        assert!(requests[2].contains("/api/biz/customer/getCustomerInfo"));
        assert!(
            requests[2].contains("Authorization: oauth-1\r\n"),
            "{}",
            requests[2]
        );
        assert!(requests[3].contains("/organization/org-1/projects/proj-1/api_keys"));
        assert!(requests[4].contains("/api_keys/copy/key-1"));
    }

    #[test]
    fn github_copilot_exchanges_the_github_token_for_a_short_lived_token() {
        let (base, server) = serve_script(vec![response(
            r#"{"token":"copilot-1","expires_at":2000000000,"proxy-ep":"proxy.individual.githubcopilot.com"}"#,
        )]);
        let mut cfg = config(&format!("{base}/github-token"));
        cfg.oauth = OAuthConfig {
            preset: "github-copilot".to_string(),
            device_authorization_url: format!("{base}/device"),
            token_url: format!("{base}/github-token"),
            copilot_token_url: format!("{base}/copilot-token"),
            ..OAuthConfig::default()
        };
        let runtime = Runtime::from_config(&cfg).expect("runtime");
        let token = runtime
            .exchange_copilot_token("gh-token", &StoredToken::default())
            .expect("copilot exchange");
        assert_eq!(token.access_token, "copilot-1");
        assert_eq!(token.refresh_token, "gh-token");
        assert_eq!(token.base_url, "https://api.individual.githubcopilot.com");
        assert_eq!(token.preset, "github-copilot");
        assert!(token.expires_at > unix_now());
        let request = server.join().expect("server").remove(0);
        assert!(request.starts_with("GET /copilot-token"), "{request}");
        assert!(
            request.contains("Authorization: Bearer gh-token"),
            "{request}"
        );
        assert!(
            request.contains("Copilot-Integration-Id: vscode-chat"),
            "{request}"
        );
    }

    #[test]
    fn github_copilot_refresh_reuses_the_github_token() {
        let dir =
            std::env::temp_dir().join(format!("haijiawe-oauth-test-{}", random_token(6).unwrap()));
        fs::create_dir_all(&dir).expect("dir");
        let token_file = dir.join("oauth.json");
        fs::write(
            &token_file,
            r#"{"accessToken":"old-copilot","refreshToken":"gh-token","preset":"github-copilot","expiresAt":1}"#,
        )
        .expect("seed");
        let (base, server) = serve_script(vec![response(
            r#"{"token":"new-copilot","expires_at":2000000000,"proxy-ep":"proxy.enterprise.example.com"}"#,
        )]);
        let mut cfg = config(&format!("{base}/github-token"));
        cfg.oauth = OAuthConfig {
            preset: "github-copilot".to_string(),
            token_url: format!("{base}/github-token"),
            copilot_token_url: format!("{base}/copilot-token"),
            token_file: token_file.to_string_lossy().into_owned(),
            ..OAuthConfig::default()
        };
        let runtime = Runtime::from_config(&cfg).expect("runtime");
        assert_eq!(runtime.access_token().expect("token"), "new-copilot");
        let request = server.join().expect("server").remove(0);
        assert!(
            request.contains("Authorization: Bearer gh-token"),
            "{request}"
        );
        let saved = runtime.load_token().expect("saved");
        assert_eq!(saved.refresh_token, "gh-token");
        assert_eq!(saved.base_url, "https://api.enterprise.example.com");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn workbuddy_browser_payload_keeps_its_deployment_and_millisecond_expiry() {
        let token = parse_workbuddy_credential(
            r#"{"code":0,"data":{"auth":{"accessToken":"a-1","refreshToken":"r-1","expiresAt":1900000000000,"domain":"www.workbuddy.ai"},"account":{"uid":"u-1"}}}"#,
            WORKBUDDY_CN_BACKEND,
            WORKBUDDY_CN_DOMAIN,
        )
        .expect("credential");
        assert_eq!(token.preset, "workbuddy");
        assert_eq!(token.access_token, "a-1");
        assert_eq!(token.refresh_token, "r-1");
        assert_eq!(token.expires_at, 1_900_000_000);
        assert_eq!(token.domain, "www.workbuddy.ai");
        assert_eq!(token.backend, "https://www.workbuddy.ai");
        assert_eq!(token.base_url, "https://www.workbuddy.ai/v2");
        assert_eq!(token.account_id, "u-1");
    }

    #[test]
    fn workbuddy_refresh_replaces_the_token_and_keeps_the_identity() {
        let dir =
            std::env::temp_dir().join(format!("haijiawe-oauth-test-{}", random_token(6).unwrap()));
        fs::create_dir_all(&dir).expect("dir");
        let token_file = dir.join("oauth.json");
        let (base, server) = serve_script(vec![response(
            r#"{"code":0,"data":{"accessToken":"new-access","refreshToken":"new-refresh","expiresIn":3600,"domain":"www.codebuddy.cn"}}"#,
        )]);
        fs::write(
            &token_file,
            format!(
                r#"{{"accessToken":"old-access","refreshToken":"old-refresh","expiresAt":1,"preset":"workbuddy","accountId":"u-1","domain":"www.codebuddy.cn","backend":"{base}","baseUrl":"{base}/v2"}}"#
            ),
        )
        .expect("seed");
        let mut cfg = config(&format!("{base}/unused"));
        cfg.oauth = OAuthConfig {
            preset: "workbuddy".to_string(),
            token_file: token_file.to_string_lossy().into_owned(),
            ..OAuthConfig::default()
        };
        let runtime = Runtime::from_config(&cfg).expect("runtime");
        assert_eq!(runtime.access_token().expect("refresh"), "new-access");
        let request = server.join().expect("server").remove(0);
        assert!(
            request.starts_with("POST /v2/plugin/auth/token/refresh"),
            "{request}"
        );
        assert!(
            request.contains("Authorization: Bearer old-access"),
            "{request}"
        );
        assert!(
            request.contains("x-refresh-token: old-refresh"),
            "{request}"
        );
        assert!(
            request.contains("x-auth-refresh-source: plugin"),
            "{request}"
        );
        let saved = runtime.load_token().expect("saved");
        assert_eq!(saved.access_token, "new-access");
        assert_eq!(saved.refresh_token, "new-refresh");
        assert_eq!(saved.account_id, "u-1");
        assert_eq!(saved.backend, base);
        assert_eq!(saved.domain, "www.codebuddy.cn");
        assert!(saved.expires_at > unix_now());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manual_authorization_accepts_the_shapes_anthropic_shows() {
        assert_eq!(
            parse_manual_authorization("abc#xyz").expect("code#state"),
            ("abc".to_string(), "xyz".to_string())
        );
        assert_eq!(
            parse_manual_authorization(
                "https://platform.claude.com/oauth/code/callback?code=abc&state=xyz"
            )
            .expect("url"),
            ("abc".to_string(), "xyz".to_string())
        );
        assert_eq!(
            parse_manual_authorization("abc").expect("bare"),
            ("abc".to_string(), String::new())
        );
    }

    #[test]
    fn copilot_base_url_is_derived_from_proxy_ep() {
        assert_eq!(
            copilot_base_from_token("proxy.individual.githubcopilot.com"),
            "https://api.individual.githubcopilot.com"
        );
        assert_eq!(
            copilot_base_from_token(""),
            "https://api.individual.githubcopilot.com"
        );
    }

    #[test]
    fn anthropic_preset_exchanges_a_json_code_and_state() {
        let (base, server) = serve_script(vec![response(
            r#"{"access_token":"sk-ant-oat-1","refresh_token":"r-1","expires_in":3600}"#,
        )]);
        let mut cfg = config(&format!("{base}/token"));
        cfg.oauth = OAuthConfig {
            preset: "anthropic".to_string(),
            token_url: format!("{base}/token"),
            ..OAuthConfig::default()
        };
        let runtime = Runtime::from_config(&cfg).expect("runtime");
        let token = runtime
            .exchange_code(
                "code-1",
                "http://localhost:53692/callback",
                "verifier-1",
                "verifier-1",
            )
            .expect("code exchange");
        assert_eq!(token.access_token, "sk-ant-oat-1");
        assert_eq!(token.preset, "anthropic");
        let request = server.join().expect("server").remove(0);
        assert!(
            request.contains("Content-Type: application/json"),
            "{request}"
        );
        assert!(
            request.contains(r#""grant_type":"authorization_code""#),
            "{request}"
        );
        assert!(request.contains(r#""state":"verifier-1""#), "{request}");
        assert!(
            request.contains(r#""code_verifier":"verifier-1""#),
            "{request}"
        );
        assert!(
            request.contains("9d1c250a-e61b-44d9-88ed-5944d1962f5e"),
            "{request}"
        );
    }

    #[test]
    fn openrouter_preset_exchanges_a_code_for_a_permanent_key() {
        let (base, server) = serve_script(vec![response(r#"{"key":"sk-or-v1-permanent"}"#)]);
        let mut cfg = config(&format!("{base}/keys"));
        cfg.oauth = OAuthConfig {
            preset: "openrouter".to_string(),
            token_url: format!("{base}/keys"),
            ..OAuthConfig::default()
        };
        let runtime = Runtime::from_config(&cfg).expect("runtime");
        let token = runtime
            .exchange_code("code-1", "http://127.0.0.1:1/callback", "verifier-1", "")
            .expect("key exchange");
        assert_eq!(token.access_token, "sk-or-v1-permanent");
        assert_eq!(token.preset, "openrouter");
        assert_eq!(token.refresh_token, "");
        let request = server.join().expect("server").remove(0);
        assert!(
            request.contains(r#""code_challenge_method":"S256""#),
            "{request}"
        );
        assert!(
            request.contains(r#""code_verifier":"verifier-1""#),
            "{request}"
        );
    }

    #[test]
    fn refresh_uses_the_refresh_token_and_persists_rotation() {
        let dir =
            std::env::temp_dir().join(format!("haijiawe-oauth-test-{}", random_token(6).unwrap()));
        fs::create_dir_all(&dir).expect("dir");
        let token_file = dir.join("oauth.json");
        fs::write(
            &token_file,
            r#"{"accessToken":"old","refreshToken":"old-refresh","expiresAt":1}"#,
        )
        .expect("seed token");
        let (url, server) = serve_once(response(
            r#"{"access_token":"new-access","refresh_token":"new-refresh","expires_in":3600,"token_type":"Bearer"}"#,
        ));
        let mut cfg = config(&url);
        cfg.oauth.token_file = token_file.to_string_lossy().into_owned();
        let runtime = Runtime::from_config(&cfg).expect("runtime");
        assert_eq!(runtime.access_token().expect("token"), "new-access");
        let body = server.join().expect("server");
        assert!(body.contains("grant_type=refresh_token"), "{body}");
        assert!(body.contains("refresh_token=old-refresh"), "{body}");
        assert!(body.contains("client_id=client-1"), "{body}");
        let saved = runtime.load_token().expect("load token");
        assert_eq!(saved.refresh_token, "new-refresh");
        assert!(saved.expires_at > unix_now());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_expired_token_without_a_refresh_token_is_refused() {
        let dir =
            std::env::temp_dir().join(format!("haijiawe-oauth-test-{}", random_token(6).unwrap()));
        fs::create_dir_all(&dir).expect("dir");
        let token_file = dir.join("oauth.json");
        fs::write(&token_file, r#"{"accessToken":"old","expiresAt":1}"#).expect("seed");
        let mut cfg = config("http://127.0.0.1:9/token");
        cfg.oauth.token_file = token_file.to_string_lossy().into_owned();
        let err = Runtime::from_config(&cfg)
            .expect("runtime")
            .access_token()
            .expect_err("must refuse");
        assert!(err.contains("no refresh token"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_token_from_another_preset_is_not_sent() {
        let dir =
            std::env::temp_dir().join(format!("haijiawe-oauth-test-{}", random_token(6).unwrap()));
        fs::create_dir_all(&dir).expect("dir");
        let token_file = dir.join("oauth.json");
        fs::write(
            &token_file,
            r#"{"accessToken":"one-line-secret","preset":"openai-codex"}"#,
        )
        .expect("seed");
        let mut cfg = config("http://127.0.0.1:9/token");
        cfg.oauth.preset = "anthropic".to_string();
        cfg.oauth.token_file = token_file.to_string_lossy().into_owned();
        let err = Runtime::from_config(&cfg)
            .expect("runtime")
            .access_token()
            .expect_err("must refuse a foreign token");
        assert!(err.contains("belongs to"), "{err}");
        assert!(!err.contains("one-line-secret"), "{err}");

        fs::write(
            &token_file,
            r#"{"accessToken":"right-line","preset":"anthropic"}"#,
        )
        .expect("seed");
        assert_eq!(
            Runtime::from_config(&cfg)
                .expect("runtime")
                .access_token()
                .expect("matching token"),
            "right-line"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_explicit_token_file_does_not_fall_back_to_the_legacy_file() {
        let dir =
            std::env::temp_dir().join(format!("haijiawe-oauth-test-{}", random_token(6).unwrap()));
        fs::create_dir_all(&dir).expect("dir");
        let legacy = dir.join("oauth.json");
        fs::write(
            &legacy,
            r#"{"accessToken":"legacy-anthropic","preset":"anthropic"}"#,
        )
        .expect("seed legacy token");

        let explicit = dir.join("explicit.json");
        let mut cfg = config("http://127.0.0.1:9/token");
        cfg.data_dir = dir.to_string_lossy().into_owned();
        cfg.oauth = OAuthConfig {
            preset: "anthropic".to_string(),
            token_file: explicit.to_string_lossy().into_owned(),
            ..OAuthConfig::default()
        };
        let runtime = Runtime::from_config(&cfg).expect("runtime");
        assert_eq!(runtime.token_file(), explicit);
        assert!(
            runtime
                .access_token()
                .expect_err("an explicit path must not borrow a legacy token")
                .contains("not logged in"),
            "the error must name the missing explicit file"
        );

        fs::write(
            &explicit,
            r#"{"accessToken":"explicit-anthropic","preset":"anthropic"}"#,
        )
        .expect("seed explicit token");
        assert_eq!(
            Runtime::from_config(&cfg)
                .expect("runtime")
                .access_token()
                .expect("explicit token"),
            "explicit-anthropic"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_callers_refresh_once() {
        let dir =
            std::env::temp_dir().join(format!("haijiawe-oauth-test-{}", random_token(6).unwrap()));
        fs::create_dir_all(&dir).expect("dir");
        let token_file = dir.join("oauth.json");
        fs::write(
            &token_file,
            r#"{"accessToken":"old","refreshToken":"old-refresh","expiresAt":1}"#,
        )
        .expect("seed token");
        let (url, server) = serve_once(response(
            r#"{"access_token":"new-access","refresh_token":"new-refresh","expires_in":3600}"#,
        ));
        let mut cfg = config(&url);
        cfg.oauth.token_file = token_file.to_string_lossy().into_owned();
        let runtime = Arc::new(Runtime::from_config(&cfg).expect("runtime"));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let runtime = Arc::clone(&runtime);
                std::thread::spawn(move || runtime.access_token())
            })
            .collect();
        for thread in threads {
            assert_eq!(thread.join().expect("thread").expect("token"), "new-access");
        }
        let body = server.join().expect("server");
        assert!(body.contains("grant_type=refresh_token"), "{body}");
        let saved = runtime.load_token().expect("load token");
        assert_eq!(saved.access_token, "new-access");
        assert_eq!(saved.refresh_token, "new-refresh");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pkce_challenge_is_base64url_of_sha256() {
        // RFC 7636 Appendix B.
        assert_eq!(
            base64url(&haijiawe_core::sha256_bytes(
                b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
            )),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert!(!base64url(b"any carnal pleasure.").contains('='));
    }

    #[test]
    fn redirect_must_be_a_loopback_url_with_an_explicit_port() {
        let parsed = Redirect::parse("http://127.0.0.1:0/callback").expect("parse");
        assert_eq!(parsed.port, 0);
        assert_eq!(parsed.path, "/callback");
        assert!(Redirect::parse("http://example.com:8080/callback").is_err());
        assert!(Redirect::parse("http://127.0.0.1/callback").is_err());
    }

    #[test]
    fn callback_code_is_returned_only_for_the_expected_state() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let addr = listener.local_addr().expect("addr");
        let client = std::thread::spawn(move || {
            let mut stream = TcpStream::connect(addr).expect("connect");
            stream
                .write_all(
                    b"GET /callback?code=the-code&state=the-state HTTP/1.1\r\nHost: x\r\n\r\n",
                )
                .expect("write");
            let mut reply = String::new();
            let _ = stream.read_to_string(&mut reply);
            reply
        });
        let code = wait_for_code(&listener, "/callback", "the-state").expect("code");
        assert_eq!(code, "the-code");
        assert!(client.join().expect("client").starts_with("HTTP/1.1 200"));
    }
}
