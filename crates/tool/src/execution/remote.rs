//! A remote command shell transported by OpenSSH.
//!
//! This is deliberately narrower than a remote sandbox: it executes one
//! command line on an SSH host, under a remote workspace, and returns the
//! remote exit status and output through the same `haijiawe-exec` pipe the local
//! shell uses. The `fs_*` tools still read and write the local workspace; the
//! caller must arrange for the remote workspace to be a live, writable copy of
//! that tree (a shared mount or an operator-managed bidirectional sync). A
//! one-time clone or a read-only remote mount is not enough. Calling this a
//! filesystem sandbox would be a lie.
//!
//! OpenSSH is the only transport. Authentication and host keys stay in the
//! operator's `~/.ssh/config` and known_hosts; the harness passes no password,
//! opens no PTY, and refuses to guess a host key. A missing key or unknown host
//! is an error, never an interactive prompt.
//!
//! `RemoteSandbox` is opt-in and separate from the local enforcer: bubblewrap
//! makes the whole host read-only, binds the workspace writable, gives each
//! command a private `/tmp` and PID namespace, and a remote `timeout` bounds
//! the command even if the SSH client disappears. It is probed before use and
//! fails closed when bubblewrap is absent.

use std::time::Duration;

use haijiawe_exec::{Command, Pipe};

/// Stable text for an invalid SSH target or workspace.
pub const ERR_REMOTE_INVALID: &str = "remote: invalid ssh target or workspace";
/// Stable text for an attempt to use `escalate` on a remote shell.
pub const ERR_REMOTE_ESCALATION: &str = "remote_escalation_unsupported";

/// What confines commands on the SSH host.
///
/// `Unavailable` is a first-class value rather than an error because the
/// operator asked for a sandbox and must see why it cannot be installed; the
/// shell then refuses every command instead of quietly running it unbounded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteSandbox {
    /// bubblewrap with the workspace as the only writable tree.
    Bubblewrap { workspace: String, home: String },
    /// Probed and refused; every command returns 126 with this reason.
    Unavailable { reason: String },
}

impl RemoteSandbox {
    /// Whether commands will really be confined.
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Bubblewrap { .. })
    }

    /// A short name for logs and tool metadata.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Bubblewrap { .. } => "bubblewrap",
            Self::Unavailable { .. } => "unavailable",
        }
    }

    /// The operator-facing reason when the probe refused.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Bubblewrap { .. } => None,
            Self::Unavailable { reason } => Some(reason),
        }
    }
}

/// One SSH destination and the absolute directory commands run in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteShell {
    target: String,
    workspace: String,
    port: Option<u16>,
    identity: Option<String>,
    /// `None` means the remote account is the only boundary (the pre-existing
    /// `--ssh` contract). `Some` is an explicit operator request; see
    /// [`RemoteSandbox`].
    sandbox: Option<RemoteSandbox>,
}

impl RemoteShell {
    /// Validate and construct a remote shell.
    ///
    /// The target is not parsed as a URI: it is exactly what OpenSSH accepts
    /// (`user@host`, an alias from `~/.ssh/config`, or `[::1]`). It must not
    /// begin with `-` or contain whitespace, because OpenSSH would read either
    /// as an option or split it into two arguments.
    pub fn new(target: impl Into<String>, workspace: impl Into<String>) -> Result<Self, String> {
        let target = target.into();
        let workspace = workspace.into();
        if target.is_empty()
            || target.starts_with('-')
            || target.chars().any(char::is_whitespace)
            || !target.chars().all(|ch| {
                ch.is_ascii_alphanumeric()
                    || matches!(ch, '.' | '_' | '-' | '@' | ':' | '[' | ']' | '%')
            })
        {
            return Err(format!(
                "{ERR_REMOTE_INVALID}: target must be an OpenSSH destination such as user@host or an alias"
            ));
        }
        if workspace.is_empty()
            || !workspace.starts_with('/')
            || workspace.contains('\0')
            || workspace.contains('\n')
            || workspace.contains('\r')
        {
            return Err(format!(
                "{ERR_REMOTE_INVALID}: workspace must be an absolute POSIX path"
            ));
        }
        Ok(Self {
            target,
            workspace,
            port: None,
            identity: None,
            sandbox: None,
        })
    }

