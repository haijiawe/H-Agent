//! Read GitHub PR / CI state and request one workflow rerun.
//!
//! This is the shared backend for `h-agent github ci …` and the console's
//! delivery panel. It only reads public GitHub REST endpoints and never puts a
//! token in a URL, an error string or a log: the bearer header is the only
//! place the credential lives. `rerun` is the single write and callers must
//! obtain explicit confirmation before reaching it.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h_agent_net::{Client, ClientOptions};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const API_TIMEOUT: Duration = Duration::from_secs(30);
const API_MAX_BYTES: usize = 2 << 20;
const MAX_CHECKS: usize = 100;
const MAX_RUNS: usize = 10;
const MAX_REVIEWS: usize = 30;
const MAX_REQUESTED: usize = 20;
const ERROR_CHARS: usize = 240;

/// Default GitHub REST base. Hosted GitHub Enterprise callers pass `--api`.
pub const DEFAULT_API: &str = "https://api.github.com";

/// One status row from check-runs or the legacy commit-status API.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiCheck {
    /// `check` for a check-run, `status` for a legacy commit status.
    pub source: String,
    pub name: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub completed_at: String,
}

/// One GitHub Actions workflow run for the resolved commit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiRun {
    pub id: u64,
    pub name: String,
    pub event: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    pub branch: String,
    pub head_sha: String,
    pub url: String,
    pub created_at: String,
    pub updated_at: String,
}

/// One submitted review on a pull request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiReview {
    pub author: String,
    pub state: String,
    pub submitted_at: String,
}

/// The pull request a status lookup resolved, including its review queue.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiPullRequest {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub draft: bool,
    pub merged: bool,
    pub url: String,
    pub branch: String,
    pub base: String,
    #[serde(default)]
    pub requested: Vec<String>,
    #[serde(default)]
    pub reviews: Vec<CiReview>,
}

/// The combined answer for one commit, branch or pull request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiStatus {
    pub repo: String,
    /// The reference the caller asked for (branch name, tag or SHA).
    pub reference: String,
    pub sha: String,
    pub branch: String,
    /// `success`, `failure`, `pending` or `none`.
    pub state: String,
    /// GitHub's legacy combined commit status, empty when absent.
    #[serde(default)]
    pub legacy_state: String,
    #[serde(default)]
    pub checks: Vec<CiCheck>,
    #[serde(default)]
    pub checks_truncated: bool,
    #[serde(default)]
    pub runs: Vec<CiRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<CiPullRequest>,
    pub fetched_at: i64,
}

/// Validate an `owner/name` repository slug.
pub fn validate_repo(repo: &str) -> Result<(), String> {
    let repo = repo.trim();
    let mut parts = repo.split('/');
    let owner = parts.next().unwrap_or("");
    let name = parts.next().unwrap_or("");
    if parts.next().is_some() {
        return Err("repo must be owner/name".to_string());
    }
    for part in [owner, name] {
        if part.is_empty() || part.len() > 100 {
            return Err("repo must be owner/name".to_string());
        }
        if !part
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        {
            return Err("repo must be owner/name".to_string());
        }
    }
    Ok(())
}

/// Validate a branch, tag or SHA reference before it goes into a URL.
pub fn validate_reference(reference: &str) -> Result<(), String> {
    let reference = reference.trim();
    if reference.is_empty() || reference.len() > 200 {
        return Err("ref must be a branch, tag or SHA".to_string());
    }
    if reference.starts_with('-') {
        return Err("ref must not start with a dash".to_string());
    }
    if reference
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err("ref must not contain whitespace or control characters".to_string());
    }
    Ok(())
}

/// Validate an API base: HTTPS everywhere except loopback test servers.
pub fn validate_api(api: &str) -> Result<String, String> {
    let trimmed = api.trim().trim_end_matches('/');
    let (scheme, rest) = trimmed
        .split_once("://")
        .ok_or_else(|| "api must be an absolute URL".to_string())?;
    let host = rest.split(['/', ':']).next().unwrap_or("");
    if host.is_empty() {
        return Err("api must name a host".to_string());
    }
    let loopback = host.eq_ignore_ascii_case("localhost")
        || host == "127.0.0.1"
        || host.eq_ignore_ascii_case("[::1]");
    if scheme.eq_ignore_ascii_case("https") || (scheme.eq_ignore_ascii_case("http") && loopback) {
        Ok(trimmed.to_string())
    } else {
        Err("api must use https unless the host is loopback".to_string())
    }
}

