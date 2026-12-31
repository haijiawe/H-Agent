//! `email`: IMAP/SMTP mail through operator-configured endpoints.
//!
//! Credentials and hosts come from `H_AGENT_EMAIL_*` environment variables, never
//! from tool arguments: `H_AGENT_EMAIL_ADDRESS`, `H_AGENT_EMAIL_PASSWORD` and at
//! least one of `H_AGENT_EMAIL_IMAP_HOST` / `H_AGENT_EMAIL_SMTP_HOST`.
//! `H_AGENT_EMAIL_IMAP_SECURITY` / `H_AGENT_EMAIL_SMTP_SECURITY` choose
//! `implicit` (default; ports 993/465) or `starttls` (ports 143/587); there is
//! no plaintext fallback. Optional `H_AGENT_EMAIL_CA_FILE` adds private roots to
//! the public TLS bundle. `H_AGENT_EMAIL_IMAP_PORT` / `H_AGENT_EMAIL_SMTP_PORT`
//! override the security-specific defaults.
//!
//! Actions are `list`, `search` (latest headers in a mailbox), `read` (one UID's
//! plain-text body) and `send` (plain-text UTF-8 mail). IMAP reads use
//! `EXAMINE` and `BODY.PEEK`, so inspecting mail never marks it seen.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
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
const DEFAULT_SMTP_PORT: u16 = 465;
const DEFAULT_SMTP_STARTTLS_PORT: u16 = 587;
const MAX_LIMIT: usize = 50;
const DEFAULT_LIMIT: usize = 10;
const MAX_RECIPIENTS: usize = 20;
const MAX_SUBJECT_CHARS: usize = 900;
const MAX_BODY_BYTES: usize = 200_000;
const MAX_MESSAGE_BYTES: usize = 32 << 20;
const MAX_MAILBOXES: usize = 200;
const CONNECT_DEADLINE: Duration = Duration::from_secs(90);

/// How a mail connection obtains TLS: implicit TLS from byte zero (993/465)
/// or an explicit `STARTTLS` upgrade after the plaintext greeting (143/587).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmailSecurity {
    ImplicitTls,
    StartTls,
}

impl EmailSecurity {
    fn parse(value: Option<&str>) -> Option<Self> {
        match value.map(str::trim).filter(|value| !value.is_empty()) {
            None => Some(Self::ImplicitTls),
            Some(value) if value.eq_ignore_ascii_case("implicit") => Some(Self::ImplicitTls),
            Some(value) if value.eq_ignore_ascii_case("starttls") => Some(Self::StartTls),
            Some(_) => None,
        }
    }
}

