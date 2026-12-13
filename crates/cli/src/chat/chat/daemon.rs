//! `agent-evolution chat --daemon <url>`: one turn through a running
//! `agent-evolution web` host.
//!
//! The daemon path deliberately does not build a runtime, open a session log or
//! claim a local lease. It talks to the HTTP surface in `docs/contracts/api.md`,
//! so the resident host that already owns tools, plugins and MCP clients is the
//! one that runs the turn. If the server is absent, the command fails; it never
//! silently falls back to a second in-process host.

use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_evolution_config::Config;
use agent_evolution_net::{Client, ClientOptions};
use serde_json::{json, Value};

use super::*;

const DEFAULT_DAEMON: &str = "http://127.0.0.1:8420";
const POLL: Duration = Duration::from_millis(200);
const TURN_TIMEOUT: Duration = Duration::from_secs(3600);

pub(super) fn run(
    opts: &ChatOptions,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> std::result::Result<i32, i32> {
    if let Some(message) = unsupported(opts) {
        return Err(usage_error_str(stderr, &message));
    }
    if opts.approve == "prompt" && !std::io::stdin().is_terminal() {
        return Err(usage_error_str(
            stderr,
            "--approve=prompt needs a terminal on stdin: use --approve=always to allow every tool call, or run in a terminal",
        ));
    }
    let cfg = load_config_for_daemon(stderr)?;
    let client = DaemonClient::open(&cfg, &opts.daemon, stderr)?;
    // The host owns the turn; Ctrl+C must become a cancel request rather than
    // only killing the local poller and leaving the host spending tokens.
    let interrupted = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&interrupted);
    let _ = ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst));
    let prompt = chat_prompt(opts, stderr)?;
    if prompt.trim().is_empty() {
        return Err(usage_error_str(
            stderr,
            "empty prompt: pass it as an argument or pipe it on stdin",
        ));
    }

    let workspace = workspace_dir()?;
    let workspace = workspace.to_string_lossy().into_owned();
    let (session, existing) = select_session(&client, opts, &workspace, stderr)?;
    if existing && !opts.model.trim().is_empty() {
        return Err(usage_error_str(
            stderr,
            "--daemon cannot change --model on an existing session: start a new session or change the model in the web host",
        ));
    }
    let approve = daemon_approve(&opts.approve, stderr)?;
    let session_approve = if approve == "never" { "never" } else { "web" };
    let session = if existing {
        let current = client.session_approve(&session)?;
        if current != session_approve {
            client.set_approve(&session, session_approve)?;
        }
        session
    } else {
        let model = resolve_model(&opts.model, &cfg)?;
        client.create_session(&workspace, &model, &opts.workbench, session_approve)?
    };

    let message = client.send_message(&session, &prompt)?;
    let seq = message
        .get("seq")
        .and_then(Value::as_u64)
        .ok_or_else(|| runtime_error_str(stderr, "daemon: message response has no seq"))?;
    let mut after = seq.saturating_sub(1);
    let mut turn = 0u32;
    let mut text = String::new();
    let mut reason = String::new();
    let mut error: Option<String> = None;
    let deadline = Instant::now() + TURN_TIMEOUT;

    while Instant::now() < deadline {
        if interrupted.load(Ordering::SeqCst) {
            let _ = client.post(&format!("/api/sessions/{session}/cancel"), &json!({}), None);
            let _ = writeln!(
                stderr,
                "agent-evolution chat: daemon: interrupted; cancellation sent to the host"
            );
            reason = "cancelled".into();
            break;
        }
        let page = client.events(&session, after, 1000)?;
        if let Some(events) = page.get("events").and_then(Value::as_array) {
            for event in events {
                let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
                let event_turn = event
                    .get("turn")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .try_into()
                    .unwrap_or(0);
                let payload = event.get("payload").cloned().unwrap_or(Value::Null);
                match kind {
                    "user/message" if turn == 0 => turn = event_turn,
                    "approval/request" => {
                        client.answer_approval(&session, &payload, opts, stderr)?;
                    }
                    "assistant/message" => {
                        if let Some(value) = payload.get("text").and_then(Value::as_str) {
                            text = value.to_string();
                        }
                    }
                    "error" => {
                        error = Some(
                            payload
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("the daemon reported an error")
                                .to_string(),
                        );
                    }
                    "turn/end" if turn == 0 || event_turn == 0 || event_turn == turn => {
                        reason = payload
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("completed")
                            .to_string();
                    }
                    _ => {}
                }
            }
            after = page
                .get("nextAfter")
                .and_then(Value::as_u64)
                .unwrap_or(after);
        }
        if !reason.is_empty() {
            break;
        }
        std::thread::sleep(POLL);
    }

    if reason.is_empty() && error.is_none() {
        error = Some("timed out waiting for turn/end from the daemon".into());
    }
    let code = if let Some(message) = &error {
        runtime_error_str(stderr, &format!("daemon: {message}"));
        EXIT_FAILURE
    } else {
        match reason.as_str() {
            "completed" => EXIT_OK,
            "cancelled" => EXIT_INTERRUPTED,
            "error" | "interrupted" => EXIT_FAILURE,
            other => runtime_error_str(
                stderr,
                &format!("daemon: unknown turn/end reason {other:?}"),
            ),
        }
    };

    if opts.json {
        let report = json!({
            "session": session,
            "turn": turn,
            "text": text,
            "reason": reason,
            "error": error,
        });
        let _ = crate::write_json(stdout, stderr, "chat", &report);
    } else if let Some(message) = &error {
        let _ = writeln!(stderr, "agent-evolution chat: daemon: {message}");
    } else if !text.is_empty() {
        let _ = writeln!(stdout, "{text}");
    }
    Ok(code)
}