fn encode_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(
                char::from_digit(u32::from(byte >> 4), 16)
                    .unwrap_or('0')
                    .to_ascii_uppercase(),
            );
            out.push(
                char::from_digit(u32::from(byte & 0x0f), 16)
                    .unwrap_or('0')
                    .to_ascii_uppercase(),
            );
        }
    }
    out
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn clip(value: &str, chars: usize) -> String {
    let mut out = String::new();
    for (index, ch) in value.chars().enumerate() {
        if index >= chars {
            break;
        }
        out.push(ch);
    }
    out
}

fn one_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn api_error(response: &h_agent_net::Response) -> String {
    let body = response.text();
    let detail = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| body.clone());
    let detail = clip(&one_line(&detail), ERROR_CHARS);
    if detail.is_empty() {
        format!("GitHub API: {}", response.error_summary())
    } else {
        format!("GitHub API: {}: {detail}", response.error_summary())
    }
}

struct Api {
    base: String,
    token: String,
    client: Client,
}

impl Api {
    fn new(base: &str, token: &str) -> Result<Self, String> {
        let base = validate_api(base)?;
        let client = Client::new(ClientOptions {
            timeout: API_TIMEOUT,
            max_bytes: API_MAX_BYTES,
            ..Default::default()
        })
        .map_err(|err| {
            format!(
                "GitHub client: {}",
                clip(&one_line(err.message()), ERROR_CHARS)
            )
        })?;
        Ok(Self {
            base,
            token: token.to_string(),
            client,
        })
    }

    fn headers(&self) -> Vec<(String, String)> {
        vec![
            (
                "Authorization".to_string(),
                format!("Bearer {}", self.token),
            ),
            (
                "Accept".to_string(),
                "application/vnd.github+json".to_string(),
            ),
            ("X-GitHub-Api-Version".to_string(), "2022-11-28".to_string()),
        ]
    }

    fn get_json(&self, path: &str) -> Result<Value, String> {
        let url = format!("{}{path}", self.base);
        let response = self
            .client
            .get_with_headers(&url, &self.headers())
            .map_err(|err| {
                format!(
                    "GitHub API: {}",
                    clip(&one_line(err.message()), ERROR_CHARS)
                )
            })?;
        if !response.is_success() {
            return Err(api_error(&response));
        }
        serde_json::from_slice(&response.body)
            .map_err(|err| format!("GitHub API returned invalid JSON: {err}"))
    }

    fn post_empty(&self, path: &str) -> Result<(), String> {
        let url = format!("{}{path}", self.base);
        let response = self
            .client
            .post_json_with_headers(&url, &self.headers(), b"{}")
            .map_err(|err| {
                format!(
                    "GitHub API: {}",
                    clip(&one_line(err.message()), ERROR_CHARS)
                )
            })?;
        if response.is_success() {
            Ok(())
        } else {
            Err(api_error(&response))
        }
    }
}

