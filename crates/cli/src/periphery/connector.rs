//! Connectors: local bundles that compose a third-party CLI account, an
//! optional skill name and a prompt hint into one installable unit.
//!
//! Unlike the plugin host, a connector never runs code by itself: `list` and
//! `check` only read manifests and resolve the command on `PATH`; `run` is the
//! explicit path that executes the resolved absolute executable with a deadline
//! and an output cap.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::store::{parse_json_body, random_token, read_json, write_json};
use super::Response;

pub const USAGE: &str = "usage: h-agent connector <command> [flags]

Connectors are operator-installed bundles under <dataDir>/connectors/<name>/
connector.json. A connector names an executable (resolved to an absolute path),
an optional skill name, a prompt hint and default arguments. Nothing executes
during catalog/list/check; `run` is the explicit execution path.

commands:
  catalog                    built-in connector templates
  list                       installed connectors (flags: --data-dir, --json)
  install <name>             install a built-in template or a custom --command
                             flags: --pinned-version, --skill-commit, --skill-digest, --trusted-host
  remove <name>              remove an installed connector (flags: --data-dir)
  check [name]               resolve the executable path, never execute it
  verify [name]              probe the CLI version and verify skill digest pins
  accounts                   list connector accounts and whether one is busy
  connect <id>               create/update an account: --connector <name> [--label <text>] [--auth-url <url>]
  disconnect <id>            remove a connector account
  run <name> [-- <args...>]  run the connector executable with deadline and cap
  run-account <id> [-- <args...>]
                             run through an account: one operation per account at a time

exit codes: 0 ok, 1 failure, 2 usage
";

const EXIT_OK: i32 = 0;
const EXIT_FAILURE: i32 = 1;
const EXIT_USAGE: i32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Connector {
    pub name: String,
    pub version: String,
    pub description: String,
    /// Executable name or path. Resolved on PATH when `run` or `check` runs.
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_args: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub skill: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    /// Exact CLI version this connector was verified against. When set, `run`
    /// and `verify` refuse a different version instead of guessing that a newer
    /// or older CLI still speaks the same flags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_version: Option<String>,
    /// Upstream skill pin: the commit the bundled SKILL.md came from.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub skill_commit: String,
    /// Expected SHA-256 of `<connector dir>/SKILL.md` (`sha256:<hex>` or `<hex>`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub skill_digest: String,
    /// Hosts an authorization link may point at. Empty falls back to the
    /// built-in list for known connectors; unknown connectors allow none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_hosts: Vec<String>,
}

fn template(name: &str, description: &str, command: &str, skill: &str, prompt: &str) -> Connector {
    Connector {
        name: name.into(),
        version: "1.0.0".into(),
        description: description.into(),
        command: command.into(),
        default_args: Vec::new(),
        skill: skill.into(),
        prompt: prompt.into(),
        pinned_version: None,
        skill_commit: String::new(),
        skill_digest: String::new(),
        trusted_hosts: Vec::new(),
    }
}

fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

pub fn templates() -> Vec<Connector> {
    vec![
        template(
            "feishu",
            "Feishu / Lark workspace connector through lark-cli",
            "lark-cli",
            "lark-cli",
            "Use the feishu connector (lark-cli) for Feishu documents, sheets and messages.",
        ),
        template(
            "dingtalk",
            "DingTalk connector through dws",
            "dws",
            "",
            "Use the dingtalk connector (dws) for DingTalk operations.",
        ),
        template(
            "github",
            "GitHub connector through the gh CLI",
            "gh",
            "",
            "Use the github connector (gh) for issues, pull requests and checks.",
        ),
        template(
            "gitlab",
            "GitLab connector through the glab CLI",
            "glab",
            "",
            "Use the gitlab connector (glab) for merge requests and pipelines.",
        ),
    ]
}

fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("connectors")
}

pub fn list(data_dir: &Path) -> Vec<Connector> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(root(data_dir)) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path().join("connector.json");
        let Some(value) = read_json(&path) else {
            continue;
        };
        if let Ok(connector) = serde_json::from_value::<Connector>(value) {
            if valid_name(&connector.name) {
                out.push(connector);
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn report(data_dir: &Path) -> Value {
    let rows: Vec<Value> = list(data_dir)
        .into_iter()
        .map(|connector| {
            let path = resolve_command(&connector.command);
            json!({
                "name": connector.name,
                "version": connector.version,
                "description": connector.description,
                "command": connector.command,
                "defaultArgs": connector.default_args,
                "skill": connector.skill,
                "prompt": connector.prompt,
                "available": path.is_some(),
                "path": path,
                "pinnedVersion": connector.pinned_version,
                "skillCommit": connector.skill_commit,
                "skillDigest": connector.skill_digest,
                "trustedHosts": trusted_hosts_for(&connector),
                "skillPin": skill_pin_status(data_dir, &connector),
            })
        })
        .collect();
    json!({ "connectors": rows, "templates": templates() })
}

pub fn handle_install(data_dir: &Path, body: &[u8]) -> Response {
    let payload = match parse_json_body(body) {
        Ok(value) => value,
        Err(message) => return Response::error(400, "bad_request", message),
    };
    let Some(name) = payload
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return Response::error(400, "bad_request", "connector install requires a name");
    };
    let command = payload.get("command").and_then(Value::as_str);
    let description = payload.get("description").and_then(Value::as_str);
    let force = payload
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pin = ConnectorPin {
        pinned_version: payload
            .get("pinnedVersion")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        skill_commit: payload
            .get("skillCommit")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        skill_digest: payload
            .get("skillDigest")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        trusted_hosts: payload
            .get("trustedHosts")
            .and_then(Value::as_array)
            .map(|hosts| {
                hosts
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            }),
    };
    match install_with_pin(data_dir, name, command, description, force, pin) {
        Ok(connector) => {
            let report = report(data_dir);
            let row = report["connectors"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["name"] == connector.name))
                .cloned()
                .unwrap_or_else(|| json!(connector));
            Response::json(201, &json!({ "connector": row }))
        }
        Err(message) if message.contains("already installed") => {
            Response::error(409, "conflict", message)
        }
        Err(message) if message.contains("connector name") => {
            Response::error(422, "unprocessable", message)
        }
        Err(message) => Response::error(422, "unprocessable", message),
    }
}

pub fn handle_remove(data_dir: &Path, name: &str) -> Response {
    match remove(data_dir, name) {
        Ok(()) => Response::json(200, &json!({ "removed": true, "name": name })),
        Err(message) if message.contains("not installed") => {
            Response::error(404, "not_found", message)
        }
        Err(message) => Response::error(422, "unprocessable", message),
    }
}

