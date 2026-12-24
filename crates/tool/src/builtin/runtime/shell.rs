//! The shell builtin. All process creation goes through `h-agent-exec`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use h_agent_exec::{
    Command, Pipe, Result as ExecResult, Runner, Sandbox, ERR_SANDBOX, ERR_TIMEOUT,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::builtin::danger::dangerous;
use crate::contract::{decode_args, Call, Result, CODE_CANCELLED, CODE_TIMEOUT};
use crate::receipt::{self, Lookup, Receipts};
use crate::remote::{RemoteSandbox, RemoteShell, ERR_REMOTE_ESCALATION};
use crate::truncate::{truncate, Limits};
use crate::Tool;

pub const SHELL_CODE_EMPTY_COMMAND: &str = "empty_command";
pub const SHELL_CODE_BLOCKED: &str = "blocked";
pub const SHELL_CODE_EXEC_FAILED: &str = "exec_failed";
pub const SHELL_CODE_SANDBOX: &str = "sandbox_refused";
/// The command ran, but the selected backend denied a file effect (for
/// example EROFS under bwrap or EACCES under Landlock). This is proof the
/// sandbox worked, not a runner failure.
pub const SHELL_CODE_SANDBOX_DENIED: &str = "sandbox_denied";
/// The runner itself failed before the wrapped command started, so the command
/// never ran. Retrying the command cannot help; the runner must be fixed.
pub const SHELL_CODE_SANDBOX_FAILED: &str = "sandbox_failed";
/// The model asked for an unsandboxed run, but no approval proof came with it.
pub const SHELL_CODE_ESCALATION: &str = "escalation_requires_approval";

const DEFAULT_TIMEOUT_MS: i64 = 120_000;
const MAX_TIMEOUT_MS: i64 = 600_000;
const STDERR_MARKER: &str = "[stderr]";

/// Stable facts the harness tells its own shell commands about the session.
#[derive(Clone, Debug, Default)]
struct TrustedEnv {
    home: PathBuf,
    session_id: Option<String>,
}

/// One command line in, one bounded result out.
pub struct ShellTool {
    limits: Limits,
    runner: Option<Arc<dyn Runner + Send + Sync>>,
    sandbox: Option<Arc<dyn Sandbox>>,
    cancelled: Option<Arc<AtomicBool>>,
    remote: Option<RemoteShell>,
    receipts: Option<Receipts>,
    trusted_env: Option<TrustedEnv>,
}

#[derive(Deserialize)]
struct ShellArgs {
    command: String,
    #[serde(default, rename = "timeout_ms")]
    timeout_ms: i64,
    #[serde(default)]
    description: String,
    /// Ask the operator for one unsandboxed run. The tool never honors this
    /// alone; `Call::approved_escalation` is the executor's proof of consent.
    #[serde(default)]
    escalate: bool,
    /// Additional absolute writable roots for this one command. Like
    /// `escalate`, this is a request: the executor must approve it, and the
    /// tool refuses it without that proof. Unlike `escalate`, the command
    /// stays inside the sandbox; only the named roots are added.
    #[serde(default, rename = "extraWrite")]
    extra_write: Vec<String>,
    /// Optional stable token for a side-effecting command. Present only when a
    /// receipt store is configured.
    #[serde(default, rename = "idempotencyKey")]
    idempotency_key: String,
}

impl ShellTool {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            runner: None,
            sandbox: None,
            cancelled: None,
            remote: None,
            receipts: None,
            trusted_env: None,
        }
    }

    /// Tell local shell commands which session and data directory they belong
    /// to through `H_AGENT_*` markers. The child environment stays the isolated
    /// baseline; no harness credentials are inherited.
    pub fn with_trusted_env(mut self, home: PathBuf, session_id: Option<String>) -> Self {
        self.trusted_env = Some(TrustedEnv { home, session_id });
        self
    }

    /// Record keyed calls under `<root>/<session-hash>/<workspace-hash>/<key-hash>.json`.
    ///
    /// The root is chosen by the host (normally `<dataDir>/receipts/shell`).
    /// The session keeps one conversation's keys from replaying another's. A
    /// turn with no session log gets no receipt store: cross-process replay
    /// would otherwise need a scope the tool does not have.
    pub fn with_receipts(mut self, root: std::path::PathBuf, session: &str) -> Self {
        self.receipts = Some(Receipts::for_session(root, session));
        self
    }

    /// Run every command on an SSH host instead of the local machine.
    ///
    /// The caller is responsible for the policy decision. Remote commands are
    /// outside H's local sandbox, so only a mode that already accepts
    /// unsandboxed commands may install this.
    pub fn with_remote(mut self, remote: RemoteShell) -> Self {
        self.remote = Some(remote);
        self
    }

    pub fn with_runner(mut self, runner: Arc<dyn Runner + Send + Sync>) -> Self {
        self.runner = Some(runner);
        self
    }

    pub fn with_sandbox(mut self, sandbox: Arc<dyn Sandbox>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }

    fn effective_limits(&self) -> Limits {
        crate::truncate::effective_limits(self.limits)
    }
}

impl Default for ShellTool {
    fn default() -> Self {
        Self::new(Limits::default())
    }
}