fn text_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn conclusion(value: &Value) -> Option<String> {
    value
        .get("conclusion")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn parse_commit_sha(value: &Value) -> Result<String, String> {
    value
        .get("sha")
        .and_then(Value::as_str)
        .filter(|sha| !sha.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "GitHub API response has no commit sha".to_string())
}

fn parse_checks(value: &Value) -> (Vec<CiCheck>, bool) {
    let total = value
        .get("total_count")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let rows = value
        .get("check_runs")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut checks = Vec::new();
    for row in rows.iter().take(MAX_CHECKS) {
        checks.push(CiCheck {
            source: "check".to_string(),
            name: text_field(row, "name"),
            status: text_field(row, "status"),
            conclusion: conclusion(row),
            url: text_field(row, "details_url"),
            started_at: text_field(row, "started_at"),
            completed_at: text_field(row, "completed_at"),
        });
    }
    let truncated = total > checks.len() || rows.len() > MAX_CHECKS;
    (checks, truncated)
}

fn parse_legacy_statuses(value: &Value, checks: &mut Vec<CiCheck>) -> String {
    let state = text_field(value, "state");
    let rows = value
        .get("statuses")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    for row in rows.iter().take(MAX_CHECKS.saturating_sub(checks.len())) {
        let raw = text_field(row, "state");
        let (status, done) = match raw.as_str() {
            "success" | "failure" | "error" => ("completed", Some(raw.clone())),
            "pending" | "expected" => ("in_progress", None),
            _ => ("in_progress", None),
        };
        let conclusion = done.map(|value| {
            if value == "error" {
                "failure".into()
            } else {
                value
            }
        });
        checks.push(CiCheck {
            source: "status".to_string(),
            name: text_field(row, "context"),
            status: status.to_string(),
            conclusion,
            url: text_field(row, "target_url"),
            started_at: text_field(row, "created_at"),
            completed_at: text_field(row, "updated_at"),
        });
    }
    state
}

fn parse_runs(value: &Value) -> Vec<CiRun> {
    let rows = value
        .get("workflow_runs")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    rows.iter()
        .take(MAX_RUNS)
        .map(|row| CiRun {
            id: row.get("id").and_then(Value::as_u64).unwrap_or(0),
            name: text_field(row, "name"),
            event: text_field(row, "event"),
            status: text_field(row, "status"),
            conclusion: conclusion(row),
            branch: text_field(row, "head_branch"),
            head_sha: text_field(row, "head_sha"),
            url: text_field(row, "html_url"),
            created_at: text_field(row, "created_at"),
            updated_at: text_field(row, "updated_at"),
        })
        .collect()
}

fn parse_pr_meta(value: &Value) -> CiPullRequest {
    CiPullRequest {
        number: value.get("number").and_then(Value::as_u64).unwrap_or(0),
        title: text_field(value, "title"),
        state: text_field(value, "state"),
        draft: value.get("draft").and_then(Value::as_bool).unwrap_or(false),
        merged: value
            .get("merged")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || value
                .get("merged_at")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty()),
        url: text_field(value, "html_url"),
        branch: value
            .pointer("/head/ref")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        base: value
            .pointer("/base/ref")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        requested: Vec::new(),
        reviews: Vec::new(),
    }
}

fn parse_reviews(value: &Value) -> Vec<CiReview> {
    let rows = value.as_array().map(Vec::as_slice).unwrap_or(&[]);
    rows.iter()
        .take(MAX_REVIEWS)
        .map(|row| CiReview {
            author: row
                .pointer("/user/login")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            state: text_field(row, "state"),
            submitted_at: text_field(row, "submitted_at"),
        })
        .collect()
}

fn parse_requested(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(users) = value.get("users").and_then(Value::as_array) {
        for user in users.iter().take(MAX_REQUESTED) {
            let login = text_field(user, "login");
            if !login.is_empty() {
                out.push(login);
            }
        }
    }
    if let Some(teams) = value.get("teams").and_then(Value::as_array) {
        for team in teams.iter().take(MAX_REQUESTED.saturating_sub(out.len())) {
            let slug = text_field(team, "slug");
            if !slug.is_empty() {
                out.push(format!("team:{slug}"));
            }
        }
    }
    out
}

fn failed_conclusion(value: &str) -> bool {
    matches!(
        value,
        "failure" | "timed_out" | "cancelled" | "action_required" | "startup_failure"
    )
}

fn successful_conclusion(value: &str) -> bool {
    matches!(value, "success" | "neutral" | "skipped")
}

/// Fold check-runs, workflow runs and the legacy status into one state.
pub fn derive_state(checks: &[CiCheck], runs: &[CiRun], legacy: &str) -> String {
    let mut pending = false;
    let mut failed = false;
    let mut succeeded = false;
    for check in checks {
        if check.status != "completed" && !check.status.is_empty() {
            pending = true;
        }
        if let Some(value) = check.conclusion.as_deref() {
            if failed_conclusion(value) {
                failed = true;
            } else if successful_conclusion(value) {
                succeeded = true;
            }
        }
    }
    for run in runs {
        if run.status != "completed" && !run.status.is_empty() {
            pending = true;
        }
        if let Some(value) = run.conclusion.as_deref() {
            if failed_conclusion(value) {
                failed = true;
            } else if successful_conclusion(value) {
                succeeded = true;
            }
        }
    }
    if pending {
        return "pending".to_string();
    }
    if failed {
        return "failure".to_string();
    }
    if succeeded {
        return "success".to_string();
    }
    match legacy {
        "success" => "success".to_string(),
        "failure" | "error" => "failure".to_string(),
        "pending" => "pending".to_string(),
        _ => "none".to_string(),
    }
}

fn rerun_path(repo: &str, run_id: u64, failed_only: bool) -> String {
    let action = if failed_only {
        "rerun-failed-jobs"
    } else {
        "rerun"
    };
    format!("/repos/{repo}/actions/runs/{run_id}/{action}")
}