pub fn install(
    data_dir: &Path,
    name: &str,
    command_override: Option<&str>,
    description: Option<&str>,
    force: bool,
) -> Result<Connector, String> {
    if !valid_name(name) {
        return Err(format!(
            "connector name {name:?} is not ^[a-z0-9][a-z0-9._-]{{0,63}}$"
        ));
    }
    let directory = root(data_dir).join(name);
    let manifest_path = directory.join("connector.json");
    if manifest_path.exists() && !force {
        return Err(format!(
            "connector {name:?} is already installed; pass --force to replace it"
        ));
    }
    let mut connector = templates()
        .into_iter()
        .find(|item| item.name == name)
        .unwrap_or_else(|| {
            let mut connector = template(
                name,
                description.unwrap_or("Custom connector"),
                command_override.unwrap_or(name),
                "",
                "",
            );
            connector.default_args = Vec::new();
            connector
        });
    if let Some(command) = command_override {
        if command.trim().is_empty() {
            return Err("--command must not be empty".into());
        }
        connector.command = command.trim().to_string();
    }
    if let Some(description) = description {
        connector.description = description.trim().to_string();
    }
    fs::create_dir_all(&directory)
        .map_err(|err| format!("create {}: {err}", directory.display()))?;
    let value =
        serde_json::to_value(&connector).map_err(|err| format!("encode connector: {err}"))?;
    write_json(&manifest_path, &value)?;
    Ok(connector)
}

pub fn remove(data_dir: &Path, name: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err(format!("invalid connector name {name:?}"));
    }
    let directory = root(data_dir).join(name);
    if !directory.is_dir() {
        return Err(format!("connector {name:?} is not installed"));
    }
    fs::remove_dir_all(&directory).map_err(|err| format!("remove {}: {err}", directory.display()))
}

/// Connector operation with a deadline: one account may have at most one
/// operation in flight. The lease is process-local and released by Drop, so a
/// panicked command cannot leave an account permanently locked until restart.
#[derive(Debug)]
struct AccountLease {
    id: String,
}

impl Drop for AccountLease {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE_ACCOUNTS.lock() {
            active.remove(&self.id);
        }
    }
}

static ACTIVE_ACCOUNTS: LazyLock<Mutex<BTreeMap<String, u64>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn acquire_account(id: &str) -> Result<AccountLease, String> {
    let mut active = match ACTIVE_ACCOUNTS.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if active.contains_key(id) {
        return Err(format!(
            "ACCOUNT_BUSY: account {id} already has an operation in flight; wait for it to finish"
        ));
    }
    active.insert(id.to_string(), now_unix_ms());
    Ok(AccountLease { id: id.to_string() })
}

fn account_busy(id: &str) -> bool {
    ACTIVE_ACCOUNTS
        .lock()
        .map(|guard| guard.contains_key(id))
        .unwrap_or(false)
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn valid_account_id(id: &str) -> bool {
    valid_name(id)
}

/// A per-connector account: a label, the connector it belongs to, an optional
/// pre-authorized sign-in link and the last observed state. Authentication
/// itself stays with the third-party CLI; this record only keeps the account
/// lifecycle (connect, verify, one-at-a-time runs, disconnect) auditable.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorAccount {
    pub id: String,
    pub connector: String,
    #[serde(default)]
    pub label: String,
    /// Set only after the link's host matched the connector's trusted hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_url: Option<String>,
    /// `configured` (no link stored) or `linked` (a trusted link was stored).
    #[serde(default = "default_account_status")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_exit_code: Option<i32>,
}

fn default_account_status() -> String {
    "configured".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct AccountsFile {
    #[serde(default)]
    accounts: Vec<ConnectorAccount>,
}

fn accounts_path(data_dir: &Path) -> PathBuf {
    root(data_dir).join("accounts.json")
}

fn read_accounts(data_dir: &Path) -> AccountsFile {
    read_json(&accounts_path(data_dir))
        .and_then(|value| serde_json::from_value::<AccountsFile>(value).ok())
        .unwrap_or_default()
}

fn write_accounts(data_dir: &Path, file: &AccountsFile) -> Result<(), String> {
    let value = serde_json::to_value(file).map_err(|err| format!("encode accounts: {err}"))?;
    write_json(&accounts_path(data_dir), &value)
}

fn trusted_hosts_for(connector: &Connector) -> Vec<String> {
    if !connector.trusted_hosts.is_empty() {
        return connector
            .trusted_hosts
            .iter()
            .map(|host| host.trim().to_ascii_lowercase())
            .filter(|host| !host.is_empty())
            .collect();
    }
    match connector.name.as_str() {
        "feishu" => vec![
            "open.feishu.cn".into(),
            "accounts.feishu.cn".into(),
            "open.larksuite.com".into(),
            "accounts.larksuite.com".into(),
        ],
        "dingtalk" => vec![
            "login.dingtalk.com".into(),
            "open.dingtalk.com".into(),
            "api.dingtalk.com".into(),
        ],
        "github" => vec!["github.com".into(), "*.github.com".into()],
        "gitlab" => vec!["gitlab.com".into(), "*.gitlab.com".into()],
        _ => Vec::new(),
    }
}

/// Parse `https://host[:port]/...` without a URL dependency. Anything else
/// (plain http, credentials in the authority, missing host) is refused.
fn https_host(url: &str) -> Result<String, String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "UNTRUSTED_HOST: authorization link must use https://".to_string())?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("UNTRUSTED_HOST: authorization link has no valid host".into());
    }
    let host = if let Some(ipv6) = authority.strip_prefix('[') {
        ipv6.split(']').next().unwrap_or("").to_string()
    } else {
        authority.split(':').next().unwrap_or("").to_string()
    };
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return Err("UNTRUSTED_HOST: authorization link has no valid host".into());
    }
    Ok(host)
}

fn host_trusted(host: &str, trusted: &[String]) -> bool {
    trusted.iter().any(|pattern| {
        if let Some(suffix) = pattern.strip_prefix("*.") {
            host.len() > suffix.len() + 1
                && host.ends_with(suffix)
                && host.as_bytes()[host.len() - suffix.len() - 1] == b'.'
        } else {
            host == pattern
        }
    })
}

pub fn validate_auth_url(connector: &Connector, url: &str) -> Result<String, String> {
    let host = https_host(url.trim())?;
    let trusted = trusted_hosts_for(connector);
    if trusted.is_empty() {
        return Err(format!(
            "UNTRUSTED_HOST: connector {:?} has no trusted hosts; set trustedHosts in its manifest before storing an authorization link",
            connector.name
        ));
    }
    if !host_trusted(&host, &trusted) {
        return Err(format!(
            "UNTRUSTED_HOST: {host} is not trusted for connector {:?} (trusted: {})",
            connector.name,
            trusted.join(", ")
        ));
    }
    Ok(host)
}