fn unsupported(opts: &ChatOptions) -> Option<String> {
    if !opts.goal.is_empty() {
        return Some(
            "--daemon cannot pursue --goal: run the goal on the daemon with a browser session"
                .into(),
        );
    }
    if !opts.fork.is_empty() {
        return Some(
            "--daemon does not fork; use `agent-evolution session fork` and then --resume".into(),
        );
    }
    if opts.retry_last {
        return Some("--daemon does not retry locally; retry the session in the browser or with a local chat".into());
    }
    if !opts.system.is_empty() {
        return Some(
            "--daemon cannot set --system: the daemon already fixed the session system prompt"
                .into(),
        );
    }
    if opts.no_tools {
        return Some(
            "--daemon cannot use --no-tools: the daemon's host decides its tool set".into(),
        );
    }
    if !opts.sandbox.is_empty() {
        return Some(
            "--daemon cannot change --sandbox: the daemon's sandbox was fixed at startup".into(),
        );
    }
    if !opts.ssh.is_empty()
        || !opts.ssh_workspace.is_empty()
        || !opts.ssh_identity.is_empty()
        || opts.ssh_fs
        || opts.ssh_sandbox
    {
        return Some(
            "--daemon does not support the --ssh family: start the web host with those flags"
                .into(),
        );
    }
    if !opts.max_steps.is_empty() {
        return Some(
            "--daemon cannot change --max-steps: the daemon's turn budget was fixed at startup"
                .into(),
        );
    }
    if !opts.max_rounds.is_empty() {
        return Some("--daemon cannot use --max-rounds without --goal".into());
    }
    if opts.no_compact || opts.cache_friendly {
        return Some(
            "--daemon cannot use compaction/cache flags: the daemon owns the log policy".into(),
        );
    }
    if !opts.resume.is_empty() && !opts.session.is_empty() {
        return Some(format!(
            "--daemon: --resume {} already names the session: drop --session {}",
            opts.resume, opts.session
        ));
    }
    if opts.continue_latest && (!opts.resume.is_empty() || !opts.session.is_empty()) {
        return Some(
            "--daemon: --continue chooses the session itself: drop --session or --resume".into(),
        );
    }
    if !opts.session.is_empty() && !valid_session_id(&opts.session) {
        return Some(format!(
            "invalid --session {:?}: use 1-128 letters, digits, '.', '_' or '-', starting with a letter or digit",
            opts.session
        ));
    }
    if !opts.resume.is_empty() && !valid_session_id(&opts.resume) {
        return Some(format!(
            "invalid --resume {:?}: use 1-128 letters, digits, '.', '_' or '-', starting with a letter or digit",
            opts.resume
        ));
    }
    None
}

fn daemon_approve(raw: &str, stderr: &mut dyn Write) -> std::result::Result<&'static str, i32> {
    match raw.trim() {
        "" | "never" => Ok("never"),
        "always" => Ok("always"),
        "prompt" => Ok("prompt"),
        other => {
            let _ = writeln!(
                stderr,
                "agent-evolution chat: unknown --approve value {other:?}: use never, always or prompt"
            );
            Err(EXIT_USAGE)
        }
    }
}