/// Read checks, workflow runs and (when `pr` is set) review state for a
/// reference. The reference may be empty when `pr` is set, because the PR head
/// SHA then supplies it.
pub fn status(
    api: &str,
    repo: &str,
    reference: &str,
    pr: Option<u64>,
    token: &str,
) -> Result<CiStatus, String> {
    let repo = repo.trim();
    validate_repo(repo)?;
    let reference = reference.trim();
    if pr.is_none() || !reference.is_empty() {
        validate_reference(reference)?;
    }
    if pr == Some(0) {
        return Err("pr must be a positive number".to_string());
    }
    if token.trim().is_empty() {
        return Err("a GitHub token is required".to_string());
    }
    let api = Api::new(api, token.trim())?;

    let (sha, branch, pull) = if let Some(number) = pr {
        let value = api.get_json(&format!("/repos/{repo}/pulls/{number}"))?;
        let pull = parse_pr_meta(&value);
        let sha = value
            .pointer("/head/sha")
            .and_then(Value::as_str)
            .filter(|sha| !sha.is_empty())
            .map(str::to_string)
            .ok_or_else(|| "GitHub pull request response has no head sha".to_string())?;
        (sha, pull.branch.clone(), Some(pull))
    } else {
        let encoded = encode_segment(reference);
        let commit = api.get_json(&format!("/repos/{repo}/commits/{encoded}"))?;
        (parse_commit_sha(&commit)?, reference.to_string(), None)
    };

    let sha_encoded = encode_segment(&sha);
    let checks_value = api.get_json(&format!(
        "/repos/{repo}/commits/{sha_encoded}/check-runs?per_page={MAX_CHECKS}"
    ))?;
    let (mut checks, checks_truncated) = parse_checks(&checks_value);
    let legacy_value = api.get_json(&format!("/repos/{repo}/commits/{sha_encoded}/status"))?;
    let legacy_state = parse_legacy_statuses(&legacy_value, &mut checks);
    let runs_value = api.get_json(&format!(
        "/repos/{repo}/actions/runs?head_sha={sha_encoded}&per_page={MAX_RUNS}"
    ))?;
    let runs = parse_runs(&runs_value);

    let pr = if let Some(mut pull) = pull {
        let reviews = api
            .get_json(&format!(
                "/repos/{repo}/pulls/{}/reviews?per_page={MAX_REVIEWS}",
                pull.number
            ))
            .map(|value| parse_reviews(&value))
            .unwrap_or_default();
        let requested = api
            .get_json(&format!(
                "/repos/{repo}/pulls/{}/requested_reviewers",
                pull.number
            ))
            .map(|value| parse_requested(&value))
            .unwrap_or_default();
        pull.reviews = reviews;
        pull.requested = requested;
        Some(pull)
    } else {
        None
    };

    let state = derive_state(&checks, &runs, &legacy_state);
    Ok(CiStatus {
        repo: repo.to_string(),
        reference: if reference.is_empty() {
            branch.clone()
        } else {
            reference.to_string()
        },
        sha,
        branch,
        state,
        legacy_state,
        checks,
        checks_truncated,
        runs,
        pr,
        fetched_at: now_ms(),
    })
}

