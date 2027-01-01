//! `email`: IMAP/SMTP mail through operator-configured endpoints.
//!
//! Credentials and hosts come from `H_AGENT_EMAIL_*` environment variables, never
//! from tool arguments: `H_AGENT_EMAIL_ADDRESS`, one of `H_AGENT_EMAIL_PASSWORD`,
//! `H_AGENT_EMAIL_OAUTH_TOKEN`, or a refresh-token trio
//! (`H_AGENT_EMAIL_OAUTH_REFRESH_TOKEN`, `H_AGENT_EMAIL_OAUTH_TOKEN_URL`,
//! `H_AGENT_EMAIL_OAUTH_CLIENT_ID`, optional `H_AGENT_EMAIL_OAUTH_CLIENT_SECRET`
//! and `H_AGENT_EMAIL_OAUTH_SCOPE`), and at least one of
//! `H_AGENT_EMAIL_IMAP_HOST` / `H_AGENT_EMAIL_SMTP_HOST`. A static OAuth token or
//! a refreshed access token makes IMAP and SMTP authenticate with SASL XOAUTH2
//! instead of LOGIN/PLAIN; refreshed tokens are cached in memory until near expiry.
//! `H_AGENT_EMAIL_IMAP_SECURITY` / `H_AGENT_EMAIL_SMTP_SECURITY` choose
//! `implicit` (default; ports 993/465), `starttls` (ports 143/587) or an
//! explicit `none` (ports 143/25; credentials in cleartext, only for local or
//! test servers you trust). Optional `H_AGENT_EMAIL_CA_FILE` adds private roots
//! to the public TLS bundle. `H_AGENT_EMAIL_IMAP_PORT` / `H_AGENT_EMAIL_SMTP_PORT`
//! override the security-specific defaults.
//!
//! Actions are `list`, `search` (latest headers in a mailbox, with an optional
//! IMAP query over from/to/subject/body/text/dates/sizes/flags), `read` (one
//! UID's plain-text body plus attachment summary), `send` (UTF-8 mail with an
//! optional HTML alternative, optional workspace attachments), `draft` (append
//! to Drafts), `mark` (read/unread), `move`, `delete` (UID EXPUNGE) and
//! `attachment` (save one attachment inside the workspace). IMAP reads use
//! `EXAMINE` and `BODY.PEEK`, so inspecting mail never marks it seen; mutating
//! actions use `SELECT` and are subject to the tool policy's approval.

#[path = "email/oauth.rs"]
pub mod oauth;
#[path = "email/query.rs"]
mod query;
#[cfg(test)]
use oauth::oauth_form_encode;
pub use oauth::{
    load_profile, profile_path, remove_profile, save_profile, validate_profile_name,
    EmailOAuthProfile, OAuthRefreshConfig,
};

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::contract::{decode_args, Call, Result, ERR_BAD_ARGS};
use crate::receipt::{Claim, Lookup, Receipts};
use crate::truncate::{truncate, Limits};
use crate::Tool;

/// The configured mail server could not be reached or rejected the operation.
pub const CODE_EMAIL_FAILED: &str = "email_failed";
/// The action needs an endpoint that was not configured.
pub const CODE_EMAIL_UNAVAILABLE: &str = "email_unavailable";

const DEFAULT_IMAP_PORT: u16 = 993;
const DEFAULT_IMAP_STARTTLS_PORT: u16 = 143;
const DEFAULT_IMAP_PLAINTEXT_PORT: u16 = 143;
const DEFAULT_SMTP_PORT: u16 = 465;
const DEFAULT_SMTP_STARTTLS_PORT: u16 = 587;
const DEFAULT_SMTP_PLAINTEXT_PORT: u16 = 25;
const MAX_LIMIT: usize = 50;
const DEFAULT_LIMIT: usize = 10;
const MAX_RECIPIENTS: usize = 20;
const MAX_SUBJECT_CHARS: usize = 900;
const MAX_BODY_BYTES: usize = 200_000;
const MAX_ATTACHMENTS: usize = 10;
const MAX_ATTACHMENT_BYTES: usize = 10 << 20;
const MAX_OUTGOING_ATTACHMENT_BYTES: usize = 20 << 20;
const MAX_MESSAGE_BYTES: usize = 32 << 20;
const MAX_MAILBOXES: usize = 200;
const CONNECT_DEADLINE: Duration = Duration::from_secs(90);

/// How a mail connection obtains TLS: implicit TLS from byte zero (993/465),
/// an explicit `STARTTLS` upgrade after the plaintext greeting (143/587), or
/// an explicit `none` cleartext connection (143/25) for local/test servers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmailSecurity {
    ImplicitTls,
    StartTls,
    Plaintext,
}

impl EmailSecurity {
    fn parse(value: Option<&str>) -> Option<Self> {
        match value.map(str::trim).filter(|value| !value.is_empty()) {
            None => Some(Self::ImplicitTls),
            Some(value) if value.eq_ignore_ascii_case("implicit") => Some(Self::ImplicitTls),
            Some(value) if value.eq_ignore_ascii_case("starttls") => Some(Self::StartTls),
            Some(value) if value.eq_ignore_ascii_case("none") => Some(Self::Plaintext),
            Some(_) => None,
        }
    }
}

/// Operator-provided mail settings. Debug never prints the password.
#[derive(Clone)]
pub struct EmailConfig {
    pub address: String,
    pub password: String,
    /// Optional OAuth bearer token used with SASL XOAUTH2 instead of password
    /// authentication. Never accepted as a tool argument or printed.
    pub oauth_token: Option<String>,
    /// Optional OAuth refresh-token configuration. When `oauth_token` is absent,
    /// each tool call exchanges the refresh token for a short-lived bearer token
    /// (cached until near expiry) before opening IMAP/SMTP.
    pub oauth_refresh: Option<OAuthRefreshConfig>,
    pub imap_host: Option<String>,
    pub imap_port: u16,
    pub imap_security: EmailSecurity,
    pub smtp_host: Option<String>,
    pub smtp_port: u16,
    pub smtp_security: EmailSecurity,
    pub ca_file: Option<PathBuf>,
}

impl std::fmt::Debug for EmailConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmailConfig")
            .field("address", &self.address)
            .field("password", &"<redacted>")
            .field(
                "oauth_token",
                &self.oauth_token.as_ref().map(|_| "<redacted>"),
            )
            .field("oauth_refresh", &self.oauth_refresh)
            .field("imap_host", &self.imap_host)
            .field("imap_port", &self.imap_port)
            .field("imap_security", &self.imap_security)
            .field("smtp_host", &self.smtp_host)
            .field("smtp_port", &self.smtp_port)
            .field("smtp_security", &self.smtp_security)
            .field("ca_file", &self.ca_file)
            .finish()
    }
}

impl EmailConfig {
    /// Read settings from `H_AGENT_EMAIL_*`; `None` when the operator did not
    /// configure an account (or left it incomplete/invalid).
    pub fn from_env() -> Option<Self> {
        Self::from_env_with_dir(None)
    }

    /// Like [`Self::from_env`], but when no credential env var is set, also
    /// loads the saved interactive-login profile `<dataDir>/email/oauth/<profile>.json`
    /// (profile name from `H_AGENT_EMAIL_PROFILE`, default `default`).
    pub fn from_env_with_dir(data_dir: Option<&Path>) -> Option<Self> {
        let var = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        let address = var("H_AGENT_EMAIL_ADDRESS")?;
        let password = var("H_AGENT_EMAIL_PASSWORD");
        let oauth_token = match var("H_AGENT_EMAIL_OAUTH_TOKEN") {
            Some(token) if valid_oauth_token(&token) => Some(token),
            Some(_) => return None,
            None => None,
        };
        let mut oauth_refresh = match var("H_AGENT_EMAIL_OAUTH_REFRESH_TOKEN") {
            Some(refresh_token) if valid_oauth_token(&refresh_token) => {
                let token_url =
                    var("H_AGENT_EMAIL_OAUTH_TOKEN_URL").filter(|url| valid_http_url(url))?;
                let client_id = var("H_AGENT_EMAIL_OAUTH_CLIENT_ID")
                    .filter(|value| valid_oauth_token(value))?;
                let client_secret = match var("H_AGENT_EMAIL_OAUTH_CLIENT_SECRET") {
                    Some(secret) if valid_oauth_token(&secret) => Some(secret),
                    Some(_) => return None,
                    None => None,
                };
                let scope = var("H_AGENT_EMAIL_OAUTH_SCOPE");
                if let Some(scope) = &scope {
                    if !valid_oauth_scope(scope) {
                        return None;
                    }
                }
                Some(OAuthRefreshConfig::new(
                    token_url,
                    client_id,
                    client_secret,
                    refresh_token,
                    scope,
                ))
            }
            Some(_) => return None,
            None => None,
        };
        if password.is_none() && oauth_token.is_none() && oauth_refresh.is_none() {
            if let Some(dir) = data_dir {
                let profile_name = var("H_AGENT_EMAIL_PROFILE").unwrap_or_else(|| "default".into());
                match load_profile(dir, &profile_name) {
                    Ok(Some(profile)) => {
                        oauth_refresh = Some(profile.to_refresh_config());
                    }
                    Ok(None) => {}
                    Err(_) => return None,
                }
            }
        }
        if password.is_none() && oauth_token.is_none() && oauth_refresh.is_none() {
            return None;
        }
        let password = password.unwrap_or_default();
        let imap_host = var("H_AGENT_EMAIL_IMAP_HOST").filter(|host| valid_host(host));
        let smtp_host = var("H_AGENT_EMAIL_SMTP_HOST").filter(|host| valid_host(host));
        if imap_host.is_none() && smtp_host.is_none() {
            return None;
        }
        let imap_security = EmailSecurity::parse(var("H_AGENT_EMAIL_IMAP_SECURITY").as_deref())?;
        let smtp_security = EmailSecurity::parse(var("H_AGENT_EMAIL_SMTP_SECURITY").as_deref())?;
        let imap_default = match imap_security {
            EmailSecurity::ImplicitTls => DEFAULT_IMAP_PORT,
            EmailSecurity::StartTls => DEFAULT_IMAP_STARTTLS_PORT,
            EmailSecurity::Plaintext => DEFAULT_IMAP_PLAINTEXT_PORT,
        };
        let smtp_default = match smtp_security {
            EmailSecurity::ImplicitTls => DEFAULT_SMTP_PORT,
            EmailSecurity::StartTls => DEFAULT_SMTP_STARTTLS_PORT,
            EmailSecurity::Plaintext => DEFAULT_SMTP_PLAINTEXT_PORT,
        };
        let imap_port = port_from_env("H_AGENT_EMAIL_IMAP_PORT", imap_default)?;
        let smtp_port = port_from_env("H_AGENT_EMAIL_SMTP_PORT", smtp_default)?;
        let ca_file = var("H_AGENT_EMAIL_CA_FILE").map(PathBuf::from);
        Some(Self {
            address,
            password,
            oauth_token,
            oauth_refresh,
            imap_host,
            imap_port,
            imap_security,
            smtp_host,
            smtp_port,
            smtp_security,
            ca_file,
        })
    }

    /// Return a copy of this config whose `oauth_token` is a fresh bearer token
    /// when a refresh-token flow is configured and no static token is present.
    /// The refresh cache is shared by all clones of `OAuthRefreshConfig`, so
    /// repeated calls only hit the token endpoint near expiry.
    pub fn with_resolved_oauth(&self) -> std::result::Result<Self, String> {
        let Some(refresh) = self.oauth_refresh.as_ref() else {
            return Ok(self.clone());
        };
        if self.oauth_token.is_some() {
            return Ok(self.clone());
        }
        let token = refresh.access_token(self.ca_file.as_deref())?;
        let mut resolved = self.clone();
        resolved.oauth_token = Some(token);
        Ok(resolved)
    }
}

