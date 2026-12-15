//! `verify`: run the repository's declared test/lint/build commands.
//!
//! `environment` tells the model what the repository says its checks are;
//! `verify` is the other half of that loop and actually runs them. It is a
//! separate tool on purpose: a model that has to remember to call `shell` after
//! every edit does not have a verification loop, it has a habit.
//!
//! The commands still go through [`ShellTool`], so the sandbox, timeout,
//! dangerous-command check and output cap are the same ones a manual `shell`
//! call gets. The difference is that `verify` knows which commands are relevant
//! and reports a compact pass/fail table instead of making the model parse three
//! unrelated command outputs.

use std::sync::Arc;

use haijiawe_exec::{Runner, Sandbox};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::builtin::environment::{
    load_remote_environment, EnvironmentLoad, EnvironmentManifest, VerifyCommands,
};
use crate::builtin::remote_fs::RemoteFs;
use crate::builtin::shell::ShellTool;
use crate::contract::{decode_args, Call, Result, ERR_BAD_ARGS};
use crate::remote::RemoteShell;
use crate::truncate::{truncate, Limits};
use crate::Tool;

pub const VERIFY_FAILED: &str = "verify_failed";
pub const VERIFY_UNAVAILABLE: &str = "verify_unavailable";
/// A required group had no commands at all. Distinct from a command failing:
/// the absence of a check is a gap, not a red test.
pub const VERIFY_INCOMPLETE: &str = "verify_incomplete";

#[derive(Debug, Deserialize)]
struct VerifyArgs {
    /// `all` (default), `test`, `lint` or `build`.
    #[serde(default)]
    only: String,
    /// Per-command timeout. Zero uses the shell tool's default.
    #[serde(default, rename = "timeout_ms")]
    timeout_ms: i64,
    /// Groups that must be declared and pass for this call to count as a
    /// complete gate. Empty preserves the old "run what is declared" meaning.
    #[serde(default)]
    require: Vec<String>,
}

/// A tool that executes the manifest's declared checks.
pub struct VerifyTool {
    limits: Limits,
    runner: Option<Arc<dyn Runner + Send + Sync>>,
    sandbox: Option<Arc<dyn Sandbox>>,
    remote: Option<RemoteShell>,
    remote_fs: Option<RemoteFs>,
}

impl VerifyTool {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            runner: None,
            sandbox: None,
            remote: None,
            remote_fs: None,
        }
    }

    pub fn with_runner(mut self, runner: Arc<dyn Runner + Send + Sync>) -> Self {
        self.runner = Some(runner);
        self
    }

    pub fn with_sandbox(mut self, sandbox: Arc<dyn Sandbox>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }

    pub fn with_remote(mut self, remote: RemoteShell) -> Self {
        self.remote = Some(remote);
        self
    }

    /// Read the manifest from the same SSH workspace the commands run in.
    /// Without this, a remote session would look for a local manifest and
    /// report a false "not declared".
    pub fn with_remote_fs(mut self, fs: RemoteFs) -> Self {
        self.remote_fs = Some(fs);
        self
    }

    fn shell(&self) -> ShellTool {
        let mut shell = ShellTool::new(self.limits);
        if let Some(runner) = &self.runner {
            shell = shell.with_runner(Arc::clone(runner));
        }
        if let Some(sandbox) = &self.sandbox {
            shell = shell.with_sandbox(Arc::clone(sandbox));
        }
        if let Some(remote) = &self.remote {
            shell = shell.with_remote(remote.clone());
        }
        shell
    }
}