fn first_semver_token(text: &str) -> Option<String> {
    for raw in text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')')) {
        let token = raw.trim().trim_start_matches(['v', 'V']);
        let core = token
            .split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .next()
            .unwrap_or("");
        let core = core.trim_matches('.');
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() >= 2
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.chars().all(|ch| ch.is_ascii_digit()))
        {
            return Some(core.to_string());
        }
    }
    None
}

fn normalize_pinned_version(value: &str) -> Result<String, String> {
    let trimmed = value.trim().trim_start_matches(['v', 'V']);
    let ok = !trimmed.is_empty()
        && trimmed.len() <= 32
        && trimmed
            .split('.')
            .all(|part| !part.is_empty() && part.chars().all(|ch| ch.is_ascii_digit()));
    if !ok {
        return Err(format!(
            "pinned version {value:?} is not numeric dotted form such as 1.2.3"
        ));
    }
    Ok(trimmed.to_string())
}

fn normalize_digest(value: &str) -> Result<String, String> {
    let trimmed = value.trim().to_ascii_lowercase();
    let hex = trimmed.strip_prefix("sha256:").unwrap_or(&trimmed);
    if hex.len() != 64 || !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(format!(
            "skill digest {value:?} must be sha256 followed by 64 hex characters"
        ));
    }
    Ok(format!("sha256:{hex}"))
}

fn normalize_commit(value: &str) -> Result<String, String> {
    let trimmed = value.trim().to_ascii_lowercase();
    if trimmed.len() < 7 || trimmed.len() > 40 || !trimmed.chars().all(|ch| ch.is_ascii_hexdigit())
    {
        return Err(format!(
            "skill commit {value:?} must be 7 to 40 hex characters"
        ));
    }
    Ok(trimmed)
}

/// Optional pins supplied at install time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectorPin {
    pub pinned_version: Option<String>,
    pub skill_commit: Option<String>,
    pub skill_digest: Option<String>,
    pub trusted_hosts: Option<Vec<String>>,
}

impl ConnectorPin {
    fn apply(self, connector: &mut Connector) -> Result<(), String> {
        if let Some(version) = self.pinned_version {
            connector.pinned_version = Some(normalize_pinned_version(&version)?);
        }
        if let Some(commit) = self.skill_commit {
            connector.skill_commit = normalize_commit(&commit)?;
        }
        if let Some(digest) = self.skill_digest {
            connector.skill_digest = normalize_digest(&digest)?;
        }
        if let Some(hosts) = self.trusted_hosts {
            let mut cleaned = Vec::new();
            for host in hosts {
                let host = host.trim().to_ascii_lowercase();
                if host.is_empty() {
                    continue;
                }
                if !host.chars().all(|ch| {
                    ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '-' | '*')
                }) {
                    return Err(format!("trusted host {host:?} is not a plain hostname"));
                }
                if !cleaned.contains(&host) {
                    cleaned.push(host);
                }
            }
            connector.trusted_hosts = cleaned;
        }
        Ok(())
    }
}

/// Probe the resolved CLI's reported version. This executes the CLI with
/// `--version` under a short deadline; read-only reports never call it.
pub fn probe_cli_version(command: &str) -> Result<String, String> {
    let program = resolve_command(command)
        .ok_or_else(|| format!("connector command {command:?} was not found on PATH"))?;
    let run = h_agent_exec::Command::new(program)
        .args(vec!["--version".to_string()])
        .timeout(Duration::from_secs(5))
        .max_output_bytes(64 * 1024);
    let result = h_agent_exec::Pipe
        .run(run)
        .map_err(|err| format!("probe version: {}", err.message()))?;
    if result.exit_code != 0 {
        return Err(format!(
            "VERSION_PROBE_FAILED: {} --version exited with {}",
            command, result.exit_code
        ));
    }
    let mut text = String::from_utf8_lossy(&result.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&result.stderr));
    first_semver_token(&text).ok_or_else(|| {
        format!("VERSION_PROBE_FAILED: could not read a version from `{command} --version`")
    })
}

/// Enforce the manifest's pinned CLI version. Unpinned connectors pass through.
pub fn verify_pinned_version(connector: &Connector) -> Result<Option<String>, String> {
    let Some(pinned) = connector.pinned_version.as_deref() else {
        return Ok(None);
    };
    let actual = probe_cli_version(&connector.command)?;
    if actual != pinned {
        return Err(format!(
            "VERSION_MISMATCH: connector {:?} pins {} {} but the resolved command reports {}; install that exact version or update the pin",
            connector.name, connector.command, pinned, actual
        ));
    }
    Ok(Some(actual))
}

fn skill_file(data_dir: &Path, connector: &Connector) -> PathBuf {
    root(data_dir).join(&connector.name).join("SKILL.md")
}

/// Verify the bundled upstream skill pin: missing file, digest mismatch,
/// verified, or unpinned. Reading only.
pub fn skill_pin_status(data_dir: &Path, connector: &Connector) -> Value {
    if connector.skill_commit.is_empty() && connector.skill_digest.is_empty() {
        return json!({"state": "unpinned"});
    }
    let commit_valid = connector.skill_commit.is_empty()
        || (connector.skill_commit.len() >= 7
            && connector.skill_commit.len() <= 40
            && connector
                .skill_commit
                .chars()
                .all(|ch| ch.is_ascii_hexdigit()));
    let digest_valid =
        connector.skill_digest.is_empty() || normalize_digest(&connector.skill_digest).is_ok();
    if !commit_valid || !digest_valid {
        return json!({"state": "invalid", "commit": connector.skill_commit, "digest": connector.skill_digest});
    }
    let path = skill_file(data_dir, connector);
    let Ok(bytes) = fs::read(&path) else {
        return json!({
            "state": "missing",
            "commit": connector.skill_commit,
            "digest": connector.skill_digest,
            "path": path.to_string_lossy(),
        });
    };
    let actual = format!("sha256:{}", h_agent_core::sha256_hex(&bytes));
    let expected = if connector.skill_digest.is_empty() {
        String::new()
    } else {
        normalize_digest(&connector.skill_digest).unwrap_or_default()
    };
    let state = if expected.is_empty() || actual == expected {
        "verified"
    } else {
        "mismatch"
    };
    json!({
        "state": state,
        "commit": connector.skill_commit,
        "digest": expected,
        "actualDigest": actual,
        "path": path.to_string_lossy(),
    })
}