fn valid_http_url(url: &str) -> bool {
    if url.len() > 2048 || url.bytes().any(|byte| !(0x21..=0x7e).contains(&byte)) {
        return false;
    }
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && h_agent_net::Url::parse(url).is_ok()
}

/// OAuth bearer tokens are single-line printable ASCII; reject anything that
/// could break the SASL exchange before a socket is opened.
pub fn valid_oauth_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 16_384
        && token.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
}

/// OAuth scopes are space-separated printable ASCII; spaces are legal here.
pub fn valid_oauth_scope(scope: &str) -> bool {
    !scope.trim().is_empty()
        && scope.len() <= 4096
        && scope.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
}

fn port_from_env(name: &str, default: u16) -> Option<u16> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => {
            value.trim().parse::<u16>().ok().filter(|port| *port > 0)
        }
        _ => Some(default),
    }
}

fn valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if let Some(inner) = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        return inner.parse::<std::net::Ipv6Addr>().is_ok();
    }
    if host.parse::<std::net::Ipv6Addr>().is_ok() {
        return true;
    }
    host.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        && !host.starts_with('.')
        && !host.ends_with('.')
}

/// Host authority for an http(s) URL: bare IPv6 literals are bracketed once.
fn host_in_url(host: &str) -> String {
    if host.starts_with('[') {
        host.to_string()
    } else if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

/// TLS server name without IPv6 URL brackets; rustls accepts bare IP literals.
fn host_for_tls(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host)
}

#[derive(Deserialize)]
struct EmailArgs {
    action: String,
    #[serde(default)]
    mailbox: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    uid: Option<String>,
    #[serde(default)]
    to: Option<Vec<String>>,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    attachments: Option<Vec<String>>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    seen: Option<bool>,
}

pub struct EmailTool {
    config: EmailConfig,
    limits: Limits,
    receipts: Option<Receipts>,
}

impl EmailTool {
    pub fn new(limits: Limits, config: EmailConfig) -> Self {
        Self {
            config,
            limits,
            receipts: None,
        }
    }

    /// Attach a session-scoped receipt store; `send` then accepts
    /// `idempotencyKey` and replays a finished send instead of mailing twice.
    pub fn with_receipts(mut self, root: PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }
}

impl Tool for EmailTool {
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        let mut schema = json!({
            "type":"object",
            "properties":{
                "action":{"type":"string","enum":["list","search","read","send","draft","mark","move","delete","attachment"],"description":"Mail operation."},
                "mailbox":{"type":"string","description":"Mailbox name for search/read/mark/move/delete/attachment (default INBOX); for draft, the destination mailbox (default Drafts)."},
                "limit":{"type":"integer","minimum":1,"maximum":50,"description":"Number of latest messages for search; default 10."},
                "uid":{"type":"string","description":"IMAP UID for read/mark/move/delete/attachment."},
                "to":{"type":"array","items":{"type":"string"},"description":"Recipient addresses for send (1-20 plain addr-spec) or optional recipients for draft."},
                "subject":{"type":"string","description":"Subject for send/draft."},
                "body":{"type":"string","description":"Plain-text UTF-8 body for send/draft."},
                "html":{"type":"string","description":"Optional HTML body for send/draft; adds a multipart/alternative HTML part and derives plain text when body is omitted."},
                "query":{"type":"string","description":"Optional query for search: ANDed terms such as from:, to:, subject:, body:, text:, since:YYYY-MM-DD, before:YYYY-MM-DD, larger:/smaller: bytes (K/M/G), seen, unseen, flagged, unflagged, quoted phrases, or a leading - to negate."},
                "attachments":{"type":"array","items":{"type":"string"},"description":"Workspace-relative file paths to attach to send/draft (at most 10, 10 MiB each)."},
                "name":{"type":"string","description":"Attachment filename to fetch for attachment action; omit when the message has exactly one attachment."},
                "path":{"type":"string","description":"Workspace-relative destination file path for attachment action."},
                "target":{"type":"string","description":"Destination mailbox for move."},
                "seen":{"type":"boolean","description":"For mark: true marks the message read, false marks it unread."}
            },
            "required":["action"],
            "additionalProperties":false
        });
        schema = crate::receipt::with_key_property(schema, self.receipts.is_some());
        h_agent_llm::ToolSpec {
            name: "email".into(),
            description: "Read or send mail through an operator-configured IMAP/SMTP account \
                (credentials come from H_AGENT_EMAIL_* env vars, password or OAuth XOAUTH2 \
                token, never from arguments; implicit TLS, STARTTLS or explicit none). Actions: \
                list (mailboxes), \
                search (latest message headers in a mailbox, optional query syntax), read (one \
                UID's plain-text body plus attachment names/sizes), send (UTF-8 plain-text \
                and/or HTML message with optional workspace attachments), draft (append to a \
                mailbox, default Drafts), mark (read/unread), move (to target mailbox; uses UID \
                MOVE when advertised, otherwise UID COPY + UID STORE \\Deleted + expunge), delete \
                (UID EXPUNGE when UIDPLUS is advertised, otherwise mailbox EXPUNGE) and attachment \
                (save one attachment into the workspace). Reading \
                uses EXAMINE/BODY.PEEK and never marks mail seen."
                .into(),
            schema,
        }
    }

    fn call(&self, call: Call) -> Result {
        let key = match call.args.get("idempotencyKey") {
            None => "",
            Some(Value::String(value)) => value.trim(),
            Some(_) => {
                return Result::error(ERR_BAD_ARGS, "email: idempotencyKey must be a string.");
            }
        };
        let mut clean_call = call.clone();
        if let Some(object) = clean_call.args.as_object_mut() {
            object.remove("idempotencyKey");
        }
        let run = |call: &Call| -> Result {
            let args: EmailArgs = match decode_args(call) {
                Ok(args) => args,
                Err(result) => return result,
            };
            let config = match self.config.with_resolved_oauth() {
                Ok(config) => config,
                Err(reason) => return failed("email: OAuth token refresh failed", &reason),
            };
            let effective = EmailTool {
                config,
                limits: self.limits,
                receipts: None,
            };
            match args.action.as_str() {
                "list" => effective.list(),
                "search" => effective.search(&args),
                "read" => effective.read(&args),
                "send" => effective.send(&args, &call.workspace),
                "draft" => effective.draft(&args, &call.workspace),
                "mark" => effective.mark(&args),
                "move" => effective.move_message(&args),
                "delete" => effective.delete(&args),
                "attachment" => effective.attachment(&args, &call.workspace),
                other => Result::error(
                    ERR_BAD_ARGS,
                    format!(
                        "email: unknown action {other:?}; use list, search, read, send, draft, mark, move, delete or attachment"
                    ),
                ),
            }
        };
        if key.is_empty() {
            return run(&clean_call);
        }
        let action = clean_call
            .args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !matches!(
            action,
            "send" | "draft" | "mark" | "move" | "delete" | "attachment"
        ) {
            return Result::error(
                ERR_BAD_ARGS,
                "email: idempotencyKey only applies to write actions (send, draft, mark, move, delete, attachment); reading and listing are not recorded.",
            );
        }
        let Some(receipts) = self.receipts.as_ref() else {
            return Result::error(
                crate::receipt::CODE_UNAVAILABLE,
                "email: idempotencyKey is not available in this turn: no receipt store is configured. Run without a key, or use a turn that has a data directory.",
            );
        };
        if !crate::receipt::valid_key(key) {
            return Result::error(
                ERR_BAD_ARGS,
                "email: idempotencyKey must be 1-128 characters from letters, digits, '.', '_', ':' or '-'.",
            );
        }
        let workspace_key = if call.workspace.trim().is_empty() {
            "."
        } else {
            call.workspace.as_str()
        };
        let command = clean_call.args.to_string();
        let scope = format!("email:local:{}", call.approved_escalation);
        let completed = match action {
            "send" => "email send finished",
            "draft" => "email draft finished",
            "mark" => "email mark finished",
            "move" => "email move finished",
            "delete" => "email delete finished",
            _ => "email attachment finished",
        };
        let remedy = match action {
            "send" => "Check the Sent mailbox before using a new key.",
            "draft" => "Check the Drafts mailbox before using a new key.",
            "attachment" => "Check the destination file before using a new key.",
            _ => "Inspect the mailbox before using a new key.",
        };
        match receipts.begin(workspace_key, key, &scope, &command) {
            Ok(Lookup::Fresh(claim)) => Claim::finish_tool(claim, run(&clean_call), completed, remedy),
            Ok(Lookup::Finished(mut result)) => {
                result
                    .meta
                    .insert("idempotentReplay".into(), json!(true));
                result
            }
            Ok(Lookup::Ambiguous) => Result::error(
                crate::receipt::CODE_AMBIGUOUS,
                format!(
                    "email: this idempotencyKey was claimed but no result was recorded; the {action} may have happened. {remedy} Nothing ran now. Use a new key only if you intend to repeat it."
                ),
            ),
            Ok(Lookup::Conflict) => Result::error(
                crate::receipt::CODE_CONFLICT,
                format!(
                    "email: this idempotencyKey was already used for a different mail request. Nothing ran now. Use a different key for this {action}."
                ),
            ),
            Ok(Lookup::Unreadable(reason)) => Result::error(
                crate::receipt::CODE_AMBIGUOUS,
                format!(
                    "email: the receipt for this idempotencyKey cannot be read ({reason}); the previous outcome is unknown and nothing ran now. {remedy}"
                ),
            ),
            Err(err) => Result::error(
                crate::receipt::CODE_AMBIGUOUS,
                format!("email: could not claim idempotencyKey: {err}. Nothing ran now."),
            ),
        }
    }
}

impl EmailTool {
    fn list(&self) -> Result {
        let Some(host) = &self.config.imap_host else {
            return unavailable("list", "H_AGENT_EMAIL_IMAP_HOST is not configured");
        };
        let mut session = match ImapSession::login(&self.config, host) {
            Ok(session) => session,
            Err(reason) => return failed("email: list failed", &reason),
        };
        let response = match session.command("LIST \"\" \"*\"") {
            Ok(response) => response,
            Err(reason) => return failed("email: LIST failed", &reason),
        };
        let mut mailboxes: Vec<String> = response
            .text
            .lines()
            .filter_map(parse_list_line)
            .collect::<Vec<_>>();
        mailboxes.sort();
        mailboxes.dedup();
        mailboxes.truncate(MAX_MAILBOXES);
        let output = format!(
            "Mailboxes for {} ({}):\n{}",
            self.config.address,
            mailboxes.len(),
            mailboxes
                .iter()
                .map(|mailbox| format!("- {mailbox}\n"))
                .collect::<String>()
        );
        success(
            output,
            json!({"action":"list","count":mailboxes.len()}),
            self.limits,
        )
    }