impl Tool for VerifyTool {
    fn spec(&self) -> haijiawe_llm::ToolSpec {
        haijiawe_llm::ToolSpec {
            name: "verify".into(),
            description: "Run declared test/lint/build. require:[...] fails on a missing group; no manifest is unavailable, never a pass.".into(),
            schema: json!({
                "type":"object",
                "properties":{
                    "only":{
                        "type":"string",
                        "enum":["all","test","lint","build"],
                        "description":"Group to run; default all. Use all with require."
                    },
                    "timeout_ms":{
                        "type":"integer",
                        "description":"Timeout ms; 0 uses default."
                    },
                    "require":{
                        "type":"array",
                        "items":{"type":"string","enum":["test","lint","build"]},
                        "description":"Groups that must be declared and pass."
                    }
                },
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: VerifyArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(fail) => return fail,
        };
        let only = args.only.trim().to_ascii_lowercase();
        if !only.is_empty() && !matches!(only.as_str(), "all" | "test" | "lint" | "build") {
            return Result::error(
                ERR_BAD_ARGS,
                format!("verify: unknown only={only:?}; want all, test, lint or build"),
            );
        }
        let require = match normalize_require(&args.require) {
            Ok(require) => require,
            Err(message) => return Result::error(ERR_BAD_ARGS, message),
        };
        if !require.is_empty() && !only.is_empty() && only != "all" {
            return Result::error(
                ERR_BAD_ARGS,
                "verify: require checks all groups; use only=all or omit only when require is set",
            );
        }
        let load = match &self.remote_fs {
            Some(fs) => load_remote_environment(fs),
            None => EnvironmentManifest::load(&call.workspace),
        };
        let manifest = match load {
            Ok(EnvironmentLoad::Present(manifest)) => manifest,
            Ok(EnvironmentLoad::Missing) => {
                return Result::ok(
                    "verify: no .haijiawe/environment.json; this repository declares no test, lint or build commands. Inspect it before guessing.",
                )
                .with_meta("present", json!(false))
                .with_meta("verified", json!(false))
            }
            Err(error) => {
                return Result::error(
                    error.code(),
                    format!("verify: cannot read the environment declaration: {error}"),
                )
            }
        };

        let groups = select_groups(&manifest.verify, &only);
        let missing_required: Vec<String> = require
            .iter()
            .filter(|group| {
                groups
                    .iter()
                    .any(|(name, commands)| *name == group.as_str() && commands.is_empty())
            })
            .cloned()
            .collect();
        let mut rows = Vec::new();
        let mut failed = 0usize;
        let mut ran = 0usize;
        let shell = self.shell();
        for (group, commands) in groups {
            if commands.is_empty() {
                rows.push(json!({"group": group, "command": null, "status": "not_declared"}));
                continue;
            }
            for command in commands {
                ran += 1;
                let mut child = Call::new(
                    format!("{}-{}", call.id, ran),
                    "shell",
                    json!({"command": command, "timeout_ms": args.timeout_ms}),
                    call.workspace.clone(),
                );
                child.deadline = call.deadline;
                let result = shell.call(child);
                let exit = result
                    .meta
                    .get("exitCode")
                    .and_then(Value::as_i64)
                    .unwrap_or(if result.is_error { -1 } else { 0 });
                let ok = !result.is_error && exit == 0;
                if !ok {
                    failed += 1;
                }
                rows.push(json!({
                    "group": group,
                    "command": command,
                    "status": if ok { "ok" } else { "failed" },
                    "exitCode": exit,
                    "code": result.code,
                    "output": result.output,
                }));
            }
        }

        let mut text = format!("verify: {ran} command(s), {} failed\n", failed);
        for row in &rows {
            let group = row.get("group").and_then(Value::as_str).unwrap_or("?");
            let command = row
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("(none)");
            let status = row.get("status").and_then(Value::as_str).unwrap_or("?");
            text.push_str(&format!("\n[{group}] {status}: {command}\n"));
            if let Some(output) = row.get("output").and_then(Value::as_str) {
                text.push_str(output);
                if !text.ends_with('\n') {
                    text.push('\n');
                }
            }
        }
        if ran == 0 {
            text.push_str("\nNo commands were declared for the requested group(s).\n");
        }
        if !missing_required.is_empty() {
            text.push_str(&format!(
                "\nRequired group(s) not declared: {}\nThis is not a pass; add a real command or report the gap as open.\n",
                missing_required.join(", ")
            ));
        }
        let (text, cut) = truncate(&text, self.limits);
        let verified = failed == 0 && ran > 0 && missing_required.is_empty();
        let mut out = if failed > 0 {
            Result::error(
                VERIFY_FAILED,
                format!(
                    "verify: {} of {ran} command(s) failed; see the command table",
                    failed
                ),
            )
        } else if !missing_required.is_empty() {
            Result::error(
                VERIFY_INCOMPLETE,
                format!(
                    "verify: required group(s) {} have no commands; this is not a pass",
                    missing_required.join(", ")
                ),
            )
        } else if ran == 0 {
            Result::error(
                VERIFY_UNAVAILABLE,
                "verify: no commands were declared for the requested group(s); this is not a pass",
            )
        } else {
            Result::ok(text.clone())
        };
        // On failure, incompleteness, or an empty selection, the table is the
        // useful part, not the one-line error. Keep it in `output` so the model
        // can see which group was empty or act on the first failure.
        if failed > 0 || ran == 0 || !missing_required.is_empty() {
            out.output = text;
        }
        out.truncated = cut;
        out.meta.insert("present".into(), json!(true));
        out.meta.insert("verified".into(), json!(verified));
        out.meta.insert("ran".into(), json!(ran));
        out.meta.insert("failed".into(), json!(failed));
        out.meta.insert("required".into(), json!(require));
        out.meta
            .insert("missingRequired".into(), json!(missing_required));
        out.meta.insert("results".into(), Value::Array(rows));
        if let Some(remote) = &self.remote {
            out.meta
                .insert("remoteTarget".into(), json!(remote.target()));
            out.meta
                .insert("remoteWorkspace".into(), json!(remote.workspace()));
        }
        out
    }
}

fn normalize_require(values: &[String]) -> std::result::Result<Vec<String>, String> {
    let mut out = Vec::new();
    for raw in values {
        let group = raw.trim().to_ascii_lowercase();
        if group.is_empty() {
            return Err("verify: require contains an empty group".into());
        }
        if !matches!(group.as_str(), "test" | "lint" | "build") {
            return Err(format!(
                "verify: unknown require={group:?}; want test, lint or build"
            ));
        }
        if !out.contains(&group) {
            out.push(group);
        }
    }
    Ok(out)
}

fn select_groups<'a>(verify: &'a VerifyCommands, only: &str) -> Vec<(&'static str, &'a [String])> {
    let all = [
        ("test", verify.test.as_slice()),
        ("lint", verify.lint.as_slice()),
        ("build", verify.build.as_slice()),
    ];
    if only.is_empty() || only == "all" {
        return all.to_vec();
    }
    all.into_iter()
        .filter(|(group, _)| *group == only)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::environment::VerifyCommands;
    use crate::contract::{Call, ERR_BAD_ARGS};
    use std::fs;
    use std::path::{Path, PathBuf};

    fn workspace(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "haijiawe-verify-test-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".haijiawe")).unwrap();
        dir
    }

    fn write_manifest(dir: &Path, body: &str) {
        fs::write(dir.join(".haijiawe/environment.json"), body).unwrap();
    }

    #[test]
    fn select_groups_honours_the_requested_group() {
        let verify = VerifyCommands {
            test: vec!["cargo test".into()],
            lint: vec!["cargo clippy".into()],
            build: vec!["cargo build".into()],
        };
        let groups = select_groups(&verify, "lint");
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, "lint");
        assert_eq!(select_groups(&verify, "all").len(), 3);
    }