/// Verify CLI version and skill pin for one connector (or all installed).
pub fn verify_report(data_dir: &Path, name: Option<&str>) -> Result<Value, String> {
    let connectors: Vec<Connector> = match name {
        Some(name) => vec![list(data_dir)
            .into_iter()
            .find(|item| item.name == name)
            .ok_or_else(|| format!("NOT_FOUND: connector {name:?} is not installed"))?],
        None => list(data_dir),
    };
    let mut rows = Vec::new();
    let mut all_ok = true;
    for connector in connectors {
        let skill = skill_pin_status(data_dir, &connector);
        let skill_ok = matches!(skill["state"].as_str(), Some("verified") | Some("unpinned"));
        let (version_ok, actual_version, version_error) = match verify_pinned_version(&connector) {
            Ok(actual) => (true, actual, None),
            Err(error) => (false, None, Some(error)),
        };
        if !version_ok || !skill_ok {
            all_ok = false;
        }
        rows.push(json!({
            "name": connector.name,
            "command": connector.command,
            "pinnedVersion": connector.pinned_version,
            "actualVersion": actual_version,
            "versionOk": version_ok,
            "versionError": version_error,
            "skillPin": skill,
            "ok": version_ok && skill_ok,
        }));
    }
    Ok(json!({"checks": rows, "ok": all_ok}))
}

pub fn accounts_report(data_dir: &Path) -> Value {
    let connectors = list(data_dir);
    let file = read_accounts(data_dir);
    let rows: Vec<Value> = file
        .accounts
        .iter()
        .map(|account| {
            let connector = connectors
                .iter()
                .find(|item| item.name == account.connector);
            json!({
                "id": account.id,
                "connector": account.connector,
                "label": account.label,
                "authUrl": account.auth_url,
                "status": account.status,
                "lastError": account.last_error,
                "createdAt": account.created_at,
                "updatedAt": account.updated_at,
                "lastRunAt": account.last_run_at,
                "lastExitCode": account.last_exit_code,
                "busy": account_busy(&account.id),
                "installed": connector.is_some(),
                "trustedHosts": connector.map(trusted_hosts_for).unwrap_or_default(),
            })
        })
        .collect();
    json!({"accounts": rows})
}

fn connect_account(
    data_dir: &Path,
    id: &str,
    connector_name: &str,
    label: &str,
    auth_url: Option<&str>,
) -> Result<ConnectorAccount, String> {
    if !valid_account_id(id) {
        return Err(format!(
            "account id {id:?} is not ^[a-z0-9][a-z0-9._-]{{0,63}}$"
        ));
    }
    let connector = list(data_dir)
        .into_iter()
        .find(|item| item.name == connector_name)
        .ok_or_else(|| format!("NOT_FOUND: connector {connector_name:?} is not installed"))?;
    let cleaned_url = match auth_url.map(str::trim).filter(|url| !url.is_empty()) {
        Some(url) => {
            validate_auth_url(&connector, url)?;
            Some(url.to_string())
        }
        None => None,
    };
    // Verify the exact CLI version before recording the account as usable.
    verify_pinned_version(&connector)?;
    let mut file = read_accounts(data_dir);
    let now = now_unix_ms();
    let account = if let Some(existing) = file.accounts.iter_mut().find(|item| item.id == id) {
        if existing.connector != connector_name {
            return Err(format!(
                "account {id:?} already belongs to connector {:?}; disconnect it first",
                existing.connector
            ));
        }
        existing.label = label.to_string();
        if cleaned_url.is_some() {
            existing.auth_url = cleaned_url;
        }
        existing.status = if existing.auth_url.is_some() {
            "linked".into()
        } else {
            "configured".into()
        };
        existing.last_error = None;
        existing.updated_at = now;
        existing.clone()
    } else {
        let account = ConnectorAccount {
            id: id.to_string(),
            connector: connector_name.to_string(),
            label: label.to_string(),
            status: if cleaned_url.is_some() {
                "linked".into()
            } else {
                "configured".into()
            },
            auth_url: cleaned_url,
            last_error: None,
            created_at: now,
            updated_at: now,
            last_run_at: None,
            last_exit_code: None,
        };
        file.accounts.push(account.clone());
        account
    };
    file.accounts.sort_by(|a, b| a.id.cmp(&b.id));
    write_accounts(data_dir, &file)?;
    Ok(account)
}

fn disconnect_account(data_dir: &Path, id: &str) -> Result<(), String> {
    if !valid_account_id(id) {
        return Err(format!("invalid account id {id:?}"));
    }
    let _lease = acquire_account(id).map_err(|_| {
        format!("ACCOUNT_BUSY: account {id} has an operation in flight; wait before disconnecting")
    })?;
    let mut file = read_accounts(data_dir);
    let before = file.accounts.len();
    file.accounts.retain(|account| account.id != id);
    if file.accounts.len() == before {
        return Err(format!("NOT_FOUND: account {id:?} does not exist"));
    }
    write_accounts(data_dir, &file)
}

fn run_account(
    data_dir: &Path,
    id: &str,
    extra: &[String],
) -> Result<h_agent_exec::Result, String> {
    let account = read_accounts(data_dir)
        .accounts
        .into_iter()
        .find(|account| account.id == id)
        .ok_or_else(|| format!("NOT_FOUND: account {id:?} does not exist"))?;
    let connector = list(data_dir)
        .into_iter()
        .find(|item| item.name == account.connector)
        .ok_or_else(|| {
            format!(
                "NOT_FOUND: connector {:?} is not installed",
                account.connector
            )
        })?;
    let _lease = acquire_account(id)?;
    let program = resolve_command(&connector.command).ok_or_else(|| {
        format!(
            "connector command {:?} was not found on PATH",
            connector.command
        )
    })?;
    let version_result = verify_pinned_version(&connector);
    if let Err(error) = version_result {
        let mut file = read_accounts(data_dir);
        if let Some(row) = file.accounts.iter_mut().find(|row| row.id == id) {
            row.last_error = Some(error.clone());
            row.updated_at = now_unix_ms();
            let _ = write_accounts(data_dir, &file);
        }
        return Err(error);
    }
    let account_home = root(data_dir)
        .join(&connector.name)
        .join("accounts")
        .join(id);
    fs::create_dir_all(&account_home)
        .map_err(|err| format!("create {}: {err}", account_home.display()))?;
    let mut args = connector.default_args;
    args.extend(extra.iter().cloned());
    // The CLI is injected as an absolute executable path, and the account
    // identity is passed through the environment rather than in argv so it
    // cannot be mistaken for model-supplied connector arguments.
    let command = h_agent_exec::Command::new(program)
        .args(args)
        .env(vec![
            format!("H_AGENT_CONNECTOR={}", connector.name),
            format!("H_AGENT_ACCOUNT_ID={id}"),
            format!(
                "H_AGENT_CONNECTOR_HOME={}",
                root(data_dir).join(&connector.name).display()
            ),
            format!("H_AGENT_ACCOUNT_HOME={}", account_home.display()),
        ])
        .timeout(Duration::from_secs(60))
        .max_output_bytes(1 << 20);
    let result = h_agent_exec::Pipe
        .run(command)
        .map_err(|err| format!("run account {id}: {}", err.message()))?;
    let mut file = read_accounts(data_dir);
    if let Some(row) = file.accounts.iter_mut().find(|row| row.id == id) {
        row.last_run_at = Some(now_unix_ms());
        row.last_exit_code = Some(result.exit_code);
        row.last_error = if result.exit_code == 0 {
            None
        } else {
            Some(format!("last command exited with {}", result.exit_code))
        };
        row.updated_at = now_unix_ms();
        let _ = write_accounts(data_dir, &file);
    }
    Ok(result)
}

