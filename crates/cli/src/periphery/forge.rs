//! Generic Forge bridge: bind a pull request / merge request URL to a session
//! and refresh its state from the GitHub or GitLab API on demand or on a
//! background poll. Provider-specific wire details live behind the small
//! `parse_*` normalizers; bindings are stored in `<dataDir>/forge/bindings.json`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use h_agent_net::{Client, ClientOptions};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::store::{now_ms, parse_json_body, random_token, read_json, write_json};
use crate::periphery::Response;

const TIMEOUT_SECS: u64 = 15;
const MAX_RESPONSE_BYTES: usize = 2 << 20;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BindingsFile {
    #[serde(default)]
    pub bindings: Vec<Binding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub id: String,
    pub provider: String,
    pub repo: String,
    pub number: u64,
    pub url: String,
    pub api: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub source_branch: String,
    #[serde(default)]
    pub target_branch: String,
    #[serde(default)]
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mergeable: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_checked_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTarget {
    pub provider: String,
    pub host: String,
    pub repo: String,
    pub number: u64,
    pub api: String,
}

#[derive(Debug, Clone, Default)]
pub struct StatusUpdate {
    pub title: String,
    pub state: String,
    pub draft: bool,
    pub source_branch: String,
    pub target_branch: String,
    pub author: String,
    pub mergeable: Option<String>,
    pub url: String,
}

fn bindings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("forge").join("bindings.json")
}