    /// Use a non-default SSH port.
    pub fn with_port(mut self, port: u16) -> Self {
        self.port = Some(port);
        self
    }

    /// Pass an identity file to OpenSSH. The file is still read by OpenSSH,
    /// never by this process.
    pub fn with_identity(mut self, identity: impl Into<String>) -> Result<Self, String> {
        let identity = identity.into();
        if identity.is_empty() || identity.contains('\0') || identity.contains('\n') {
            return Err(format!(
                "{ERR_REMOTE_INVALID}: identity path is empty or malformed"
            ));
        }
        self.identity = Some(identity);
        Ok(self)
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn workspace(&self) -> &str {
        &self.workspace
    }

    /// The requested remote sandbox, if the operator asked for one.
    pub fn sandbox(&self) -> Option<&RemoteSandbox> {
        self.sandbox.as_ref()
    }

    /// Install a probed remote sandbox. A `RemoteSandbox::Unavailable` value
    /// makes every later command fail rather than silently drop the confinement.
    pub fn with_sandbox(mut self, sandbox: RemoteSandbox) -> Self {
        self.sandbox = Some(sandbox);
        self
    }

    /// The explicit non-default port, when one was configured.
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// Probe bubblewrap on the host and return a sandbox value that either
    /// works or explains itself. The probe is one SSH round trip; callers do it
    /// once per process, not once per call.
    pub fn probe_sandbox(&self) -> RemoteSandbox {
        if self.workspace.trim_end_matches('/').is_empty() {
            return RemoteSandbox::Unavailable {
                reason: "remote workspace is the filesystem root; workspace-write would bind the whole host writable"
                    .into(),
            };
        }
        let home = sandbox_home(&self.workspace);
        let script = format!(
            "set -eu\n\
             command -v bwrap >/dev/null 2>&1 || {{ echo 'bubblewrap is not installed'; exit 127; }}\n\
             mkdir -p {home}\n\
             bwrap --ro-bind / / --bind {workspace} {workspace} --tmpfs /tmp --dev /dev --proc /proc \
             --unshare-pid --die-with-parent --new-session --chdir {workspace} \
             --setenv HOME {home} --setenv TMPDIR /tmp \
             /bin/sh -lc 'printf %s HAIJIWE_SANDBOX_OK'\n",
            home = shell_quote(&home),
            workspace = shell_quote(&self.workspace),
        );
        let exec = self.ssh_command(script, Some(Duration::from_secs(20)));
        match Pipe.run(exec) {
            Ok(result)
                if result.exit_code == 0 && result.stdout.starts_with(b"HAIJIWE_SANDBOX_OK") =>
            {
                RemoteSandbox::Bubblewrap {
                    workspace: self.workspace.clone(),
                    home,
                }
            }
            Ok(result) => RemoteSandbox::Unavailable {
                reason: format!(
                    "bubblewrap probe exited {}: {}",
                    result.exit_code,
                    probe_detail(&result.stderr, &result.stdout)
                ),
            },
            Err(err) => RemoteSandbox::Unavailable {
                reason: format!("bubblewrap probe could not start: {}", err.message()),
            },
        }
    }

    ///
    /// `cd` and the command are single-quoted for the remote shell. The
    /// workspace itself is validated above; quoting is still applied so a
    /// legitimate apostrophe cannot end the quote and inject another command.
    pub fn command(&self, command: &str, timeout: Duration) -> Command {
        self.command_with_timeout(command, Some(timeout))
    }

    /// Build the same SSH command with no harness deadline.
    ///
    /// The browser terminal has no timeout: a person watching a build decides
    /// when to stop it, and the cancel frame is the only thing that should end
    /// it early. The remote shell still receives the same `cd` and quoting.
    pub fn command_unbounded(&self, command: &str) -> Command {
        self.command_with_timeout(command, None)
    }

    fn command_with_timeout(&self, command: &str, timeout: Option<Duration>) -> Command {
        let (line, local_timeout) = self.remote_line(command, timeout);
        self.ssh_command(line, local_timeout)
    }

    /// The remote shell line and the local SSH deadline.
    ///
    /// With a sandbox the remote `timeout` is set to the caller's deadline and
    /// the local SSH deadline is a few seconds later: the confined process gets
    /// the chance to die inside its own namespace and return a real exit code,
    /// and the SSH client is only the backstop for a wedged connection.
    fn remote_line(&self, command: &str, timeout: Option<Duration>) -> (String, Option<Duration>) {
        let workspace = shell_quote(&self.workspace);
        let sandbox = match &self.sandbox {
            None => None,
            Some(RemoteSandbox::Bubblewrap { home, .. }) => Some(RemoteSandbox::Bubblewrap {
                workspace: self.workspace.clone(),
                home: home.clone(),
            }),
            Some(RemoteSandbox::Unavailable { reason }) => {
                return (
                    format!(
                        "printf '%s\\n' {} >&2; exit 126",
                        shell_quote(&format!("remote sandbox unavailable: {reason}"))
                    ),
                    timeout,
                );
            }
        };
        let Some(RemoteSandbox::Bubblewrap { home, .. }) = sandbox else {
            return (
                format!(
                    "cd {workspace} && exec /bin/sh -lc {}",
                    shell_quote(command)
                ),
                timeout,
            );
        };
        let mut remote_timeout = String::new();
        let mut local_timeout = timeout;
        if let Some(limit) = timeout {
            let seconds = limit.as_secs().max(1);
            remote_timeout = format!("/usr/bin/timeout -k 2 {seconds} ");
            local_timeout = Some(limit.saturating_add(Duration::from_secs(3)));
        }
        (
            format!(
                "mkdir -p {home} && cd {workspace} && exec bwrap \
                 --ro-bind / / --bind {workspace} {workspace} \
                 --tmpfs /tmp --dev /dev --proc /proc \
                 --unshare-pid --die-with-parent --new-session \
                 --chdir {workspace} --setenv HOME {home} --setenv TMPDIR /tmp \
                 {remote_timeout}/bin/sh -lc {command}",
                home = shell_quote(&home),
                command = shell_quote(command),
            ),
            local_timeout,
        )
    }

    /// One SSH invocation around an already-quoted remote shell line.
    fn ssh_command(&self, line: String, timeout: Option<Duration>) -> Command {
        let mut args = vec![
            "-T".to_string(),
            "-o".to_string(),
            "BatchMode=yes".to_string(),
            "-o".to_string(),
            "StrictHostKeyChecking=yes".to_string(),
            "-o".to_string(),
            "ConnectTimeout=10".to_string(),
            "-o".to_string(),
            "LogLevel=ERROR".to_string(),
        ];
        if let Some(port) = self.port {
            args.push("-p".to_string());
            args.push(port.to_string());
        }
        if let Some(identity) = &self.identity {
            args.push("-i".to_string());
            args.push(identity.clone());
        }
        args.push(self.target.clone());
        args.push(line);

        // The SSH client needs the agent socket and its configuration files.
        // Pass the baseline environment explicitly, not the harness's full
        // environment: a remote shell must not inherit API keys.
        let mut env = Vec::new();
        for name in [
            "PATH",
            "HOME",
            "USERPROFILE",
            "SystemRoot",
            "SystemDrive",
            "windir",
            "COMSPEC",
            "PATHEXT",
            "TEMP",
            "TMP",
            "TMPDIR",
            "LANG",
            "LC_ALL",
            "TZ",
            // OpenSSH on Windows reads its host-key and configuration state
            // through ProgramData; without it ssh exits 255 before writing a
            // diagnostic. This is a directory name, not a secret.
            "ProgramData",
            "SSH_AUTH_SOCK",
        ] {
            if let Ok(value) = std::env::var(name) {
                env.push(format!("{name}={value}"));
            }
        }
        let command = Command::new("ssh").args(args).env(env);
        match timeout {
            Some(timeout) => command.timeout(timeout),
            None => command,
        }
    }
}

/// The writable HOME a sandboxed command gets. It lives inside the workspace
/// because nothing outside the workspace may be written.
fn sandbox_home(workspace: &str) -> String {
    format!("{}/.haijiawe/sandbox-home", workspace.trim_end_matches('/'))
}

/// One line from a failed probe, preferring stderr.
fn probe_detail(stderr: &[u8], stdout: &[u8]) -> String {
    let text = if !stderr.is_empty() { stderr } else { stdout };
    let joined = String::from_utf8_lossy(text);
    let line = joined
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let mut trimmed = line.trim().to_string();
    if trimmed.len() > 200 {
        trimmed.truncate(200);
        trimmed.push('…');
    }
    if trimmed.is_empty() {
        "(no output)".into()
    } else {
        trimmed
    }
}

/// Quote one value for `/bin/sh`.
///
/// The single-quote form is the only one with no metacharacters: every
/// apostrophe becomes `'\''`. A newline inside a quoted string stays literal
/// to the remote shell, which is what a caller writing a multi-line script
/// asked for.
pub(crate) fn shell_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_and_workspace_are_validated_before_spawn() {
        assert!(RemoteShell::new("deploy@example.com", "/srv/repo").is_ok());
        assert!(RemoteShell::new("build-box", "/srv/repo").is_ok());
        assert!(RemoteShell::new("-oProxyCommand=bad", "/srv/repo").is_err());
        assert!(RemoteShell::new("user@host with space", "/srv/repo").is_err());
        assert!(RemoteShell::new("user@host", "relative/path").is_err());
        assert!(RemoteShell::new("user@host", "/srv/repo\nrm -rf /").is_err());
    }