fn load_config_for_daemon(stderr: &mut dyn Write) -> std::result::Result<Config, i32> {
    let path = agent_evolution_config::default_path()
        .map_err(|e| runtime_error_str(stderr, &format!("config: {e}")))?;
    Config::load(&path).map_err(|e| runtime_error_str(stderr, &format!("config: {e}")))
}

fn select_session(
    client: &DaemonClient,
    opts: &ChatOptions,
    workspace: &str,
    stderr: &mut dyn Write,
) -> std::result::Result<(String, bool), i32> {
    if !opts.resume.is_empty() {
        client.require_session(&opts.resume)?;
        return Ok((opts.resume.clone(), true));
    }
    if !opts.session.is_empty() {
        client.require_session(&opts.session)?;
        return Ok((opts.session.clone(), true));
    }
    if opts.continue_latest {
        if let Some(id) = latest_daemon_session(client, workspace)? {
            let _ = writeln!(
                stderr,
                "agent-evolution chat: daemon: continuing session {id} (newest in this workspace)"
            );
            return Ok((id, true));
        }
        return Err(runtime_error_str(
            stderr,
            "--continue found no session in this workspace",
        ));
    }
    let id = new_session_id().map_err(|e| runtime_error_str(stderr, &format!("{e}")))?;
    Ok((id, false))
}

fn latest_daemon_session(
    client: &DaemonClient,
    workspace: &str,
) -> std::result::Result<Option<String>, i32> {
    let page = client.sessions()?;
    let Some(items) = page.get("sessions").and_then(Value::as_array) else {
        return Ok(None);
    };
    Ok(items
        .iter()
        .filter(|item| item.get("workspace").and_then(Value::as_str) == Some(workspace))
        .max_by_key(|item| item.get("updatedAt").and_then(Value::as_u64).unwrap_or(0))
        .and_then(|item| item.get("id").and_then(Value::as_str))
        .map(str::to_string))
}

struct DaemonClient {
    http: Client,
    base: String,
    origin: String,
    token: String,
}

impl DaemonClient {
    fn open(cfg: &Config, raw: &str, stderr: &mut dyn Write) -> std::result::Result<Self, i32> {
        let base = normalize_daemon(raw).map_err(|message| usage_error_str(stderr, &message))?;
        let data_dir = std::path::PathBuf::from(if cfg.data_dir.trim().is_empty() {
            Config::defaults().data_dir
        } else {
            cfg.data_dir.trim().to_string()
        });
        let token_path = data_dir.join("token");
        let token = std::fs::read_to_string(&token_path)
            .map_err(|e| {
                runtime_error_str(
                    stderr,
                    &format!(
                        "no daemon token at {}: start `agent-evolution web` first ({e})",
                        token_path.display()
                    ),
                )
            })?
            .trim()
            .to_string();
        if token.is_empty() {
            return Err(runtime_error_str(
                stderr,
                &format!("daemon token at {} is empty", token_path.display()),
            ));
        }
        let http = Client::new(ClientOptions {
            max_bytes: 16 << 20,
            timeout: Duration::from_secs(60),
            ..ClientOptions::default()
        })
        .map_err(|e| runtime_error_str(stderr, &format!("daemon client: {}", e.message())))?;
        let origin = base.clone();
        let client = Self {
            http,
            base,
            origin,
            token,
        };
        client.health().map_err(|e| runtime_error_str(stderr, &e))?;
        Ok(client)
    }

    fn health(&self) -> std::result::Result<(), String> {
        let response = self
            .http
            .get(&format!("{}/healthz", self.base))
            .map_err(|e| e.message().to_string())?;
        if response.status == 200 {
            Ok(())
        } else {
            Err(format!(
                "{} is not a live agent-evolution host ({})",
                self.base, response.status
            ))
        }
    }

    fn headers(&self, idempotency: Option<&str>) -> Vec<(String, String)> {
        let mut headers = vec![
            ("Authorization".into(), format!("Bearer {}", self.token)),
            ("X-Agent-Evolution-Protocol".into(), "1".into()),
            ("Origin".into(), self.origin.clone()),
        ];
        if let Some(key) = idempotency {
            headers.push(("Idempotency-Key".into(), key.into()));
        }
        headers
    }

