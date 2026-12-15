//! Shared parsing for the remote SSH shell flags.
//!
//! Remote commands execute outside H's local sandbox. The CLI therefore
//! refuses to combine them with `read-only` or `workspace-write`; claiming a
//! containment that is not installed would be worse than refusing the flag.

use std::fs;
use std::path::Path;
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use haijiawe_exec::{Pipe, Result as ExecResult};
use haijiawe_sandbox::Mode;
use haijiawe_tool::RemoteShell;

/// The four flag values that describe one remote shell. Empty strings mean the
/// flag was absent; `port` is already parsed because a malformed port is a
/// usage error before anything else happens.
pub struct Flags<'a> {
    pub target: &'a str,
    pub workspace: &'a str,
    pub port: Option<u16>,
    pub identity: &'a str,
}

/// Parse `--ssh-port`. The caller turns the error into its own usage message.
pub fn parse_port(raw: &str) -> Result<u16, String> {
    let trimmed = raw.trim();
    let port: u16 = trimmed.parse().map_err(|_| {
        format!("--ssh-port must be an integer between 1 and 65535, not {trimmed:?}")
    })?;
    if port == 0 {
        return Err("--ssh-port must be an integer between 1 and 65535, not 0".to_string());
    }
    Ok(port)
}

/// `None` when no SSH flag was given; otherwise `--ssh` and `--ssh-workspace`
/// are both required, the mode must already accept unsandboxed commands, and
/// the values must validate.
pub fn resolve(flags: Flags<'_>, mode: Mode) -> Result<Option<RemoteShell>, String> {
    let target = flags.target.trim();
    let workspace = flags.workspace.trim();
    let identity = flags.identity.trim();
    if target.is_empty() && workspace.is_empty() {
        if flags.port.is_some() {
            return Err("--ssh-port requires --ssh and --ssh-workspace".to_string());
        }
        if !identity.is_empty() {
            return Err("--ssh-identity requires --ssh and --ssh-workspace".to_string());
        }
        return Ok(None);
    }
    if target.is_empty() || workspace.is_empty() {
        return Err(
            "--ssh and --ssh-workspace must be given together: one names the OpenSSH destination, the other the absolute remote directory"
                .to_string(),
        );
    }
    if mode != Mode::FullAccess {
        return Err(format!(
            "remote ssh commands run outside H's local sandbox, so --sandbox {} would overstate what is enforced; use --sandbox full-access and treat the remote account as the boundary",
            mode.as_str()
        ));
    }
    let mut remote = RemoteShell::new(target, workspace)?;
    if let Some(port) = flags.port {
        remote = remote.with_port(port);
    }
    if !identity.is_empty() {
        remote = remote.with_identity(identity)?;
    }
    Ok(Some(remote))
}

/// Run one small probe over SSH. The remote command is passed as a script to
/// `RemoteShell::command`, so it still runs under the remote workspace.
fn run_probe(remote: &RemoteShell, script: &str) -> Result<ExecResult, String> {
    let command = remote.command(script, Duration::from_secs(10));
    Pipe.run(command)
        .map_err(|error| format!("ssh: {}", error.message()))
}

/// Fail closed unless the local and remote directories are actually one tree.
///
/// Both sides write a uniquely named marker under `.haijiawe/` and read each
/// other's marker. A live shared mount or a bidirectional sync passes; two
/// independent trees do not, and a one-time clone is not enough. The markers
/// are removed on every path, including failure, but a killed process can leave
/// them behind; they are inert files under the workspace's own state directory.
pub fn check_shared_workspace(remote: &RemoteShell, local: &Path) -> Result<(), String> {
    check_shared_workspace_with(remote, local, |script| run_probe(remote, script))
}