/// Operator-provided mail settings. Debug never prints the password.
#[derive(Clone)]
pub struct EmailConfig {
    pub address: String,
    pub password: String,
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
        let var = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        let address = var("H_AGENT_EMAIL_ADDRESS")?;
        let password = var("H_AGENT_EMAIL_PASSWORD")?;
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
        };
        let smtp_default = match smtp_security {
            EmailSecurity::ImplicitTls => DEFAULT_SMTP_PORT,
            EmailSecurity::StartTls => DEFAULT_SMTP_STARTTLS_PORT,
        };
        let imap_port = port_from_env("H_AGENT_EMAIL_IMAP_PORT", imap_default)?;
        let smtp_port = port_from_env("H_AGENT_EMAIL_SMTP_PORT", smtp_default)?;
        let ca_file = var("H_AGENT_EMAIL_CA_FILE").map(PathBuf::from);
        if let Some(path) = &ca_file {
            h_agent_net::Roots::from_option(Some(path)).ok()?;
        }
        Some(Self {
            address,
            password,
            imap_host,
            imap_port,
            imap_security,
            smtp_host,
            smtp_port,
            smtp_security,
            ca_file,
        })
    }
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
    !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b':'))
        && !host.starts_with(':')
        && !host.ends_with(':')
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
                "action":{"type":"string","enum":["list","search","read","send"],"description":"Mail operation."},
                "mailbox":{"type":"string","description":"Mailbox name for search/read; default INBOX."},
                "limit":{"type":"integer","minimum":1,"maximum":50,"description":"Number of latest messages for search; default 10."},
                "uid":{"type":"string","description":"IMAP UID for read."},
                "to":{"type":"array","items":{"type":"string"},"description":"Recipient addresses for send (plain addr-spec, at most 20)."},
                "subject":{"type":"string","description":"Subject for send."},
                "body":{"type":"string","description":"Plain-text UTF-8 body for send."}
            },
            "required":["action"],
            "additionalProperties":false
        });
        schema = crate::receipt::with_key_property(schema, self.receipts.is_some());
        h_agent_llm::ToolSpec {
            name: "email".into(),
            description: "Read or send mail through an operator-configured IMAP/SMTP account \
                (credentials come from H_AGENT_EMAIL_* environment variables, never from \
                arguments; implicit TLS or STARTTLS, no plaintext). Actions: list (mailboxes), \
                search (latest message headers in a mailbox), read (one UID's plain-text body), \
                send (plain-text UTF-8 message). Reading uses EXAMINE/BODY.PEEK and never \
                marks mail seen."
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
            match args.action.as_str() {
                "list" => self.list(),
                "search" => self.search(&args),
                "read" => self.read(&args),
                "send" => self.send(&args),
                other => Result::error(
                    ERR_BAD_ARGS,
                    format!("email: unknown action {other:?}; use list, search, read or send"),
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
        if action != "send" {
            return Result::error(
                ERR_BAD_ARGS,
                "email: idempotencyKey only applies to send; reading and listing are not recorded.",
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
        match receipts.begin(workspace_key, key, &scope, &command) {
            Ok(Lookup::Fresh(claim)) => Claim::finish_tool(
                claim,
                run(&clean_call),
                "email send finished",
                "Check the Sent mailbox before using a new key.",
            ),
            Ok(Lookup::Finished(mut result)) => {
                result
                    .meta
                    .insert("idempotentReplay".into(), json!(true));
                result
            }
            Ok(Lookup::Ambiguous) => Result::error(
                crate::receipt::CODE_AMBIGUOUS,
                "email: this idempotencyKey was claimed but no result was recorded; the message may have been sent. Check the Sent mailbox before doing anything else. Nothing was sent now. Use a new key only if you intend to send again.",
            ),
            Ok(Lookup::Conflict) => Result::error(
                crate::receipt::CODE_CONFLICT,
                "email: this idempotencyKey was already used for a different send request. Nothing was sent now. Use a different key for this message.",
            ),
            Ok(Lookup::Unreadable(reason)) => Result::error(
                crate::receipt::CODE_AMBIGUOUS,
                format!("email: the receipt for this idempotencyKey cannot be read ({reason}); the previous outcome is unknown and nothing was sent now. Check the Sent mailbox instead of guessing."),
            ),
            Err(err) => Result::error(
                crate::receipt::CODE_AMBIGUOUS,
                format!("email: could not claim idempotencyKey: {err}. Nothing was sent now."),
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
        let search = match session.command("UID SEARCH ALL") {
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
            json!({"action":"search","mailbox":mailbox,"total":total,"returned":items.len(),"messages":items}),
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
        let (headers, body) = message_text(raw);
        let subject = headers.get("subject").cloned().unwrap_or_default();
        let from = headers.get("from").cloned().unwrap_or_default();
        let to = headers.get("to").cloned().unwrap_or_default();
        let date = headers.get("date").cloned().unwrap_or_default();
        let mut output = format!(
            "UID: {uid_number}\nMailbox: {mailbox}\nFrom: {from}\nTo: {to}\nDate: {date}\nSubject: {subject}\n\n{body}"
        );
        if let Some(cut) = output.char_indices().nth(20_000).map(|(idx, _)| idx) {
            output.truncate(cut);
            output.push_str("\n… (truncated)");
        }
        success(
            output,
            json!({"action":"read","mailbox":mailbox,"uid":uid_number.to_string(),"from":from,"to":to,"date":date,"subject":subject}),
            self.limits,
        )
    }

    fn send(&self, args: &EmailArgs) -> Result {
        let Some(host) = &self.config.smtp_host else {
            return unavailable("send", "H_AGENT_EMAIL_SMTP_HOST is not configured");
        };
        if !valid_address(&self.config.address) {
            return Result::error(
                ERR_BAD_ARGS,
                "email: H_AGENT_EMAIL_ADDRESS must be a plain addr-spec such as user@example.com",
            );
        }
        let recipients = match args.to.as_deref() {
            Some(list) if !list.is_empty() && list.len() <= MAX_RECIPIENTS => {
                let mut cleaned = Vec::new();
                for recipient in list {
                    let recipient = recipient.trim();
                    if !valid_address(recipient) {
                        return Result::error(
                            ERR_BAD_ARGS,
                            format!("email: invalid recipient address {recipient:?}"),
                        );
                    }
                    if !cleaned.iter().any(|seen: &String| seen == recipient) {
                        cleaned.push(recipient.to_string());
                    }
                }
                cleaned
            }
            Some(_) => {
                return Result::error(
                    ERR_BAD_ARGS,
                    format!("email: send needs 1-{MAX_RECIPIENTS} recipients in to"),
                )
            }
            None => return Result::error(ERR_BAD_ARGS, "email: to is required for send"),
        };
        let subject = args.subject.as_deref().unwrap_or("").trim();
        if subject.contains(['\r', '\n', '\0']) {
            return Result::error(ERR_BAD_ARGS, "email: subject must be a single line");
        }
        if subject.chars().count() > MAX_SUBJECT_CHARS {
            return Result::error(ERR_BAD_ARGS, "email: subject is too long");
        }
        let body = args.body.as_deref().unwrap_or("");
        if body.trim().is_empty() {
            return Result::error(ERR_BAD_ARGS, "email: body is required for send");
        }
        if body.len() > MAX_BODY_BYTES {
            return Result::error(ERR_BAD_ARGS, "email: body exceeds the size limit");
        }
        let message = build_message(&self.config.address, &recipients, subject, body);
        let mut smtp = match SmtpSession::connect(&self.config, host) {
            Ok(session) => session,
            Err(reason) => return failed("email: SMTP connect failed", &reason),
        };
        if let Err(reason) = smtp.send_message(
            &self.config.address,
            &self.config.password,
            &recipients,
            &message,
        ) {
            return failed("email: SMTP send failed", &reason);
        }
        let message_id = header_message_id(&message);
        success(
            format!(
                "Sent message from {} to {} (subject: {}).\nMessage-ID: {}\n",
                self.config.address,
                recipients.join(", "),
                if subject.is_empty() {
                    "(no subject)"
                } else {
                    subject
                },
                message_id
            ),
            json!({"action":"send","from":self.config.address,"to":recipients,"subject":subject,"messageId":message_id}),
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
    let url = h_agent_net::Url::parse(&format!("https://{host}:{port}/"))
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
    let url = h_agent_net::Url::parse(&format!("http://{host}:{port}/"))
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
    connection
        .upgrade_tls(host, roots, deadline)
        .map_err(|err| format!("TLS upgrade for {host}: {}", err.message()))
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
        };
        if !preauth {
            let command = format!(
                "LOGIN {} {}",
                imap_quote(&config.address)?,
                imap_quote(&session.password)?
            );
            session
                .command(&command)
                .map_err(|err| format!("LOGIN failed (use an app password if required): {err}"))?;
        }
        Ok(session)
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

fn message_text(raw: &[u8]) -> (BTreeMap<String, String>, String) {
    let (head, body) = split_header_body(raw);
    let headers = parse_headers(head);
    let text = render_entity(&headers, body, 0);
    (headers, text)
}

fn render_entity(headers: &BTreeMap<String, String>, body: &[u8], depth: usize) -> String {
    if depth > 4 {
        return "[message nesting too deep]".to_string();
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
    if mime.starts_with("multipart/") {
        let Some(boundary) = header_param(&content_type, "boundary") else {
            return "[multipart message without a boundary]".to_string();
        };
        let decoded = decode_transfer(body, &encoding);
        let mut plain = Vec::new();
        let mut html = Vec::new();
        for part in split_multipart(&decoded, &boundary) {
            let (part_head, part_body) = split_header_body(part);
            let part_headers = parse_headers(part_head);
            let part_type = part_headers
                .get("content-type")
                .map(|value| {
                    value
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase()
                })
                .unwrap_or_else(|| "text/plain".to_string());
            if part_type.starts_with("multipart/") {
                let nested = render_entity(&part_headers, part_body, depth + 1);
                if part_type == "multipart/alternative" {
                    html.push(nested);
                } else {
                    plain.push(nested);
                }
            } else if part_type == "text/html" {
                html.push(render_entity(&part_headers, part_body, depth + 1));
            } else if part_type.starts_with("text/") || part_type.is_empty() {
                plain.push(render_entity(&part_headers, part_body, depth + 1));
            }
        }
        if !plain.is_empty() {
            return plain.join("\n");
        }
        if !html.is_empty() {
            return html.join("\n");
        }
        return "[no text part]".to_string();
    }
    let decoded = decode_transfer(body, &encoding);
    let text = String::from_utf8_lossy(&decoded).to_string();
    if mime == "text/html" {
        h_agent_net::to_text(&text)
    } else if mime.starts_with("text/") || mime.is_empty() {
        text
    } else {
        format!("[{} content omitted ({} bytes)]", mime, decoded.len())
    }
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

fn encode_body_base64(body: &str) -> String {
    let encoded = h_agent_core::codec::base64_encode_padded(body.as_bytes());
    let mut out = String::with_capacity(encoded.len() + encoded.len() / 76 * 2);
    for chunk in encoded.as_bytes().chunks(76) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push_str("\r\n");
    }
    out
}

fn message_domain(address: &str) -> &str {
    address
        .split_once('@')
        .map(|(_, domain)| domain)
        .unwrap_or("localhost")
}

fn build_message(from: &str, to: &[String], subject: &str, body: &str) -> String {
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
    format!(
        "From: {from}\r\nTo: {}\r\nSubject: {}\r\nDate: {}\r\nMessage-ID: {message_id}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}",
        to.join(", "),
        encode_subject(subject),
        http_date_now(),
        encode_body_base64(&body)
    )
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

impl<R: Read + Write> SmtpSession<R> {
    fn handshake(mut reader: BufReader<R>) -> std::result::Result<Self, String> {
        let (code, text) = read_reply(&mut reader)?;
        if code != 220 {
            return Err(format!("greeting rejected: {code} {}", summarize(&text)));
        }
        let mut session = Self { reader };
        let domain = "localhost";
        session.command(&format!("EHLO {domain}"), &[250])?;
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
        let mut pre = Self { reader };
        let (_, capabilities) = pre.command("EHLO localhost", &[250])?;
        if !advertises_starttls(&capabilities) {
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
        };
        post.command("EHLO localhost", &[250])?;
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

    fn send_message(
        &mut self,
        from: &str,
        password: &str,
        recipients: &[String],
        message: &str,
    ) -> std::result::Result<(), String> {
        let auth = |value: &str| h_agent_core::codec::base64_encode_padded(value.as_bytes());
        self.command("AUTH LOGIN", &[334])?;
        self.command(&auth(from), &[334])?;
        self.command(&auth(password), &[235])?;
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
mod tests {
    use super::*;
    use std::io::Cursor;

    struct MockStream {
        input: Cursor<Vec<u8>>,
        output: Arc<std::sync::Mutex<Vec<u8>>>,
    }

    impl MockStream {
        fn new(server: &str) -> Self {
            Self::with_output(server, Arc::new(std::sync::Mutex::new(Vec::new())))
        }

        fn with_output(server: &str, output: Arc<std::sync::Mutex<Vec<u8>>>) -> Self {
            Self {
                input: Cursor::new(server.as_bytes().to_vec()),
                output,
            }
        }

        fn rendered(shared: &Arc<std::sync::Mutex<Vec<u8>>>) -> String {
            let bytes = shared.lock().expect("mock log").clone();
            String::from_utf8_lossy(&bytes).to_string()
        }
    }

    impl Read for MockStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for MockStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.output.lock().expect("mock log").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn config() -> EmailConfig {
        EmailConfig {
            address: "user@example.com".into(),
            password: "secret".into(),
            imap_host: Some("imap.example.com".into()),
            imap_port: 993,
            imap_security: EmailSecurity::ImplicitTls,
            smtp_host: Some("smtp.example.com".into()),
            smtp_port: 465,
            smtp_security: EmailSecurity::ImplicitTls,
            ca_file: None,
        }
    }

    #[test]
    fn parses_security_modes_and_starttls_capability() {
        assert_eq!(EmailSecurity::parse(None), Some(EmailSecurity::ImplicitTls));
        assert_eq!(
            EmailSecurity::parse(Some("STARTTLS")),
            Some(EmailSecurity::StartTls)
        );
        assert_eq!(
            EmailSecurity::parse(Some("implicit")),
            Some(EmailSecurity::ImplicitTls)
        );
        assert_eq!(EmailSecurity::parse(Some("plain")), None);
        assert!(advertises_starttls(
            "250-localhost\n250-STARTTLS\n250 AUTH LOGIN"
        ));
        assert!(!advertises_starttls(
            "250-localhost\n250 AUTH LOGIN\n250 XSTARTTLS"
        ));
    }

    #[test]
    fn imap_starttls_upgrades_before_login_and_quotes_commands() {
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let post_log = Arc::clone(&log);
        let session = ImapSession::handshake_starttls(
            BufReader::new(MockStream::with_output(
                "* OK ready\r\na1 OK begin TLS\r\n",
                Arc::clone(&log),
            )),
            &config(),
            move |_mock: MockStream| {
                Ok::<MockStream, String>(MockStream::with_output("a1 OK logged in\r\n", post_log))
            },
        )
        .expect("scripted IMAP STARTTLS");
        drop(session.reader.into_inner());
        let output = MockStream::rendered(&log);
        let start = output.find("a1 STARTTLS\r\n").expect("STARTTLS command");
        let login = output
            .find("a1 LOGIN \"user@example.com\" \"secret\"\r\n")
            .expect("LOGIN after TLS");
        assert!(start < login, "{output}");
    }

    #[test]
    fn smtp_starttls_reissues_ehlo_then_sends_mail() {
        let pre = "220 smtp ready\r\n\
                   250-localhost\r\n250 STARTTLS\r\n\
                   220 2.0.0 Ready to start TLS\r\n";
        let post = "250-localhost\r\n250 AUTH LOGIN\r\n\
                    334 VXNlcm5hbWU6\r\n\
                    334 UGFzc3dvcmQ6\r\n\
                    235 2.7.0 Authentication successful\r\n\
                    250 2.1.0 Ok\r\n\
                    250 2.1.5 Ok\r\n\
                    354 End data with <CR><LF>.<CR><LF>\r\n\
                    250 2.0.0 Ok queued\r\n\
                    221 Bye\r\n";
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let post_log = Arc::clone(&log);
        let mut session = SmtpSession::handshake_starttls(
            BufReader::new(MockStream::with_output(pre, Arc::clone(&log))),
            move |_mock: MockStream| {
                Ok::<MockStream, String>(MockStream::with_output(post, post_log))
            },
        )
        .expect("scripted SMTP STARTTLS");
        let recipients = vec!["to@example.com".to_string()];
        let message = build_message("user@example.com", &recipients, "hi", "body");
        session
            .send_message("user@example.com", "secret", &recipients, &message)
            .expect("scripted SMTP send after STARTTLS");
        drop(session.reader.into_inner());
        let output = MockStream::rendered(&log);
        assert_eq!(output.matches("EHLO localhost\r\n").count(), 2, "{output}");
        let start = output.find("STARTTLS\r\n").expect("STARTTLS command");
        let auth = output.find("AUTH LOGIN\r\n").expect("AUTH LOGIN");
        assert!(start < auth, "{output}");
        assert!(
            output.contains("MAIL FROM:<user@example.com>\r\n"),
            "{output}"
        );
    }

    #[test]
    fn smtp_starttls_refuses_a_server_that_does_not_advertise_it() {
        let server = "220 smtp ready\r\n250-localhost\r\n250 AUTH LOGIN\r\n";
        let error = SmtpSession::handshake_starttls(
            BufReader::new(MockStream::new(server)),
            |mock: MockStream| Ok::<MockStream, String>(mock),
        )
        .err()
        .expect("STARTTLS must be advertised");
        assert!(error.contains("does not advertise STARTTLS"), "{error}");
    }

    #[test]
    fn config_debug_redacts_password_and_validates_addresses() {
        let text = format!("{:?}", config());
        assert!(!text.contains("secret"), "{text}");
        assert!(text.contains("<redacted>"), "{text}");
        assert!(valid_address("user@example.com"));
        assert!(!valid_address("User <user@example.com>"));
        assert!(!valid_address("user@example.com\r\nBcc: x@example.com"));
        assert!(!valid_address("user@localhost"));
    }

    #[test]
    fn parses_imap_list_and_search_responses() {
        let list = "* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n\
                    * LIST (\\Sent) NIL Sent\r\n\
                    * LIST (\\Drafts) \"/\" \"My \\\"Quoted\\\" Mail\"\r\n";
        let names: Vec<String> = list.lines().filter_map(parse_list_line).collect();
        assert_eq!(names, vec!["INBOX", "Sent", "My \"Quoted\" Mail"]);
        let search = "* SEARCH 2 7 15\r\na3 OK UID SEARCH completed\r\n";
        assert_eq!(parse_search_uids(search), vec![2, 7, 15]);
        assert_eq!(literal_size("* 1 FETCH (BODY[] {42}\r\n"), Some(42));
        assert_eq!(literal_size("* 1 FETCH (BODY[] {42+}\r\n"), Some(42));
        assert_eq!(literal_size("a1 OK done\r\n"), None);
    }

    #[test]
    fn decodes_rfc2047_quoted_printable_and_base64_bodies() {
        assert_eq!(decode_rfc2047("=?UTF-8?B?5L2g5aW9?="), "你好");
        assert_eq!(decode_rfc2047("=?UTF-8?Q?Hello_World?="), "Hello World");
        assert_eq!(decode_rfc2047("plain subject"), "plain subject");
        let decoded = decode_quoted_printable(b"line=20one=\r\n=E4=BD=A0");
        assert_eq!(String::from_utf8_lossy(&decoded), "line one你");
        let b64 = h_agent_core::codec::base64_encode_padded(b"hello world");
        assert_eq!(decode_coalesced(&b64), b"hello world");
    }

    fn decode_coalesced(text: &str) -> Vec<u8> {
        decode_base64_lenient(text.as_bytes()).unwrap_or_default()
    }

    #[test]
    fn extracts_plain_multipart_and_html_body_text() {
        let plain = b"From: a@example.com\r\nSubject: hi\r\n\r\nhello body\r\n";
        let (headers, body) = message_text(plain);
        assert_eq!(headers.get("subject").map(String::as_str), Some("hi"));
        assert_eq!(body, "hello body\r\n");

        let base64_body = h_agent_core::codec::base64_encode_padded(b"encoded text");
        let encoded = format!(
            "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{base64_body}"
        );
        let (_, body) = message_text(encoded.as_bytes());
        assert_eq!(body, "encoded text");

        let html = b"Content-Type: text/html\r\n\r\n<p>Hello <b>HTML</b></p>";
        let (_, body) = message_text(html);
        assert!(body.contains("Hello HTML"), "{body}");

        let multipart = b"Content-Type: multipart/alternative; boundary=\"b1\"\r\n\r\n\
--b1\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nplain part\r\n\
--b1\r\nContent-Type: text/html\r\n\r\n<p>html part</p>\r\n\
--b1--\r\n";
        let (_, body) = message_text(multipart);
        assert_eq!(body, "plain part");
    }

    #[test]
    fn builds_utf8_message_with_encoded_subject_and_dot_stuffing() {
        let message = build_message(
            "user@example.com",
            &["to@example.com".to_string()],
            "你好",
            ".dot line\nsecond",
        );
        assert!(message.contains("To: to@example.com\r\n"), "{message}");
        assert!(message.contains("Subject: =?UTF-8?B?"), "{message}");
        assert!(
            message.contains("Content-Transfer-Encoding: base64"),
            "{message}"
        );
        assert!(header_message_id(&message).starts_with('<'), "{message}");
        let body_start = message.find("\r\n\r\n").expect("body separator") + 4;
        let decoded =
            decode_base64_lenient(&message.as_bytes()[body_start..]).expect("body base64");
        assert_eq!(String::from_utf8_lossy(&decoded), ".dot line\r\nsecond");
        assert_eq!(dot_stuff(".a\r\n..b\r\nc"), "..a\r\n...b\r\nc");
    }

    #[test]
    fn imap_handshake_and_commands_quote_login_and_mailbox() {
        let server = "* OK ready\r\n\
                      a1 OK logged in\r\n\
                      a2 OK [READ-ONLY] EXAMINE completed\r\n";
        let mut session =
            ImapSession::handshake(BufReader::new(MockStream::new(server)), &config())
                .expect("scripted IMAP login");
        let response = session
            .command("EXAMINE \"My \\\"Box\\\"\"")
            .expect("scripted EXAMINE");
        assert!(response.text.contains("EXAMINE completed"));
        let output =
            String::from_utf8_lossy(&session.reader.into_inner().output.lock().expect("mock log"))
                .to_string();
        assert!(
            output.contains("a1 LOGIN \"user@example.com\" \"secret\"\r\n"),
            "{output}"
        );
        assert!(
            output.contains("a2 EXAMINE \"My \\\"Box\\\"\"\r\n"),
            "{output}"
        );
    }

    #[test]
    fn smtp_auth_and_data_flow_over_scripted_stream() {
        let server = "220 smtp ready\r\n\
                      250-localhost\r\n250 AUTH LOGIN\r\n\
                      334 VXNlcm5hbWU6\r\n\
                      334 UGFzc3dvcmQ6\r\n\
                      235 2.7.0 Authentication successful\r\n\
                      250 2.1.0 Ok\r\n\
                      250 2.1.5 Ok\r\n\
                      354 End data with <CR><LF>.<CR><LF>\r\n\
                      250 2.0.0 Ok queued\r\n\
                      221 Bye\r\n";
        let mut session = SmtpSession::handshake(BufReader::new(MockStream::new(server)))
            .expect("scripted SMTP greeting");
        let recipients = vec!["to@example.com".to_string()];
        let message = build_message("user@example.com", &recipients, "hi", ".dot line");
        session
            .send_message("user@example.com", "secret", &recipients, &message)
            .expect("scripted SMTP send");
        let output =
            String::from_utf8_lossy(&session.reader.into_inner().output.lock().expect("mock log"))
                .to_string();
        assert!(output.contains("AUTH LOGIN\r\n"), "{output}");
        assert!(
            output.contains("MAIL FROM:<user@example.com>\r\n"),
            "{output}"
        );
        assert!(output.contains("RCPT TO:<to@example.com>\r\n"), "{output}");
        assert!(output.contains("DATA\r\n"), "{output}");
        assert!(output.contains("Subject: hi\r\n"), "{output}");
        assert!(
            output.contains("Content-Transfer-Encoding: base64\r\n"),
            "{output}"
        );
        assert!(output.contains("\r\nLmRvdCBsaW5l\r\n"), "{output}");
        assert!(!output.contains("secret"), "{output}");
        assert!(output.contains("QUIT\r\n"), "{output}");
    }

    #[test]
    fn email_tool_rejects_bad_args_before_network_access() {
        let tool = EmailTool::new(Limits::default(), config());
        assert_eq!(tool.spec().name, "email");
        let call = Call::new("c1", "email", json!({"action":"read"}), "/ws");
        let result = tool.call(call);
        assert!(result.is_error, "{result:?}");
        assert_eq!(result.code, ERR_BAD_ARGS);

        let call = Call::new(
            "c2",
            "email",
            json!({"action":"send","to":["bad\r\nBcc: x@example.com"],"subject":"hi","body":"x"}),
            "/ws",
        );
        let result = tool.call(call);
        assert_eq!(result.code, ERR_BAD_ARGS);

        let mut no_smtp = config();
        no_smtp.smtp_host = None;
        let tool = EmailTool::new(Limits::default(), no_smtp);
        let result = tool.call(Call::new(
            "c3",
            "email",
            json!({"action":"send","to":["to@example.com"],"subject":"hi","body":"x"}),
            "/ws",
        ));
        assert_eq!(result.code, CODE_EMAIL_UNAVAILABLE);
    }

    #[test]
    fn send_receipt_replays_without_sending_twice_and_reads_reject_the_key() {
        let dir = std::env::temp_dir().join(format!(
            "agent-email-receipt-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|time| time.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut without_smtp = config();
        without_smtp.smtp_host = None;
        let tool = EmailTool::new(Limits::default(), without_smtp)
            .with_receipts(dir.join("receipts"), "session-1");
        assert!(
            tool.spec().schema["properties"]
                .get("idempotencyKey")
                .is_some(),
            "a receipted email tool must advertise the optional key"
        );

        let args = json!({
            "action": "send",
            "to": ["to@example.com"],
            "subject": "hi",
            "body": "x",
            "idempotencyKey": "mail-1"
        });
        let first = tool.call(Call::new("c1", "email", args.clone(), "/ws"));
        assert_eq!(first.code, CODE_EMAIL_UNAVAILABLE);
        assert_eq!(first.meta.get("idempotentReplay"), Some(&json!(false)));

        let replay = tool.call(Call::new("c2", "email", args, "/ws"));
        assert_eq!(replay.code, CODE_EMAIL_UNAVAILABLE);
        assert_eq!(replay.output, first.output);
        assert_eq!(replay.meta.get("idempotentReplay"), Some(&json!(true)));

        let list = tool.call(Call::new(
            "c3",
            "email",
            json!({"action": "list", "idempotencyKey": "read-1"}),
            "/ws",
        ));
        assert_eq!(list.code, ERR_BAD_ARGS);
        assert!(
            list.output.contains("only applies to send"),
            "{}",
            list.output
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