    fn get(&self, path: &str) -> std::result::Result<Value, String> {
        let response = self
            .http
            .get_with_headers(&format!("{}{path}", self.base), &self.headers(None))
            .map_err(|e| e.message().to_string())?;
        json_response(response)
    }

    fn post(
        &self,
        path: &str,
        body: &Value,
        idempotency: Option<&str>,
    ) -> std::result::Result<Value, String> {
        let bytes = serde_json::to_vec(body).map_err(|e| e.to_string())?;
        let response = self
            .http
            .post_json_with_headers(
                &format!("{}{path}", self.base),
                &self.headers(idempotency),
                &bytes,
            )
            .map_err(|e| e.message().to_string())?;
        json_response(response)
    }

    fn sessions(&self) -> std::result::Result<Value, i32> {
        self.get("/api/sessions?limit=200").map_err(|e| {
            let mut err = std::io::stderr();
            runtime_error_str(&mut err, &format!("daemon: {e}"))
        })
    }

    fn require_session(&self, id: &str) -> std::result::Result<(), i32> {
        self.get(&format!("/api/sessions/{id}"))
            .map(|_| ())
            .map_err(|e| {
                let mut err = std::io::stderr();
                runtime_error_str(&mut err, &format!("daemon: {e}"))
            })
    }

    fn create_session(
        &self,
        workspace: &str,
        model: &str,
        workbench: &str,
        approve: &str,
    ) -> std::result::Result<String, i32> {
        let mut body = json!({
            "workspace": workspace,
            "model": model,
            "approve": approve,
        });
        if !workbench.trim().is_empty() {
            body["workbench"] = json!(workbench.trim());
        }
        self.post("/api/sessions", &body, None)
            .map_err(|e| {
                let mut err = std::io::stderr();
                runtime_error_str(&mut err, &format!("daemon: {e}"))
            })?
            .get("session")
            .and_then(|session| session.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                let mut err = std::io::stderr();
                runtime_error_str(&mut err, "daemon: create response has no session id")
            })
    }

    fn session_approve(&self, session: &str) -> std::result::Result<String, i32> {
        let detail = self.get(&format!("/api/sessions/{session}")).map_err(|e| {
            let mut err = std::io::stderr();
            runtime_error_str(&mut err, &format!("daemon: {e}"))
        })?;
        Ok(detail
            .get("session")
            .and_then(|session| session.get("approve"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string())
    }

    fn set_approve(&self, session: &str, approve: &str) -> std::result::Result<(), i32> {
        let key = new_session_id().map_err(|e| {
            let mut err = std::io::stderr();
            runtime_error_str(&mut err, &format!("{e}"))
        })?;
        self.post(
            &format!("/api/sessions/{session}/approve"),
            &json!({"approve": approve}),
            Some(&key),
        )
        .map_err(|e| {
            let mut err = std::io::stderr();
            runtime_error_str(&mut err, &format!("daemon: {e}"))
        })?;
        Ok(())
    }

    fn send_message(&self, session: &str, text: &str) -> std::result::Result<Value, i32> {
        let key = new_session_id().map_err(|e| {
            let mut err = std::io::stderr();
            runtime_error_str(&mut err, &format!("{e}"))
        })?;
        self.post(
            &format!("/api/sessions/{session}/messages"),
            &json!({"text": text}),
            Some(&key),
        )
        .map_err(|e| {
            let mut err = std::io::stderr();
            runtime_error_str(&mut err, &format!("daemon: {e}"))
        })
    }

    fn events(&self, session: &str, after: u64, limit: u32) -> std::result::Result<Value, i32> {
        self.get(&format!(
            "/api/sessions/{session}/events?after={after}&limit={limit}"
        ))
        .map_err(|e| {
            let mut err = std::io::stderr();
            runtime_error_str(&mut err, &format!("daemon: {e}"))
        })
    }

    fn answer_approval(
        &self,
        session: &str,
        payload: &Value,
        opts: &ChatOptions,
        stderr: &mut dyn Write,
    ) -> std::result::Result<(), i32> {
        let approval = payload
            .get("approvalId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                runtime_error_str(stderr, "daemon: approval/request has no approvalId")
            })?;
        let tool = payload
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or("tool");
        let reason = payload.get("reason").and_then(Value::as_str).unwrap_or("");
        let question = payload.get("kind").and_then(Value::as_str) == Some("question");
        let (decision, note) = match opts.approve.as_str() {
            "always" => ("allow", String::new()),
            "prompt" => {
                let _ = write!(
                    stderr,
                    "agent-evolution chat: daemon asks about {tool} {reason}\n{}",
                    if question {
                        "answer: "
                    } else {
                        "allow? [y/N] "
                    }
                );
                let _ = stderr.flush();
                let mut line = String::new();
                let _ = std::io::stdin().read_line(&mut line);
                let line = line.trim().to_string();
                if question {
                    if line.is_empty() {
                        ("deny", String::new())
                    } else {
                        ("allow", line)
                    }
                } else if matches!(line.as_str(), "y" | "Y" | "yes" | "YES") {
                    ("allow", String::new())
                } else {
                    ("deny", String::new())
                }
            }
            _ => ("deny", String::new()),
        };
        let mut body = json!({"decision": decision});
        if !note.is_empty() {
            body["note"] = json!(note);
        }
        self.post(
            &format!("/api/sessions/{session}/approvals/{approval}"),
            &body,
            None,
        )
        .map_err(|e| runtime_error_str(stderr, &format!("daemon approval: {e}")))?;
        Ok(())
    }
}