fn check_shared_workspace_with<F>(remote: &RemoteShell, local: &Path, run: F) -> Result<(), String>
where
    F: Fn(&str) -> Result<ExecResult, String>,
{
    let nonce = marker_nonce();
    let local_rel = format!(".haijiawe/.ssh-workspace-check-{nonce}-local");
    let remote_rel = format!(".haijiawe/.ssh-workspace-check-{nonce}-remote");
    let local_marker = local.join(&local_rel);
    let remote_marker_in_local = local.join(&remote_rel);
    let local_token = format!("local-{nonce}");
    let remote_token = format!("remote-{nonce}");

    if let Some(parent) = local_marker.parent() {
        if let Err(error) = fs::create_dir_all(parent) {
            return Err(format!(
                "cannot prepare {} in the local workspace: {error}; --ssh needs a writable shared tree on both sides",
                parent.display()
            ));
        }
    }
    if let Err(error) = fs::write(&local_marker, &local_token) {
        return Err(format!(
            "cannot write {}: {error}; --ssh needs a writable shared tree on both sides",
            local_marker.display()
        ));
    }

    let outcome = (|| {
        let read = run(&format!("cat -- {local_rel}"))?;
        if read.exit_code != 0 {
            return Err(format!(
                "{}; --ssh needs the same tree on both sides (a live shared mount or bidirectional sync; a one-time clone is not enough)",
                probe_exit("reading the local marker on the remote", &read, remote)
            ));
        }
        if !trim_probe(&read.stdout).contains(&local_token) {
            return Err(format!(
                "remote workspace {} does not see the marker written in {}; --ssh needs the same tree on both sides (a live shared mount or bidirectional sync; a one-time clone is not enough)",
                remote.workspace(),
                local.display()
            ));
        }

        let write = run(&format!(
            "mkdir -p .haijiawe && printf '%s' '{remote_token}' > {remote_rel}"
        ))?;
        if write.exit_code != 0 {
            return Err(format!(
                "remote workspace is not writable: {}; --ssh needs a writable shared tree on both sides because fs_* tools still write through the local tree; a read-only remote tree is unsupported",
                probe_exit("writing a marker on the remote", &write, remote)
            ));
        }

        match fs::read_to_string(&remote_marker_in_local) {
            Ok(text) if text == remote_token => Ok(()),
            Ok(_) => Err(format!(
                "local workspace {} does not see the marker written on {}; --ssh needs the same tree on both sides (a live shared mount or bidirectional sync; a one-time clone is not enough)",
                local.display(),
                remote.workspace()
            )),
            Err(error) => Err(format!(
                "cannot read {} written on {}: {error}; --ssh needs a writable shared tree on both sides",
                remote_marker_in_local.display(),
                remote.workspace()
            )),
        }
    })();

    let _ = fs::remove_file(&local_marker);
    let _ = fs::remove_file(&remote_marker_in_local);
    let _ = run(&format!("rm -f -- {local_rel} {remote_rel}"));
    outcome
}

/// Fail closed unless the remote workspace exists and the SSH account can
/// write it. This is the preflight for `--ssh-fs`: unlike the shared-tree
/// check, there is no local marker to compare, because the file tools are not
/// going to touch the local tree at all.
pub fn check_remote_workspace(remote: &RemoteShell) -> Result<(), String> {
    check_remote_workspace_with(remote, |script| run_probe(remote, script))
}

fn check_remote_workspace_with<F>(remote: &RemoteShell, run: F) -> Result<(), String>
where
    F: Fn(&str) -> Result<ExecResult, String>,
{
    let nonce = marker_nonce();
    let marker = format!(".haijiawe/.ssh-fs-check-{nonce}");
    let token = format!("remote-fs-{nonce}");
    let script = format!(
        "mkdir -p .haijiawe || exit 7; printf '%s' '{token}' > {marker} || exit 7; cat {marker} || exit 4; rm -f {marker} || true"
    );
    let result = run(&script)?;
    if result.exit_code != 0 {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let stderr = stderr.trim();
        let detail = if stderr.is_empty() {
            "no stderr".to_string()
        } else {
            stderr.lines().last().unwrap_or(stderr).to_string()
        };
        return Err(format!(
            "remote workspace {} is not writable: exit {}: {detail}; --ssh-fs needs a writable directory on {}",
            remote.workspace(),
            result.exit_code,
            remote.target()
        ));
    }
    if !trim_probe(&result.stdout).contains(&token) {
        return Err(format!(
            "remote workspace {} did not read back its own marker; --ssh-fs needs a writable directory on {}",
            remote.workspace(),
            remote.target()
        ));
    }
    Ok(())
}

fn marker_nonce() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", std::process::id())
}

fn trim_probe(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_end_matches(['\r', '\n'])
        .to_string()
}