pub fn handle_account_connect(data_dir: &Path, body: &[u8]) -> Response {
    let payload = match parse_json_body(body) {
        Ok(value) => value,
        Err(message) => return Response::error(400, "bad_request", message),
    };
    let Some(id) = payload.get("id").and_then(Value::as_str).map(str::trim) else {
        return Response::error(400, "bad_request", "account connect requires an id");
    };
    let Some(connector) = payload
        .get("connector")
        .and_then(Value::as_str)
        .map(str::trim)
    else {
        return Response::error(400, "bad_request", "account connect requires a connector");
    };
    let label = payload.get("label").and_then(Value::as_str).unwrap_or("");
    let auth_url = payload.get("authUrl").and_then(Value::as_str);
    match connect_account(data_dir, id, connector, label, auth_url) {
        Ok(account) => Response::json(201, &json!({ "account": account })),
        Err(message) if message.starts_with("NOT_FOUND:") => {
            Response::error(404, "not_found", message)
        }
        Err(message) if message.starts_with("UNTRUSTED_HOST:") => {
            Response::error(422, "untrusted_host", message)
        }
        Err(message) if message.starts_with("VERSION_MISMATCH:") => {
            Response::error(409, "version_mismatch", message)
        }
        Err(message) => Response::error(422, "unprocessable", message),
    }
}

pub fn handle_account_disconnect(data_dir: &Path, id: &str) -> Response {
    match disconnect_account(data_dir, id) {
        Ok(()) => Response::json(200, &json!({ "disconnected": true, "id": id })),
        Err(message) if message.starts_with("NOT_FOUND:") => {
            Response::error(404, "not_found", message)
        }
        Err(message) if message.starts_with("ACCOUNT_BUSY:") => {
            Response::error(409, "account_busy", message)
        }
        Err(message) => Response::error(422, "unprocessable", message),
    }
}

pub fn install_with_pin(
    data_dir: &Path,
    name: &str,
    command_override: Option<&str>,
    description: Option<&str>,
    force: bool,
    pin: ConnectorPin,
) -> Result<Connector, String> {
    if let Some(version) = &pin.pinned_version {
        normalize_pinned_version(version)?;
    }
    if let Some(commit) = &pin.skill_commit {
        normalize_commit(commit)?;
    }
    if let Some(digest) = &pin.skill_digest {
        normalize_digest(digest)?;
    }
    let mut connector = install(data_dir, name, command_override, description, force)?;
    pin.apply(&mut connector)?;
    let directory = root(data_dir).join(name);
    let value =
        serde_json::to_value(&connector).map_err(|err| format!("encode connector: {err}"))?;
    write_json(&directory.join("connector.json"), &value)?;
    Ok(connector)
}

/// Resolve an executable to an absolute path without running it. On Windows
/// PATHEXT suffixes are tried; elsewhere the literal name is enough.
pub fn resolve_command(command: &str) -> Option<String> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    let direct = Path::new(command);
    if direct.is_file() {
        return fs::canonicalize(direct).ok().map(|path| {
            path.to_string_lossy()
                .trim_start_matches("\\\\?\\")
                .to_string()
        });
    }
    let mut extensions: Vec<String> = vec![String::new()];
    if cfg!(windows) {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        for ext in pathext.split(';').filter(|ext| !ext.trim().is_empty()) {
            let ext = ext.trim().to_ascii_lowercase();
            if !extensions.contains(&ext) {
                extensions.push(ext);
            }
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for extension in &extensions {
            let candidate = dir.join(format!("{command}{extension}"));
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().to_string());
            }
        }
    }
    None
}

/// Run a connector with a bounded deadline. The executable is resolved first;
/// the caller's extra arguments are appended after the manifest's defaults.
pub fn run_connector(
    data_dir: &Path,
    name: &str,
    extra: &[String],
) -> Result<h_agent_exec::Result, String> {
    let connector = list(data_dir)
        .into_iter()
        .find(|item| item.name == name)
        .ok_or_else(|| format!("connector {name:?} is not installed"))?;
    let program = resolve_command(&connector.command).ok_or_else(|| {
        format!(
            "connector command {:?} was not found on PATH",
            connector.command
        )
    })?;
    verify_pinned_version(&connector)?;
    let mut args = connector.default_args;
    args.extend(extra.iter().cloned());
    let command = h_agent_exec::Command::new(program)
        .args(args)
        .timeout(Duration::from_secs(60))
        .max_output_bytes(1 << 20);
    h_agent_exec::Pipe
        .run(command)
        .map_err(|err| format!("run connector: {}", err.message()))
}