    #[test]
    fn missing_manifest_is_unavailable_not_a_pass() {
        let tool = VerifyTool::new(Limits::default());
        let result = tool.call(Call::new(
            "c",
            "verify",
            json!({}),
            std::env::temp_dir().to_string_lossy().into_owned(),
        ));
        assert!(!result.is_error);
        assert_eq!(result.meta.get("verified"), Some(&json!(false)));
        assert_eq!(result.meta.get("present"), Some(&json!(false)));
    }

    #[test]
    fn a_required_group_with_no_commands_is_not_a_pass() {
        let dir = workspace("require-missing");
        write_manifest(&dir, r#"{"version":1,"verify":{"test":["echo test"]}}"#);
        let tool = VerifyTool::new(Limits::default());
        let result = tool.call(Call::new(
            "c",
            "verify",
            json!({"require":["test","build"]}),
            dir.to_string_lossy().into_owned(),
        ));
        assert!(result.is_error, "{}", result.output);
        assert_eq!(result.code, VERIFY_INCOMPLETE);
        assert_eq!(result.meta.get("verified"), Some(&json!(false)));
        assert_eq!(result.meta.get("missingRequired"), Some(&json!(["build"])));
        assert!(
            result
                .output
                .contains("Required group(s) not declared: build"),
            "{}",
            result.output
        );
        assert!(
            result.output.contains("[test] ok: echo test"),
            "{}",
            result.output
        );
    }

    #[test]
    fn require_cannot_be_combined_with_a_narrow_only() {
        let tool = VerifyTool::new(Limits::default());
        let result = tool.call(Call::new(
            "c",
            "verify",
            json!({"only":"test","require":["build"]}),
            ".",
        ));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
        assert!(
            result.output.contains("require checks all groups"),
            "{}",
            result.output
        );
    }

    #[test]
    fn all_required_groups_that_pass_is_verified() {
        let dir = workspace("require-pass");
        write_manifest(
            &dir,
            r#"{"version":1,"verify":{"test":["echo test"],"lint":["echo lint"],"build":["echo build"]}}"#,
        );
        let tool = VerifyTool::new(Limits::default());
        let result = tool.call(Call::new(
            "c",
            "verify",
            json!({"require":["test","lint","build"]}),
            dir.to_string_lossy().into_owned(),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(result.meta.get("verified"), Some(&json!(true)));
        assert_eq!(result.meta.get("missingRequired"), Some(&json!([])));
        assert_eq!(result.meta.get("ran"), Some(&json!(3)));
    }

    #[test]
    fn an_unknown_required_group_is_a_usage_error() {
        let tool = VerifyTool::new(Limits::default());
        let result = tool.call(Call::new("c", "verify", json!({"require":["deploy"]}), "."));
        assert!(result.is_error);
        assert_eq!(result.code, ERR_BAD_ARGS);
        assert!(
            result.output.contains("unknown require"),
            "{}",
            result.output
        );
    }

    #[test]
    fn remote_verify_reads_the_remote_manifest_not_a_local_one() {
        use std::collections::VecDeque;
        use std::sync::Mutex;

        use haijiawe_exec::{Command as ExecCommand, Result as ExecResult, Runner};

        struct ScriptedRunner {
            bodies: Mutex<VecDeque<Vec<u8>>>,
        }
        impl Runner for ScriptedRunner {
            fn run(&self, command: ExecCommand) -> haijiawe_core::Result<ExecResult> {
                let joined = command.args.join(" ");
                let start = joined.find("__H_FS_").expect("script carries a marker");
                let tail = &joined[start..];
                let end = tail
                    .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
                    .unwrap_or(tail.len());
                let marker = tail[..end].to_string();
                let body = self
                    .bodies
                    .lock()
                    .expect("body queue")
                    .pop_front()
                    .expect("one reply per remote call");
                let mut stdout = marker.into_bytes();
                stdout.push(b'\n');
                stdout.extend(body);
                Ok(ExecResult {
                    exit_code: 0,
                    stdout,
                    stderr: Vec::new(),
                    duration: std::time::Duration::ZERO,
                    truncated: false,
                    cancelled: false,
                })
            }
        }

        let manifest = r#"{"version":1,"notes":"remote only"}"#;
        let stat = format!("file\t{}\n", manifest.len()).into_bytes();
        let mut read = format!("{}\n", manifest.len()).into_bytes();
        read.extend_from_slice(manifest.as_bytes());
        let runner = Arc::new(ScriptedRunner {
            bodies: Mutex::new(VecDeque::from(vec![stat, read])),
        });
        let shell = RemoteShell::new("host", "/srv/repo").expect("shell");
        let fs = RemoteFs::new(shell.clone()).with_runner(runner);
        let tool = VerifyTool::new(Limits::default())
            .with_remote(shell)
            .with_remote_fs(fs);
        let result = tool.call(Call::new("c", "verify", json!({}), "."));
        assert_eq!(result.meta.get("present"), Some(&json!(true)));
        assert_eq!(result.meta.get("ran"), Some(&json!(0)));
        assert_eq!(result.meta.get("remoteTarget"), Some(&json!("host")));
        assert!(
            result.output.contains("No commands were declared"),
            "{}",
            result.output
        );
    }
}
