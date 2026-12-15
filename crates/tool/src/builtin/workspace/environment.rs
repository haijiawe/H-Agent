//! `environment`: the repository's own declaration of how to prepare and
//! verify it.
//!
//! Coding agents routinely guess `npm test` or `pytest` and then spend a turn
//! discovering that the repository actually uses `pnpm` or `bun`. The file this
//! tool reads exists so that guess is avoidable without turning the manifest
//! into executable configuration: it returns declarations, and the model still
//! runs them through `shell`, where the sandbox and policy apply.
//!
//! `version` is required and must be `1`. An unknown version is refused instead
//! of ignored, because a reader that silently skipped a future schema would
//! treat commands it did not understand as absent and let the model guess.

use std::fs;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::builtin::remote_fs::{RemoteFs, RemoteFsError, RemoteKind};
use crate::contract::{Call, Result, CODE_IO_ERROR, CODE_OUTSIDE_WORKSPACE};
use crate::Tool;

/// The workspace-relative file this tool reads. Fixed on purpose: an argument
/// that selected any path would duplicate `fs_read` and make the tool's name
/// stop meaning "the environment declaration".
pub const ENVIRONMENT_PATH: &str = ".haijiawe/environment.json";
/// A declaration larger than this is a mistake, not a document.
pub const MAX_ENVIRONMENT_BYTES: u64 = 512 * 1024;
/// Stable tool codes, kept distinct so a caller can tell a typo from a future
/// schema.
pub const CODE_BAD_ENVIRONMENT: &str = "bad_environment";
pub const CODE_UNSUPPORTED_ENVIRONMENT: &str = "unsupported_environment";

/// The `verify` object: named commands, each a list so a project can declare
/// more than one check without inventing a shell pipeline.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct VerifyCommands {
    pub test: Vec<String>,
    pub lint: Vec<String>,
    pub build: Vec<String>,
}

/// The parsed `.haijiawe/environment.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct EnvironmentManifest {
    /// Required schema version. Zero means the file did not write one.
    pub version: u32,
    pub setup: Vec<String>,
    pub maintenance: Vec<String>,
    pub verify: VerifyCommands,
    /// Free text for humans and the model; never executed.
    pub notes: String,
}

/// Whether the file exists, kept separate from a parse error so "there is no
/// declaration" stays a normal answer rather than a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvironmentLoad {
    Missing,
    Present(EnvironmentManifest),
}

/// Why a declaration could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvironmentError {
    OutsideWorkspace(String),
    Io(String),
    TooLarge(u64),
    Invalid(String),
    UnsupportedVersion(u32),
}

impl EnvironmentError {
    /// The tool-result code a caller should see.
    pub fn code(&self) -> &'static str {
        match self {
            Self::OutsideWorkspace(_) => CODE_OUTSIDE_WORKSPACE,
            Self::Io(_) => CODE_IO_ERROR,
            Self::TooLarge(_) | Self::Invalid(_) => CODE_BAD_ENVIRONMENT,
            Self::UnsupportedVersion(_) => CODE_UNSUPPORTED_ENVIRONMENT,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::OutsideWorkspace(message) | Self::Io(message) | Self::Invalid(message) => {
                message.clone()
            }
            Self::TooLarge(bytes) => format!(
                "environment: {} is {} bytes; the cap is {}",
                ENVIRONMENT_PATH, bytes, MAX_ENVIRONMENT_BYTES
            ),
            Self::UnsupportedVersion(version) => format!(
                "environment: {} has version {}; this reader understands version 1",
                ENVIRONMENT_PATH, version
            ),
        }
    }
}

impl std::fmt::Display for EnvironmentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for EnvironmentError {}