pub fn run_cli(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let Some(command) = args.first().map(String::as_str) else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return EXIT_USAGE;
    };
    let mut data_dir: Option<PathBuf> = None;
    let mut json = false;
    let mut force = false;
    let mut command_override: Option<String> = None;
    let mut description: Option<String> = None;
    let mut pinned_version: Option<String> = None;
    let mut skill_commit: Option<String> = None;
    let mut skill_digest: Option<String> = None;
    let mut trusted_hosts: Vec<String> = Vec::new();
    let mut connector_name: Option<String> = None;
    let mut label: Option<String> = None;
    let mut auth_url: Option<String> = None;
    let mut words: Vec<String> = Vec::new();
    let mut after_terminator: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            after_terminator.extend(args[i + 1..].iter().cloned());
            break;
        }
        if let Some(value) = arg.strip_prefix("--data-dir=") {
            data_dir = Some(PathBuf::from(value));
        } else if arg == "--data-dir" {
            i += 1;
            let Some(value) = args.get(i) else {
                let _ = writeln!(stderr, "connector: --data-dir needs a value");
                return EXIT_USAGE;
            };
            data_dir = Some(PathBuf::from(value));
        } else if arg == "--json" {
            json = true;
        } else if arg == "--force" {
            force = true;
        } else if let Some(value) = arg.strip_prefix("--command=") {
            command_override = Some(value.to_string());
        } else if arg == "--command" {
            i += 1;
            let Some(value) = args.get(i) else {
                let _ = writeln!(stderr, "connector: --command needs a value");
                return EXIT_USAGE;
            };
            command_override = Some(value.clone());
        } else if let Some(value) = arg.strip_prefix("--description=") {
            description = Some(value.to_string());
        } else if arg == "--description" {
            i += 1;
            let Some(value) = args.get(i) else {
                let _ = writeln!(stderr, "connector: --description needs a value");
                return EXIT_USAGE;
            };
            description = Some(value.clone());
        } else if let Some(value) = arg.strip_prefix("--pinned-version=") {
            pinned_version = Some(value.to_string());
        } else if arg == "--pinned-version" {
            i += 1;
            let Some(value) = args.get(i) else {
                let _ = writeln!(stderr, "connector: --pinned-version needs a value");
                return EXIT_USAGE;
            };
            pinned_version = Some(value.clone());
        } else if let Some(value) = arg.strip_prefix("--skill-commit=") {
            skill_commit = Some(value.to_string());
        } else if arg == "--skill-commit" {
            i += 1;
            let Some(value) = args.get(i) else {
                let _ = writeln!(stderr, "connector: --skill-commit needs a value");
                return EXIT_USAGE;
            };
            skill_commit = Some(value.clone());
        } else if let Some(value) = arg.strip_prefix("--skill-digest=") {
            skill_digest = Some(value.to_string());
        } else if arg == "--skill-digest" {
            i += 1;
            let Some(value) = args.get(i) else {
                let _ = writeln!(stderr, "connector: --skill-digest needs a value");
                return EXIT_USAGE;
            };
            skill_digest = Some(value.clone());
        } else if let Some(value) = arg.strip_prefix("--trusted-host=") {
            trusted_hosts.push(value.to_string());
        } else if arg == "--trusted-host" {
            i += 1;
            let Some(value) = args.get(i) else {
                let _ = writeln!(stderr, "connector: --trusted-host needs a value");
                return EXIT_USAGE;
            };
            trusted_hosts.push(value.clone());
        } else if let Some(value) = arg.strip_prefix("--connector=") {
            connector_name = Some(value.to_string());
        } else if arg == "--connector" {
            i += 1;
            let Some(value) = args.get(i) else {
                let _ = writeln!(stderr, "connector: --connector needs a value");
                return EXIT_USAGE;
            };
            connector_name = Some(value.clone());
        } else if let Some(value) = arg.strip_prefix("--label=") {
            label = Some(value.to_string());
        } else if arg == "--label" {
            i += 1;
            let Some(value) = args.get(i) else {
                let _ = writeln!(stderr, "connector: --label needs a value");
                return EXIT_USAGE;
            };
            label = Some(value.clone());
        } else if let Some(value) = arg.strip_prefix("--auth-url=") {
            auth_url = Some(value.to_string());
        } else if arg == "--auth-url" {
            i += 1;
            let Some(value) = args.get(i) else {
                let _ = writeln!(stderr, "connector: --auth-url needs a value");
                return EXIT_USAGE;
            };
            auth_url = Some(value.clone());
        } else if arg.starts_with("--") {
            let _ = writeln!(stderr, "connector: unknown flag {arg}");
            return EXIT_USAGE;
        } else {
            words.push(arg.clone());
        }
        i += 1;
    }
    let dir = match data_dir.or_else(|| crate::default_data_dir().ok()) {
        Some(dir) => dir,
        None => {
            let _ = writeln!(
                stderr,
                "connector: no data directory resolved; pass --data-dir"
            );
            return EXIT_FAILURE;
        }
    };
    match command {
        "catalog" => {
            let templates = templates();
            if json {
                let _ = writeln!(stdout, "{}", json!({ "templates": templates }));
            } else {
                for template in templates {
                    let _ = writeln!(
                        stdout,
                        "{}\t{}\t{}",
                        template.name, template.command, template.description
                    );
                }
            }
            EXIT_OK
        }
        "list" => {
            let report = report(&dir);
            if json {
                let _ = writeln!(stdout, "{report}");
            } else {
                let rows = report["connectors"].as_array().cloned().unwrap_or_default();
                if rows.is_empty() {
                    let _ = writeln!(
                        stdout,
                        "no connectors installed under {}",
                        root(&dir).display()
                    );
                }
                for row in rows {
                    let name = row["name"].as_str().unwrap_or("");
                    let command = row["command"].as_str().unwrap_or("");
                    let available = row["available"].as_bool().unwrap_or(false);
                    let path = row["path"].as_str().unwrap_or("-");
                    let _ = writeln!(
                        stdout,
                        "{name}\t{command}\t{}\t{path}",
                        if available { "available" } else { "missing" }
                    );
                }
            }
            EXIT_OK
        }
        "install" => {
            let Some(name) = words.first() else {
                let _ = writeln!(stderr, "connector install: name is required");
                return EXIT_USAGE;
            };
            let pin = ConnectorPin {
                pinned_version,
                skill_commit,
                skill_digest,
                trusted_hosts: if trusted_hosts.is_empty() {
                    None
                } else {
                    Some(trusted_hosts)
                },
            };
            match install_with_pin(
                &dir,
                name,
                command_override.as_deref(),
                description.as_deref(),
                force,
                pin,
            ) {
                Ok(connector) => {
                    if json {
                        let _ = writeln!(stdout, "{}", json!({ "connector": connector }));
                    } else {
                        let _ = writeln!(
                            stdout,
                            "installed connector {} -> {}",
                            connector.name,
                            root(&dir).join(&connector.name).display()
                        );
                    }
                    EXIT_OK
                }
                Err(message) => {
                    let _ = writeln!(stderr, "connector install: {message}");
                    EXIT_FAILURE
                }
            }
        }
        "remove" => {
            let Some(name) = words.first() else {
                let _ = writeln!(stderr, "connector remove: name is required");
                return EXIT_USAGE;
            };
            match remove(&dir, name) {
                Ok(()) => {
                    let _ = writeln!(stdout, "removed connector {name}");
                    EXIT_OK
                }
                Err(message) => {
                    let _ = writeln!(stderr, "connector remove: {message}");
                    EXIT_FAILURE
                }
            }
        }
        "check" => {
            let rows: Vec<Connector> = match words.first() {
                Some(name) => match list(&dir).into_iter().find(|item| &item.name == name) {
                    Some(connector) => vec![connector],
                    None => {
                        let _ = writeln!(stderr, "connector check: {name:?} is not installed");
                        return EXIT_FAILURE;
                    }
                },
                None => list(&dir),
            };
            let reports: Vec<Value> = rows
                .into_iter()
                .map(|connector| {
                    let path = resolve_command(&connector.command);
                    json!({
                        "name": connector.name,
                        "command": connector.command,
                        "available": path.is_some(),
                        "path": path,
                    })
                })
                .collect();
            if json {
                let _ = writeln!(stdout, "{}", json!({ "checks": reports }));
            } else {
                for row in &reports {
                    let _ = writeln!(
                        stdout,
                        "{}\t{}\t{}",
                        row["name"].as_str().unwrap_or(""),
                        if row["available"].as_bool().unwrap_or(false) {
                            "ok"
                        } else {
                            "missing"
                        },
                        row["path"].as_str().unwrap_or("-")
                    );
                }
            }
            if reports
                .iter()
                .all(|row| row["available"].as_bool().unwrap_or(false))
            {
                EXIT_OK
            } else {
                EXIT_FAILURE
            }
        }
        "verify" => match verify_report(&dir, words.first().map(String::as_str)) {
            Ok(report) => {
                let ok = report["ok"].as_bool().unwrap_or(false);
                if json {
                    let _ = writeln!(stdout, "{report}");
                } else {
                    for row in report["checks"].as_array().cloned().unwrap_or_default() {
                        let _ = writeln!(
                            stdout,
                            "{}\t{}\t{}\t{}",
                            row["name"].as_str().unwrap_or(""),
                            if row["ok"].as_bool().unwrap_or(false) {
                                "ok"
                            } else {
                                "failed"
                            },
                            row["pinnedVersion"].as_str().unwrap_or("-"),
                            row["actualVersion"].as_str().unwrap_or("-"),
                        );
                        if let Some(error) = row["versionError"].as_str() {
                            let _ = writeln!(stderr, "connector verify: {error}");
                        }
                        if !matches!(
                            row["skillPin"]["state"].as_str(),
                            Some("verified") | Some("unpinned")
                        ) {
                            let _ = writeln!(
                                stderr,
                                "connector verify: {} skill pin is {}",
                                row["name"].as_str().unwrap_or(""),
                                row["skillPin"]["state"].as_str().unwrap_or("invalid")
                            );
                        }
                    }
                }
                if ok {
                    EXIT_OK
                } else {
                    EXIT_FAILURE
                }
            }
            Err(message) => {
                let _ = writeln!(stderr, "connector verify: {message}");
                EXIT_FAILURE
            }
        },
        "accounts" => {
            let report = accounts_report(&dir);
            if json {
                let _ = writeln!(stdout, "{report}");
            } else {
                for row in report["accounts"].as_array().cloned().unwrap_or_default() {
                    let _ = writeln!(
                        stdout,
                        "{}\t{}\t{}\t{}",
                        row["id"].as_str().unwrap_or(""),
                        row["connector"].as_str().unwrap_or(""),
                        row["status"].as_str().unwrap_or(""),
                        if row["busy"].as_bool().unwrap_or(false) {
                            "busy"
                        } else {
                            "idle"
                        },
                    );
                }
            }
            EXIT_OK
        }
        "connect" => {
            let Some(id) = words.first() else {
                let _ = writeln!(stderr, "connector connect: account id is required");
                return EXIT_USAGE;
            };
            let Some(connector) = connector_name.as_deref() else {
                let _ = writeln!(stderr, "connector connect: --connector <name> is required");
                return EXIT_USAGE;
            };
            match connect_account(
                &dir,
                id,
                connector,
                label.as_deref().unwrap_or(""),
                auth_url.as_deref(),
            ) {
                Ok(account) => {
                    if json {
                        let _ = writeln!(stdout, "{}", json!({ "account": account }));
                    } else {
                        let _ = writeln!(
                            stdout,
                            "account {} ({}) {}",
                            account.id, account.connector, account.status
                        );
                    }
                    EXIT_OK
                }
                Err(message) => {
                    let _ = writeln!(stderr, "connector connect: {message}");
                    EXIT_FAILURE
                }
            }
        }
        "disconnect" => {
            let Some(id) = words.first() else {
                let _ = writeln!(stderr, "connector disconnect: account id is required");
                return EXIT_USAGE;
            };
            match disconnect_account(&dir, id) {
                Ok(()) => {
                    let _ = writeln!(stdout, "disconnected account {id}");
                    EXIT_OK
                }
                Err(message) => {
                    let _ = writeln!(stderr, "connector disconnect: {message}");
                    EXIT_FAILURE
                }
            }
        }
        "run-account" => {
            let Some(id) = words.first() else {
                let _ = writeln!(stderr, "connector run-account: account id is required");
                return EXIT_USAGE;
            };
            let mut extra: Vec<String> = words.iter().skip(1).cloned().collect();
            extra.extend(after_terminator);
            match run_account(&dir, id, &extra) {
                Ok(result) => {
                    let _ = stdout.write_all(&result.stdout);
                    let _ = stderr.write_all(&result.stderr);
                    if result.exit_code == 0 {
                        EXIT_OK
                    } else {
                        EXIT_FAILURE
                    }
                }
                Err(message) => {
                    let _ = writeln!(stderr, "connector run-account: {message}");
                    EXIT_FAILURE
                }
            }
        }
        "run" => {
            let Some(name) = words.first() else {
                let _ = writeln!(stderr, "connector run: name is required");
                return EXIT_USAGE;
            };
            let mut extra: Vec<String> = words.iter().skip(1).cloned().collect();
            extra.extend(after_terminator);
            match run_connector(&dir, name, &extra) {
                Ok(result) => {
                    let _ = stdout.write_all(&result.stdout);
                    let _ = stderr.write_all(&result.stderr);
                    if result.exit_code == 0 {
                        EXIT_OK
                    } else {
                        EXIT_FAILURE
                    }
                }
                Err(message) => {
                    let _ = writeln!(stderr, "connector run: {message}");
                    EXIT_FAILURE
                }
            }
        }
        other => {
            let _ = writeln!(stderr, "connector: unknown command {other:?}\n\n{USAGE}");
            EXIT_USAGE
        }
    }
}