fn normalize_daemon(raw: &str) -> std::result::Result<String, String> {
    let raw = raw.trim().trim_end_matches('/');
    let base = if raw.is_empty() || raw == "auto" {
        DEFAULT_DAEMON.to_string()
    } else {
        raw.to_string()
    };
    let rest = base
        .strip_prefix("http://")
        .ok_or_else(|| format!("{base:?} must be an http:// loopback URL"))?;
    if !rest.starts_with("127.0.0.1:") && !rest.starts_with("localhost:") {
        return Err(format!(
            "{base:?} must name loopback 127.0.0.1 or localhost"
        ));
    }
    if !rest
        .split_once(':')
        .map(|(_, port)| port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty())
        .unwrap_or(false)
    {
        return Err(format!("{base:?} has no numeric port"));
    }
    Ok(base)
}

fn json_response(response: agent_evolution_net::Response) -> std::result::Result<Value, String> {
    let value: Value =
        serde_json::from_slice(&response.body).unwrap_or_else(|_| json!({"raw": response.text()}));
    if (200..300).contains(&response.status) {
        return Ok(value);
    }
    let message = match value.get("error") {
        Some(Value::String(text)) => text.as_str(),
        Some(error) => error
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| value.get("raw").and_then(Value::as_str))
            .unwrap_or("request failed"),
        None => value
            .get("raw")
            .and_then(Value::as_str)
            .unwrap_or("request failed"),
    };
    Err(format!("HTTP {}: {message}", response.status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_urls_stay_on_loopback() {
        assert_eq!(normalize_daemon("auto").unwrap(), DEFAULT_DAEMON);
        assert_eq!(
            normalize_daemon("http://localhost:9000/").unwrap(),
            "http://localhost:9000"
        );
        assert!(normalize_daemon("http://127.0.0.1").is_err());
        assert!(normalize_daemon("https://127.0.0.1:8420").is_err());
        assert!(normalize_daemon("http://10.0.0.1:8420").is_err());
    }

    #[test]
    fn daemon_approval_modes_map_to_host_modes() {
        let mut err = Vec::new();
        assert_eq!(daemon_approve("", &mut err).unwrap(), "never");
        assert_eq!(daemon_approve("never", &mut err).unwrap(), "never");
        assert_eq!(daemon_approve("prompt", &mut err).unwrap(), "prompt");
        assert_eq!(daemon_approve("always", &mut err).unwrap(), "always");
        let code = daemon_approve("sometimes", &mut err).unwrap_err();
        assert_eq!(code, EXIT_USAGE);
        assert!(String::from_utf8_lossy(&err).contains("unknown --approve"));
    }

    #[test]
    fn unsupported_flags_are_named_before_network_work() {
        let opts = ChatOptions {
            daemon: "auto".into(),
            goal: "ship it".into(),
            ..ChatOptions::default()
        };
        assert!(unsupported(&opts).unwrap().contains("--goal"));
        let opts = ChatOptions {
            daemon: "auto".into(),
            resume: "s1".into(),
            session: "s2".into(),
            ..ChatOptions::default()
        };
        assert!(unsupported(&opts).unwrap().contains("--resume"));
    }
}