impl EnvironmentManifest {
    /// Read and validate a manifest from `workspace`.
    ///
    /// Missing is `Missing`, not an error: a repository that never wrote one is
    /// ordinary, and the model should be able to say so without a failed tool.
    pub fn load(workspace: &str) -> std::result::Result<EnvironmentLoad, EnvironmentError> {
        let path = crate::path::resolve(workspace, ENVIRONMENT_PATH).map_err(|err| {
            EnvironmentError::OutsideWorkspace(format!(
                "environment: cannot resolve {} under the workspace: {err}",
                ENVIRONMENT_PATH
            ))
        })?;
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(EnvironmentLoad::Missing)
            }
            Err(err) => {
                return Err(EnvironmentError::Io(format!(
                    "environment: read {}: {err}",
                    path.display()
                )))
            }
        };
        if !metadata.is_file() {
            return Err(EnvironmentError::Invalid(format!(
                "environment: {} is not a regular file",
                ENVIRONMENT_PATH
            )));
        }
        if metadata.len() > MAX_ENVIRONMENT_BYTES {
            return Err(EnvironmentError::TooLarge(metadata.len()));
        }
        let text = fs::read_to_string(&path).map_err(|err| {
            EnvironmentError::Io(format!("environment: read {}: {err}", path.display()))
        })?;
        Self::from_text(&text).map(EnvironmentLoad::Present)
    }

    /// Parse and validate a manifest body. The local file reader and the
    /// remote reader share this, so the version gate and command cleaning
    /// cannot drift between hosts.
    pub fn from_text(text: &str) -> std::result::Result<EnvironmentManifest, EnvironmentError> {
        let mut manifest: EnvironmentManifest = serde_json::from_str(text).map_err(|err| {
            EnvironmentError::Invalid(format!(
                "environment: {} is not valid JSON: {err}",
                ENVIRONMENT_PATH
            ))
        })?;
        if manifest.version != 1 {
            return Err(EnvironmentError::UnsupportedVersion(manifest.version));
        }
        clean(&mut manifest.setup, "setup")?;
        clean(&mut manifest.maintenance, "maintenance")?;
        clean(&mut manifest.verify.test, "verify.test")?;
        clean(&mut manifest.verify.lint, "verify.lint")?;
        clean(&mut manifest.verify.build, "verify.build")?;
        manifest.notes = manifest.notes.trim().to_string();
        Ok(manifest)
    }

    /// Whether the declaration names no commands at all.
    pub fn is_empty(&self) -> bool {
        self.setup.is_empty()
            && self.maintenance.is_empty()
            && self.verify.test.is_empty()
            && self.verify.lint.is_empty()
            && self.verify.build.is_empty()
    }

    /// The structured half of a tool result. Commands are text, never booleans
    /// or executable objects.
    pub fn to_json(&self) -> Value {
        json!({
            "version": self.version,
            "setup": self.setup,
            "maintenance": self.maintenance,
            "verify": {
                "test": self.verify.test,
                "lint": self.verify.lint,
                "build": self.verify.build,
            },
            "notes": self.notes,
        })
    }

    /// The model-facing text. It names every section, including empty ones, so
    /// "declared but empty" cannot be mistaken for "not declared".
    pub fn describe(&self) -> String {
        let mut out = format!("environment: {} (version 1)\n", ENVIRONMENT_PATH);
        describe_list(&mut out, "setup", &self.setup);
        describe_list(&mut out, "maintenance", &self.maintenance);
        describe_list(&mut out, "verify.test", &self.verify.test);
        describe_list(&mut out, "verify.lint", &self.verify.lint);
        describe_list(&mut out, "verify.build", &self.verify.build);
        if self.notes.is_empty() {
            out.push_str("notes: (none)\n");
        } else {
            out.push_str(&format!("notes: {}\n", self.notes));
        }
        out.push_str("These are declarations, not execution: run each command through shell, inside the workspace sandbox.\n");
        out
    }
}

fn describe_list(out: &mut String, label: &str, values: &[String]) {
    if values.is_empty() {
        out.push_str(&format!("{label}: (none)\n"));
        return;
    }
    out.push_str(&format!("{label}:\n"));
    for value in values {
        out.push_str(&format!("  - {value}\n"));
    }
}

fn clean(values: &mut Vec<String>, field: &str) -> std::result::Result<(), EnvironmentError> {
    let mut cleaned = Vec::with_capacity(values.len());
    for value in values.drain(..) {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(EnvironmentError::Invalid(format!(
                "environment: {field} contains an empty command"
            )));
        }
        if trimmed.contains('\0') {
            return Err(EnvironmentError::Invalid(format!(
                "environment: {field} contains a NUL byte"
            )));
        }
        cleaned.push(trimmed.to_string());
    }
    *values = cleaned;
    Ok(())
}