    #[test]
    fn command_quotes_both_the_workspace_and_the_shell_line() {
        let remote = RemoteShell::new("user@host", "/srv/it's here").expect("remote");
        let command = remote.command("printf '%s\\n' \"$HOME\"", Duration::from_secs(9));
        assert_eq!(command.path, "ssh");
        let last = command.args.last().expect("remote command");
        assert!(last.starts_with("cd '/srv/it'\\''s here' && exec /bin/sh -lc '"));
        assert!(last.contains("printf"));
        assert_eq!(command.timeout, Some(Duration::from_secs(9)));
    }

    #[test]
    fn a_port_and_identity_are_separate_arguments() {
        let remote = RemoteShell::new("user@host", "/srv/repo")
            .expect("remote")
            .with_port(2222)
            .with_identity("/home/me/.ssh/id_ed25519")
            .expect("identity");
        let command = remote.command("true", Duration::from_secs(1));
        let joined = command.args.join(" ");
        assert!(joined.contains("-p 2222"));
        assert!(joined.contains("-i /home/me/.ssh/id_ed25519"));
        assert!(joined.contains("BatchMode=yes"));
        assert!(joined.contains("StrictHostKeyChecking=yes"));
    }

    #[test]
    fn the_environment_does_not_inherit_secrets() {
        let remote = RemoteShell::new("user@host", "/srv/repo").expect("remote");
        let command = remote.command("true", Duration::from_secs(1));
        let env = command.env.expect("explicit environment");
        assert!(env.iter().any(|entry| entry.starts_with("PATH=")));
        if std::env::var("SSH_AUTH_SOCK").is_ok() {
            assert!(env.iter().any(|entry| entry.starts_with("SSH_AUTH_SOCK=")));
        }
        assert!(!env.iter().any(|entry| entry.starts_with("H_")));
    }