impl Tool for ShellTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    fn spec(&self) -> h_agent_llm::ToolSpec {
        let remote = self.remote.as_ref();
        let containment = match remote {
            Some(remote) => format!(
                "Remote SSH: commands go through OpenSSH to {:?} in {:?} under the remote account. H installs no local sandbox there, so that host and account are the only boundary — do not claim workspace-write containment. A timeout stops the ssh client, not the remote process tree. The local fs_* tools still write the local workspace, so the remote directory must be the same live tree by some arrangement outside H (a shared mount or a two-way sync); a one-time clone is not enough.",
                remote.target(),
                remote.workspace()
            ),
            None => match &self.sandbox {
                Some(sandbox) => format!(
                    "Sandboxed by {}: the enforcer runs before the process starts, so the sandbox mode decides which paths and endpoints it can reach, and a refusal means nothing ran. Do not claim a limit beyond what the mode promises.",
                    sandbox.name()
                ),
                None => "Not sandboxed: once the policy layer allows the call, the command runs with the user's own privileges and can read, write or delete anything the user can, and reach the network. This tool contains nothing. Do not claim otherwise, and do not run commands you would not run yourself.".to_string(),
            },
        };
        let shell_line = if remote.is_some() {
            "Shell: /bin/sh -lc on the SSH host. Write POSIX sh syntax; do not use cmd.exe syntax or assume a Windows remote."
        } else if cfg!(windows) {
            "Shell: cmd.exe /c on Windows. Write cmd.exe syntax (echo, type, dir, %VAR%, && and & chaining); do not use POSIX sh syntax such as brace groups, cat, or $VAR."
        } else {
            "Shell: /bin/sh -c. Write POSIX sh syntax."
        };
        let escalation_line = if remote.is_some() {
            "Escalation: not available on a remote SSH shell. Commands already run outside H's local sandbox; there is no second boundary to remove. A call with \"escalate\": true or \"extraWrite\" is refused."
        } else {
            "Escalation: when the sandbox refuses a command that genuinely needs a path or network outside the workspace, retry once with \"escalate\": true — one operator decision for this exact command, full privileges if approved, nothing if refused. For a path that is the only problem, prefer \"extraWrite\": [\"/absolute/path\"] — same one-decision approval, but the command stays inside the sandbox with only those roots added. Never use either to skip an ordinary approval, and never claim the sandbox still applies afterwards when you escalated."
        };
        let idempotency_line = if self.receipts.is_some() {
            "\n\nIdempotency: for a command with a side effect that a crash could replay, pass a stable \"idempotencyKey\". The first run records its result under that key; a later call with the same key, command and scope returns the recorded result instead of running again. If a previous call with the key started but recorded no result, the tool refuses with `idempotency_ambiguous` and nothing runs — inspect the workspace and use a new key only if you mean to run it again. Do not reuse a key for a different command."
        } else {
            ""
        };
        let description = format!(
            "Run a command line in the workspace shell and return its combined output.\n\nWhen to use: builds, tests, package managers, git, or any CLI-only job. Read and edit files with fs_* instead: structured arguments, workspace containment, an auditable effect.\n\n{shell_line} Windows: cmd.exe stops at the first line break; chain with && or use a .cmd file.\n\nExit status is data: a non-zero exit returns normally with the code on the first line and Meta.exitCode set. Only a timeout, cancellation, or a shell that could not start is an error.\n\n{escalation_line}\n\n{containment}\n\nEnvironment: minimal (PATH, HOME, TEMP, SystemRoot, ...), never harness credentials; over SSH also SSH_AUTH_SOCK. Local commands add H_AGENT_SHELL=1, H_AGENT_WORKSPACE, H_AGENT_HOME, and H_AGENT_SESSION_ID when present.{idempotency_line}"
        );
        let mut properties = serde_json::Map::new();
        properties.insert(
            "command".into(),
            json!({"type":"string","description":"Command line in the workspace shell's own syntax (cmd.exe on Windows, sh elsewhere). Empty is rejected."}),
        );
        properties.insert(
            "timeout_ms".into(),
            json!({"type":"integer","description":"Whole-command timeout in ms. Default 120000, clamp 600000; 0 means default."}),
        );
        properties.insert(
            "description".into(),
            json!({"type":"string","description":"5-10 word label for the transcript and approval prompt."}),
        );
        properties.insert(
            "escalate".into(),
            json!({"type":"boolean","description":"Only after a sandbox refusal that needs a path or network outside the workspace. One operator decision; a refusal runs nothing."}),
        );
        properties.insert(
            "extraWrite".into(),
            json!({"type":"array","items":{"type":"string"},"description":"Absolute paths this one command may write, after operator approval. The command stays sandboxed; only these roots are added for this call."}),
        );
        if self.receipts.is_some() {
            properties.insert(
                "idempotencyKey".into(),
                json!({"type":"string","description":"Stable token for a side-effecting command. Reusing it after a crash returns the recorded result, or refuses when the outcome is unknown. 1-128 letters, digits, '.', '_', ':' or '-'."}),
            );
        }
        h_agent_llm::ToolSpec {
            name: "shell".into(),
            description,
            schema: json!({
                "type":"object",
                "properties":properties,
                "required":["command"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: ShellArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let mut prepared = match self.prepare(&call, args) {
            Ok(prepared) => prepared,
            Err(result) => return result,
        };
        let cancelled = self
            .cancelled
            .clone()
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let Some(exec_command) = prepared.exec_command.take() else {
            return Result::error(
                SHELL_CODE_EXEC_FAILED,
                "shell: the command was not prepared; nothing ran.",
            );
        };
        let (executed, run_error) = match &self.runner {
            Some(runner) => match runner.run(exec_command) {
                Ok(result) => (result, None),
                Err(err) => (empty_exec_result(), Some(err)),
            },
            None => match Pipe.run_with_cancel(exec_command, &cancelled) {
                Ok(result) => (result, None),
                Err(err) => (empty_exec_result(), Some(err)),
            },
        };
        let sandbox_outcome = if prepared.escalated || run_error.is_some() {
            None
        } else {
            prepared
                .active_sandbox
                .as_deref()
                .and_then(|sandbox| classify_sandbox_outcome(sandbox, &executed))
        };
        let meta = self.result_meta(&prepared, &executed, sandbox_outcome.as_ref());
        let note = self.result_notes(&prepared, sandbox_outcome.as_ref());
        let mut result = compose_shell_result(
            run_error,
            &executed,
            &prepared,
            &note,
            meta,
            self.cancelled.as_ref(),
        );
        if let Some(outcome) = &sandbox_outcome {
            result.is_error = true;
            result.code = outcome.code().to_string();
        }
        if let Some(claim) = prepared.claim.take() {
            result = finish_claim(claim, result);
        }
        result
    }
}

impl ShellTool {
    fn prepare(&self, call: &Call, args: ShellArgs) -> Prepared<PreparedShell> {
        let request = self.validate_request(call, args)?;
        let active_sandbox = self.active_sandbox(request.escalated, &request.extra_write)?;
        let (timeout_ms, requested_ms, clamped) = shell_timeout(request.timeout_ms);
        let (timeout_ms, budget_clamped) = match call.remaining() {
            Some(left) => {
                let left_ms = left.as_millis().max(1) as i64;
                (timeout_ms.min(left_ms), timeout_ms > left_ms)
            }
            None => (timeout_ms, false),
        };
        let workspace = workspace_of(call);
        let mut exec_command = self.exec_command(&request, timeout_ms, &workspace)?;
        // A remote call must not attach the local enforcer: it would constrain
        // only the `ssh` client process, not the command on the remote host,
        // and its refusals would read as remote failures.
        if let Some(sandbox) = &active_sandbox {
            if !request.escalated && self.remote.is_none() {
                exec_command = exec_command.sandbox(Arc::clone(sandbox));
            }
        }
        let claim = self.claim(&request, &active_sandbox, &workspace, timeout_ms)?;
        Ok(PreparedShell {
            command: request.command,
            limits: request.limits,
            description: request.description,
            escalated: request.escalated,
            extra_write: request.extra_write,
            active_sandbox,
            timeout_ms,
            requested_ms,
            clamped,
            budget_clamped,
            exec_command: Some(exec_command),
            claim,
        })
    }

    fn validate_request(&self, call: &Call, args: ShellArgs) -> Prepared<ShellRequest> {
        let command = args.command.trim().to_string();
        if command.is_empty() {
            return Err(Result::error(
                SHELL_CODE_EMPTY_COMMAND,
                "shell: command is empty; pass the command line to run in \"command\", for example {\"command\":\"go test ./...\"}",
            ));
        }
        let idempotency_key = args.idempotency_key.trim().to_string();
        if !idempotency_key.is_empty() {
            if self.receipts.is_none() {
                return Err(Result::error(
                    receipt::CODE_UNAVAILABLE,
                    "shell: idempotencyKey is not available in this turn: no receipt store is configured. Run without a key, or use a turn that has a data directory.",
                ));
            }
            if !receipt::valid_key(&idempotency_key) {
                return Err(Result::error(
                    crate::contract::ERR_BAD_ARGS,
                    "shell: idempotencyKey must be 1-128 characters from letters, digits, '.', '_', ':' or '-'.",
                ));
            }
        }
        // Danger is checked before any process starts and never consults policy
        // or sandbox mode. Nothing above this line can turn the refusal off.
        if let Some(reason) = dangerous(&command) {
            return Err(blocked_result(&command, &reason, self.effective_limits()));
        }
        let escalated = args.escalate && call.approved_escalation;
        if args.escalate && !call.approved_escalation {
            return Err(Result::error(
                SHELL_CODE_ESCALATION,
                "shell: this call asks for an unsandboxed run, but no approval proof came with it. The executor must ask the operator first; a model cannot grant this to itself.",
            ));
        }
        let extra_write = validate_extra_write(&args.extra_write, call, self.remote.is_some())?;
        Ok(ShellRequest {
            command,
            limits: self.effective_limits(),
            description: args.description,
            timeout_ms: args.timeout_ms,
            escalated,
            extra_write,
            idempotency_key,
        })
    }

    fn active_sandbox(
        &self,
        escalated: bool,
        extra_write: &[String],
    ) -> Prepared<Option<Arc<dyn Sandbox>>> {
        // An approved extraWrite creates a one-call policy: the base policy
        // plus the named roots, and the command stays confined. `escalate`
        // remains the stronger escape hatch and, when both are present, wins.
        if extra_write.is_empty() || escalated {
            return Ok(self.sandbox.clone());
        }
        let Some(sandbox) = &self.sandbox else {
            return Err(Result::error(
                SHELL_CODE_SANDBOX,
                "shell: extraWrite was approved, but this host gave the tool no sandbox to widen. Refusing rather than running the command unconfined.",
            ));
        };
        Ok(Some(widen_sandbox(sandbox, extra_write)?))
    }

    fn exec_command(
        &self,
        request: &ShellRequest,
        timeout_ms: i64,
        workspace: &str,
    ) -> Prepared<Command> {
        if let Some(remote) = &self.remote {
            if request.escalated {
                return Err(Result::error(
                    ERR_REMOTE_ESCALATION,
                    "remote shell: a remote command is already outside H's local sandbox; escalate has no meaning here",
                ));
            }
            if let Some(RemoteSandbox::Unavailable { reason }) = remote.sandbox() {
                return Err(Result::error(
                    "remote_sandbox_unavailable",
                    format!(
                        "remote sandbox was requested but cannot be installed on {}: {reason}; refusing to run without it",
                        remote.target()
                    ),
                ));
            }
            return Ok(remote.command(&request.command, Duration::from_millis(timeout_ms as u64)));
        }
        let (path, argv, cmd_line) = shell_invocation(&request.command);
        let mut local = Command::new(path)
            .args(argv)
            .dir(workspace.to_string())
            .timeout(Duration::from_millis(timeout_ms as u64));
        if let Some(line) = cmd_line {
            local = local.cmd_line(line);
        }
        if let Some(trusted) = &self.trusted_env {
            let mut markers = vec![
                ("H_AGENT_SHELL", "1".to_string()),
                ("H_AGENT_WORKSPACE", workspace.to_string()),
            ];
            if !trusted.home.as_os_str().is_empty() {
                markers.push(("H_AGENT_HOME", trusted.home.to_string_lossy().into_owned()));
            }
            if let Some(session) = trusted.session_id.as_deref().filter(|id| !id.is_empty()) {
                markers.push(("H_AGENT_SESSION_ID", session.to_string()));
            }
            local = local.env(h_agent_exec::minimal_env_with(&markers));
        }
        Ok(local)
    }

    fn claim(
        &self,
        request: &ShellRequest,
        active_sandbox: &Option<Arc<dyn Sandbox>>,
        workspace: &str,
        timeout_ms: i64,
    ) -> Prepared<Option<receipt::Claim>> {
        // Claim the key before the process starts. A crash from here on leaves
        // `started`, so the next call refuses instead of running the side effect
        // a second time. The claim is finished with the actual result below.
        if request.idempotency_key.is_empty() {
            return Ok(None);
        }
        let receipt_workspace = self
            .remote
            .as_ref()
            .map(|remote| remote.workspace().to_string())
            .unwrap_or_else(|| workspace.to_string());
        let scope = receipt_scope(self.remote.as_ref(), request, active_sandbox, timeout_ms);
        let Some(receipts) = self.receipts.as_ref() else {
            return Err(Result::error(
                receipt::CODE_UNAVAILABLE,
                "shell: idempotencyKey is not available in this turn: no receipt store is configured. Run without a key, or use a turn that has a data directory.",
            ));
        };
        match receipts.begin(
            &receipt_workspace,
            &request.idempotency_key,
            &scope,
            &request.command,
        ) {
            Ok(Lookup::Fresh(claimed)) => Ok(Some(claimed)),
            Ok(Lookup::Finished(mut result)) => {
                result.meta.insert("idempotentReplay".into(), json!(true));
                Err(result)
            }
            Ok(Lookup::Ambiguous) => Err(Result::error(
                receipt::CODE_AMBIGUOUS,
                "shell: this idempotencyKey was claimed but no result was recorded; the command may have run. Inspect the workspace before doing anything else. Nothing ran now. Use a new key only if you intend to run the command again.",
            )),
            Ok(Lookup::Conflict) => Err(Result::error(
                receipt::CODE_CONFLICT,
                "shell: this idempotencyKey was already used for a different command or execution scope. Nothing ran. Use a different key for this operation.",
            )),
            Ok(Lookup::Unreadable(reason)) => Err(Result::error(
                receipt::CODE_AMBIGUOUS,
                format!(
                    "shell: the receipt for this idempotencyKey cannot be read ({reason}); the previous outcome is unknown and nothing ran now. Inspect the workspace instead of guessing."
                ),
            )),
            Err(err) => Err(Result::error(
                receipt::CODE_FAILED,
                format!("shell: the idempotency receipt could not be claimed ({err}); nothing ran."),
            )),
        }
    }

    fn result_meta(
        &self,
        prepared: &PreparedShell,
        executed: &ExecResult,
        outcome: Option<&SandboxOutcome>,
    ) -> crate::contract::Meta {
        let mut meta = vec![
            ("exitCode", json!(executed.exit_code)),
            ("timeoutMs", json!(prepared.timeout_ms)),
            ("durationMs", json!(executed.duration.as_millis() as i64)),
            ("stdoutBytes", json!(executed.stdout.len() as i64)),
            ("stderrBytes", json!(executed.stderr.len() as i64)),
        ];
        push_sandbox_meta(&mut meta, self, prepared, outcome);
        if !prepared.description.is_empty() {
            meta.push(("description", json!(prepared.description)));
        }
        if prepared.clamped {
            meta.push(("timeoutRequestedMs", json!(prepared.requested_ms)));
            meta.push(("timeoutClamped", json!(true)));
        }
        if prepared.budget_clamped {
            meta.push(("timeoutBudgetMs", json!(prepared.timeout_ms)));
        }
        if executed.truncated {
            meta.push(("captureTruncated", json!(true)));
        }
        if !shell_line_break_warning(&prepared.command).is_empty() {
            meta.push(("lineBreakTruncated", json!(true)));
        }
        meta_of(meta)
    }

    fn result_notes(&self, prepared: &PreparedShell, outcome: Option<&SandboxOutcome>) -> String {
        let mut notes = sandbox_notes(self, prepared, outcome);
        let line_break_note = shell_line_break_warning(&prepared.command);
        if !line_break_note.is_empty() {
            notes.push(line_break_note);
        }
        notes.join("\n")
    }
}
type Prepared<T> = std::result::Result<T, Result>;

struct ShellRequest {
    command: String,
    limits: Limits,
    description: String,
    timeout_ms: i64,
    escalated: bool,
    extra_write: Vec<String>,
    idempotency_key: String,
}

struct PreparedShell {
    command: String,
    limits: Limits,
    description: String,
    escalated: bool,
    extra_write: Vec<String>,
    active_sandbox: Option<Arc<dyn Sandbox>>,
    timeout_ms: i64,
    requested_ms: i64,
    clamped: bool,
    budget_clamped: bool,
    exec_command: Option<Command>,
    claim: Option<receipt::Claim>,
}

fn blocked_result(command: &str, reason: &str, limits: Limits) -> Result {
    let (output, truncated) = truncate(&format!("blocked: {reason}\n\n{command}"), limits);
    Result {
        output,
        truncated,
        is_error: true,
        code: SHELL_CODE_BLOCKED.to_string(),
        meta: meta_of([("blocked", json!(reason))]),
        parts: Vec::new(),
    }
}

fn validate_extra_write(raw_paths: &[String], call: &Call, remote: bool) -> Prepared<Vec<String>> {
    let mut requested = Vec::new();
    for raw in raw_paths {
        let path = raw.trim();
        if path.is_empty() {
            continue;
        }
        if !Path::new(path).is_absolute() {
            return Err(Result::error(
                crate::contract::ERR_BAD_ARGS,
                format!(
                    "shell: extraWrite path {path:?} is not absolute. Name the exact absolute directory or file; relative paths would silently widen the workspace."
                ),
            ));
        }
        if !requested.iter().any(|existing| existing == path) {
            requested.push(path.to_string());
        }
    }
    if !requested.is_empty() && !call.approved_escalation {
        return Err(Result::error(
            SHELL_CODE_ESCALATION,
            "shell: this call asks for additional writable paths, but no approval proof came with it. The executor must ask the operator first; extraWrite is never a grant the model can give itself.",
        ));
    }
    if !requested.is_empty() && remote {
        return Err(Result::error(
            ERR_REMOTE_ESCALATION,
            "remote shell: extraWrite changes the local sandbox, which does not run the remote command. The remote account is the only boundary; this call is refused.",
        ));
    }
    Ok(requested)
}

fn widen_sandbox(sandbox: &Arc<dyn Sandbox>, extra_write: &[String]) -> Prepared<Arc<dyn Sandbox>> {
    let mut policy = sandbox.policy();
    for path in extra_write {
        if !policy.extra_write.iter().any(|existing| existing == path) {
            policy.extra_write.push(path.clone());
        }
    }
    match sandbox.for_policy(&policy) {
        Ok(Some(one_call)) => Ok(one_call),
        Ok(None) => Err(Result::error(
            SHELL_CODE_SANDBOX,
            "shell: this sandbox cannot vary its policy per call, so the approved extraWrite roots cannot be installed. Refusing rather than running with a different boundary than the operator approved.",
        )),
        Err(error) => Err(Result::error(
            SHELL_CODE_SANDBOX,
            format!(
                "shell: the per-call sandbox for the approved extraWrite roots could not be built: {}",
                error.message()
            ),
        )),
    }
}

fn workspace_of(call: &Call) -> String {
    if call.workspace.is_empty() {
        std::env::current_dir()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        call.workspace.clone()
    }
}

fn receipt_scope(
    remote: Option<&RemoteShell>,
    request: &ShellRequest,
    active_sandbox: &Option<Arc<dyn Sandbox>>,
    timeout_ms: i64,
) -> String {
    match remote {
        Some(remote) => format!(
            "ssh:{}:{}:{}:{}",
            remote.target(),
            remote.workspace(),
            remote
                .sandbox()
                .map(|sandbox| sandbox.name())
                .unwrap_or("none"),
            timeout_ms
        ),
        None => format!(
            "local:{}:{}:{}:{}",
            if request.escalated {
                "escalated"
            } else {
                active_sandbox
                    .as_ref()
                    .map(|sandbox| sandbox.name())
                    .unwrap_or("none")
            },
            request.extra_write.join(";"),
            timeout_ms,
            request.escalated
        ),
    }
}

fn push_sandbox_meta(
    meta: &mut Vec<(&'static str, Value)>,
    tool: &ShellTool,
    prepared: &PreparedShell,
    outcome: Option<&SandboxOutcome>,
) {
    if prepared.escalated {
        meta.push(("escalated", json!(true)));
        meta.push(("sandbox", json!("none")));
    } else if let Some(remote) = &tool.remote {
        meta.push(("sandbox", json!("ssh")));
        meta.push(("remoteTarget", json!(remote.target())));
        meta.push(("remoteWorkspace", json!(remote.workspace())));
        if let Some(sandbox) = remote.sandbox() {
            meta.push(("remoteSandbox", json!(sandbox.name())));
            meta.push(("remoteSandboxFilesystem", json!(sandbox.is_available())));
            meta.push(("remoteSandboxProcessTree", json!(sandbox.is_available())));
            if let Some(reason) = sandbox.reason() {
                meta.push(("remoteSandboxReason", json!(reason)));
            }
        }
    } else if let Some(sandbox) = &prepared.active_sandbox {
        meta.push(("sandbox", json!(sandbox.name())));
        meta.push(("sandboxEnforcement", json!(sandbox.enforcement().as_str())));
        if !prepared.extra_write.is_empty() {
            meta.push(("sandboxPolicy", json!("per-call")));
            meta.push(("sandboxExtraWrite", json!(prepared.extra_write)));
        }
    }
    if let Some(outcome) = outcome {
        meta.push(("sandboxOutcome", json!(outcome.kind())));
        meta.push(("sandboxSignature", json!(outcome.signature())));
        if let Some(path) = outcome.denied_path() {
            meta.push((
                "sandboxRemediation",
                json!({
                    "action": "add-extra-write-or-escalate",
                    "path": path,
                }),
            ));
        } else if matches!(outcome, SandboxOutcome::Denied(..)) {
            meta.push((
                "sandboxRemediation",
                json!({"action": "add-extra-write-or-escalate"}),
            ));
        }
    }
}

fn sandbox_notes(
    tool: &ShellTool,
    prepared: &PreparedShell,
    outcome: Option<&SandboxOutcome>,
) -> Vec<String> {
    let mut notes = Vec::new();
    if prepared.escalated {
        notes.push(
            "[escalated] this command ran without the sandbox by operator approval; it used the operator's own privileges."
                .to_string(),
        );
    }
    if let Some(remote) = &tool.remote {
        notes.push(format!(
            "[ssh] this command ran on {} at {}.",
            remote.target(),
            remote.workspace()
        ));
    }
    if let Some(outcome) = outcome {
        notes.push(outcome.note(prepared.active_sandbox.as_deref()));
    }
    if !prepared.extra_write.is_empty() && !prepared.escalated {
        notes.push(format!(
            "[sandbox policy] this command ran under an approved one-call policy: the base sandbox plus writable roots {}. The grant ended with this call.",
            prepared.extra_write.join(", ")
        ));
    }
    notes
}

fn compose_shell_result(
    run_error: Option<h_agent_exec::Error>,
    executed: &ExecResult,
    prepared: &PreparedShell,
    note: &str,
    meta: crate::contract::Meta,
    cancelled: Option<&Arc<AtomicBool>>,
) -> Result {
    match run_error {
        None => {
            let header = with_note(
                note,
                &success_header(
                    executed,
                    prepared.clamped,
                    prepared.requested_ms,
                    prepared.timeout_ms,
                ),
            );
            let (output, cut) = truncate(
                &compose(&header, &executed.stdout, &executed.stderr),
                prepared.limits,
            );
            Result {
                output,
                truncated: cut || executed.truncated,
                is_error: false,
                code: String::new(),
                meta,
                parts: Vec::new(),
            }
        }
        Some(err) => {
            let message = err.message();
            let (code, header) = if cancelled
                .map(|flag| flag.load(Ordering::Relaxed))
                .unwrap_or(false)
            {
                (
                    CODE_CANCELLED,
                    format!(
                        "[cancelled] the command was stopped after {} ms; it and every process it started were killed",
                        executed.duration.as_millis()
                    ),
                )
            } else if message.starts_with(ERR_TIMEOUT) {
                (
                    CODE_TIMEOUT,
                    format!(
                        "[timeout] the command was stopped after {} ms (timeout_ms={})\n[hint] if it was still doing useful work, raise timeout_ms (maximum {}) or run it in the background",
                        executed.duration.as_millis(),
                        prepared.timeout_ms,
                        MAX_TIMEOUT_MS
                    ),
                )
            } else if message.starts_with(ERR_SANDBOX) {
                (
                    SHELL_CODE_SANDBOX,
                    format!("[sandbox] the command was not run: {message}\n[hint] the sandbox enforcer refused this process, so nothing executed. Fix the enforcer or the command. If the command genuinely needs a path or network outside the workspace, retry once with \"escalate\": true; that asks the operator, and if approved this one command runs without the sandbox. Do not retry expecting a different result without either change."),
                )
            } else {
                (
                    SHELL_CODE_EXEC_FAILED,
                    format!("[error] the command could not be run: {message}"),
                )
            };
            let header = with_note(note, &header);
            let (output, cut) = truncate(
                &compose(&header, &executed.stdout, &executed.stderr),
                prepared.limits,
            );
            Result {
                output,
                truncated: cut || executed.truncated,
                is_error: true,
                code: code.to_string(),
                meta,
                parts: Vec::new(),
            }
        }
    }
}

fn finish_claim(claim: receipt::Claim, result: Result) -> Result {
    claim.finish_tool(
        result,
        "the command finished",
        "Inspect the workspace and use a new key only if you intend to run the command again.",
    )
}

fn meta_of<'a>(entries: impl IntoIterator<Item = (&'a str, Value)>) -> crate::contract::Meta {
    let mut meta = crate::contract::Meta::new();
    for (key, value) in entries {
        meta.insert(key.to_string(), value);
    }
    meta
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SandboxOutcome {
    /// The runner failed before executing the wrapped command.
    RunnerFailure(&'static str),
    /// The runner executed the command, and the backend denied a file effect.
    /// The optional path is the best path-like extract from the backend's
    /// stderr dialect; it is a hint for remediation, never an authority.
    Denied(&'static str, Option<String>),
}

impl SandboxOutcome {
    fn kind(&self) -> &'static str {
        match self {
            Self::RunnerFailure(_) => "runner-failure",
            Self::Denied(..) => "denied",
        }
    }

    fn signature(&self) -> &'static str {
        match self {
            Self::RunnerFailure(signature) | Self::Denied(signature, _) => signature,
        }
    }

    fn code(&self) -> &'static str {
        match self {
            Self::RunnerFailure(_) => SHELL_CODE_SANDBOX_FAILED,
            Self::Denied(..) => SHELL_CODE_SANDBOX_DENIED,
        }
    }

    fn denied_path(&self) -> Option<&str> {
        match self {
            Self::Denied(_, path) => path.as_deref(),
            Self::RunnerFailure(_) => None,
        }
    }

    fn note(&self, sandbox: Option<&dyn Sandbox>) -> String {
        let name = sandbox.map(|sandbox| sandbox.name()).unwrap_or("sandbox");
        match self {
            Self::RunnerFailure(signature) => format!(
                "[sandbox failed] the {name} runner failed before the command ran (matched {signature:?}). Nothing executed; retrying the command cannot help. Fix the runner or use full-access."
            ),
            Self::Denied(signature, path) => {
                let hint = match path {
                    Some(path) => format!(
                        "The denied path appears to be {path:?}; if it is legitimate input, add it to sandboxAccess.write (extra_write) or request one approved escalation."
                    ),
                    None => "If the path is legitimate input, add it to sandboxAccess.write (extra_write) or request one approved escalation.".to_string(),
                };
                format!(
                    "[sandbox denied] the {name} sandbox denied a file effect (matched {signature:?}). The confinement worked; the command may have partially run. {hint} Do not retry the same command unchanged."
                )
            }
        }
    }
}

fn classify_sandbox_outcome(
    sandbox: &dyn Sandbox,
    executed: &ExecResult,
) -> Option<SandboxOutcome> {
    if executed.exit_code == 0 {
        return None;
    }
    let raw_stderr = h_agent_exec::decode_console_text(&executed.stderr);
    let stderr = raw_stderr.to_ascii_lowercase();
    let runner_codes = sandbox.runner_failure_exit_codes();
    if runner_codes.is_empty() || runner_codes.contains(&executed.exit_code) {
        let benign = sandbox.runner_failure_informational_lines();
        let runner_stderr: String = stderr
            .lines()
            .filter(|line| {
                !benign
                    .iter()
                    .any(|info| line.trim().eq_ignore_ascii_case(info))
            })
            .collect::<Vec<_>>()
            .join("\n");
        for signature in sandbox.runner_failure_signatures() {
            if runner_stderr.contains(signature) {
                return Some(SandboxOutcome::RunnerFailure(signature));
            }
        }
    }
    for signature in sandbox.denial_signatures() {
        if stderr.contains(signature) {
            return Some(SandboxOutcome::Denied(
                signature,
                denied_path(&raw_stderr, signature),
            ));
        }
    }
    None
}

/// Best-effort path hint from a backend's denial line. This only feeds a
/// remediation suggestion; it is never used to grant or retry anything.
fn denied_path(stderr: &str, signature: &str) -> Option<String> {
    for line in stderr.lines() {
        let lower = line.to_ascii_lowercase();
        if !lower.contains(signature) {
            continue;
        }
        if let Some(path) = quoted_path(line) {
            return Some(path.to_string());
        }
        let before = &line[..lower.find(signature).unwrap_or(0)];
        let before = before.trim_end_matches([':', ' ']);
        if let Some((_, tail)) = before.rsplit_once(": ") {
            if looks_like_path(tail) {
                return Some(tail.trim_matches(['\'', '"']).to_string());
            }
        }
        if looks_like_path(before) {
            return Some(before.trim_matches(['\'', '"']).to_string());
        }
    }
    None
}

fn quoted_path(line: &str) -> Option<&str> {
    for (open, close) in [('\'', '\''), ('"', '"'), ('‘', '’'), ('“', '”')] {
        let Some(start) = line.find(open) else {
            continue;
        };
        let rest = &line[start + open.len_utf8()..];
        let Some(end) = rest.find(close) else {
            continue;
        };
        let candidate = &rest[..end];
        if looks_like_path(candidate) {
            return Some(candidate);
        }
    }
    None
}

fn looks_like_path(text: &str) -> bool {
    let text = text.trim();
    text.starts_with('/')
        || text.starts_with("~/")
        || (text.len() >= 3
            && text.as_bytes()[0].is_ascii_alphabetic()
            && text.as_bytes()[1] == b':'
            && matches!(text.as_bytes()[2], b'\\' | b'/'))
}

fn empty_exec_result() -> ExecResult {
    ExecResult {
        exit_code: -1,
        stdout: Vec::new(),
        stderr: Vec::new(),
        duration: Duration::ZERO,
        truncated: false,
        cancelled: false,
    }
}

fn shell_timeout(ms: i64) -> (i64, i64, bool) {
    if ms <= 0 {
        (DEFAULT_TIMEOUT_MS, 0, false)
    } else if ms > MAX_TIMEOUT_MS {
        (MAX_TIMEOUT_MS, ms, true)
    } else {
        (ms, ms, false)
    }
}

/// Returns the executable, argv, and (on Windows only) the raw command line.
///
/// Public because the terminal runs the same line the shell tool would: two
/// parsers for one command line is how a panel and an agent end up disagreeing
/// about what was typed.
pub fn shell_invocation(command: &str) -> (String, Vec<String>, Option<String>) {
    if cfg!(windows) {
        let shell = std::env::var("COMSPEC").unwrap_or_default();
        let shell = if shell.is_empty() {
            "cmd.exe".to_string()
        } else {
            shell
        };
        (shell, Vec::new(), Some(shell_cmd_line(command)))
    } else {
        (
            "/bin/sh".to_string(),
            vec!["-c".to_string(), command.to_string()],
            None,
        )
    }
}

/// Compose the raw line cmd.exe receives. Quotes are not backslash-escaped.
fn shell_cmd_line(command: &str) -> String {
    if command.starts_with('"') {
        format!("/c \"{command}\"")
    } else {
        format!("/c {command}")
    }
}

fn shell_line_break_warning(command: &str) -> String {
    if !cfg!(windows) {
        return String::new();
    }
    let trimmed = command.trim_end_matches([' ', '\t', '\r', '\n']);
    if !trimmed.contains(['\r', '\n']) {
        return String::new();
    }
    "[note] cmd.exe ends a command line at the first line break, so only the first line of this command ran. Join the steps with && (or &) to run them as one line, or make separate calls, or put the lines in a .cmd file and run that file.".to_string()
}

fn with_note(note: &str, header: &str) -> String {
    if note.is_empty() {
        header.to_string()
    } else {
        format!("{note}\n{header}")
    }
}

fn success_header(
    result: &ExecResult,
    clamped: bool,
    requested_ms: i64,
    timeout_ms: i64,
) -> String {
    let mut lines = Vec::new();
    if clamped {
        lines.push(format!(
            "[note] timeout_ms {requested_ms} is above the {MAX_TIMEOUT_MS} ms maximum; using {timeout_ms} ms"
        ));
    }
    if result.truncated {
        lines.push(format!(
            "[note] the command wrote more than the {} MiB capture cap on a stream; what follows is a prefix",
            h_agent_exec::DEFAULT_MAX_OUTPUT_BYTES >> 20
        ));
    }
    lines.push(format!("[exit code {}]", result.exit_code));
    lines.join("\n")
}

fn compose(header: &str, stdout: &[u8], stderr: &[u8]) -> String {
    let mut out = header.to_string();
    let stdout = h_agent_exec::decode_console_text(stdout);
    let stdout = stdout.trim_end_matches('\n');
    if !stdout.is_empty() {
        out.push_str("\n\n");
        out.push_str(stdout);
    }
    let stderr = h_agent_exec::decode_console_text(stderr);
    let stderr = stderr.trim_end_matches('\n');
    if !stderr.is_empty() {
        out.push_str("\n\n");
        out.push_str(STDERR_MARKER);
        out.push('\n');
        out.push_str(stderr);
    }
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeRunner {
        result: Mutex<Option<h_agent_core::Result<ExecResult>>>,
        calls: AtomicBool,
        saw_sandbox: AtomicBool,
        last_path: Mutex<String>,
        last_args: Mutex<Vec<String>>,
    }

    impl Runner for FakeRunner {
        fn run(&self, command: Command) -> h_agent_core::Result<ExecResult> {
            self.calls.store(true, Ordering::SeqCst);
            self.saw_sandbox
                .store(command.sandbox.is_some(), Ordering::SeqCst);
            *self.last_path.lock().expect("path lock") = command.path.clone();
            *self.last_args.lock().expect("args lock") = command.args.clone();
            self.result
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .take()
                .unwrap_or_else(|| Ok(empty_exec_result()))
        }
    }

    struct FakeSandbox;

    impl Sandbox for FakeSandbox {
        fn name(&self) -> &str {
            "fake"
        }

        fn apply(&self, _command: &mut std::process::Command) -> h_agent_core::Result<()> {
            Ok(())
        }
    }

    fn call(command: &str) -> Call {
        Call {
            id: "c1".into(),
            name: "shell".into(),
            args: json!({ "command": command }),
            workspace: std::path::PathBuf::from(".").to_string_lossy().into_owned(),
            approved_escalation: false,
            deadline: None,
        }
    }

    #[test]
    fn trusted_env_marks_a_real_shell_child_with_identity_and_home() {
        let home = std::env::temp_dir().join("h-agent-trusted-home");
        let tool = ShellTool::new(Limits::default())
            .with_trusted_env(home.clone(), Some("sess-42".into()));
        #[cfg(windows)]
        let command =
            "echo %H_AGENT_SHELL%_%H_AGENT_SESSION_ID%_%H_AGENT_HOME%_%H_AGENT_WORKSPACE%";
        #[cfg(not(windows))]
        let command =
            "echo \"${H_AGENT_SHELL}_${H_AGENT_SESSION_ID}_${H_AGENT_HOME}_${H_AGENT_WORKSPACE}\"";
        let result = tool.call(call(command));
        assert!(!result.is_error, "{}", result.output);
        let expected = format!("1_sess-42_{}_.", home.to_string_lossy());
        assert!(
            result.output.contains(&expected),
            "expected {expected:?} in {:?}",
            result.output
        );
    }

    #[test]
    fn an_escalation_without_approval_never_reaches_exec() {
        let runner = Arc::new(FakeRunner::default());
        let tool = ShellTool::new(Limits::default()).with_runner(runner.clone());
        let mut escalated = call("Get-Content C:\\Windows\\win.ini");
        escalated.args = json!({
            "command": "Get-Content C:\\Windows\\win.ini",
            "escalate": true
        });
        let result = tool.call(escalated);
        assert_eq!(result.code, SHELL_CODE_ESCALATION);
        assert!(result.is_error);
        assert!(!runner.calls.load(Ordering::SeqCst));
    }

    #[test]
    fn an_approved_escalation_removes_the_sandbox_for_this_call_only() {
        let runner = Arc::new(FakeRunner::default());
        let tool = ShellTool::new(Limits::default())
            .with_runner(runner.clone())
            .with_sandbox(Arc::new(FakeSandbox));
        let mut escalated = call("Get-Content C:\\Windows\\win.ini");
        escalated.args = json!({
            "command": "Get-Content C:\\Windows\\win.ini",
            "escalate": true
        });
        escalated.approved_escalation = true;
        let result = tool.call(escalated);
        assert!(result.is_ok(), "{}", result.output);
        assert!(!runner.saw_sandbox.load(Ordering::SeqCst));
        assert_eq!(result.meta.get("escalated"), Some(&json!(true)));
        assert_eq!(result.meta.get("sandbox"), Some(&json!("none")));
        assert!(result.output.contains("[escalated]"), "{}", result.output);

        // A normal call from the same tool still carries the sandbox.
        let result = tool.call(call("go test ./..."));
        assert!(result.is_ok(), "{}", result.output);
        assert!(runner.saw_sandbox.load(Ordering::SeqCst));
        assert_eq!(result.meta.get("escalated"), None);
    }

    #[test]
    fn a_keyed_command_replays_its_receipt_instead_of_running_twice() {
        let dir = std::env::temp_dir().join(format!(
            "agent-shell-replay-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        let runner = Arc::new(FakeRunner {
            result: Mutex::new(Some(Ok(ExecResult {
                exit_code: 0,
                stdout: b"built\n".to_vec(),
                stderr: Vec::new(),
                duration: Duration::from_millis(3),
                truncated: false,
                cancelled: false,
            }))),
            ..FakeRunner::default()
        });
        let tool = ShellTool::new(Limits::default())
            .with_runner(runner.clone())
            .with_receipts(dir.join("shell"), "test-session");

        let mut first = call("go build ./...");
        first.args = json!({"command":"go build ./...","idempotencyKey":"build-1"});
        let result = tool.call(first);
        assert!(result.is_ok(), "{}", result.output);
        assert_eq!(result.meta.get("idempotentReplay"), Some(&json!(false)));
        assert!(runner.calls.load(Ordering::SeqCst));

        runner.calls.store(false, Ordering::SeqCst);
        let mut second = call("go build ./...");
        second.args = json!({"command":"go build ./...","idempotencyKey":"build-1"});
        let replay = tool.call(second);
        assert!(replay.is_ok(), "{}", replay.output);
        assert_eq!(replay.meta.get("idempotentReplay"), Some(&json!(true)));
        assert!(replay.output.contains("built"));
        assert!(
            !runner.calls.load(Ordering::SeqCst),
            "a replay must not start the process again"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_started_receipt_refuses_to_run_again() {
        let dir = std::env::temp_dir().join(format!(
            "agent-shell-ambiguous-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        let receipts = crate::receipt::Receipts::for_session(dir.join("shell"), "test-session");
        let claim = match receipts
            .begin(
                ".",
                "deploy-1",
                "local:none::120000:false",
                "go build ./...",
            )
            .expect("begin")
        {
            crate::receipt::Lookup::Fresh(claim) => claim,
            _ => panic!("fresh claim"),
        };
        // Dropping without finishing is what a crash leaves behind.
        drop(claim);

        let runner = Arc::new(FakeRunner::default());
        let tool = ShellTool::new(Limits::default())
            .with_runner(runner.clone())
            .with_receipts(dir.join("shell"), "test-session");
        let mut retry = call("go build ./...");
        retry.args = json!({"command":"go build ./...","idempotencyKey":"deploy-1"});
        let result = tool.call(retry);
        assert_eq!(result.code, crate::receipt::CODE_AMBIGUOUS);
        assert!(result.is_error);
        assert!(!runner.calls.load(Ordering::SeqCst));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_key_reused_for_another_command_is_a_conflict() {
        let dir = std::env::temp_dir().join(format!(
            "agent-shell-conflict-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        let runner = Arc::new(FakeRunner::default());
        let tool = ShellTool::new(Limits::default())
            .with_runner(runner.clone())
            .with_receipts(dir.join("shell"), "test-session");
        let mut first = call("first");
        first.args = json!({"command":"first","idempotencyKey":"once"});
        assert!(tool.call(first).is_ok());

        runner.calls.store(false, Ordering::SeqCst);
        let mut second = call("second");
        second.args = json!({"command":"second","idempotencyKey":"once"});
        let result = tool.call(second);
        assert_eq!(result.code, crate::receipt::CODE_CONFLICT);
        assert!(result.is_error);
        assert!(!runner.calls.load(Ordering::SeqCst));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_key_without_a_receipt_store_is_refused_before_exec() {
        let runner = Arc::new(FakeRunner::default());
        let tool = ShellTool::new(Limits::default()).with_runner(runner.clone());
        let mut keyed = call("go build ./...");
        keyed.args = json!({"command":"go build ./...","idempotencyKey":"build-1"});
        let result = tool.call(keyed);
        assert_eq!(result.code, crate::receipt::CODE_UNAVAILABLE);
        assert!(!runner.calls.load(Ordering::SeqCst));
    }

    #[test]
    fn the_key_is_advertised_only_when_receipts_exist() {
        let plain = ShellTool::new(Limits::default());
        assert!(plain.spec().schema["properties"]
            .get("idempotencyKey")
            .is_none());
        let keyed = ShellTool::new(Limits::default())
            .with_receipts(std::path::PathBuf::from("r"), "test-session");
        assert!(keyed.spec().schema["properties"]
            .get("idempotencyKey")
            .is_some());
    }

    #[test]
    fn non_zero_exit_is_data() {
        let runner = Arc::new(FakeRunner {
            result: Mutex::new(Some(Ok(ExecResult {
                exit_code: 7,
                stdout: b"doing work\n".to_vec(),
                stderr: Vec::new(),
                duration: Duration::from_millis(12),
                truncated: false,
                cancelled: false,
            }))),
            calls: AtomicBool::new(false),
            saw_sandbox: AtomicBool::new(false),
            ..FakeRunner::default()
        });
        let tool = ShellTool::new(Limits::default()).with_runner(runner.clone());
        let result = tool.call(call("go test ./..."));
        assert!(result.is_ok());
        assert_eq!(result.code, "");
        assert_eq!(result.meta.get("exitCode"), Some(&json!(7)));
        assert!(result.output.contains("[exit code 7]"));
        assert!(result.output.contains("doing work"));
        assert!(runner.calls.load(Ordering::SeqCst));
    }

    struct SignatureSandbox {
        denial: &'static [&'static str],
        runner_failure: &'static [&'static str],
        runner_exit_codes: &'static [i32],
        informational: &'static [&'static str],
    }

    impl Sandbox for SignatureSandbox {
        fn name(&self) -> &str {
            "signature-test"
        }

        fn apply(&self, _command: &mut std::process::Command) -> h_agent_core::Result<()> {
            Ok(())
        }

        fn denial_signatures(&self) -> &'static [&'static str] {
            self.denial
        }

        fn runner_failure_signatures(&self) -> &'static [&'static str] {
            self.runner_failure
        }

        fn runner_failure_exit_codes(&self) -> &'static [i32] {
            self.runner_exit_codes
        }

        fn runner_failure_informational_lines(&self) -> &'static [&'static str] {
            self.informational
        }
    }

    /// Records the policy a one-call fork asked for, and returns a sandbox
    /// with no denial signatures so the command itself runs normally.
    struct ForkingSandbox {
        seen: Mutex<Vec<h_agent_exec::SandboxPolicy>>,
    }

    impl ForkingSandbox {
        fn new() -> Self {
            Self {
                seen: Mutex::new(Vec::new()),
            }
        }
    }

    impl Sandbox for ForkingSandbox {
        fn name(&self) -> &str {
            "forking-test"
        }

        fn policy(&self) -> h_agent_exec::SandboxPolicy {
            h_agent_exec::SandboxPolicy {
                mode: "workspace-write".to_string(),
                workspace: std::env::temp_dir().to_string_lossy().into_owned(),
                extra_write: vec!["C:\\granted-base".to_string()],
                allow_net: false,
            }
        }

        fn for_policy(
            &self,
            policy: &h_agent_exec::SandboxPolicy,
        ) -> h_agent_core::Result<Option<Arc<dyn Sandbox>>> {
            self.seen.lock().unwrap().push(policy.clone());
            Ok(Some(Arc::new(SignatureSandbox {
                denial: &[],
                runner_failure: &[],
                runner_exit_codes: &[],
                informational: &[],
            })))
        }

        fn apply(&self, _command: &mut std::process::Command) -> h_agent_core::Result<()> {
            Ok(())
        }
    }

    fn run_with_stderr(
        sandbox: SignatureSandbox,
        exit_code: i32,
        stderr: &'static [u8],
    ) -> crate::contract::Result {
        let runner = Arc::new(FakeRunner {
            result: Mutex::new(Some(Ok(ExecResult {
                exit_code,
                stdout: Vec::new(),
                stderr: stderr.to_vec(),
                duration: Duration::from_millis(1),
                truncated: false,
                cancelled: false,
            }))),
            calls: AtomicBool::new(false),
            saw_sandbox: AtomicBool::new(false),
            ..FakeRunner::default()
        });
        ShellTool::new(Limits::default())
            .with_runner(runner)
            .with_sandbox(Arc::new(sandbox))
            .call(call("cat /outside/file"))
    }

    #[test]
    fn a_backend_denial_is_not_a_plain_command_failure() {
        let result = run_with_stderr(
            SignatureSandbox {
                denial: &["permission denied"],
                runner_failure: &[],
                runner_exit_codes: &[],
                informational: &[],
            },
            1,
            b"cat: /outside/file: Permission denied\n",
        );
        assert_eq!(result.code, SHELL_CODE_SANDBOX_DENIED);
        assert!(result.is_error);
        assert_eq!(result.meta.get("sandboxOutcome"), Some(&json!("denied")));
        assert_eq!(
            result.meta.get("sandboxSignature"),
            Some(&json!("permission denied"))
        );
        assert!(
            result.output.contains("[sandbox denied]"),
            "{}",
            result.output
        );
        assert!(result.output.contains("Permission denied"));
        assert_eq!(
            result.meta.get("sandboxRemediation"),
            Some(&json!({
                "action": "add-extra-write-or-escalate",
                "path": "/outside/file",
            }))
        );
        assert!(result.output.contains("/outside/file"));
    }

    #[test]
    fn a_quoted_denied_path_is_recovered_for_the_remediation_hint() {
        let result = run_with_stderr(
            SignatureSandbox {
                denial: &["read-only file system"],
                runner_failure: &[],
                runner_exit_codes: &[],
                informational: &[],
            },
            1,
            b"touch: cannot touch '/root/blocked': Read-only file system\n",
        );
        assert_eq!(result.code, SHELL_CODE_SANDBOX_DENIED);
        assert_eq!(
            result.meta.get("sandboxRemediation"),
            Some(&json!({
                "action": "add-extra-write-or-escalate",
                "path": "/root/blocked",
            }))
        );
    }

    #[test]
    fn a_runner_failure_takes_precedence_over_a_denial_signature() {
        let result = run_with_stderr(
            SignatureSandbox {
                denial: &["permission denied"],
                runner_failure: &["bwrap:"],
                runner_exit_codes: &[1],
                informational: &[],
            },
            1,
            b"bwrap: Can't find source path /outside\nPermission denied\n",
        );
        assert_eq!(result.code, SHELL_CODE_SANDBOX_FAILED);
        assert!(result.is_error);
        assert_eq!(
            result.meta.get("sandboxOutcome"),
            Some(&json!("runner-failure"))
        );
        assert_eq!(result.meta.get("sandboxSignature"), Some(&json!("bwrap:")));
        assert!(
            result.output.contains("[sandbox failed]"),
            "{}",
            result.output
        );
        assert!(result.output.contains("Nothing executed"));
    }

    #[test]
    fn a_runner_failure_signature_is_gated_by_its_exit_code() {
        let result = run_with_stderr(
            SignatureSandbox {
                denial: &[],
                runner_failure: &["bwrap:"],
                runner_exit_codes: &[1],
                informational: &[],
            },
            42,
            b"bwrap: this is a command's own output, not a runner failure\n",
        );
        assert_eq!(result.code, "");
        assert!(result.meta.get("sandboxOutcome").is_none());
    }

    #[test]
    fn a_known_benign_runner_line_is_not_a_fatal_runner_failure() {
        let result = run_with_stderr(
            SignatureSandbox {
                denial: &[],
                runner_failure: &["sandbox: landlock helper:"],
                runner_exit_codes: &[126],
                informational: &[
                    "sandbox: landlock helper: partial enforcement (older Landlock ABI)",
                ],
            },
            126,
            b"sandbox: landlock helper: partial enforcement (older Landlock ABI)\n",
        );
        assert_eq!(result.code, "");
        assert!(result.meta.get("sandboxOutcome").is_none());
    }

    #[test]
    fn an_approved_extra_write_becomes_a_one_call_policy() {
        let outside = std::env::temp_dir()
            .join("ae-extra-write-approved")
            .to_string_lossy()
            .into_owned();
        let mut request = call("echo hi");
        request.args = json!({"command": "echo hi", "extraWrite": [outside.clone()]});
        request.approved_escalation = true;
        let sandbox = Arc::new(ForkingSandbox::new());
        let result = ShellTool::new(Limits::default())
            .with_runner(Arc::new(FakeRunner::default()))
            .with_sandbox(sandbox.clone())
            .call(request);
        assert_eq!(result.meta.get("sandboxPolicy"), Some(&json!("per-call")));
        assert_eq!(
            result.meta.get("sandboxExtraWrite"),
            Some(&json!([outside.clone()]))
        );
        assert!(
            result.output.contains("[sandbox policy]"),
            "{}",
            result.output
        );
        let seen = sandbox.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].mode, "workspace-write");
        assert!(seen[0].extra_write.iter().any(|path| path == &outside));
        assert!(seen[0]
            .extra_write
            .iter()
            .any(|path| path == "C:\\granted-base"));
    }

    #[test]
    fn extra_write_without_approval_never_reaches_the_sandbox() {
        let mut request = call("echo hi");
        request.args = json!({
            "command": "echo hi",
            "extraWrite": [std::env::temp_dir().to_string_lossy()],
        });
        let sandbox = Arc::new(ForkingSandbox::new());
        let result = ShellTool::new(Limits::default())
            .with_runner(Arc::new(FakeRunner::default()))
            .with_sandbox(sandbox.clone())
            .call(request);
        assert_eq!(result.code, SHELL_CODE_ESCALATION);
        assert!(sandbox.seen.lock().unwrap().is_empty());
    }

    #[test]
    fn a_relative_extra_write_is_rejected_before_any_sandbox_is_built() {
        let mut request = call("echo hi");
        request.args = json!({"command": "echo hi", "extraWrite": ["relative/dir"]});
        request.approved_escalation = true;
        let sandbox = Arc::new(ForkingSandbox::new());
        let result = ShellTool::new(Limits::default())
            .with_runner(Arc::new(FakeRunner::default()))
            .with_sandbox(sandbox.clone())
            .call(request);
        assert_eq!(result.code, crate::contract::ERR_BAD_ARGS);
        assert!(sandbox.seen.lock().unwrap().is_empty());
    }
    #[test]
    fn dangerous_command_never_reaches_exec() {
        let runner = Arc::new(FakeRunner::default());
        let tool = ShellTool::new(Limits::default()).with_runner(runner.clone());
        let result = tool.call(call("rm -rf /"));
        assert_eq!(result.code, SHELL_CODE_BLOCKED);
        assert!(result.is_error);
        assert_eq!(
            result.meta.get("blocked"),
            Some(&json!("recursively deletes a root or home directory"))
        );
        assert!(!runner.calls.load(Ordering::SeqCst));
    }

    #[test]
    fn empty_command_is_rejected_before_exec() {
        let runner = Arc::new(FakeRunner::default());
        let tool = ShellTool::new(Limits::default()).with_runner(runner.clone());
        let result = tool.call(call("   "));
        assert_eq!(result.code, SHELL_CODE_EMPTY_COMMAND);
        assert!(!runner.calls.load(Ordering::SeqCst));
    }

    #[cfg(windows)]
    #[test]
    fn windows_cmd_line_keeps_quotes_verbatim() {
        assert_eq!(shell_cmd_line("echo \"a b\""), "/c echo \"a b\"");
        assert_eq!(
            shell_cmd_line("\"C:\\Program Files\\Go\\bin\\go.exe\" env \"GOROOT\""),
            "/c \"\"C:\\Program Files\\Go\\bin\\go.exe\" env \"GOROOT\"\""
        );
    }
    /// An outer budget (a caller with a turn deadline) is a ceiling over what the
    /// model asked for. Checked through `timeoutMs`, which is what actually goes
    /// into the process command, so this is the number that matters.
    #[test]
    fn an_outer_deadline_caps_the_timeout_the_command_gets() {
        let runner = Arc::new(FakeRunner::default());
        let tool = ShellTool::new(Limits::default()).with_runner(runner);
        let mut bounded = call("go test ./...");
        bounded.args = json!({"command": "go test ./...", "timeout_ms": 60000});
        bounded.deadline = Some(std::time::Instant::now() + Duration::from_millis(50));
        let result = tool.call(bounded);
        let effective = result
            .meta
            .get("timeoutMs")
            .and_then(|value| value.as_i64())
            .expect("timeoutMs");
        assert!(
            (1..=50).contains(&effective),
            "the outer budget must win, got {effective}"
        );
        assert_eq!(
            result.meta.get("timeoutBudgetMs"),
            Some(&json!(effective)),
            "the log should say the budget, not the request, is what capped it"
        );
    }

    /// Without an outer deadline nothing changes: the model still decides.
    #[test]
    fn without_a_deadline_the_model_timeout_is_untouched() {
        let runner = Arc::new(FakeRunner::default());
        let tool = ShellTool::new(Limits::default()).with_runner(runner);
        let mut plain = call("go test ./...");
        plain.args = json!({"command": "go test ./...", "timeout_ms": 45000});
        let result = tool.call(plain);
        assert_eq!(result.meta.get("timeoutMs"), Some(&json!(45000)));
        assert!(result.meta.get("timeoutBudgetMs").is_none());
    }

    #[test]
    fn a_remote_shell_builds_ssh_and_says_so_in_meta() {
        let runner = Arc::new(FakeRunner::default());
        let remote = RemoteShell::new("deploy@example.com", "/srv/repo").expect("remote");
        let tool = ShellTool::new(Limits::default())
            .with_runner(runner.clone())
            .with_remote(remote);
        let result = tool.call(call("printf hello"));
        assert!(result.is_ok(), "{}", result.output);
        assert_eq!(&*runner.last_path.lock().expect("path"), "ssh");
        let args = runner.last_args.lock().expect("args").clone();
        assert!(args.iter().any(|arg| arg == "deploy@example.com"));
        let last = args.last().expect("remote command");
        assert!(
            last.contains("cd '/srv/repo' && exec /bin/sh -lc"),
            "{last}"
        );
        assert_eq!(result.meta.get("sandbox"), Some(&json!("ssh")));
        assert_eq!(
            result.meta.get("remoteWorkspace"),
            Some(&json!("/srv/repo"))
        );
        assert!(result.output.contains("[ssh]"), "{}", result.output);
    }

    #[test]
    fn a_remote_call_does_not_attach_the_local_sandbox() {
        let runner = Arc::new(FakeRunner::default());
        let remote = RemoteShell::new("deploy@example.com", "/srv/repo").expect("remote");
        let tool = ShellTool::new(Limits::default())
            .with_runner(runner.clone())
            .with_sandbox(Arc::new(FakeSandbox))
            .with_remote(remote);
        let result = tool.call(call("printf hello"));
        assert!(result.is_ok(), "{}", result.output);
        assert!(
            !runner.saw_sandbox.load(Ordering::SeqCst),
            "the enforcer would constrain only the local ssh client"
        );
        assert_eq!(result.meta.get("sandbox"), Some(&json!("ssh")));
    }

    #[test]
    fn a_remote_sandbox_is_named_in_meta_after_it_is_installed() {
        let runner = Arc::new(FakeRunner::default());
        let remote = RemoteShell::new("deploy@example.com", "/srv/repo")
            .expect("remote")
            .with_sandbox(RemoteSandbox::Bubblewrap {
                workspace: "/srv/repo".into(),
                home: "/srv/repo/.h-agent/sandbox-home".into(),
            });
        let tool = ShellTool::new(Limits::default())
            .with_runner(runner)
            .with_remote(remote);
        let result = tool.call(call("true"));
        assert!(result.is_ok(), "{}", result.output);
        assert_eq!(result.meta.get("remoteSandbox"), Some(&json!("bubblewrap")));
        assert_eq!(
            result.meta.get("remoteSandboxFilesystem"),
            Some(&json!(true))
        );
        assert_eq!(
            result.meta.get("remoteSandboxProcessTree"),
            Some(&json!(true))
        );
    }

    #[test]
    fn an_unavailable_remote_sandbox_refuses_before_spawning() {
        let runner = Arc::new(FakeRunner::default());
        let remote = RemoteShell::new("deploy@example.com", "/srv/repo")
            .expect("remote")
            .with_sandbox(RemoteSandbox::Unavailable {
                reason: "bubblewrap is not installed".into(),
            });
        let tool = ShellTool::new(Limits::default())
            .with_runner(runner.clone())
            .with_remote(remote);
        let result = tool.call(call("true"));
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, "remote_sandbox_unavailable");
        assert!(result.output.contains("bubblewrap is not installed"));
        assert!(runner.last_args.lock().expect("args").is_empty());
    }

    #[test]
    fn escalation_has_no_meaning_on_a_remote_shell() {
        let runner = Arc::new(FakeRunner::default());
        let remote = RemoteShell::new("deploy@example.com", "/srv/repo").expect("remote");
        let tool = ShellTool::new(Limits::default())
            .with_runner(runner.clone())
            .with_remote(remote);
        let mut escalated = call("id");
        escalated.args = json!({"command": "id", "escalate": true});
        escalated.approved_escalation = true;
        let result = tool.call(escalated);
        assert_eq!(result.code, ERR_REMOTE_ESCALATION);
        assert!(result.is_error);
        assert!(!runner.calls.load(Ordering::SeqCst));
    }
}