/// Small helper used by tests and by the install wizard: create a random
/// connector manifest name suffix without colliding with an existing install.
#[allow(dead_code)]
pub fn unique_connector_name(prefix: &str) -> String {
    let suffix = random_token(4).unwrap_or_else(|_| "00000000".into());
    format!("{prefix}-{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "h-agent-connector-{tag}-{}-{}",
            std::process::id(),
            random_token(4).unwrap_or_else(|_| "test".into())
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp dir");
        path
    }

    #[test]
    fn install_list_check_and_remove_round_trip() {
        let dir = temp_dir("roundtrip");
        let installed = install(&dir, "feishu", Some("cmd"), Some("demo"), false).expect("install");
        assert_eq!(installed.command, "cmd");
        assert_eq!(list(&dir).len(), 1);
        assert!(resolve_command("cmd").is_some() || cfg!(not(windows)));
        assert!(install(&dir, "feishu", None, None, false).is_err());
        assert!(install(&dir, "feishu", None, None, true).is_ok());
        let report = report(&dir);
        assert_eq!(report["connectors"].as_array().map(Vec::len), Some(1));
        assert!(report["connectors"][0].get("secret").is_none());
        remove(&dir, "feishu").expect("remove");
        assert!(list(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_names_and_unknown_connectors_are_refused() {
        let dir = temp_dir("names");
        assert!(install(&dir, "../evil", None, None, false).is_err());
        assert!(run_connector(&dir, "missing", &[]).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn catalog_exposes_the_builtin_templates() {
        let names: Vec<String> = templates().into_iter().map(|item| item.name).collect();
        assert!(names.contains(&"feishu".to_string()));
        assert!(names.contains(&"gitlab".to_string()));
    }

    #[test]
    fn authorization_links_must_match_the_trusted_hosts() {
        let mut connector = template("custom", "custom", "cmd", "", "");
        assert!(validate_auth_url(&connector, "https://login.example.com/a").is_err());
        connector.trusted_hosts = vec!["*.example.com".into()];
        assert_eq!(
            validate_auth_url(&connector, "https://login.example.com/a").unwrap(),
            "login.example.com"
        );
        assert!(validate_auth_url(&connector, "https://example.com.evil.test/").is_err());
        assert!(validate_auth_url(&connector, "http://login.example.com/").is_err());
        assert!(validate_auth_url(&connector, "https://evil@login.example.com/").is_err());
    }

    #[test]
    fn version_tokens_are_parsed_from_common_cli_banners() {
        assert_eq!(
            first_semver_token("gh version 2.45.0 (2024-01-01)"),
            Some("2.45.0".into())
        );
        assert_eq!(first_semver_token("v1.2"), Some("1.2".into()));
        assert_eq!(first_semver_token("tool 9"), None);
    }

    #[test]
    fn accounts_are_created_listed_and_removed_with_one_operation_lease() {
        let dir = temp_dir("accounts");
        install(&dir, "feishu", Some("missing-feishu-cli"), None, false).expect("install");
        let account = connect_account(
            &dir,
            "work",
            "feishu",
            "Work",
            Some("https://open.feishu.cn/authorize?x=1"),
        )
        .expect("connect");
        assert_eq!(account.status, "linked");
        assert!(connect_account(&dir, "bad", "feishu", "", Some("https://evil.test/x")).is_err());
        let report = accounts_report(&dir);
        assert_eq!(report["accounts"].as_array().map(Vec::len), Some(1));
        assert_eq!(report["accounts"][0]["busy"], json!(false));
        let first = acquire_account("work").expect("first lease");
        assert!(acquire_account("work")
            .unwrap_err()
            .starts_with("ACCOUNT_BUSY:"));
        assert!(disconnect_account(&dir, "work").is_err());
        drop(first);
        disconnect_account(&dir, "work").expect("disconnect");
        assert_eq!(
            accounts_report(&dir)["accounts"].as_array().map(Vec::len),
            Some(0)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skill_pin_is_verified_and_detects_tampering() {
        let dir = temp_dir("skillpin");
        let body = b"# pinned skill\n";
        let digest = format!("sha256:{}", h_agent_core::sha256_hex(body));
        let pin = ConnectorPin {
            skill_commit: Some("0123456789abcdef".into()),
            skill_digest: Some(digest),
            ..Default::default()
        };
        install_with_pin(&dir, "feishu", Some("cmd"), None, false, pin).expect("install");
        let connector_dir = root(&dir).join("feishu");
        assert_eq!(
            skill_pin_status(&dir, &list(&dir)[0])["state"],
            json!("missing")
        );
        fs::write(connector_dir.join("SKILL.md"), body).expect("write skill");
        assert_eq!(
            skill_pin_status(&dir, &list(&dir)[0])["state"],
            json!("verified")
        );
        fs::write(connector_dir.join("SKILL.md"), b"# tampered\n").expect("tamper");
        assert_eq!(
            skill_pin_status(&dir, &list(&dir)[0])["state"],
            json!("mismatch")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    fn fake_cli(dir: &Path, version: &str) -> PathBuf {
        #[cfg(windows)]
        {
            let path = dir.join("fake-cli.cmd");
            fs::write(&path, format!("@echo fake {version}\r\n")).expect("fake cli");
            path
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join("fake-cli");
            fs::write(&path, format!("#!/bin/sh\necho fake {version}\n")).expect("fake cli");
            let mut permissions = fs::metadata(&path).expect("meta").permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&path, permissions).expect("chmod");
            path
        }
    }

    #[test]
    fn a_pinned_version_must_match_the_cli_exactly() {
        let dir = temp_dir("versionpin");
        let cli = fake_cli(&dir, "1.4.2");
        let cli_text = cli.to_string_lossy().into_owned();
        let pin = ConnectorPin {
            pinned_version: Some("1.4.2".into()),
            ..Default::default()
        };
        install_with_pin(&dir, "custom", Some(&cli_text), None, false, pin).expect("install");
        let connector = list(&dir).into_iter().next().expect("installed");
        assert_eq!(
            verify_pinned_version(&connector).unwrap().as_deref(),
            Some("1.4.2")
        );
        connector_pin_mismatch(&dir, &cli_text);
        let _ = fs::remove_dir_all(&dir);
    }

    fn connector_pin_mismatch(dir: &Path, cli_text: &str) {
        let pin = ConnectorPin {
            pinned_version: Some("2.0.0".into()),
            ..Default::default()
        };
        install_with_pin(dir, "custom", Some(cli_text), None, true, pin).expect("reinstall");
        let connector = list(dir).into_iter().next().expect("installed");
        let error = verify_pinned_version(&connector).unwrap_err();
        assert!(error.starts_with("VERSION_MISMATCH:"), "{error}");
    }
}