    #[test]
    fn a_bubblewrap_sandbox_binds_only_the_workspace_and_keeps_a_remote_deadline() {
        let remote = RemoteShell::new("user@host", "/srv/it's here")
            .expect("remote")
            .with_sandbox(RemoteSandbox::Bubblewrap {
                workspace: "/srv/it's here".into(),
                home: "/srv/it's here/.haijiawe/sandbox-home".into(),
            });
        let command = remote.command("printf '%s\\n' hi", Duration::from_secs(9));
        let last = command.args.last().expect("remote command");
        assert!(last.contains("exec bwrap --ro-bind / /"));
        assert!(last.contains("--bind '/srv/it'\\''s here' '/srv/it'\\''s here'"));
        assert!(last.contains("--unshare-pid --die-with-parent"));
        assert!(last.contains("/usr/bin/timeout -k 2 9 "));
        // The remote timeout is the real deadline; SSH gets a backstop.
        assert_eq!(command.timeout, Some(Duration::from_secs(12)));
    }

    #[test]
    fn an_unavailable_sandbox_refuses_the_command_before_it_runs() {
        let remote = RemoteShell::new("user@host", "/srv/repo")
            .expect("remote")
            .with_sandbox(RemoteSandbox::Unavailable {
                reason: "bubblewrap is not installed".into(),
            });
        let command = remote.command("true", Duration::from_secs(1));
        let last = command.args.last().expect("remote command");
        assert!(last.contains("remote sandbox unavailable"));
        assert!(last.contains("exit 126"));
        assert!(!last.contains("sh -lc"));
    }
}