/// Ask GitHub to rerun one workflow run, either all jobs or only failed ones.
/// The caller must have obtained explicit confirmation before calling.
pub fn rerun(
    api: &str,
    repo: &str,
    run_id: u64,
    failed_only: bool,
    token: &str,
) -> Result<(), String> {
    let repo = repo.trim();
    validate_repo(repo)?;
    if run_id == 0 {
        return Err("runId must be a positive workflow run id".to_string());
    }
    if token.trim().is_empty() {
        return Err("a GitHub token is required".to_string());
    }
    let api = Api::new(api, token.trim())?;
    api.post_empty(&rerun_path(repo, run_id, failed_only))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repo_and_reference_validation_rejects_injection_shapes() {
        assert!(validate_repo("owner/repo").is_ok());
        assert!(validate_repo("owner/repo/extra").is_err());
        assert!(validate_repo("owner/").is_err());
        assert!(validate_repo("owner/re po").is_err());
        assert!(validate_reference("feature/ci").is_ok());
        assert!(validate_reference("--evil").is_err());
        assert!(validate_reference("a b").is_err());
        assert!(validate_reference("").is_err());
        assert!(validate_api("https://api.github.com").is_ok());
        assert!(validate_api("http://127.0.0.1:9000").is_ok());
        assert!(validate_api("http://example.com").is_err());
        assert!(validate_api("not a url").is_err());
    }

    #[test]
    fn path_segments_are_percent_encoded() {
        assert_eq!(encode_segment("feature/ci"), "feature%2Fci");
        assert_eq!(encode_segment("main"), "main");
        assert_eq!(encode_segment("a b"), "a%20b");
    }

    #[test]
    fn check_runs_and_legacy_statuses_merge_into_one_state() {
        let value = json!({
            "total_count": 2,
            "check_runs": [
                {"name": "build", "status": "completed", "conclusion": "success", "details_url": "https://x/1", "started_at": "t0", "completed_at": "t1"},
                {"name": "test", "status": "completed", "conclusion": "neutral", "details_url": "", "started_at": "", "completed_at": ""}
            ]
        });
        let (mut checks, truncated) = parse_checks(&value);
        assert!(!truncated);
        assert_eq!(checks.len(), 2);
        let legacy = parse_legacy_statuses(
            &json!({"state": "success", "statuses": [{"context": "lint", "state": "success", "target_url": "https://x/2"}]}),
            &mut checks,
        );
        assert_eq!(checks.len(), 3);
        assert_eq!(checks[2].source, "status");
        assert_eq!(checks[2].conclusion.as_deref(), Some("success"));
        assert_eq!(derive_state(&checks, &[], &legacy), "success");
    }

    #[test]
    fn pending_and_failed_checks_win_over_success() {
        let checks = vec![CiCheck {
            source: "check".into(),
            name: "build".into(),
            status: "completed".into(),
            conclusion: Some("failure".into()),
            ..Default::default()
        }];
        assert_eq!(derive_state(&checks, &[], "success"), "failure");
        let pending = vec![CiCheck {
            source: "check".into(),
            name: "build".into(),
            status: "in_progress".into(),
            conclusion: None,
            ..Default::default()
        }];
        assert_eq!(derive_state(&pending, &[], "failure"), "pending");
        assert_eq!(derive_state(&[], &[], ""), "none");
        assert_eq!(derive_state(&[], &[], "pending"), "pending");
    }

    #[test]
    fn workflow_runs_and_rerun_path_are_parsed() {
        let value = json!({
            "workflow_runs": [
                {"id": 42, "name": "CI", "event": "push", "status": "completed", "conclusion": "failure", "head_branch": "main", "head_sha": "abc", "html_url": "https://x/run/42", "created_at": "c", "updated_at": "u"}
            ]
        });
        let runs = parse_runs(&value);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].id, 42);
        assert_eq!(runs[0].conclusion.as_deref(), Some("failure"));
        assert_eq!(
            rerun_path("o/r", 42, false),
            "/repos/o/r/actions/runs/42/rerun"
        );
        assert_eq!(
            rerun_path("o/r", 42, true),
            "/repos/o/r/actions/runs/42/rerun-failed-jobs"
        );
    }

    #[test]
    fn pull_request_reviews_and_requested_reviewers_parse() {
        let meta = json!({
            "number": 12,
            "title": "Add CI",
            "state": "open",
            "draft": true,
            "merged": false,
            "html_url": "https://x/pr/12",
            "head": {"ref": "feature/ci", "sha": "abc123"},
            "base": {"ref": "main"}
        });
        let pull = parse_pr_meta(&meta);
        assert_eq!(pull.number, 12);
        assert_eq!(pull.branch, "feature/ci");
        assert!(pull.draft);
        let reviews = parse_reviews(&json!([
            {"user": {"login": "alice"}, "state": "APPROVED", "submitted_at": "t1"},
            {"user": {"login": "bob"}, "state": "CHANGES_REQUESTED", "submitted_at": "t2"}
        ]));
        assert_eq!(reviews.len(), 2);
        assert_eq!(reviews[0].author, "alice");
        let requested = parse_requested(&json!({
            "users": [{"login": "carol"}],
            "teams": [{"slug": "core"}]
        }));
        assert_eq!(
            requested,
            vec!["carol".to_string(), "team:core".to_string()]
        );
    }

    #[test]
    fn missing_token_is_rejected_before_any_network_call() {
        assert!(status(DEFAULT_API, "o/r", "main", None, "  ").is_err());
        assert!(rerun(DEFAULT_API, "o/r", 1, false, "").is_err());
        assert!(rerun(DEFAULT_API, "o/r", 0, false, "token").is_err());
        assert!(status(DEFAULT_API, "bad", "main", None, "token").is_err());
        assert!(status(DEFAULT_API, "o/r", "", Some(0), "token").is_err());
    }
}