    fn search(&self, args: &EmailArgs) -> Result {
        let Some(host) = &self.config.imap_host else {
            return unavailable("search", "H_AGENT_EMAIL_IMAP_HOST is not configured");
        };
        let mailbox = args.mailbox.as_deref().unwrap_or("INBOX").trim();
        if mailbox.is_empty() {
            return Result::error(ERR_BAD_ARGS, "email: mailbox must not be empty");
        }
        let limit = args
            .limit
            .unwrap_or(DEFAULT_LIMIT as u32)
            .clamp(1, MAX_LIMIT as u32) as usize;
        let criteria = match query::build_search_criteria(args.query.as_deref()) {
            Ok(criteria) => criteria,
            Err(reason) => {
                return Result::error(ERR_BAD_ARGS, format!("email: {reason}"));
            }
        };
        let mut session = match ImapSession::login(&self.config, host) {
            Ok(session) => session,
            Err(reason) => return failed("email: search failed", &reason),
        };
        let mailbox_wire = match imap_quote(mailbox) {
            Ok(value) => value,
            Err(reason) => {
                return Result::error(ERR_BAD_ARGS, format!("email: invalid mailbox: {reason}"))
            }
        };
        if let Err(reason) = session.command(&format!("EXAMINE {mailbox_wire}")) {
            return failed("email: EXAMINE failed", &reason);
        }
        let command = if criteria == "ALL" {
            "UID SEARCH ALL".to_string()
        } else if !criteria.is_ascii() {
            format!("UID SEARCH CHARSET UTF-8 {criteria}")
        } else {
            format!("UID SEARCH {criteria}")
        };
        let search = match session.command(&command) {
            Ok(response) => response,
            Err(reason) => return failed("email: UID SEARCH failed", &reason),
        };
        let mut uids = parse_search_uids(&search.text);
        uids.sort_unstable();
        uids.dedup();
        let total = uids.len();
        uids = uids.split_off(total.saturating_sub(limit));
        uids.reverse();
        let mut items = Vec::with_capacity(uids.len());
        for uid in uids {
            let command = format!(
                "UID FETCH {uid} (BODY.PEEK[HEADER.FIELDS (FROM TO SUBJECT DATE MESSAGE-ID)])"
            );
            let response = match session.command(&command) {
                Ok(response) => response,
                Err(reason) => return failed("email: UID FETCH failed", &reason),
            };
            let raw = response.literals.first().cloned().unwrap_or_default();
            let headers = parse_headers(&raw);
            let summary = json!({
                "uid": uid.to_string(),
                "from": headers.get("from").cloned().unwrap_or_default(),
                "to": headers.get("to").cloned().unwrap_or_default(),
                "subject": headers.get("subject").cloned().unwrap_or_default(),
                "date": headers.get("date").cloned().unwrap_or_default(),
                "messageId": headers.get("message-id").cloned().unwrap_or_default(),
            });
            items.push(summary);
        }
        let mut output = format!(
            "Mailbox {mailbox}: {total} message(s), showing latest {}:\n",
            items.len()
        );
        if items.is_empty() {
            output.push_str("- (no messages)\n");
        }
        for item in &items {
            output.push_str(&format!(
                "- uid {} | {} | {} | {}\n",
                item["uid"].as_str().unwrap_or(""),
                empty_as_dash(item["date"].as_str().unwrap_or("")),
                empty_as_dash(item["from"].as_str().unwrap_or("")),
                empty_as_dash(item["subject"].as_str().unwrap_or("")),
            ));
        }
        success(
            output,
            json!({"action":"search","mailbox":mailbox,"criteria":criteria,"total":total,"returned":items.len(),"messages":items}),
            self.limits,
        )
    }

    fn read(&self, args: &EmailArgs) -> Result {
        let Some(host) = &self.config.imap_host else {
            return unavailable("read", "H_AGENT_EMAIL_IMAP_HOST is not configured");
        };
        let mailbox = args.mailbox.as_deref().unwrap_or("INBOX").trim();
        if mailbox.is_empty() {
            return Result::error(ERR_BAD_ARGS, "email: mailbox must not be empty");
        }
        let Some(uid) = args
            .uid
            .as_deref()
            .map(str::trim)
            .filter(|uid| !uid.is_empty())
        else {
            return Result::error(ERR_BAD_ARGS, "email: uid is required for read");
        };
        if !uid.bytes().all(|byte| byte.is_ascii_digit()) {
            return Result::error(ERR_BAD_ARGS, "email: uid must be a positive integer");
        }
        let uid_number = match uid.parse::<u64>() {
            Ok(value) if value > 0 => value,
            _ => return Result::error(ERR_BAD_ARGS, "email: uid must be a positive integer"),
        };
        let mut session = match ImapSession::login(&self.config, host) {
            Ok(session) => session,
            Err(reason) => return failed("email: read failed", &reason),
        };
        let mailbox_wire = match imap_quote(mailbox) {
            Ok(value) => value,
            Err(reason) => {
                return Result::error(ERR_BAD_ARGS, format!("email: invalid mailbox: {reason}"))
            }
        };
        if let Err(reason) = session.command(&format!("EXAMINE {mailbox_wire}")) {
            return failed("email: EXAMINE failed", &reason);
        }
        let response = match session.command(&format!("UID FETCH {uid_number} (BODY.PEEK[])")) {
            Ok(response) => response,
            Err(reason) => return failed("email: UID FETCH failed", &reason),
        };
        let Some(raw) = response.literals.first() else {
            return Result::error(
                CODE_EMAIL_FAILED,
                format!("email: UID {uid_number} was not found in {mailbox}"),
            );
        };
        let (headers, body, attachments) = parse_message(raw);
        let subject = headers.get("subject").cloned().unwrap_or_default();
        let from = headers.get("from").cloned().unwrap_or_default();
        let to = headers.get("to").cloned().unwrap_or_default();
        let date = headers.get("date").cloned().unwrap_or_default();
        let mut output = format!(
            "UID: {uid_number}\nMailbox: {mailbox}\nFrom: {from}\nTo: {to}\nDate: {date}\nSubject: {subject}\n\n{body}"
        );
        if !attachments.is_empty() {
            output.push_str(&format!("\n\nAttachments ({}):\n", attachments.len()));
            for attachment in &attachments {
                output.push_str(&format!(
                    "- {} ({}, {} bytes)\n",
                    attachment.name,
                    empty_as_dash(&attachment.content_type),
                    attachment.bytes.len()
                ));
            }
        }
        if let Some(cut) = output.char_indices().nth(20_000).map(|(idx, _)| idx) {
            output.truncate(cut);
            output.push_str("\n… (truncated)");
        }
        let attachment_meta: Vec<Value> = attachments
            .iter()
            .map(|attachment| {
                json!({
                    "name": attachment.name,
                    "contentType": attachment.content_type,
                    "bytes": attachment.bytes.len(),
                })
            })
            .collect();
        success(
            output,
            json!({
                "action":"read",
                "mailbox":mailbox,
                "uid":uid_number.to_string(),
                "from":from,
                "to":to,
                "date":date,
                "subject":subject,
                "attachments":attachment_meta,
            }),
            self.limits,
        )
    }