pub fn load(data_dir: &Path) -> BindingsFile {
    read_json(&bindings_path(data_dir))
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

fn save(data_dir: &Path, file: &BindingsFile) -> Result<(), String> {
    let value = serde_json::to_value(file).map_err(|err| format!("encode bindings: {err}"))?;
    write_json(&bindings_path(data_dir), &value)
}

fn normalize_api(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("API base URL is empty".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    let loopback = lower.starts_with("http://127.0.0.1")
        || lower.starts_with("http://localhost")
        || lower.starts_with("http://[::1]");
    if lower.starts_with("https://") || (lower.starts_with("http://") && loopback) {
        Ok(trimmed.to_string())
    } else {
        Err("API base URL must use https (or http on loopback)".into())
    }
}

fn strip_url(url: &str) -> String {
    url.trim()
        .split('#')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("")
        .trim_end_matches('/')
        .to_string()
}

/// Parse a GitHub pull-request or GitLab merge-request web URL. `provider_hint`
/// and `api_hint` let an operator override auto-detection for self-hosted hosts.
pub fn parse_url(
    url: &str,
    provider_hint: Option<&str>,
    api_hint: Option<&str>,
) -> Result<ParsedTarget, String> {
    let cleaned = strip_url(url);
    let Some((scheme, rest)) = cleaned.split_once("://") else {
        return Err("PR/MR URL must start with https://".into());
    };
    if scheme != "https" && scheme != "http" {
        return Err("PR/MR URL must use http or https".into());
    }
    let (host, path) = match rest.split_once('/') {
        Some((host, path)) => (host.to_ascii_lowercase(), format!("/{path}")),
        None => return Err("PR/MR URL has no repository path".into()),
    };
    if host.is_empty() {
        return Err("PR/MR URL has no host".into());
    }
    let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let lower: Vec<String> = segments.iter().map(|part| part.to_lowercase()).collect();

    let (detected, repo, number) = if let Some(index) =
        lower.iter().position(|part| part == "merge_requests")
    {
        if index == 0 || index + 1 >= segments.len() {
            return Err("merge request URL needs a project path and an IID".into());
        }
        let repo_segments = &segments[..index];
        let repo_segments = if repo_segments.last() == Some(&"-") {
            &repo_segments[..repo_segments.len() - 1]
        } else {
            repo_segments
        };
        if repo_segments.is_empty() {
            return Err("merge request URL has no project path".into());
        }
        let number = segments[index + 1]
            .parse::<u64>()
            .map_err(|_| "merge request IID is not a number".to_string())?;
        ("gitlab".to_string(), repo_segments.join("/"), number)
    } else if let Some(index) = lower
        .iter()
        .position(|part| part == "pull" || part == "pulls" || part == "merge_requests")
    {
        if index < 2 || index + 1 >= segments.len() {
            return Err("pull request URL needs owner/repo and a number".into());
        }
        let repo = format!("{}/{}", segments[index - 2], segments[index - 1]);
        let number = segments[index + 1]
            .parse::<u64>()
            .map_err(|_| "pull request number is not a number".to_string())?;
        ("github".to_string(), repo, number)
    } else {
        return Err(
            "could not recognize URL; expected github.com/<owner>/<repo>/pull/<n> or /-/merge_requests/<n>"
                .into(),
        );
    };
    let provider = match provider_hint.map(|value| value.trim().to_ascii_lowercase()) {
        Some(value) if value == "github" || value == "gitlab" => value,
        Some(value) if value.is_empty() || value == "auto" => detected.clone(),
        Some(value) => {
            return Err(format!(
                "unknown provider {value:?}; use auto, github or gitlab"
            ))
        }
        None => detected.clone(),
    };
    if provider != detected {
        return Err(format!(
            "URL looks like {detected}, but provider override says {provider}"
        ));
    }
    let api = match api_hint.map(str::trim).filter(|value| !value.is_empty()) {
        Some(api) => normalize_api(api)?,
        None if provider == "github" && host == "github.com" => {
            "https://api.github.com".to_string()
        }
        None if provider == "github" => format!("https://{host}/api/v3"),
        None if provider == "gitlab" && host == "gitlab.com" => {
            "https://gitlab.com/api/v4".to_string()
        }
        None => format!("https://{host}/api/v4"),
    };
    Ok(ParsedTarget {
        provider,
        host,
        repo,
        number,
        api,
    })
}

fn credential_file_value(keys: &[&str]) -> Option<String> {
    let path = std::env::var_os("H_AGENT_CREDENTIALS")?;
    let text = fs::read_to_string(PathBuf::from(path)).ok()?;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let split = trimmed.split_once(':').or_else(|| trimmed.split_once('='));
        let Some((key, value)) = split else {
            continue;
        };
        let key = key.trim();
        if keys
            .iter()
            .any(|candidate| key.eq_ignore_ascii_case(candidate))
        {
            let value = value.trim().trim_matches('"').trim_matches('\'').trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn env_value(keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim().trim_matches('"').trim_matches('\'').trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

pub fn github_token() -> Option<String> {
    env_value(&["GITHUB_PAT", "GITHUB_TOKEN", "GH_TOKEN"])
        .or_else(|| credential_file_value(&["GITHUB_PAT", "GITHUB_TOKEN", "GH_TOKEN"]))
        .or_else(|| crate::github_credential::load().ok().flatten())
}

pub fn gitlab_token() -> Option<String> {
    env_value(&["GITLAB_TOKEN", "GL_TOKEN"])
        .or_else(|| credential_file_value(&["GITLAB_TOKEN", "GL_TOKEN"]))
}

fn token_for(provider: &str) -> Result<String, String> {
    match provider {
        "github" => github_token().ok_or_else(|| {
            "no GitHub token; set GITHUB_TOKEN/GITHUB_PAT, run `h-agent github save`, or point H_AGENT_CREDENTIALS at a credentials file"
                .to_string()
        }),
        "gitlab" => gitlab_token().ok_or_else(|| {
            "no GitLab token; set GITLAB_TOKEN/GL_TOKEN or point H_AGENT_CREDENTIALS at a credentials file"
                .to_string()
        }),
        other => Err(format!("unknown forge provider {other:?}")),
    }
}

fn parse_github_pr(value: &Value, fallback_url: &str) -> Result<StatusUpdate, String> {
    let state = value
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let merged = value
        .get("merged")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || value
            .get("merged_at")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty());
    let normalized = if merged {
        "merged".to_string()
    } else if state == "open" || state == "closed" {
        state.to_string()
    } else {
        "unknown".to_string()
    };
    let mergeable = value.get("mergeable").and_then(Value::as_bool).map(|ok| {
        if ok {
            "mergeable".to_string()
        } else {
            "conflict".to_string()
        }
    });
    Ok(StatusUpdate {
        title: value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        state: normalized,
        draft: value.get("draft").and_then(Value::as_bool).unwrap_or(false),
        source_branch: value
            .pointer("/head/ref")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        target_branch: value
            .pointer("/base/ref")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        author: value
            .pointer("/user/login")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        mergeable,
        url: value
            .get("html_url")
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
            .unwrap_or(fallback_url)
            .to_string(),
    })
}

fn parse_gitlab_mr(value: &Value, fallback_url: &str) -> Result<StatusUpdate, String> {
    let raw_state = value
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let state = match raw_state {
        "opened" => "open",
        "merged" => "merged",
        "closed" => "closed",
        other => other,
    };
    let draft = value
        .get("draft")
        .and_then(Value::as_bool)
        .or_else(|| value.get("work_in_progress").and_then(Value::as_bool))
        .unwrap_or(false);
    let mergeable = value
        .get("detailed_merge_status")
        .and_then(Value::as_str)
        .or_else(|| value.get("merge_status").and_then(Value::as_str))
        .map(str::to_string);
    let author = value
        .pointer("/author/username")
        .and_then(Value::as_str)
        .or_else(|| value.pointer("/author/name").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    Ok(StatusUpdate {
        title: value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        state: state.to_string(),
        draft,
        source_branch: value
            .get("source_branch")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        target_branch: value
            .get("target_branch")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        author,
        mergeable,
        url: value
            .get("web_url")
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
            .unwrap_or(fallback_url)
            .to_string(),
    })
}

pub fn fetch_status(binding: &Binding) -> Result<StatusUpdate, String> {
    let token = token_for(&binding.provider)?;
    let encoded = binding.repo.replace('/', "%2F");
    let endpoint = match binding.provider.as_str() {
        "github" => format!(
            "{}/repos/{}/pulls/{}",
            binding.api.trim_end_matches('/'),
            binding.repo,
            binding.number
        ),
        "gitlab" => format!(
            "{}/projects/{}/merge_requests/{}",
            binding.api.trim_end_matches('/'),
            encoded,
            binding.number
        ),
        other => return Err(format!("unknown forge provider {other:?}")),
    };
    let headers = match binding.provider.as_str() {
        "github" => vec![
            ("Authorization".to_string(), format!("Bearer {token}")),
            (
                "Accept".to_string(),
                "application/vnd.github+json".to_string(),
            ),
            ("User-Agent".to_string(), "h-agent".to_string()),
        ],
        _ => vec![("PRIVATE-TOKEN".to_string(), token)],
    };
    let client = Client::new(ClientOptions {
        timeout: Duration::from_secs(TIMEOUT_SECS),
        max_bytes: MAX_RESPONSE_BYTES,
        ..Default::default()
    })
    .map_err(|error| format!("forge HTTP client: {}", error.message()))?;
    let response = client
        .get_with_headers(&endpoint, &headers)
        .map_err(|error| format!("forge request failed: {}", error.message()))?;
    if !response.is_success() {
        return Err(format!(
            "{} API returned {}",
            binding.provider,
            response.error_summary()
        ));
    }
    let value: Value = serde_json::from_slice(&response.body)
        .map_err(|err| format!("{} API returned invalid JSON: {err}", binding.provider))?;
    match binding.provider.as_str() {
        "github" => parse_github_pr(&value, &binding.url),
        _ => parse_gitlab_mr(&value, &binding.url),
    }
}

pub fn bindings_report(data_dir: &Path) -> Value {
    let file = load(data_dir);
    json!({
        "bindings": file.bindings,
        "configPath": bindings_path(data_dir).to_string_lossy(),
    })
}

pub fn upsert_binding(
    data_dir: &Path,
    url: &str,
    session_id: Option<&str>,
    provider: Option<&str>,
    api: Option<&str>,
    title: Option<&str>,
) -> Result<Binding, String> {
    let target = parse_url(url, provider, api)?;
    if let Some(session_id) = session_id.map(str::trim).filter(|id| !id.is_empty()) {
        if !h_agent_core::SessionId::is_valid(session_id) {
            return Err(format!("invalid session id {session_id:?}"));
        }
    }
    let mut file = load(data_dir);
    let now = now_ms();
    let existing = file.bindings.iter().position(|binding| {
        binding.provider == target.provider
            && binding.repo == target.repo
            && binding.number == target.number
            && binding.api == target.api
    });
    let binding = if let Some(index) = existing {
        let old = &mut file.bindings[index];
        if let Some(session_id) = session_id.map(str::trim).filter(|id| !id.is_empty()) {
            old.session_id = session_id.to_string();
        }
        old.url = strip_url(url);
        if let Some(title) = title.map(str::trim).filter(|title| !title.is_empty()) {
            old.title = title.to_string();
        }
        old.updated_at = now;
        old.clone()
    } else {
        let binding = Binding {
            id: format!("pr_{}", random_token(8)?),
            provider: target.provider,
            repo: target.repo,
            number: target.number,
            url: strip_url(url),
            api: target.api,
            session_id: session_id.unwrap_or("").trim().to_string(),
            title: title.unwrap_or("").trim().to_string(),
            state: "unknown".to_string(),
            draft: false,
            source_branch: String::new(),
            target_branch: String::new(),
            author: String::new(),
            mergeable: None,
            created_at: now,
            updated_at: now,
            last_checked_at: None,
            last_error: None,
        };
        file.bindings.push(binding.clone());
        binding
    };
    save(data_dir, &file)?;
    Ok(binding)
}

pub fn refresh_binding(data_dir: &Path, id: &str) -> Result<Binding, String> {
    let mut file = load(data_dir);
    let Some(index) = file.bindings.iter().position(|binding| binding.id == id) else {
        return Err(format!("no forge binding with id {id:?}"));
    };
    let mut binding = file.bindings[index].clone();
    let checked = now_ms();
    match fetch_status(&binding) {
        Ok(status) => {
            binding.title = status.title;
            binding.state = status.state;
            binding.draft = status.draft;
            binding.source_branch = status.source_branch;
            binding.target_branch = status.target_branch;
            binding.author = status.author;
            binding.mergeable = status.mergeable;
            binding.url = status.url;
            binding.last_checked_at = Some(checked);
            binding.last_error = None;
            binding.updated_at = checked;
            file.bindings[index] = binding.clone();
            save(data_dir, &file)?;
            Ok(binding)
        }
        Err(message) => {
            binding.last_checked_at = Some(checked);
            binding.last_error = Some(message.clone());
            file.bindings[index] = binding;
            let _ = save(data_dir, &file);
            Err(message)
        }
    }
}

pub fn refresh_all(data_dir: &Path) -> Value {
    let file = load(data_dir);
    let mut refreshed = 0usize;
    let mut errors = Vec::new();
    for binding in &file.bindings {
        match refresh_binding(data_dir, &binding.id) {
            Ok(_) => refreshed += 1,
            Err(message) => errors.push(json!({ "id": binding.id, "error": message })),
        }
    }
    json!({
        "checked": file.bindings.len(),
        "refreshed": refreshed,
        "errors": errors,
    })
}

pub fn remove_binding(data_dir: &Path, id: &str) -> Result<(), String> {
    let mut file = load(data_dir);
    let before = file.bindings.len();
    file.bindings.retain(|binding| binding.id != id);
    if file.bindings.len() == before {
        return Err(format!("no forge binding with id {id:?}"));
    }
    save(data_dir, &file)
}

pub fn handle_bind(data_dir: &Path, body: &[u8]) -> Response {
    let payload = match parse_json_body(body) {
        Ok(Value::Object(map)) => Value::Object(map),
        Ok(_) => return Response::error(400, "bad_request", "body must be a JSON object"),
        Err(message) => return Response::error(400, "bad_request", message),
    };
    let Some(url) = payload
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
    else {
        return Response::error(400, "bad_request", "forge bind requires a url");
    };
    let session_id = payload.get("sessionId").and_then(Value::as_str);
    let provider = payload.get("provider").and_then(Value::as_str);
    let api = payload.get("api").and_then(Value::as_str);
    let title = payload.get("title").and_then(Value::as_str);
    let binding = match upsert_binding(data_dir, url, session_id, provider, api, title) {
        Ok(binding) => binding,
        Err(message) => return Response::error(422, "unprocessable", message),
    };
    let mut out = json!({ "binding": binding, "refreshed": false });
    match refresh_binding(data_dir, &binding.id) {
        Ok(updated) => {
            out["binding"] = json!(updated);
            out["refreshed"] = json!(true);
        }
        Err(message) => {
            out["error"] = json!(message);
            if let Some(updated) = load(data_dir)
                .bindings
                .into_iter()
                .find(|item| item.id == binding.id)
            {
                out["binding"] = json!(updated);
            }
        }
    }
    Response::json(201, &out)
}

pub fn handle_list(data_dir: &Path) -> Response {
    Response::json(200, &bindings_report(data_dir))
}

pub fn handle_refresh(data_dir: &Path, id: &str) -> Response {
    match refresh_binding(data_dir, id) {
        Ok(binding) => Response::json(200, &json!({ "binding": binding })),
        Err(message) => {
            let missing = message.starts_with("no forge binding");
            let status = if missing { 404 } else { 502 };
            let code = if missing {
                "not_found"
            } else {
                "upstream_failed"
            };
            Response::error(status, code, message)
        }
    }
}

pub fn handle_remove(data_dir: &Path, id: &str) -> Response {
    match remove_binding(data_dir, id) {
        Ok(()) => Response::json(200, &json!({ "removed": true, "id": id })),
        Err(message) => Response::error(404, "not_found", message),
    }
}

pub fn handle_refresh_all(data_dir: &Path) -> Response {
    Response::json(200, &refresh_all(data_dir))
}

pub const USAGE: &str = "usage: h-agent forge <command> [flags]

Bind pull request / merge request URLs to sessions and refresh their state
from the GitHub or GitLab API. Tokens come from GITHUB_TOKEN/GITHUB_PAT,
GITLAB_TOKEN/GL_TOKEN, `h-agent github save`, or H_AGENT_CREDENTIALS.

commands:
  list [--json]                       list bindings with state and last error
  bind <url> [flags]                  bind a PR/MR URL (flags: --session <id>,
                                      --provider github|gitlab, --api <url>, --title <text>)
  refresh [id] [--json]               refresh one binding or all bindings
  remove <id>                         delete one binding

flags: --data-dir <dir>, --json, -h/--help
";

pub fn run_cli(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        let _ = stdout.write_all(USAGE.as_bytes());
        return 0;
    }
    let Some(command) = args.first().map(String::as_str) else {
        let _ = stderr.write_all(USAGE.as_bytes());
        return 2;
    };
    let mut data_dir: Option<PathBuf> = None;
    let mut json = false;
    let mut session_id: Option<String> = None;
    let mut provider: Option<String> = None;
    let mut api: Option<String> = None;
    let mut title: Option<String> = None;
    let mut words: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        let mut take_value = |name: &str| -> Option<String> {
            i += 1;
            match args.get(i) {
                Some(value) => Some(value.clone()),
                None => {
                    let _ = writeln!(stderr, "forge: {name} needs a value");
                    None
                }
            }
        };
        if let Some(value) = arg.strip_prefix("--data-dir=") {
            data_dir = Some(PathBuf::from(value));
        } else if arg == "--data-dir" {
            let Some(value) = take_value("--data-dir") else {
                return 2;
            };
            data_dir = Some(PathBuf::from(value));
        } else if arg == "--json" {
            json = true;
        } else if let Some(value) = arg.strip_prefix("--session=") {
            session_id = Some(value.to_string());
        } else if arg == "--session" {
            let Some(value) = take_value("--session") else {
                return 2;
            };
            session_id = Some(value);
        } else if let Some(value) = arg.strip_prefix("--provider=") {
            provider = Some(value.to_string());
        } else if arg == "--provider" {
            let Some(value) = take_value("--provider") else {
                return 2;
            };
            provider = Some(value);
        } else if let Some(value) = arg.strip_prefix("--api=") {
            api = Some(value.to_string());
        } else if arg == "--api" {
            let Some(value) = take_value("--api") else {
                return 2;
            };
            api = Some(value);
        } else if let Some(value) = arg.strip_prefix("--title=") {
            title = Some(value.to_string());
        } else if arg == "--title" {
            let Some(value) = take_value("--title") else {
                return 2;
            };
            title = Some(value);
        } else if arg.starts_with("--") {
            let _ = writeln!(stderr, "forge: unknown flag {arg}");
            return 2;
        } else {
            words.push(arg.clone());
        }
        i += 1;
    }
    let dir = match data_dir.or_else(|| crate::default_data_dir().ok()) {
        Some(dir) => dir,
        None => {
            let _ = writeln!(stderr, "forge: no data directory resolved; pass --data-dir");
            return 1;
        }
    };
    match command {
        "list" => {
            let report = bindings_report(&dir);
            if json {
                let _ = writeln!(stdout, "{report}");
            } else {
                let rows = report["bindings"].as_array().cloned().unwrap_or_default();
                if rows.is_empty() {
                    let _ = writeln!(stdout, "no forge bindings");
                }
                for row in rows {
                    let _ = writeln!(
                        stdout,
                        "{}\t{}\t{}\t{}#{}\t{}",
                        row["id"].as_str().unwrap_or(""),
                        row["provider"].as_str().unwrap_or(""),
                        row["repo"].as_str().unwrap_or(""),
                        row["repo"].as_str().unwrap_or(""),
                        row["number"].as_u64().unwrap_or(0),
                        row["state"].as_str().unwrap_or("unknown")
                    );
                }
            }
            0
        }
        "bind" => {
            let Some(url) = words.first() else {
                let _ = writeln!(stderr, "forge bind: URL is required");
                return 2;
            };
            match upsert_binding(
                &dir,
                url,
                session_id.as_deref(),
                provider.as_deref(),
                api.as_deref(),
                title.as_deref(),
            ) {
                Ok(binding) => match refresh_binding(&dir, &binding.id) {
                    Ok(updated) => {
                        if json {
                            let _ = writeln!(stdout, "{}", json!({"binding": updated}));
                        } else {
                            let _ = writeln!(
                                stdout,
                                "bound {} ({}/{}#{}) state={}",
                                updated.id,
                                updated.provider,
                                updated.repo,
                                updated.number,
                                updated.state
                            );
                        }
                        0
                    }
                    Err(message) => {
                        if json {
                            let _ = writeln!(
                                stdout,
                                "{}",
                                json!({"binding": binding, "error": message})
                            );
                        } else {
                            let _ = writeln!(
                                stdout,
                                "bound {} ({}/{}#{}) but refresh failed: {message}",
                                binding.id, binding.provider, binding.repo, binding.number
                            );
                        }
                        0
                    }
                },
                Err(message) => {
                    let _ = writeln!(stderr, "forge bind: {message}");
                    1
                }
            }
        }
        "refresh" => {
            if let Some(id) = words.first() {
                match refresh_binding(&dir, id) {
                    Ok(binding) => {
                        if json {
                            let _ = writeln!(stdout, "{}", json!({"binding": binding}));
                        } else {
                            let _ = writeln!(
                                stdout,
                                "{} {}/{}#{} state={}",
                                binding.id,
                                binding.provider,
                                binding.repo,
                                binding.number,
                                binding.state
                            );
                        }
                        0
                    }
                    Err(message) => {
                        let _ = writeln!(stderr, "forge refresh: {message}");
                        1
                    }
                }
            } else {
                let report = refresh_all(&dir);
                if json {
                    let _ = writeln!(stdout, "{report}");
                } else {
                    let _ = writeln!(
                        stdout,
                        "refreshed {} of {} bindings",
                        report["refreshed"].as_u64().unwrap_or(0),
                        report["checked"].as_u64().unwrap_or(0)
                    );
                    for error in report["errors"].as_array().cloned().unwrap_or_default() {
                        let _ = writeln!(
                            stderr,
                            "{}: {}",
                            error["id"].as_str().unwrap_or(""),
                            error["error"].as_str().unwrap_or("")
                        );
                    }
                }
                if report["errors"]
                    .as_array()
                    .is_some_and(|rows| rows.is_empty())
                {
                    0
                } else {
                    1
                }
            }
        }
        "remove" => {
            let Some(id) = words.first() else {
                let _ = writeln!(stderr, "forge remove: id is required");
                return 2;
            };
            match remove_binding(&dir, id) {
                Ok(()) => {
                    let _ = writeln!(stdout, "removed forge binding {id}");
                    0
                }
                Err(message) => {
                    let _ = writeln!(stderr, "forge remove: {message}");
                    1
                }
            }
        }
        other => {
            let _ = writeln!(stderr, "forge: unknown command {other:?}\n\n{USAGE}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-forge-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_github_and_gitlab_urls_with_self_hosted_api_defaults() {
        let gh = parse_url("https://github.com/acme/web/pull/42/files", None, None).unwrap();
        assert_eq!(gh.provider, "github");
        assert_eq!(gh.repo, "acme/web");
        assert_eq!(gh.number, 42);
        assert_eq!(gh.api, "https://api.github.com");

        let gl = parse_url(
            "https://gitlab.example.com/group/sub/proj/-/merge_requests/7",
            None,
            None,
        )
        .unwrap();
        assert_eq!(gl.provider, "gitlab");
        assert_eq!(gl.repo, "group/sub/proj");
        assert_eq!(gl.number, 7);
        assert_eq!(gl.api, "https://gitlab.example.com/api/v4");

        let custom = parse_url(
            "https://github.example.com/acme/web/pull/3",
            None,
            Some("https://github.example.com/api/v3/"),
        )
        .unwrap();
        assert_eq!(custom.api, "https://github.example.com/api/v3");
        assert!(parse_url("https://github.com/acme/web/issues/1", None, None).is_err());
        assert!(parse_url("https://github.com/acme/web/pull/3", Some("gitlab"), None).is_err());
    }

    #[test]
    fn normalizes_github_and_gitlab_status_payloads() {
        let gh = parse_github_pr(
            &json!({
                "title": "Add forge",
                "state": "closed",
                "merged": true,
                "draft": false,
                "head": {"ref": "feat/forge"},
                "base": {"ref": "main"},
                "user": {"login": "octo"},
                "mergeable": true,
                "html_url": "https://github.com/acme/web/pull/42"
            }),
            "fallback",
        )
        .unwrap();
        assert_eq!(gh.state, "merged");
        assert_eq!(gh.source_branch, "feat/forge");
        assert_eq!(gh.author, "octo");
        assert_eq!(gh.mergeable.as_deref(), Some("mergeable"));

        let gl = parse_gitlab_mr(
            &json!({
                "title": "Draft: MR",
                "state": "opened",
                "draft": true,
                "source_branch": "feat/mr",
                "target_branch": "main",
                "author": {"username": "gluser"},
                "detailed_merge_status": "mergeable",
                "web_url": "https://gitlab.example.com/g/p/-/merge_requests/7"
            }),
            "fallback",
        )
        .unwrap();
        assert_eq!(gl.state, "open");
        assert!(gl.draft);
        assert_eq!(gl.author, "gluser");
        assert_eq!(gl.mergeable.as_deref(), Some("mergeable"));
    }

    #[test]
    fn bindings_upsert_session_remove_and_refresh_missing_errors() {
        let dir = temp_dir("bindings");
        let binding = upsert_binding(
            &dir,
            "https://github.com/acme/web/pull/42",
            Some("s_abcdefghij0123456789"),
            None,
            None,
            Some("Custom"),
        )
        .unwrap();
        assert_eq!(binding.provider, "github");
        assert_eq!(binding.session_id, "s_abcdefghij0123456789");
        let again = upsert_binding(
            &dir,
            "https://github.com/acme/web/pull/42",
            Some("s_abcdefghij0123456788"),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(again.id, binding.id);
        assert_eq!(again.session_id, "s_abcdefghij0123456788");
        assert_eq!(load(&dir).bindings.len(), 1);
        assert!(remove_binding(&dir, &binding.id).is_ok());
        assert!(remove_binding(&dir, &binding.id).is_err());
        assert!(refresh_binding(&dir, "missing").is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