/// The builtin surface. It has no arguments; the path is fixed.
pub struct EnvironmentTool;

impl Tool for EnvironmentTool {
    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> haijiawe_llm::ToolSpec {
        haijiawe_llm::ToolSpec {
            name: "environment".into(),
            description: "Read the repository's declared environment from .haijiawe/environment.json: setup, maintenance, verify.test/lint/build and notes. Call it before planning a coding task. The commands are declarations, not execution; run them through shell. A missing file is a normal answer: say so instead of guessing npm/pytest.".into(),
            schema: json!({
                "type":"object",
                "properties":{},
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        environment_result(EnvironmentManifest::load(&call.workspace))
    }
}

/// The one shape both the local and remote readers answer in.
fn environment_result(load: std::result::Result<EnvironmentLoad, EnvironmentError>) -> Result {
    match load {
        Ok(EnvironmentLoad::Missing) => Result::ok(format!(
            "No environment manifest at {ENVIRONMENT_PATH}. The workspace does not declare setup or verification commands; inspect it or ask before guessing."
        ))
        .with_meta("present", json!(false))
        .with_meta("path", json!(ENVIRONMENT_PATH)),
        Ok(EnvironmentLoad::Present(manifest)) => {
            let mut result = Result::ok(manifest.describe())
                .with_meta("present", json!(true))
                .with_meta("path", json!(ENVIRONMENT_PATH))
                .with_meta("environment", manifest.to_json());
            if manifest.is_empty() {
                result.output.push_str(
                    "The manifest is present but names no commands; treat it as documentation only.\n",
                );
            }
            result
        }
        Err(err) => Result::error(err.code(), err.message())
            .with_meta("present", json!(false))
            .with_meta("path", json!(ENVIRONMENT_PATH)),
    }
}

/// The remote half of `environment`: read the declaration from the SSH
/// workspace, but still return declarations only. Commands run through `shell`,
/// which is already pointed at the same host.
pub struct RemoteEnvironmentTool {
    fs: RemoteFs,
}

impl RemoteEnvironmentTool {
    pub fn new(fs: RemoteFs) -> Self {
        Self { fs }
    }
}

impl Tool for RemoteEnvironmentTool {
    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> haijiawe_llm::ToolSpec {
        haijiawe_llm::ToolSpec {
            name: "environment".into(),
            description: "Read the REMOTE repository's declared environment from .haijiawe/environment.json on the SSH host: setup, maintenance, verify.test/lint/build and notes. Call it before planning a remote coding task. The commands are declarations, not execution; run them through shell. A missing file is a normal answer: say so instead of guessing npm/pytest.".into(),
            schema: json!({
                "type":"object",
                "properties":{},
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, _call: Call) -> Result {
        let load = load_remote_environment(&self.fs);
        let mut result = environment_result(load);
        result = result
            .with_meta("remoteTarget", json!(self.fs.target()))
            .with_meta("remoteWorkspace", json!(self.fs.workspace()));
        result
    }
}

/// Read and parse the manifest from an SSH workspace. Kept out of the tool so
/// `verify` can use the same reader and then execute the declared commands on
/// the same host.
pub(crate) fn load_remote_environment(
    fs: &RemoteFs,
) -> std::result::Result<EnvironmentLoad, EnvironmentError> {
    match fs.stat(ENVIRONMENT_PATH) {
        Ok(stat) if stat.kind == RemoteKind::Dir => Err(EnvironmentError::Invalid(format!(
            "environment: {} is a directory on the remote host",
            ENVIRONMENT_PATH
        ))),
        Ok(stat) => {
            let size = stat.size.unwrap_or(0);
            if size > MAX_ENVIRONMENT_BYTES {
                Err(EnvironmentError::TooLarge(size))
            } else {
                match fs.read_capped(ENVIRONMENT_PATH, MAX_ENVIRONMENT_BYTES as usize) {
                    Ok((_, size, truncated)) if truncated || size > MAX_ENVIRONMENT_BYTES => {
                        Err(EnvironmentError::TooLarge(size))
                    }
                    Ok((data, _, _)) => match String::from_utf8(data) {
                        Ok(text) => {
                            EnvironmentManifest::from_text(&text).map(EnvironmentLoad::Present)
                        }
                        Err(_) => Err(EnvironmentError::Invalid(format!(
                            "environment: {} is not UTF-8 on the remote host",
                            ENVIRONMENT_PATH
                        ))),
                    },
                    Err(error) => Err(remote_environment_error(error)),
                }
            }
        }
        Err(RemoteFsError::NotFound(_)) => Ok(EnvironmentLoad::Missing),
        Err(error) => Err(remote_environment_error(error)),
    }
}

fn remote_environment_error(error: RemoteFsError) -> EnvironmentError {
    match error {
        RemoteFsError::NotAFile(message) | RemoteFsError::Invalid(message) => {
            EnvironmentError::Invalid(message)
        }
        RemoteFsError::Outside(message) => EnvironmentError::OutsideWorkspace(message),
        RemoteFsError::Denied(message) => EnvironmentError::Io(message),
        RemoteFsError::Unsupported(message)
        | RemoteFsError::Connection(message)
        | RemoteFsError::Io(message)
        | RemoteFsError::NotFound(message) => EnvironmentError::Io(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn workspace(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "haijiawe-environment-test-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".haijiawe")).unwrap();
        dir
    }

    fn write(dir: &Path, text: &str) {
        fs::write(dir.join(ENVIRONMENT_PATH), text).unwrap();
    }

    #[test]
    fn a_declaration_is_returned_as_data_not_executed() {
        let dir = workspace("declared");
        write(
            &dir,
            r#"{
                "version": 1,
                "setup": ["npm ci"],
                "maintenance": ["npm ci"],
                "verify": {"test": ["npm test"], "lint": ["npm run lint"], "build": ["npm run build"]},
                "notes": "Node 22; use npm."
            }"#,
        );
        let result = EnvironmentTool.call(Call::new(
            "c1",
            "environment",
            json!({}),
            dir.to_string_lossy(),
        ));
        assert!(!result.is_error, "{}", result.output);
        assert!(result.output.contains("setup:\n  - npm ci"));
        assert!(result.output.contains("verify.test:\n  - npm test"));
        assert!(result.output.contains("declarations, not execution"));
        assert_eq!(result.meta.get("present"), Some(&json!(true)));
        assert_eq!(
            result
                .meta
                .get("environment")
                .and_then(|v| v.get("version")),
            Some(&json!(1))
        );
    }

    #[test]
    fn a_missing_manifest_is_a_normal_answer() {
        let dir = workspace("missing");
        let result = EnvironmentTool.call(Call::new(
            "c1",
            "environment",
            json!({}),
            dir.to_string_lossy(),
        ));
        assert!(!result.is_error);
        assert!(result.output.contains("No environment manifest"));
        assert_eq!(result.meta.get("present"), Some(&json!(false)));
    }

    #[test]
    fn malformed_json_and_bad_version_are_refused() {
        let bad = workspace("bad-json");
        write(&bad, "{ this is not json");
        let result = EnvironmentTool.call(Call::new(
            "c1",
            "environment",
            json!({}),
            bad.to_string_lossy(),
        ));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_BAD_ENVIRONMENT);

        let version = workspace("version");
        write(&version, r#"{"version":2}"#);
        let result = EnvironmentTool.call(Call::new(
            "c1",
            "environment",
            json!({}),
            version.to_string_lossy(),
        ));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_UNSUPPORTED_ENVIRONMENT);
    }

    #[test]
    fn an_empty_command_is_refused_instead_of_becoming_a_blank_shell_line() {
        let dir = workspace("empty-command");
        write(&dir, r#"{"version":1,"setup":["  "]}"#);
        let result = EnvironmentTool.call(Call::new(
            "c1",
            "environment",
            json!({}),
            dir.to_string_lossy(),
        ));
        assert!(result.is_error);
        assert_eq!(result.code, CODE_BAD_ENVIRONMENT);
        assert!(result.output.contains("empty command"));
    }
}