fn probe_exit(what: &str, result: &ExecResult, remote: &RemoteShell) -> String {
    let stderr = String::from_utf8_lossy(&result.stderr);
    let stderr = stderr.trim();
    if result.exit_code < 0 {
        format!(
            "{what} on {} did not finish (exit {}): {stderr}",
            remote.target(),
            result.exit_code
        )
    } else {
        format!(
            "{what} on {} failed with exit {}: {stderr}",
            remote.target(),
            result.exit_code
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("haijiawe-remote-check-{label}-{}", marker_nonce()));
            fs::create_dir_all(&path).expect("temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn ok_result(stdout: Vec<u8>) -> ExecResult {
        ExecResult {
            exit_code: 0,
            stdout,
            stderr: Vec::new(),
            duration: Duration::ZERO,
            truncated: false,
            cancelled: false,
        }
    }

    /// Simulate a shared tree by running the probe scripts against one local
    /// directory. It is deliberately just enough shell parsing to exercise the
    /// two markers; the production path always goes through OpenSSH.
    fn shared_runner(root: PathBuf) -> impl Fn(&str) -> Result<ExecResult, String> {
        move |script| {
            if let Some(rel) = script.strip_prefix("cat -- ") {
                let path = root.join(rel);
                return match fs::read(&path) {
                    Ok(bytes) => Ok(ok_result(bytes)),
                    Err(error) => Ok(ExecResult {
                        exit_code: 1,
                        stdout: Vec::new(),
                        stderr: error.to_string().into_bytes(),
                        duration: Duration::ZERO,
                        truncated: false,
                        cancelled: false,
                    }),
                };
            }
            if script.starts_with("mkdir -p .haijiawe && printf '%s' '") {
                let token = script
                    .split("printf '%s' '")
                    .nth(1)
                    .and_then(|rest| rest.split('\'').next())
                    .ok_or_else(|| "test runner could not parse the token".to_string())?;
                let path = script
                    .rsplit_once(" > ")
                    .map(|(_, path)| path)
                    .ok_or_else(|| "test runner could not parse the marker path".to_string())?;
                let target = root.join(path);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
                }
                fs::write(&target, token).map_err(|error| error.to_string())?;
                return Ok(ok_result(Vec::new()));
            }
            if let Some(paths) = script.strip_prefix("rm -f -- ") {
                for rel in paths.split_whitespace() {
                    let _ = fs::remove_file(root.join(rel));
                }
                return Ok(ok_result(Vec::new()));
            }
            Err(format!("test runner saw an unexpected script: {script}"))
        }
    }

    #[test]
    fn a_remote_fs_workspace_is_tested_without_a_local_marker() {
        let remote = RemoteShell::new("host", "/remote").expect("remote");
        let runner = |script: &str| {
            let token = script
                .split("printf '%s' '")
                .nth(1)
                .and_then(|rest| rest.split('\'').next())
                .expect("the probe script carries its token");
            Ok(ok_result(token.as_bytes().to_vec()))
        };
        check_remote_workspace_with(&remote, runner).expect("a writable remote workspace passes");
    }

    #[test]
    fn a_remote_fs_workspace_that_cannot_write_fails_closed() {
        let remote = RemoteShell::new("host", "/remote").expect("remote");
        let runner = |_script: &str| {
            Ok(ExecResult {
                exit_code: 7,
                stdout: Vec::new(),
                stderr: b"Read-only file system".to_vec(),
                duration: Duration::ZERO,
                truncated: false,
                cancelled: false,
            })
        };
        let error = check_remote_workspace_with(&remote, runner)
            .expect_err("a read-only remote workspace must not pass");
        assert!(error.contains("not writable"), "{error}");
        assert!(error.contains("Read-only file system"), "{error}");
    }

    #[test]
    fn a_shared_tree_passes_both_marker_directions() {
        let dir = TempDir::new("shared");
        let remote = RemoteShell::new("host", "/remote").expect("remote");
        check_shared_workspace_with(&remote, &dir.0, shared_runner(dir.0.clone()))
            .expect("a shared tree passes");
        let leftovers = fs::read_dir(dir.0.join(".haijiawe"))
            .expect("the check creates .haijiawe")
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .contains("ssh-workspace-check")
            })
            .count();
        assert_eq!(leftovers, 0, "both markers are cleaned up");
    }

    #[test]
    fn a_login_shell_banner_before_the_marker_is_tolerated() {
        let dir = TempDir::new("banner");
        let remote = RemoteShell::new("host", "/remote").expect("remote");
        let inner = shared_runner(dir.0.clone());
        let runner = move |script: &str| {
            let mut result = inner(script)?;
            if script.starts_with("cat -- ") && result.exit_code == 0 {
                let mut stdout = b"Welcome to the remote host\n".to_vec();
                stdout.extend_from_slice(&result.stdout);
                result.stdout = stdout;
            }
            Ok(result)
        };
        check_shared_workspace_with(&remote, &dir.0, runner)
            .expect("a banner before the marker is not a different tree");
    }

    #[test]
    fn a_remote_tree_that_cannot_see_the_local_marker_fails_closed() {
        let dir = TempDir::new("mismatch");
        let remote = RemoteShell::new("host", "/remote").expect("remote");
        let runner = |_script: &str| Ok(ok_result(b"not-the-token\n".to_vec()));
        let error = check_shared_workspace_with(&remote, &dir.0, runner)
            .expect_err("independent trees must not pass");
        assert!(error.contains("does not see the marker"), "{error}");
        assert!(
            !dir.0.join(".haijiawe").exists()
                || fs::read_dir(dir.0.join(".haijiawe"))
                    .expect("dir")
                    .filter_map(|entry| entry.ok())
                    .all(|entry| !entry
                        .file_name()
                        .to_string_lossy()
                        .contains("ssh-workspace-check")),
            "the local marker is cleaned after a mismatch"
        );
    }

    #[test]
    fn a_local_workspace_that_cannot_be_written_is_refused() {
        let dir = TempDir::new("local-read-only");
        fs::write(dir.0.join(".haijiawe"), b"not a directory").expect("fixture");
        let remote = RemoteShell::new("host", "/remote").expect("remote");
        let runner = |_script: &str| Ok(ok_result(Vec::new()));
        let error = check_shared_workspace_with(&remote, &dir.0, runner)
            .expect_err("a local write failure must fail the check");
        assert!(error.contains("cannot prepare"), "{error}");
        assert!(
            error.contains("writable shared tree on both sides"),
            "{error}"
        );
    }

    #[test]
    fn a_read_only_remote_tree_is_refused_explicitly() {
        let dir = TempDir::new("read-only");
        let remote = RemoteShell::new("host", "/remote").expect("remote");
        let runner = {
            let root = dir.0.clone();
            move |script: &str| {
                if let Some(rel) = script.strip_prefix("cat -- ") {
                    return Ok(ok_result(fs::read(root.join(rel)).unwrap_or_default()));
                }
                Ok(ExecResult {
                    exit_code: 7,
                    stdout: Vec::new(),
                    stderr: b"read-only file system".to_vec(),
                    duration: Duration::ZERO,
                    truncated: false,
                    cancelled: false,
                })
            }
        };
        let error = check_shared_workspace_with(&remote, &dir.0, runner)
            .expect_err("a remote write failure must fail the check");
        assert!(error.contains("exit 7"), "{error}");
        assert!(error.contains("read-only file system"), "{error}");
        assert!(
            error.contains("remote workspace is not writable"),
            "{error}"
        );
        assert!(
            error.contains("a read-only remote tree is unsupported"),
            "{error}"
        );
    }

    fn flags<'a>(target: &'a str, workspace: &'a str) -> Flags<'a> {
        Flags {
            target,
            workspace,
            port: None,
            identity: "",
        }
    }

    #[test]
    fn no_flags_is_no_remote_shell() {
        assert_eq!(
            resolve(flags("", ""), Mode::WorkspaceWrite).expect("none"),
            None
        );
    }

    #[test]
    fn one_flag_is_a_usage_error() {
        let err =
            resolve(flags("deploy@host", ""), Mode::FullAccess).expect_err("missing workspace");
        assert!(err.contains("together"), "{err}");
        let err = resolve(flags("", "/srv/repo"), Mode::FullAccess).expect_err("missing target");
        assert!(err.contains("together"), "{err}");
    }

    #[test]
    fn a_contained_mode_is_refused_before_the_shell_is_built() {
        let err =
            resolve(flags("deploy@host", "/srv/repo"), Mode::WorkspaceWrite).expect_err("mode");
        assert!(err.contains("full-access"), "{err}");
        assert!(resolve(flags("deploy@host", "/srv/repo"), Mode::FullAccess).is_ok());
    }

    #[test]
    fn port_and_identity_need_a_target() {
        let err = resolve(
            Flags {
                target: "",
                workspace: "",
                port: Some(2222),
                identity: "",
            },
            Mode::FullAccess,
        )
        .expect_err("port without target");
        assert!(err.contains("--ssh-port"), "{err}");

        let err = resolve(
            Flags {
                target: "",
                workspace: "",
                port: None,
                identity: "/home/me/.ssh/id_ed25519",
            },
            Mode::FullAccess,
        )
        .expect_err("identity without target");
        assert!(err.contains("--ssh-identity"), "{err}");
    }

    #[test]
    fn port_and_identity_reach_openssh_as_separate_arguments() {
        let remote = resolve(
            Flags {
                target: "deploy@host",
                workspace: "/srv/repo",
                port: Some(2222),
                identity: "/home/me/.ssh/id_ed25519",
            },
            Mode::FullAccess,
        )
        .expect("remote")
        .expect("some");
        assert_eq!(remote.port(), Some(2222));
        let command = remote.command("true", std::time::Duration::from_secs(1));
        let joined = command.args.join(" ");
        assert!(joined.contains("-p 2222"), "{joined}");
        assert!(joined.contains("-i /home/me/.ssh/id_ed25519"), "{joined}");
    }

    #[test]
    fn a_port_must_fit_the_ssh_range() {
        assert_eq!(parse_port("22").expect("22"), 22);
        assert_eq!(parse_port(" 65535 ").expect("max"), 65535);
        assert!(parse_port("0").is_err());
        assert!(parse_port("65536").is_err());
        assert!(parse_port("-1").is_err());
        assert!(parse_port("abc").is_err());
    }
}