    fn send(&self, args: &EmailArgs, workspace: &str) -> Result {
        let Some(host) = &self.config.smtp_host else {
            return unavailable("send", "H_AGENT_EMAIL_SMTP_HOST is not configured");
        };
        if !valid_address(&self.config.address) {
            return Result::error(
                ERR_BAD_ARGS,
                "email: H_AGENT_EMAIL_ADDRESS must be a plain addr-spec such as user@example.com",
            );
        }
        let recipients = match parse_recipients(args.to.as_deref(), true, "send") {
            Ok(recipients) => recipients,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        let subject = match parse_subject(args) {
            Ok(subject) => subject,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        let (body, html) = match parse_bodies(args, "send") {
            Ok(value) => value,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        let attachments = match load_outgoing_attachments(workspace, args.attachments.as_deref()) {
            Ok(attachments) => attachments,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        let message = build_message_with_parts(
            &self.config.address,
            &recipients,
            subject,
            &body,
            html.as_deref(),
            &attachments,
        );
        let mut smtp = match SmtpSession::connect(&self.config, host) {
            Ok(session) => session,
            Err(reason) => return failed("email: SMTP connect failed", &reason),
        };
        if let Err(reason) = smtp.send_message(
            &self.config.address,
            &self.config.password,
            self.config.oauth_token.as_deref(),
            &recipients,
            &message,
        ) {
            return failed("email: SMTP send failed", &reason);
        }
        let message_id = header_message_id(&message);
        let names: Vec<String> = attachments.iter().map(|a| a.name.clone()).collect();
        success(
            format!(
                "Sent message from {} to {} (subject: {}).\nMessage-ID: {}\nAttachments: {}\n",
                self.config.address,
                recipients.join(", "),
                if subject.is_empty() {
                    "(no subject)"
                } else {
                    subject
                },
                message_id,
                if names.is_empty() {
                    "0".to_string()
                } else {
                    names.join(", ")
                }
            ),
            json!({
                "action":"send",
                "from":self.config.address,
                "to":recipients,
                "subject":subject,
                "messageId":message_id,
                "attachments":names,
                "html":html.is_some(),
            }),
            self.limits,
        )
    }

    fn draft(&self, args: &EmailArgs, workspace: &str) -> Result {
        let Some(host) = &self.config.imap_host else {
            return unavailable("draft", "H_AGENT_EMAIL_IMAP_HOST is not configured");
        };
        if !valid_address(&self.config.address) {
            return Result::error(
                ERR_BAD_ARGS,
                "email: H_AGENT_EMAIL_ADDRESS must be a plain addr-spec such as user@example.com",
            );
        }
        let recipients = match parse_recipients(args.to.as_deref(), false, "draft") {
            Ok(recipients) => recipients,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        let subject = match parse_subject(args) {
            Ok(subject) => subject,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        let (body, html) = match parse_bodies(args, "draft") {
            Ok(value) => value,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        let attachments = match load_outgoing_attachments(workspace, args.attachments.as_deref()) {
            Ok(attachments) => attachments,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        if recipients.is_empty()
            && subject.is_empty()
            && body.trim().is_empty()
            && html.is_none()
            && attachments.is_empty()
        {
            return Result::error(
                ERR_BAD_ARGS,
                "email: draft needs at least one of to, subject, body, html or attachments",
            );
        }
        let mailbox = args.mailbox.as_deref().unwrap_or("Drafts").trim();
        if mailbox.is_empty() {
            return Result::error(ERR_BAD_ARGS, "email: mailbox must not be empty");
        }
        let mailbox_wire = match imap_quote(mailbox) {
            Ok(value) => value,
            Err(reason) => {
                return Result::error(ERR_BAD_ARGS, format!("email: invalid mailbox: {reason}"))
            }
        };
        let message = build_message_with_parts(
            &self.config.address,
            &recipients,
            subject,
            &body,
            html.as_deref(),
            &attachments,
        );
        let mut session = match ImapSession::login(&self.config, host) {
            Ok(session) => session,
            Err(reason) => return failed("email: draft failed", &reason),
        };
        if let Err(reason) = session.append(&mailbox_wire, "\\Draft", message.as_bytes()) {
            return failed("email: APPEND failed", &reason);
        }
        let message_id = header_message_id(&message);
        let names: Vec<String> = attachments.iter().map(|a| a.name.clone()).collect();
        success(
            format!(
                "Draft saved to {mailbox} (subject: {}).\nMessage-ID: {}\nAttachments: {}\n",
                if subject.is_empty() {
                    "(no subject)"
                } else {
                    subject
                },
                message_id,
                if names.is_empty() {
                    "0".to_string()
                } else {
                    names.join(", ")
                }
            ),
            json!({
                "action":"draft",
                "mailbox":mailbox,
                "to":recipients,
                "subject":subject,
                "messageId":message_id,
                "attachments":names,
                "html":html.is_some(),
            }),
            self.limits,
        )
    }

    fn mark(&self, args: &EmailArgs) -> Result {
        let Some(host) = &self.config.imap_host else {
            return unavailable("mark", "H_AGENT_EMAIL_IMAP_HOST is not configured");
        };
        let mailbox = args.mailbox.as_deref().unwrap_or("INBOX").trim();
        if mailbox.is_empty() {
            return Result::error(ERR_BAD_ARGS, "email: mailbox must not be empty");
        }
        let uid = match required_uid(args, "mark") {
            Ok(uid) => uid,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        let Some(seen) = args.seen else {
            return Result::error(
                ERR_BAD_ARGS,
                "email: seen (true/false) is required for mark",
            );
        };
        let mailbox_wire = match imap_quote(mailbox) {
            Ok(value) => value,
            Err(reason) => {
                return Result::error(ERR_BAD_ARGS, format!("email: invalid mailbox: {reason}"))
            }
        };
        let mut session = match ImapSession::login(&self.config, host) {
            Ok(session) => session,
            Err(reason) => return failed("email: mark failed", &reason),
        };
        if let Err(reason) = session.command(&format!("SELECT {mailbox_wire}")) {
            return failed("email: SELECT failed", &reason);
        }
        let flag = if seen { "+" } else { "-" };
        let command = format!("UID STORE {uid} {flag}FLAGS.SILENT (\\Seen)");
        if let Err(reason) = session.command(&command) {
            return failed("email: UID STORE failed", &reason);
        }
        success(
            format!(
                "Marked UID {uid} in {mailbox} as {}.\n",
                if seen { "read" } else { "unread" }
            ),
            json!({"action":"mark","mailbox":mailbox,"uid":uid.to_string(),"seen":seen}),
            self.limits,
        )
    }

    fn move_message(&self, args: &EmailArgs) -> Result {
        let Some(host) = &self.config.imap_host else {
            return unavailable("move", "H_AGENT_EMAIL_IMAP_HOST is not configured");
        };
        let mailbox = args.mailbox.as_deref().unwrap_or("INBOX").trim();
        if mailbox.is_empty() {
            return Result::error(ERR_BAD_ARGS, "email: mailbox must not be empty");
        }
        let uid = match required_uid(args, "move") {
            Ok(uid) => uid,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        let target = args.target.as_deref().unwrap_or("").trim();
        if target.is_empty() {
            return Result::error(ERR_BAD_ARGS, "email: target mailbox is required for move");
        }
        let mailbox_wire = match imap_quote(mailbox) {
            Ok(value) => value,
            Err(reason) => {
                return Result::error(ERR_BAD_ARGS, format!("email: invalid mailbox: {reason}"))
            }
        };
        let target_wire = match imap_quote(target) {
            Ok(value) => value,
            Err(reason) => {
                return Result::error(
                    ERR_BAD_ARGS,
                    format!("email: invalid target mailbox: {reason}"),
                )
            }
        };
        let mut session = match ImapSession::login(&self.config, host) {
            Ok(session) => session,
            Err(reason) => return failed("email: move failed", &reason),
        };
        session.ensure_capabilities();
        if let Err(reason) = session.command(&format!("SELECT {mailbox_wire}")) {
            return failed("email: SELECT failed", &reason);
        }
        let mechanism = if session.has_capability("MOVE") {
            if let Err(reason) = session.command(&format!("UID MOVE {uid} {target_wire}")) {
                return failed("email: UID MOVE failed", &reason);
            }
            "move"
        } else {
            if let Err(reason) = session.command(&format!("UID COPY {uid} {target_wire}")) {
                return failed("email: UID COPY failed", &reason);
            }
            if let Err(reason) =
                session.command(&format!("UID STORE {uid} +FLAGS.SILENT (\\Deleted)"))
            {
                return failed("email: UID STORE failed", &reason);
            }
            if session.has_capability("UIDPLUS") {
                if let Err(reason) = session.command(&format!("UID EXPUNGE {uid}")) {
                    return failed("email: UID EXPUNGE failed", &reason);
                }
            } else if let Err(reason) = session.command("EXPUNGE") {
                return failed("email: EXPUNGE failed", &reason);
            }
            "copy+delete"
        };
        success(
            format!("Moved UID {uid} from {mailbox} to {target}.\n"),
            json!({"action":"move","mailbox":mailbox,"uid":uid.to_string(),"target":target,"mechanism":mechanism}),
            self.limits,
        )
    }

    fn delete(&self, args: &EmailArgs) -> Result {
        let Some(host) = &self.config.imap_host else {
            return unavailable("delete", "H_AGENT_EMAIL_IMAP_HOST is not configured");
        };
        let mailbox = args.mailbox.as_deref().unwrap_or("INBOX").trim();
        if mailbox.is_empty() {
            return Result::error(ERR_BAD_ARGS, "email: mailbox must not be empty");
        }
        let uid = match required_uid(args, "delete") {
            Ok(uid) => uid,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        let mailbox_wire = match imap_quote(mailbox) {
            Ok(value) => value,
            Err(reason) => {
                return Result::error(ERR_BAD_ARGS, format!("email: invalid mailbox: {reason}"))
            }
        };
        let mut session = match ImapSession::login(&self.config, host) {
            Ok(session) => session,
            Err(reason) => return failed("email: delete failed", &reason),
        };
        session.ensure_capabilities();
        if let Err(reason) = session.command(&format!("SELECT {mailbox_wire}")) {
            return failed("email: SELECT failed", &reason);
        }
        if let Err(reason) = session.command(&format!("UID STORE {uid} +FLAGS.SILENT (\\Deleted)"))
        {
            return failed("email: UID STORE failed", &reason);
        }
        let expunge = if session.has_capability("UIDPLUS") {
            if let Err(reason) = session.command(&format!("UID EXPUNGE {uid}")) {
                return failed("email: UID EXPUNGE failed", &reason);
            }
            "uid"
        } else {
            if let Err(reason) = session.command("EXPUNGE") {
                return failed("email: EXPUNGE failed", &reason);
            }
            "mailbox"
        };
        success(
            format!("Deleted UID {uid} in {mailbox}.\n"),
            json!({"action":"delete","mailbox":mailbox,"uid":uid.to_string(),"expunge":expunge}),
            self.limits,
        )
    }

    fn attachment(&self, args: &EmailArgs, workspace: &str) -> Result {
        let Some(host) = &self.config.imap_host else {
            return unavailable("attachment", "H_AGENT_EMAIL_IMAP_HOST is not configured");
        };
        let mailbox = args.mailbox.as_deref().unwrap_or("INBOX").trim();
        if mailbox.is_empty() {
            return Result::error(ERR_BAD_ARGS, "email: mailbox must not be empty");
        }
        let uid = match required_uid(args, "attachment") {
            Ok(uid) => uid,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        let path = args.path.as_deref().unwrap_or("");
        if path.is_empty() {
            return Result::error(ERR_BAD_ARGS, "email: path is required for attachment");
        }
        let mailbox_wire = match imap_quote(mailbox) {
            Ok(value) => value,
            Err(reason) => {
                return Result::error(ERR_BAD_ARGS, format!("email: invalid mailbox: {reason}"))
            }
        };
        let mut session = match ImapSession::login(&self.config, host) {
            Ok(session) => session,
            Err(reason) => return failed("email: attachment failed", &reason),
        };
        if let Err(reason) = session.command(&format!("EXAMINE {mailbox_wire}")) {
            return failed("email: EXAMINE failed", &reason);
        }
        let response = match session.command(&format!("UID FETCH {uid} (BODY.PEEK[])")) {
            Ok(response) => response,
            Err(reason) => return failed("email: UID FETCH failed", &reason),
        };
        let Some(raw) = response.literals.first() else {
            return Result::error(
                CODE_EMAIL_FAILED,
                format!("email: UID {uid} was not found in {mailbox}"),
            );
        };
        let (_, _, attachments) = parse_message(raw);
        let selected = match select_attachment(&attachments, args.name.as_deref()) {
            Ok(attachment) => attachment,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        let (relative, _) = match write_workspace_file(workspace, path, &selected.bytes) {
            Ok(saved) => saved,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        success(
            format!(
                "Saved attachment {} from UID {uid} to {relative} ({} bytes).\n",
                selected.name,
                selected.bytes.len()
            ),
            json!({
                "action":"attachment",
                "mailbox":mailbox,
                "uid":uid.to_string(),
                "name":selected.name,
                "contentType":selected.content_type,
                "bytes":selected.bytes.len(),
                "path":relative,
            }),
            self.limits,
        )
    }
}

fn success(output: impl Into<String>, meta: serde_json::Value, limits: Limits) -> Result {
    let (text, truncated) = truncate(&output.into(), limits);
    let mut result = Result::ok(text);
    result.truncated = truncated;
    if let serde_json::Value::Object(map) = meta {
        result.meta = map;
    }
    result
}

fn unavailable(action: &str, reason: &str) -> Result {
    Result::error(
        CODE_EMAIL_UNAVAILABLE,
        format!("email: {action} unavailable: {reason}"),
    )
}

fn failed(prefix: &str, reason: &str) -> Result {
    Result::error(CODE_EMAIL_FAILED, format!("{prefix}: {reason}"))
}

fn empty_as_dash(value: &str) -> &str {
    if value.trim().is_empty() {
        "-"
    } else {
        value.trim()
    }
}

/// Plain addr-spec only: no display names, CR/LF, angle brackets or whitespace.
fn valid_address(address: &str) -> bool {
    if address.is_empty() || address.len() > 320 || address != address.trim() {
        return false;
    }
    if address.bytes().any(|byte| {
        byte.is_ascii_control()
            || byte.is_ascii_whitespace()
            || matches!(byte, b'<' | b'>' | b',' | b';')
    }) {
        return false;
    }
    let Some((local, domain)) = address.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
}

fn parse_recipients(
    list: Option<&[String]>,
    required: bool,
    action: &str,
) -> std::result::Result<Vec<String>, String> {
    let list = match list {
        Some(list) => list,
        None if required => {
            return Err(format!("email: to is required for {action}"));
        }
        None => return Ok(Vec::new()),
    };
    if list.is_empty() {
        if required {
            return Err(format!(
                "email: {action} needs 1-{MAX_RECIPIENTS} recipients in to"
            ));
        }
        return Ok(Vec::new());
    }
    if list.len() > MAX_RECIPIENTS {
        return Err(format!(
            "email: {action} needs 1-{MAX_RECIPIENTS} recipients in to"
        ));
    }
    let mut cleaned = Vec::new();
    for recipient in list {
        let recipient = recipient.trim();
        if !valid_address(recipient) {
            return Err(format!("email: invalid recipient address {recipient:?}"));
        }
        if !cleaned.iter().any(|seen: &String| seen == recipient) {
            cleaned.push(recipient.to_string());
        }
    }
    Ok(cleaned)
}

fn parse_subject(args: &EmailArgs) -> std::result::Result<&str, String> {
    let subject = args.subject.as_deref().unwrap_or("").trim();
    if subject.contains(['\r', '\n', '\0']) {
        return Err("email: subject must be a single line".into());
    }
    if subject.chars().count() > MAX_SUBJECT_CHARS {
        return Err("email: subject is too long".into());
    }
    Ok(subject)
}

fn parse_bodies(
    args: &EmailArgs,
    action: &str,
) -> std::result::Result<(String, Option<String>), String> {
    let body = args.body.as_deref().unwrap_or("");
    if body.len() > MAX_BODY_BYTES {
        return Err("email: body exceeds the size limit".into());
    }
    let html = args
        .html
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string);
    if let Some(html) = &html {
        if html.len() > MAX_BODY_BYTES {
            return Err("email: html exceeds the size limit".into());
        }
    }
    if action == "send" && body.trim().is_empty() && html.is_none() {
        return Err("email: body or html is required for send".into());
    }
    let plain = if body.trim().is_empty() {
        html.as_deref()
            .map(h_agent_net::to_text)
            .unwrap_or_default()
    } else {
        body.to_string()
    };
    Ok((plain, html))
}

fn required_uid(args: &EmailArgs, action: &str) -> std::result::Result<u64, String> {
    let Some(uid) = args
        .uid
        .as_deref()
        .map(str::trim)
        .filter(|uid| !uid.is_empty())
    else {
        return Err(format!("email: uid is required for {action}"));
    };
    if !uid.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("email: uid must be a positive integer".into());
    }
    match uid.parse::<u64>() {
        Ok(value) if value > 0 => Ok(value),
        _ => Err("email: uid must be a positive integer".into()),
    }
}

fn normalize_relative_path(raw: &str) -> std::result::Result<PathBuf, String> {
    if raw.is_empty() || raw.contains('\0') {
        return Err("path must not be empty or contain NUL".into());
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(format!("path {raw:?} must be relative to the workspace"));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "path {raw:?} must stay inside the workspace (no .. or roots)"
                ));
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(format!(
            "path {raw:?} must name a file inside the workspace"
        ));
    }
    Ok(normalized)
}

fn workspace_root(workspace: &str) -> PathBuf {
    if workspace.trim().is_empty() {
        PathBuf::from(".")
    } else {
        PathBuf::from(workspace)
    }
}

fn load_outgoing_attachments(
    workspace: &str,
    paths: Option<&[String]>,
) -> std::result::Result<Vec<OutgoingAttachment>, String> {
    let Some(paths) = paths else {
        return Ok(Vec::new());
    };
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    if paths.len() > MAX_ATTACHMENTS {
        return Err(format!(
            "email: at most {MAX_ATTACHMENTS} attachments are allowed"
        ));
    }
    let root = fs::canonicalize(workspace_root(workspace))
        .map_err(|err| format!("email: cannot open workspace: {err}"))?;
    let mut attachments = Vec::with_capacity(paths.len());
    let mut total = 0usize;
    for raw in paths {
        let relative = normalize_relative_path(raw)
            .map_err(|reason| format!("email: attachment {raw:?}: {reason}"))?;
        let candidate = root.join(&relative);
        let canonical = fs::canonicalize(&candidate)
            .map_err(|err| format!("email: attachment {raw:?} cannot be read: {err}"))?;
        if !canonical.starts_with(&root) {
            return Err(format!(
                "email: attachment {raw:?} resolves outside the workspace"
            ));
        }
        let metadata = fs::metadata(&canonical)
            .map_err(|err| format!("email: attachment {raw:?} cannot be inspected: {err}"))?;
        if !metadata.is_file() {
            return Err(format!("email: attachment {raw:?} is not a regular file"));
        }
        let size = metadata.len() as usize;
        if size > MAX_ATTACHMENT_BYTES {
            return Err(format!(
                "email: attachment {raw:?} exceeds the {MAX_ATTACHMENT_BYTES}-byte limit"
            ));
        }
        total = total.saturating_add(size);
        if total > MAX_OUTGOING_ATTACHMENT_BYTES {
            return Err(format!(
                "email: attachments exceed the {MAX_OUTGOING_ATTACHMENT_BYTES}-byte total limit"
            ));
        }
        let bytes = fs::read(&canonical)
            .map_err(|err| format!("email: attachment {raw:?} cannot be read: {err}"))?;
        let name = canonical
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "attachment".into());
        let content_type = guess_content_type(&name).to_string();
        attachments.push(OutgoingAttachment {
            name,
            content_type,
            bytes,
        });
    }
    Ok(attachments)
}

fn write_workspace_file(
    workspace: &str,
    raw: &str,
    bytes: &[u8],
) -> std::result::Result<(String, PathBuf), String> {
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(format!(
            "attachment exceeds the {MAX_ATTACHMENT_BYTES}-byte save limit"
        ));
    }
    let relative = normalize_relative_path(raw)?;
    let root = fs::canonicalize(workspace_root(workspace))
        .map_err(|err| format!("email: cannot open workspace: {err}"))?;
    let components: Vec<String> = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    let Some((file_name, parents)) = components.split_last() else {
        return Err(format!("email: path {raw:?} must name a file"));
    };
    let mut parent = root.clone();
    for component in parents {
        let next = parent.join(component);
        if next.exists() {
            let canonical =
                fs::canonicalize(&next).map_err(|err| format!("email: path {raw:?}: {err}"))?;
            if !canonical.starts_with(&root) {
                return Err(format!(
                    "email: path {raw:?} resolves outside the workspace"
                ));
            }
            if !canonical.is_dir() {
                return Err(format!("email: path {raw:?} has a non-directory parent"));
            }
            parent = canonical;
        } else {
            fs::create_dir(&next).map_err(|err| format!("email: path {raw:?}: {err}"))?;
            let canonical =
                fs::canonicalize(&next).map_err(|err| format!("email: path {raw:?}: {err}"))?;
            if !canonical.starts_with(&root) {
                return Err(format!(
                    "email: path {raw:?} resolves outside the workspace"
                ));
            }
            parent = canonical;
        }
    }
    let target = parent.join(file_name);
    if target.exists() {
        let canonical =
            fs::canonicalize(&target).map_err(|err| format!("email: path {raw:?}: {err}"))?;
        if !canonical.starts_with(&root) {
            return Err(format!(
                "email: path {raw:?} resolves outside the workspace"
            ));
        }
        if !canonical.is_file() {
            return Err(format!("email: path {raw:?} is not a regular file"));
        }
    }
    fs::write(&target, bytes).map_err(|err| format!("email: cannot write {raw:?}: {err}"))?;
    let display = relative.to_string_lossy().replace('\\', "/").to_string();
    Ok((display, target))
}

fn select_attachment<'a>(
    attachments: &'a [Attachment],
    name: Option<&str>,
) -> std::result::Result<&'a Attachment, String> {
    if attachments.is_empty() {
        return Err("email: this message has no attachments".into());
    }
    let requested = name.map(str::trim).filter(|name| !name.is_empty());
    if let Some(requested) = requested {
        if let Some(found) = attachments
            .iter()
            .find(|attachment| attachment.name.eq_ignore_ascii_case(requested))
        {
            return Ok(found);
        }
        let names: Vec<&str> = attachments
            .iter()
            .map(|attachment| attachment.name.as_str())
            .collect();
        return Err(format!(
            "email: attachment {requested:?} was not found; available: {}",
            names.join(", ")
        ));
    }
    if attachments.len() == 1 {
        return Ok(&attachments[0]);
    }
    let names: Vec<&str> = attachments
        .iter()
        .map(|attachment| attachment.name.as_str())
        .collect();
    Err(format!(
        "email: message has {} attachments; specify name (available: {})",
        attachments.len(),
        names.join(", ")
    ))
}

fn guess_content_type(name: &str) -> &'static str {
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "txt" | "md" | "log" => "text/plain",
        "csv" => "text/csv",
        "json" => "application/json",
        "html" | "htm" => "text/html",
        "zip" => "application/zip",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

fn roots_for(config: &EmailConfig) -> std::result::Result<h_agent_net::Roots, String> {
    h_agent_net::Roots::from_option(config.ca_file.as_deref())
        .map_err(|err| format!("TLS roots: {}", err.message()))
}

fn connect_implicit(
    config: &EmailConfig,
    host: &str,
    port: u16,
) -> std::result::Result<h_agent_net::Connection, String> {
    if !valid_host(host) {
        return Err(format!("invalid mail host {host:?}"));
    }
    let authority = host_in_url(host);
    let url = h_agent_net::Url::parse(&format!("https://{authority}:{port}/"))
        .map_err(|err| format!("invalid endpoint: {}", err.message()))?;
    let roots = roots_for(config)?;
    let closed = Arc::new(AtomicBool::new(false));
    let deadline = Some(Instant::now() + CONNECT_DEADLINE);
    h_agent_net::connect(&url, &roots, closed, deadline)
        .map_err(|err| format!("{host}:{port}: {}", err.message()))
}

fn connect_plain_with_roots(
    config: &EmailConfig,
    host: &str,
    port: u16,
) -> std::result::Result<(h_agent_net::Connection, h_agent_net::Roots), String> {
    if !valid_host(host) {
        return Err(format!("invalid mail host {host:?}"));
    }
    let authority = host_in_url(host);
    let url = h_agent_net::Url::parse(&format!("http://{authority}:{port}/"))
        .map_err(|err| format!("invalid endpoint: {}", err.message()))?;
    let roots = roots_for(config)?;
    let closed = Arc::new(AtomicBool::new(false));
    let deadline = Some(Instant::now() + CONNECT_DEADLINE);
    let connection = h_agent_net::connect(&url, &roots, closed, deadline)
        .map_err(|err| format!("{host}:{port}: {}", err.message()))?;
    Ok((connection, roots))
}

fn upgrade_connection(
    connection: h_agent_net::Connection,
    host: &str,
    roots: &h_agent_net::Roots,
) -> std::result::Result<h_agent_net::Connection, String> {
    let deadline = Some(Instant::now() + CONNECT_DEADLINE);
    let tls_host = host_for_tls(host);
    connection
        .upgrade_tls(tls_host, roots, deadline)
        .map_err(|err| format!("TLS upgrade for {tls_host}: {}", err.message()))
}

fn imap_quote(value: &str) -> std::result::Result<String, String> {
    if value.contains(['\r', '\n', '\0']) {
        return Err("value contains a control character".to_string());
    }
    Ok(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

struct ImapSession<R: Read + Write = h_agent_net::Connection> {
    reader: BufReader<R>,
    password: String,
    tag: u32,
    /// Server capabilities fetched lazily by `ensure_capabilities`; empty means
    /// not queried yet (or the server listed none).
    capabilities: Vec<String>,
}

struct ImapResponse {
    text: String,
    literals: Vec<Vec<u8>>,
}

impl ImapSession<h_agent_net::Connection> {
    fn login(config: &EmailConfig, host: &str) -> std::result::Result<Self, String> {
        if !valid_address(&config.address) {
            return Err("H_AGENT_EMAIL_ADDRESS is not a plain addr-spec".into());
        }
        if !valid_host(host) {
            return Err(format!("invalid IMAP host {host:?}"));
        }
        match config.imap_security {
            EmailSecurity::ImplicitTls => {
                let connection = connect_implicit(config, host, config.imap_port)?;
                Self::handshake(BufReader::new(connection), config)
            }
            EmailSecurity::StartTls => {
                let (connection, roots) = connect_plain_with_roots(config, host, config.imap_port)?;
                Self::handshake_starttls(BufReader::new(connection), config, |raw| {
                    upgrade_connection(raw, host, &roots)
                })
            }
            EmailSecurity::Plaintext => {
                let (connection, _roots) =
                    connect_plain_with_roots(config, host, config.imap_port)?;
                Self::handshake(BufReader::new(connection), config)
            }
        }
    }
}

fn read_imap_greeting<R: Read>(reader: &mut BufReader<R>) -> std::result::Result<bool, String> {
    let mut greeting = Vec::new();
    reader
        .read_until(b'\n', &mut greeting)
        .map_err(|err| format!("read greeting: {err}"))?;
    let greeting = String::from_utf8_lossy(&greeting).to_string();
    let upper = greeting.to_ascii_uppercase();
    if upper.starts_with("* PREAUTH") {
        return Ok(true);
    }
    if upper.starts_with("* OK") {
        return Ok(false);
    }
    Err(format!("server refused greeting: {}", summarize(&greeting)))
}

impl<R: Read + Write> ImapSession<R> {
    fn authenticate(
        reader: BufReader<R>,
        config: &EmailConfig,
        preauth: bool,
    ) -> std::result::Result<Self, String> {
        let mut session = Self {
            reader,
            password: config.password.clone(),
            tag: 0,
            capabilities: Vec::new(),
        };
        if !preauth {
            if let Some(token) = config.oauth_token.as_deref() {
                session
                    .auth_xoauth2(&config.address, token)
                    .map_err(|err| format!("XOAUTH2 failed: {err}"))?;
            } else {
                let command = format!(
                    "LOGIN {} {}",
                    imap_quote(&config.address)?,
                    imap_quote(&session.password)?
                );
                session.command(&command).map_err(|err| {
                    format!("LOGIN failed (use an app password if required): {err}")
                })?;
            }
        }
        Ok(session)
    }

    /// SASL XOAUTH2 (RFC 7628) in its portable two-step form: the server sends
    /// an empty `+` continuation, the client answers with
    /// `base64("user=…\x01auth=Bearer …\x01\x01")`. On a rejected token some
    /// servers send an error challenge (`+ <base64-json>`) before the tagged NO;
    /// the client acknowledges it with an empty line so the exchange terminates.
    fn auth_xoauth2(&mut self, address: &str, token: &str) -> std::result::Result<(), String> {
        self.tag += 1;
        let tag = format!("a{}", self.tag);
        let prefix = format!("{tag} ");
        {
            let connection = self.reader.get_mut();
            connection
                .write_all(format!("{tag} AUTHENTICATE XOAUTH2\r\n").as_bytes())
                .map_err(|err| format!("write AUTHENTICATE: {err}"))?;
            connection
                .flush()
                .map_err(|err| format!("flush AUTHENTICATE: {err}"))?;
        }
        loop {
            let mut line = Vec::new();
            let read = self
                .reader
                .read_until(b'\n', &mut line)
                .map_err(|err| format!("read AUTHENTICATE continuation: {err}"))?;
            if read == 0 {
                return Err("connection closed before AUTHENTICATE continuation".into());
            }
            let text = String::from_utf8_lossy(&line);
            let trimmed = text.trim_end_matches(['\r', '\n']);
            if trimmed.starts_with('+') {
                break;
            }
            if let Some(rest) = trimmed.strip_prefix(&prefix) {
                return Err(format!("AUTHENTICATE rejected: {}", summarize(rest)));
            }
        }
        let payload = format!("user={address}\x01auth=Bearer {token}\x01\x01");
        let encoded = h_agent_core::codec::base64_encode_padded(payload.as_bytes());
        {
            let connection = self.reader.get_mut();
            connection
                .write_all(format!("{encoded}\r\n").as_bytes())
                .map_err(|err| format!("write AUTHENTICATE response: {err}"))?;
            connection
                .flush()
                .map_err(|err| format!("flush AUTHENTICATE response: {err}"))?;
        }
        loop {
            let mut line = Vec::new();
            let read = self
                .reader
                .read_until(b'\n', &mut line)
                .map_err(|err| format!("read AUTHENTICATE result: {err}"))?;
            if read == 0 {
                return Err("connection closed before AUTHENTICATE result".into());
            }
            let text = String::from_utf8_lossy(&line);
            let trimmed = text.trim_end_matches(['\r', '\n']);
            if trimmed.starts_with('+') {
                let connection = self.reader.get_mut();
                connection
                    .write_all(b"\r\n")
                    .map_err(|err| format!("write AUTHENTICATE ack: {err}"))?;
                connection
                    .flush()
                    .map_err(|err| format!("flush AUTHENTICATE ack: {err}"))?;
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix(&prefix) {
                let status = rest
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                if status == "OK" {
                    return Ok(());
                }
                return Err(format!("AUTHENTICATE failed: {}", summarize(rest)));
            }
        }
    }

    fn handshake(
        mut reader: BufReader<R>,
        config: &EmailConfig,
    ) -> std::result::Result<Self, String> {
        let preauth = read_imap_greeting(&mut reader)?;
        Self::authenticate(reader, config, preauth)
    }

    fn handshake_starttls<R2: Read + Write>(
        mut reader: BufReader<R>,
        config: &EmailConfig,
        upgrade: impl FnOnce(R) -> std::result::Result<R2, String>,
    ) -> std::result::Result<ImapSession<R2>, String> {
        let preauth = read_imap_greeting(&mut reader)?;
        if preauth {
            return Err("server pre-authenticated the session before STARTTLS".into());
        }
        let mut pre = ImapSession {
            reader,
            password: config.password.clone(),
            tag: 0,
            capabilities: Vec::new(),
        };
        pre.command("STARTTLS")
            .map_err(|err| format!("STARTTLS failed: {err}"))?;
        if !pre.reader.buffer().is_empty() {
            return Err("server sent unexpected bytes before the TLS handshake".into());
        }
        let raw = pre.reader.into_inner();
        let tls = upgrade(raw)?;
        ImapSession::<R2>::authenticate(BufReader::new(tls), config, false)
    }

    /// Query `CAPABILITY` once and cache the uppercase token list. A server
    /// that refuses or returns no list is treated as advertising nothing, so
    /// write paths fall back to the basic IMAP4rev1 commands instead of
    /// failing before they try.
    fn ensure_capabilities(&mut self) {
        if !self.capabilities.is_empty() {
            return;
        }
        let Ok(response) = self.command("CAPABILITY") else {
            return;
        };
        let mut capabilities = Vec::new();
        for line in response.text.lines() {
            let tokens: Vec<&str> = line.split_whitespace().collect();
            if tokens.len() >= 3 && tokens[0] == "*" && tokens[1].eq_ignore_ascii_case("CAPABILITY")
            {
                capabilities.extend(tokens[2..].iter().map(|token| token.to_ascii_uppercase()));
            }
        }
        if capabilities.is_empty() {
            for line in response.text.lines() {
                let Some(start) = line.find('[') else {
                    continue;
                };
                let rest = &line[start + 1..];
                let Some(end) = rest.find(']') else {
                    continue;
                };
                let mut words = rest[..end].split_whitespace();
                if words
                    .next()
                    .is_some_and(|word| word.eq_ignore_ascii_case("CAPABILITY"))
                {
                    capabilities.extend(words.map(|word| word.to_ascii_uppercase()));
                }
            }
        }
        capabilities.sort();
        capabilities.dedup();
        self.capabilities = capabilities;
    }

    fn has_capability(&self, capability: &str) -> bool {
        self.capabilities
            .iter()
            .any(|known| known.eq_ignore_ascii_case(capability))
    }

    fn command(&mut self, command: &str) -> std::result::Result<ImapResponse, String> {
        if command.contains(['\r', '\n']) {
            return Err("command contains a line break".into());
        }
        self.tag += 1;
        let tag = format!("a{}", self.tag);
        let wire = format!("{tag} {command}\r\n");
        let connection = self.reader.get_mut();
        connection
            .write_all(wire.as_bytes())
            .map_err(|err| format!("write: {err}"))?;
        connection.flush().map_err(|err| format!("flush: {err}"))?;
        self.read_response(&tag)
    }

    /// `APPEND` a literal message: the server must first answer with a `+`
    /// continuation, then the raw message and final CRLF are written before
    /// reading the tagged completion.
    fn append(
        &mut self,
        mailbox_wire: &str,
        flags: &str,
        message: &[u8],
    ) -> std::result::Result<(), String> {
        if message.len() > MAX_MESSAGE_BYTES {
            return Err("message exceeds the size limit".into());
        }
        if mailbox_wire.contains(['\r', '\n']) || flags.contains(['\r', '\n']) {
            return Err("APPEND arguments contain a line break".into());
        }
        self.tag += 1;
        let tag = format!("a{}", self.tag);
        let wire = format!(
            "{tag} APPEND {mailbox_wire} ({flags}) {{{}}}\r\n",
            message.len()
        );
        {
            let connection = self.reader.get_mut();
            connection
                .write_all(wire.as_bytes())
                .map_err(|err| format!("write APPEND: {err}"))?;
            connection
                .flush()
                .map_err(|err| format!("flush APPEND: {err}"))?;
        }
        let prefix = format!("{tag} ");
        loop {
            let mut line = Vec::new();
            let read = self
                .reader
                .read_until(b'\n', &mut line)
                .map_err(|err| format!("read APPEND continuation: {err}"))?;
            if read == 0 {
                return Err("connection closed before APPEND continuation".into());
            }
            let text = String::from_utf8_lossy(&line);
            let trimmed = text.trim_end_matches(['\r', '\n']);
            if trimmed.starts_with('+') {
                break;
            }
            if let Some(rest) = trimmed.strip_prefix(&prefix) {
                return Err(summarize(rest).to_string());
            }
        }
        {
            let connection = self.reader.get_mut();
            connection
                .write_all(message)
                .map_err(|err| format!("write APPEND literal: {err}"))?;
            connection
                .write_all(b"\r\n")
                .map_err(|err| format!("write APPEND terminator: {err}"))?;
            connection
                .flush()
                .map_err(|err| format!("flush APPEND literal: {err}"))?;
        }
        self.read_response(&tag)?;
        Ok(())
    }

    fn read_response(&mut self, tag: &str) -> std::result::Result<ImapResponse, String> {
        let mut text = String::new();
        let mut literals = Vec::new();
        let prefix = format!("{tag} ");
        loop {
            let mut line = Vec::new();
            let read = self
                .reader
                .read_until(b'\n', &mut line)
                .map_err(|err| format!("read: {err}"))?;
            if read == 0 {
                return Err("connection closed before the tagged response".into());
            }
            let line_text = String::from_utf8_lossy(&line).to_string();
            let literal = literal_size(&line_text);
            text.push_str(&line_text);
            if let Some(size) = literal {
                if size > MAX_MESSAGE_BYTES {
                    return Err("server literal exceeds the message size limit".into());
                }
                let mut data = vec![0u8; size];
                self.reader
                    .read_exact(&mut data)
                    .map_err(|err| format!("read literal: {err}"))?;
                literals.push(data);
                continue;
            }
            if let Some(rest) = line_text.strip_prefix(&prefix) {
                let status = rest
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                if status == "OK" {
                    return Ok(ImapResponse { text, literals });
                }
                return Err(summarize(rest).to_string());
            }
        }
    }
}

fn literal_size(line: &str) -> Option<usize> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if !trimmed.ends_with('}') {
        return None;
    }
    let start = trimmed.rfind('{')?;
    let inner = trimmed[start + 1..trimmed.len() - 1].trim_end_matches('+');
    if inner.is_empty() || !inner.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    inner.parse::<usize>().ok()
}

fn summarize(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > 300 {
        let cut = flat
            .char_indices()
            .nth(300)
            .map(|(idx, _)| idx)
            .unwrap_or(flat.len());
        format!("{}…", &flat[..cut])
    } else {
        flat
    }
}

fn parse_list_line(line: &str) -> Option<String> {
    let rest = line.strip_prefix("* LIST ")?.trim_start();
    let close = rest.find(')')?;
    let tail = rest[close + 1..].trim_start();
    let (_delimiter, tail) = take_imap_token(tail)?;
    let (name, _) = take_imap_token(tail.trim_start())?;
    if name.is_empty() || name.starts_with('{') {
        None
    } else {
        Some(name)
    }
}

fn take_imap_token(text: &str) -> Option<(String, &str)> {
    if text.is_empty() {
        return None;
    }
    if let Some(rest) = text.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.char_indices();
        while let Some((idx, ch)) = chars.next() {
            match ch {
                '\\' => {
                    let (_, escaped) = chars.next()?;
                    out.push(escaped);
                }
                '"' => return Some((out, &rest[idx + 1..])),
                other => out.push(other),
            }
        }
        return None;
    }
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    if end == 0 {
        return None;
    }
    Some((text[..end].to_string(), &text[end..]))
}

fn parse_search_uids(text: &str) -> Vec<u64> {
    let mut uids = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("* SEARCH") {
            for token in rest.split_whitespace() {
                if let Ok(uid) = token.parse::<u64>() {
                    if uid > 0 {
                        uids.push(uid);
                    }
                }
            }
        }
    }
    uids
}

fn split_header_body(raw: &[u8]) -> (&[u8], &[u8]) {
    if let Some(index) = find_bytes(raw, b"\r\n\r\n") {
        (&raw[..index], &raw[index + 4..])
    } else if let Some(index) = find_bytes(raw, b"\n\n") {
        (&raw[..index], &raw[index + 2..])
    } else {
        (raw, &[])
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn parse_headers(raw: &[u8]) -> BTreeMap<String, String> {
    let text = String::from_utf8_lossy(raw).replace("\r\n", "\n");
    let mut unfolded: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(previous) = unfolded.last_mut() {
                previous.push(' ');
                previous.push_str(line.trim());
            }
        } else if !line.is_empty() {
            unfolded.push(line.to_string());
        }
    }
    let mut headers = BTreeMap::new();
    for line in unfolded {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let key = name.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        let value = decode_rfc2047(value.trim());
        headers
            .entry(key)
            .and_modify(|existing: &mut String| {
                existing.push_str(", ");
                existing.push_str(&value);
            })
            .or_insert(value);
    }
    headers
}

struct Attachment {
    name: String,
    content_type: String,
    bytes: Vec<u8>,
}

#[cfg(test)]
fn message_text(raw: &[u8]) -> (BTreeMap<String, String>, String) {
    let (headers, text, _) = parse_message(raw);
    (headers, text)
}

/// Parse one raw RFC 5322 message into decoded headers, readable text body and
/// attachments. Text parts without an attachment disposition feed the body
/// (plain text preferred over HTML, like before); every other leaf part or a
/// part with a filename becomes an attachment with decoded bytes.
fn parse_message(raw: &[u8]) -> (BTreeMap<String, String>, String, Vec<Attachment>) {
    let (head, body) = split_header_body(raw);
    let headers = parse_headers(head);
    let mut plain = Vec::new();
    let mut html = Vec::new();
    let mut attachments = Vec::new();
    collect_entity(&headers, body, 0, &mut plain, &mut html, &mut attachments);
    let text = if !plain.is_empty() {
        plain.join("\n")
    } else if !html.is_empty() {
        html.join("\n")
    } else {
        "[no text part]".to_string()
    };
    (headers, text, attachments)
}

fn collect_entity(
    headers: &BTreeMap<String, String>,
    body: &[u8],
    depth: usize,
    plain: &mut Vec<String>,
    html: &mut Vec<String>,
    attachments: &mut Vec<Attachment>,
) {
    if depth > 4 {
        plain.push("[message nesting too deep]".to_string());
        return;
    }
    let content_type = headers
        .get("content-type")
        .cloned()
        .unwrap_or_else(|| "text/plain; charset=utf-8".to_string());
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("text/plain")
        .trim()
        .to_ascii_lowercase();
    let encoding = headers
        .get("content-transfer-encoding")
        .map(|value| value.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "7bit".to_string());
    let disposition = headers
        .get("content-disposition")
        .map(|value| value.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let filename = attachment_filename(headers, &content_type);
    if mime.starts_with("multipart/") {
        if disposition.starts_with("attachment")
            || (filename.is_some() && !disposition.starts_with("inline"))
        {
            attachments.push(Attachment {
                name: filename.unwrap_or_else(|| format!("attachment-{}", attachments.len() + 1)),
                content_type: mime,
                bytes: decode_transfer(body, &encoding),
            });
            return;
        }
        let Some(boundary) = header_param(&content_type, "boundary") else {
            plain.push("[multipart message without a boundary]".to_string());
            return;
        };
        let decoded = decode_transfer(body, &encoding);
        for part in split_multipart(&decoded, &boundary) {
            let (part_head, part_body) = split_header_body(part);
            let part_headers = parse_headers(part_head);
            collect_entity(
                &part_headers,
                part_body,
                depth + 1,
                plain,
                html,
                attachments,
            );
        }
        return;
    }
    let decoded = decode_transfer(body, &encoding);
    let is_attachment = disposition.starts_with("attachment") || filename.is_some();
    if is_attachment {
        attachments.push(Attachment {
            name: filename.unwrap_or_else(|| format!("attachment-{}", attachments.len() + 1)),
            content_type: mime,
            bytes: decoded,
        });
    } else if mime == "text/html" {
        let text = String::from_utf8_lossy(&decoded);
        html.push(h_agent_net::to_text(&text));
    } else if mime.starts_with("text/") || mime.is_empty() {
        plain.push(String::from_utf8_lossy(&decoded).to_string());
    } else {
        attachments.push(Attachment {
            name: format!("attachment-{}", attachments.len() + 1),
            content_type: mime,
            bytes: decoded,
        });
    }
}

fn attachment_filename(headers: &BTreeMap<String, String>, content_type: &str) -> Option<String> {
    let from_disposition = headers
        .get("content-disposition")
        .and_then(|value| encoded_header_param(value, "filename"));
    let from_type = encoded_header_param(content_type, "name");
    from_disposition
        .or(from_type)
        .filter(|name| !name.trim().is_empty())
}

fn encoded_header_param(value: &str, name: &str) -> Option<String> {
    if let Some(raw) = header_param(value, &format!("{name}*")) {
        return Some(decode_rfc2231(&raw));
    }
    header_param(value, name)
}

fn decode_rfc2231(raw: &str) -> String {
    let payload = raw.splitn(3, '\'').nth(2).unwrap_or(raw);
    let bytes = payload.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn header_param(value: &str, name: &str) -> Option<String> {
    for part in value.split(';').skip(1) {
        let Some((key, raw)) = part.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case(name) {
            let trimmed = raw.trim();
            let unquoted = trimmed
                .strip_prefix('"')
                .and_then(|rest| rest.strip_suffix('"'))
                .unwrap_or(trimmed);
            if !unquoted.is_empty() {
                return Some(unquoted.to_string());
            }
        }
    }
    None
}

fn split_multipart<'a>(body: &'a [u8], boundary: &str) -> Vec<&'a [u8]> {
    let marker = format!("--{boundary}");
    let marker = marker.as_bytes();
    let mut positions = Vec::new();
    let mut index = 0;
    while index + marker.len() <= body.len() {
        if &body[index..index + marker.len()] == marker {
            let after = index + marker.len();
            let close = body.get(after..after + 2) == Some(b"--");
            positions.push((index, after, close));
            if close {
                break;
            }
            index = after;
        } else {
            index += 1;
        }
    }
    let mut parts = Vec::new();
    for pair in positions.windows(2) {
        let (_, start, _) = pair[0];
        let (end, _, _) = pair[1];
        if start >= end {
            continue;
        }
        let mut slice = &body[start..end];
        if slice.starts_with(b"\r\n") {
            slice = &slice[2..];
        } else if slice.starts_with(b"\n") {
            slice = &slice[1..];
        }
        if slice.ends_with(b"\r\n") {
            slice = &slice[..slice.len() - 2];
        } else if slice.ends_with(b"\n") {
            slice = &slice[..slice.len() - 1];
        }
        parts.push(slice);
    }
    parts
}

fn decode_transfer(body: &[u8], encoding: &str) -> Vec<u8> {
    match encoding.trim().to_ascii_lowercase().as_str() {
        "base64" => decode_base64_lenient(body).unwrap_or_else(|| body.to_vec()),
        "quoted-printable" => decode_quoted_printable(body),
        _ => body.to_vec(),
    }
}

fn decode_base64_lenient(raw: &[u8]) -> Option<Vec<u8>> {
    let clean: String = String::from_utf8_lossy(raw)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    let padding = (4 - clean.len() % 4) % 4;
    let padded = format!("{clean}{}", "=".repeat(padding));
    h_agent_core::codec::base64_decode(&padded)
}

fn decode_quoted_printable(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut index = 0;
    while index < raw.len() {
        if raw[index] != b'=' {
            out.push(raw[index]);
            index += 1;
            continue;
        }
        if index + 1 < raw.len() && raw[index + 1] == b'\n' {
            index += 2;
            continue;
        }
        if index + 2 < raw.len() && raw[index + 1] == b'\r' && raw[index + 2] == b'\n' {
            index += 3;
            continue;
        }
        if index + 2 < raw.len() {
            if let (Some(high), Some(low)) = (hex_value(raw[index + 1]), hex_value(raw[index + 2]))
            {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(b'=');
        index += 1;
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_rfc2047(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some(start) = rest.find("=?") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(first) = after.find('?') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let charset = &after[..first];
        let after_charset = &after[first + 1..];
        let mut parts = after_charset.splitn(2, '?');
        let Some(encoding) = parts.next() else {
            out.push_str(&rest[start..]);
            return out;
        };
        let Some(tail) = parts.next() else {
            out.push_str(&rest[start..]);
            return out;
        };
        let Some(end) = tail.find("?=") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let payload = &tail[..end];
        rest = &tail[end + 2..];
        let bytes = match encoding.to_ascii_uppercase().as_str() {
            "B" => decode_base64_lenient(payload.as_bytes()).unwrap_or_default(),
            "Q" => decode_rfc2047_q(payload),
            _ => Vec::new(),
        };
        let charset = charset.to_ascii_lowercase();
        if charset == "iso-8859-1" || charset == "latin1" {
            out.extend(bytes.iter().map(|byte| *byte as char));
        } else {
            out.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    out.push_str(rest);
    out
}

fn decode_rfc2047_q(payload: &str) -> Vec<u8> {
    let bytes = payload.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'_' {
            out.push(b' ');
            index += 1;
        } else if bytes[index] == b'=' && index + 2 < bytes.len() {
            match (hex_value(bytes[index + 1]), hex_value(bytes[index + 2])) {
                (Some(high), Some(low)) => {
                    out.push(high * 16 + low);
                    index += 3;
                }
                _ => {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    out
}

fn encode_subject(subject: &str) -> String {
    if subject.is_empty() {
        return String::new();
    }
    if subject
        .bytes()
        .all(|byte| byte.is_ascii() && !byte.is_ascii_control())
    {
        return subject.to_string();
    }
    let mut words = Vec::new();
    let mut chunk = String::new();
    for ch in subject.chars() {
        if !chunk.is_empty() && chunk.len() + ch.len_utf8() > 36 {
            words.push(format!(
                "=?UTF-8?B?{}?=",
                h_agent_core::codec::base64_encode_padded(chunk.as_bytes())
            ));
            chunk.clear();
        }
        chunk.push(ch);
    }
    if !chunk.is_empty() {
        words.push(format!(
            "=?UTF-8?B?{}?=",
            h_agent_core::codec::base64_encode_padded(chunk.as_bytes())
        ));
    }
    words.join("\r\n ")
}

struct OutgoingAttachment {
    name: String,
    content_type: String,
    bytes: Vec<u8>,
}

fn encode_base64_lines(bytes: &[u8]) -> String {
    let encoded = h_agent_core::codec::base64_encode_padded(bytes);
    let mut out = String::with_capacity(encoded.len() + encoded.len() / 76 * 2);
    for chunk in encoded.as_bytes().chunks(76) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push_str("\r\n");
    }
    out
}

fn encode_body_base64(body: &str) -> String {
    encode_base64_lines(body.as_bytes())
}

fn message_domain(address: &str) -> &str {
    address
        .split_once('@')
        .map(|(_, domain)| domain)
        .unwrap_or("localhost")
}

#[cfg(test)]
fn build_message(from: &str, to: &[String], subject: &str, body: &str) -> String {
    build_message_with_attachments(from, to, subject, body, &[])
}

#[cfg(test)]
fn build_message_with_attachments(
    from: &str,
    to: &[String],
    subject: &str,
    body: &str,
    attachments: &[OutgoingAttachment],
) -> String {
    build_message_with_parts(from, to, subject, body, None, attachments)
}

fn build_message_with_parts(
    from: &str,
    to: &[String],
    subject: &str,
    body: &str,
    html: Option<&str>,
    attachments: &[OutgoingAttachment],
) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let message_id = format!(
        "<{}.{}.{}@{}>",
        nanos,
        std::process::id(),
        from.split_once('@')
            .map(|(local, _)| local)
            .unwrap_or("h-agent"),
        message_domain(from)
    );
    let body = body.replace("\r\n", "\n").replace('\n', "\r\n");
    let html = html.map(|value| value.replace("\r\n", "\n").replace('\n', "\r\n"));
    let common_headers = format!(
        "From: {from}\r\nTo: {}\r\nSubject: {}\r\nDate: {}\r\nMessage-ID: {message_id}\r\nMIME-Version: 1.0\r\n",
        to.join(", "),
        encode_subject(subject),
        http_date_now()
    );
    let text_part = format!(
        "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}",
        encode_body_base64(&body)
    );
    let body_entity = match &html {
        None => text_part,
        Some(html) => {
            let alt_boundary = format!("=_h_agent_alt_{}_{}", std::process::id(), nanos);
            format!(
                "Content-Type: multipart/alternative; boundary=\"{alt_boundary}\"\r\n\r\n\
                 --{alt_boundary}\r\n{text_part}\r\n\
                 --{alt_boundary}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n\
                 --{alt_boundary}--\r\n",
                encode_base64_lines(html.as_bytes())
            )
        }
    };
    if attachments.is_empty() {
        return format!("{common_headers}{body_entity}");
    }
    let boundary = format!("=_h_agent_{}_{}", std::process::id(), nanos);
    let mut out =
        format!("{common_headers}Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n");
    out.push_str(&format!("--{boundary}\r\n{body_entity}"));
    for attachment in attachments {
        let safe_name = safe_header_filename(&attachment.name);
        let encoded_name = percent_encode_header(&attachment.name);
        out.push_str(&format!(
            "--{boundary}\r\nContent-Type: {}; name=\"{safe_name}\"\r\nContent-Disposition: attachment; filename=\"{safe_name}\"; filename*=UTF-8''{encoded_name}\r\nContent-Transfer-Encoding: base64\r\n\r\n{}",
            attachment.content_type,
            encode_base64_lines(&attachment.bytes)
        ));
    }
    out.push_str(&format!("--{boundary}--\r\n"));
    out
}

fn safe_header_filename(name: &str) -> String {
    name.chars()
        .map(|ch| {
            if ch.is_ascii() && !ch.is_ascii_control() && ch != '"' && ch != '\\' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn percent_encode_header(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn header_message_id(message: &str) -> String {
    message
        .lines()
        .find_map(|line| line.strip_prefix("Message-ID: "))
        .unwrap_or("")
        .trim()
        .to_string()
}

fn http_date_now() -> String {
    // RFC 5322 date in UTC, computed from the Unix clock without pulling a
    // calendar crate: only the current instant is needed for a Date header.
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0) as i64;
    let days = secs.div_euclid(86_400);
    let second_of_day = secs.rem_euclid(86_400);
    let hour = second_of_day / 3600;
    let minute = (second_of_day % 3600) / 60;
    let second = second_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][(days.rem_euclid(7)) as usize];
    let month_name = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ][(month - 1) as usize];
    format!("{weekday}, {day:02} {month_name} {year:04} {hour:02}:{minute:02}:{second:02} +0000")
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

struct SmtpSession<R: Read + Write = h_agent_net::Connection> {
    reader: BufReader<R>,
    capabilities: String,
}

impl SmtpSession<h_agent_net::Connection> {
    fn connect(config: &EmailConfig, host: &str) -> std::result::Result<Self, String> {
        if !valid_host(host) {
            return Err(format!("invalid SMTP host {host:?}"));
        }
        match config.smtp_security {
            EmailSecurity::ImplicitTls => {
                let connection = connect_implicit(config, host, config.smtp_port)?;
                Self::handshake(BufReader::new(connection))
            }
            EmailSecurity::StartTls => {
                let (connection, roots) = connect_plain_with_roots(config, host, config.smtp_port)?;
                Self::handshake_starttls(BufReader::new(connection), |raw| {
                    upgrade_connection(raw, host, &roots)
                })
            }
            EmailSecurity::Plaintext => {
                let (connection, _roots) =
                    connect_plain_with_roots(config, host, config.smtp_port)?;
                Self::handshake(BufReader::new(connection))
            }
        }
    }
}

fn advertises_starttls(capabilities: &str) -> bool {
    capabilities.lines().any(|line| {
        line.get(4..)
            .and_then(|rest| rest.split_whitespace().next())
            .is_some_and(|keyword| keyword.eq_ignore_ascii_case("STARTTLS"))
    })
}

fn advertises_auth(capabilities: &str, mechanism: &str) -> bool {
    capabilities.lines().any(|line| {
        let rest = line.get(4..).unwrap_or(line);
        let mut tokens = rest.split_whitespace();
        let mut saw_auth = false;
        for token in tokens.by_ref() {
            if saw_auth && token.eq_ignore_ascii_case(mechanism) {
                return true;
            }
            if token.eq_ignore_ascii_case("AUTH") {
                saw_auth = true;
            } else if let Some(list) = token.strip_prefix("AUTH=") {
                if list
                    .split(',')
                    .any(|item| item.eq_ignore_ascii_case(mechanism))
                {
                    return true;
                }
            }
        }
        false
    })
}

impl<R: Read + Write> SmtpSession<R> {
    fn handshake(mut reader: BufReader<R>) -> std::result::Result<Self, String> {
        let (code, text) = read_reply(&mut reader)?;
        if code != 220 {
            return Err(format!("greeting rejected: {code} {}", summarize(&text)));
        }
        let mut session = Self {
            reader,
            capabilities: String::new(),
        };
        let domain = "localhost";
        let (_, capabilities) = session.command(&format!("EHLO {domain}"), &[250])?;
        session.capabilities = capabilities;
        Ok(session)
    }

    fn handshake_starttls<R2: Read + Write>(
        mut reader: BufReader<R>,
        upgrade: impl FnOnce(R) -> std::result::Result<R2, String>,
    ) -> std::result::Result<SmtpSession<R2>, String> {
        let (code, text) = read_reply(&mut reader)?;
        if code != 220 {
            return Err(format!("greeting rejected: {code} {}", summarize(&text)));
        }
        let mut pre = Self {
            reader,
            capabilities: String::new(),
        };
        let (_, capabilities) = pre.command("EHLO localhost", &[250])?;
        pre.capabilities = capabilities;
        if !advertises_starttls(&pre.capabilities) {
            return Err("server does not advertise STARTTLS".into());
        }
        pre.command("STARTTLS", &[220])
            .map_err(|err| format!("STARTTLS failed: {err}"))?;
        if !pre.reader.buffer().is_empty() {
            return Err("server sent unexpected bytes before the TLS handshake".into());
        }
        let raw = pre.reader.into_inner();
        let tls = upgrade(raw)?;
        let mut post = SmtpSession {
            reader: BufReader::new(tls),
            capabilities: String::new(),
        };
        let (_, capabilities) = post.command("EHLO localhost", &[250])?;
        post.capabilities = capabilities;
        Ok(post)
    }

    fn command(
        &mut self,
        line: &str,
        accepted: &[u16],
    ) -> std::result::Result<(u16, String), String> {
        if line.contains(['\r', '\n']) {
            return Err("command contains a line break".into());
        }
        {
            let connection = self.reader.get_mut();
            connection
                .write_all(format!("{line}\r\n").as_bytes())
                .map_err(|err| format!("write: {err}"))?;
            connection.flush().map_err(|err| format!("flush: {err}"))?;
        }
        let (code, text) = read_reply(&mut self.reader)?;
        if !accepted.contains(&code) {
            return Err(format!("server replied {code} {}", summarize(&text)));
        }
        Ok((code, text))
    }

    fn auth_xoauth2(&mut self, from: &str, token: &str) -> std::result::Result<(), String> {
        let payload = format!("user={from}\x01auth=Bearer {token}\x01\x01");
        let encoded = h_agent_core::codec::base64_encode_padded(payload.as_bytes());
        let line = format!("AUTH XOAUTH2 {encoded}");
        let (code, _) = self.command(&line, &[235, 334])?;
        if code == 235 {
            return Ok(());
        }
        // A 334 carries the XOAUTH2 error challenge; an empty line completes
        // the exchange so the server sends its final rejection.
        {
            let connection = self.reader.get_mut();
            connection
                .write_all(b"\r\n")
                .map_err(|err| format!("write XOAUTH2 ack: {err}"))?;
            connection
                .flush()
                .map_err(|err| format!("flush XOAUTH2 ack: {err}"))?;
        }
        let (code, text) = read_reply(&mut self.reader)?;
        Err(format!("XOAUTH2 rejected: {code} {}", summarize(&text)))
    }

    fn send_message(
        &mut self,
        from: &str,
        password: &str,
        oauth_token: Option<&str>,
        recipients: &[String],
        message: &str,
    ) -> std::result::Result<(), String> {
        let auth = |value: &str| h_agent_core::codec::base64_encode_padded(value.as_bytes());
        if let Some(token) = oauth_token {
            self.auth_xoauth2(from, token)?;
        } else {
            let use_plain = advertises_auth(&self.capabilities, "PLAIN")
                && !advertises_auth(&self.capabilities, "LOGIN");
            if use_plain {
                let payload = format!("\0{from}\0{password}");
                self.command(&format!("AUTH PLAIN {}", auth(&payload)), &[235])?;
            } else {
                self.command("AUTH LOGIN", &[334])?;
                self.command(&auth(from), &[334])?;
                self.command(&auth(password), &[235])?;
            }
        }
        self.command(&format!("MAIL FROM:<{from}>"), &[250])?;
        if recipients.is_empty() {
            return Err("no recipients".into());
        }
        for recipient in recipients {
            self.command(&format!("RCPT TO:<{recipient}>"), &[250, 251])?;
        }
        self.command("DATA", &[354])?;
        {
            let connection = self.reader.get_mut();
            let stuffed = dot_stuff(message);
            connection
                .write_all(stuffed.as_bytes())
                .map_err(|err| format!("write DATA: {err}"))?;
            connection
                .write_all(b"\r\n.\r\n")
                .map_err(|err| format!("write DATA end: {err}"))?;
            connection
                .flush()
                .map_err(|err| format!("flush DATA: {err}"))?;
        }
        let (code, text) = read_reply(&mut self.reader)?;
        if code != 250 {
            return Err(format!("DATA rejected: {code} {}", summarize(&text)));
        }
        let _ = self.command("QUIT", &[221]);
        Ok(())
    }
}

fn dot_stuff(message: &str) -> String {
    let mut out = String::with_capacity(message.len() + 16);
    for (index, line) in message.split("\r\n").enumerate() {
        if index > 0 {
            out.push_str("\r\n");
        }
        if line.starts_with('.') {
            out.push('.');
        }
        out.push_str(line);
    }
    out
}

fn read_reply<R: Read>(reader: &mut BufReader<R>) -> std::result::Result<(u16, String), String> {
    let mut text = String::new();
    let mut code = None;
    loop {
        let mut line = Vec::new();
        let read = reader
            .read_until(b'\n', &mut line)
            .map_err(|err| format!("read reply: {err}"))?;
        if read == 0 {
            return Err("connection closed before a reply".into());
        }
        let line_text = String::from_utf8_lossy(&line).trim_end().to_string();
        if line_text.len() < 3
            || !line_text.as_bytes()[..3]
                .iter()
                .all(|byte| byte.is_ascii_digit())
        {
            return Err(format!("malformed reply: {}", summarize(&line_text)));
        }
        let parsed = line_text[..3].parse::<u16>().unwrap_or(0);
        if code.is_none() {
            code = Some(parsed);
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&line_text);
        let continuation = line_text.as_bytes().get(3) == Some(&b'-');
        if !continuation {
            return Ok((code.unwrap_or(0), text));
        }
    }
}

#[cfg(test)]
#[path = "email/tests.rs"]
mod tests;
