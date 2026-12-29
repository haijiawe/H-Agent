//! `h-agent update` — check whether a newer H-Agent release exists.
//!
//! The check is read-only: it asks a release endpoint (GitHub's latest release
//! by default), parses the tag as a semantic version and compares it with the
//! running binary's version. It never downloads, replaces or executes an
//! installer; installing a new binary stays an explicit operator action.

use std::cmp::Ordering;
use std::io::Write;
use std::time::Duration;

use h_agent_net::{Client, ClientOptions, Response};
use serde::{Deserialize, Serialize};

use crate::{one_line, write_json, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

/// GitHub's latest-release endpoint. `--url` or `H_AGENT_UPDATE_URL` may point
/// at a mirror or an enterprise endpoint with the same release shape.
pub const DEFAULT_URL: &str = "https://api.github.com/repos/haijiawe/H-Agent/releases/latest";
/// Environment override for operators who mirror releases internally.
pub const ENV_URL: &str = "H_AGENT_UPDATE_URL";
const DEFAULT_TIMEOUT_SECS: u64 = 15;
const MAX_TIMEOUT_SECS: u64 = 120;
const MAX_BODY_BYTES: usize = 512 << 10;
const ERROR_CHARS: usize = 240;
const TAG_CHARS: usize = 120;
const NAME_CHARS: usize = 200;
const URL_CHARS: usize = 500;

pub const USAGE: &str = "usage: h-agent update [flags]

Check whether a newer H-Agent release exists. Read-only: never downloads,
installs or replaces the running binary.

Flags:
  --json               print one JSON object instead of the human line
  --url <url>          releases endpoint to query (default: GitHub latest release;
                       environment H_AGENT_UPDATE_URL overrides the default)
  --timeout <seconds>  network timeout, 1-120 (default: 15)
  --help               show this message

exit: 0 check completed (even when an update is available), 1 network or
release payload failure, 2 usage error
";

#[derive(Debug, Default)]
struct Options {
    json: bool,
    url: Option<String>,
    timeout_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<String>,
}

impl Version {
    fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let trimmed = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .filter(|rest| rest.as_bytes().first().is_some_and(u8::is_ascii_digit))
            .unwrap_or(trimmed);
        let without_build = trimmed
            .split_once('+')
            .map(|(head, _)| head)
            .unwrap_or(trimmed);
        if without_build.is_empty() || without_build.chars().any(char::is_whitespace) {
            return None;
        }
        let (core, prerelease) = match without_build.split_once('-') {
            Some((core, pre)) => {
                if pre.is_empty()
                    || !pre
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '-')
                {
                    return None;
                }
                (core, Some(pre.to_string()))
            }
            None => (without_build, None),
        };
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() != 3 {
            return None;
        }
        let mut numbers = [0u64; 3];
        for (slot, part) in numbers.iter_mut().zip(parts) {
            if part.is_empty() || !part.chars().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
            *slot = part.parse().ok()?;
        }
        Some(Self {
            major: numbers[0],
            minor: numbers[1],
            patch: numbers[2],
            prerelease,
        })
    }

    fn compare(&self, other: &Self) -> Ordering {
        let core =
            (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch));
        if core != Ordering::Equal {
            return core;
        }
        match (&self.prerelease, &other.prerelease) {
            (None, None) => Ordering::Equal,
            // A release outranks its own prereleases.
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(left), Some(right)) => compare_prerelease(left, right),
        }
    }

    fn display(&self) -> String {
        let mut text = format!("{}.{}.{}", self.major, self.minor, self.patch);
        if let Some(pre) = &self.prerelease {
            text.push('-');
            text.push_str(pre);
        }
        text
    }
}

fn compare_prerelease(left: &str, right: &str) -> Ordering {
    let left_parts: Vec<&str> = left.split('.').collect();
    let right_parts: Vec<&str> = right.split('.').collect();
    for (a, b) in left_parts.iter().zip(&right_parts) {
        let order = match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => a.cmp(b),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    left_parts.len().cmp(&right_parts.len())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    UpToDate,
    UpdateAvailable,
    Ahead,
}

impl Status {
    fn from_versions(current: &Version, latest: &Version) -> Self {
        match current.compare(latest) {
            Ordering::Less => Self::UpdateAvailable,
            Ordering::Equal => Self::UpToDate,
            Ordering::Greater => Self::Ahead,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    current: String,
    latest: String,
    latest_tag: String,
    status: Status,
    update_available: bool,
    prerelease: bool,
    release_name: String,
    release_url: String,
    published_at: String,
    endpoint: String,
}

#[derive(Debug, Default, Deserialize)]
struct ReleasePayload {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    message: Option<String>,
}

fn usage_error<T>(stderr: &mut dyn Write, message: &str) -> Result<T, i32> {
    let _ = writeln!(stderr, "{message}\n\n{USAGE}");
    Err(EXIT_USAGE)
}

fn parse(args: &[String], stderr: &mut dyn Write) -> Result<Options, i32> {
    let mut options = Options {
        timeout_secs: DEFAULT_TIMEOUT_SECS,
        ..Options::default()
    };
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        index += 1;
        match arg {
            "--json" => options.json = true,
            "--url" => {
                let Some(value) = args.get(index) else {
                    return usage_error(stderr, "h-agent update: --url needs a value");
                };
                if value.trim().is_empty() {
                    return usage_error(stderr, "h-agent update: --url must not be empty");
                }
                options.url = Some(value.clone());
                index += 1;
            }
            "--timeout" => {
                let Some(value) = args.get(index) else {
                    return usage_error(stderr, "h-agent update: --timeout needs a value");
                };
                let parsed: u64 = value.parse().unwrap_or(0);
                if !(1..=MAX_TIMEOUT_SECS).contains(&parsed) {
                    return usage_error(
                        stderr,
                        &format!(
                            "h-agent update: --timeout must be an integer 1-{MAX_TIMEOUT_SECS}, got {value:?}"
                        ),
                    );
                }
                options.timeout_secs = parsed;
                index += 1;
            }
            other if other.starts_with('-') => {
                return usage_error(stderr, &format!("h-agent update: unknown flag {other:?}"));
            }
            other => {
                return usage_error(
                    stderr,
                    &format!("h-agent update: unexpected argument {other:?}"),
                );
            }
        }
    }
    Ok(options)
}

fn resolve_endpoint(flag: Option<&str>, env_value: Option<&str>) -> String {
    flag.map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| env_value.map(str::trim).filter(|value| !value.is_empty()))
        .unwrap_or(DEFAULT_URL)
        .to_string()
}

fn clip(value: &str, chars: usize) -> String {
    let mut out = String::new();
    for (index, ch) in one_line(value).chars().enumerate() {
        if index >= chars {
            break;
        }
        out.push(ch);
    }
    out.trim().to_string()
}

fn safe_release_url(raw: Option<&str>) -> String {
    let value = raw.map(|text| clip(text, URL_CHARS)).unwrap_or_default();
    if value.starts_with("https://") || value.starts_with("http://") {
        value
    } else {
        String::new()
    }
}

fn remote_error(response: &Response) -> String {
    let detail = serde_json::from_slice::<serde_json::Value>(&response.body)
        .ok()
        .and_then(|value| {
            value
                .get("message")
                .and_then(|message| message.as_str())
                .map(str::to_string)
        })
        .map(|message| clip(&message, ERROR_CHARS))
        .unwrap_or_default();
    if detail.is_empty() {
        format!("release endpoint: {}", response.error_summary())
    } else {
        format!("release endpoint: {}: {detail}", response.error_summary())
    }
}

fn check_endpoint(endpoint: &str, timeout_secs: u64) -> Result<Report, String> {
    let endpoint = crate::github_ci::validate_api(endpoint)?;
    let client = Client::new(ClientOptions {
        timeout: Duration::from_secs(timeout_secs),
        max_bytes: MAX_BODY_BYTES,
        ..Default::default()
    })
    .map_err(|err| format!("update client: {}", clip(err.message(), ERROR_CHARS)))?;
    let headers = vec![
        (
            "Accept".to_string(),
            "application/vnd.github+json".to_string(),
        ),
        (
            "User-Agent".to_string(),
            format!("h-agent/{}", crate::VERSION),
        ),
        ("X-GitHub-Api-Version".to_string(), "2022-11-28".to_string()),
    ];
    let response = client
        .get_with_headers(&endpoint, &headers)
        .map_err(|err| format!("release endpoint: {}", clip(err.message(), ERROR_CHARS)))?;
    if !response.is_success() {
        return Err(remote_error(&response));
    }
    let payload: ReleasePayload = serde_json::from_slice(&response.body).map_err(|err| {
        format!(
            "release endpoint returned invalid JSON: {}",
            clip(&err.to_string(), ERROR_CHARS)
        )
    })?;
    let tag = clip(&payload.tag_name, TAG_CHARS);
    if tag.is_empty() {
        if let Some(message) = payload.message.as_deref() {
            let message = clip(message, ERROR_CHARS);
            if !message.is_empty() {
                return Err(format!("release endpoint: {message}"));
            }
        }
        return Err("release endpoint response has no tag_name".to_string());
    }
    let latest = Version::parse(&tag)
        .ok_or_else(|| format!("latest release tag {tag:?} is not a semantic version"))?;
    let current = Version::parse(crate::VERSION).ok_or_else(|| {
        format!(
            "running version {:?} is not a semantic version",
            crate::VERSION
        )
    })?;
    let status = Status::from_versions(&current, &latest);
    Ok(Report {
        current: current.display(),
        latest: latest.display(),
        latest_tag: tag,
        status,
        update_available: status == Status::UpdateAvailable,
        prerelease: payload.prerelease,
        release_name: payload
            .name
            .as_deref()
            .map(|name| clip(name, NAME_CHARS))
            .unwrap_or_default(),
        release_url: safe_release_url(payload.html_url.as_deref()),
        published_at: payload
            .published_at
            .as_deref()
            .map(|when| clip(when, 80))
            .unwrap_or_default(),
        endpoint,
    })
}

fn render_human(report: &Report) -> String {
    match report.status {
        Status::UpdateAvailable => {
            let mut line = format!("update available: {} -> {}", report.current, report.latest);
            if report.prerelease {
                line.push_str(" (prerelease)");
            }
            if !report.release_url.is_empty() {
                line.push_str(&format!(" {}", report.release_url));
            }
            line
        }
        Status::UpToDate => format!(
            "up to date: {} (latest release {})",
            report.current, report.latest_tag
        ),
        Status::Ahead => format!(
            "ahead of latest release: current {}, latest {}",
            report.current, report.latest
        ),
    }
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    let options = match parse(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };
    let env_value = std::env::var(ENV_URL).ok();
    let endpoint = resolve_endpoint(options.url.as_deref(), env_value.as_deref());
    let report = match check_endpoint(&endpoint, options.timeout_secs) {
        Ok(report) => report,
        Err(error) => {
            let _ = writeln!(stderr, "h-agent update: {error}");
            return EXIT_FAILURE;
        }
    };
    if options.json {
        let code = write_json(stdout, stderr, "update", &report);
        return if code == EXIT_OK {
            EXIT_OK
        } else {
            EXIT_FAILURE
        };
    }
    let _ = writeln!(stdout, "{}", render_human(&report));
    EXIT_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn serve(status: u16, body: &str) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let port = listener.local_addr().expect("addr").port();
        let body = body.to_string();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut request = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        request.extend_from_slice(&chunk[..read]);
                        if request.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                }
            }
            let reason = if status == 200 { "OK" } else { "Error" };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
            String::from_utf8_lossy(&request).to_string()
        });
        (format!("http://127.0.0.1:{port}/releases/latest"), handle)
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn parses_release_versions_and_rejects_garbage() {
        assert_eq!(
            Version::parse("v1.2.3"),
            Some(Version {
                major: 1,
                minor: 2,
                patch: 3,
                prerelease: None
            })
        );
        assert_eq!(
            Version::parse("1.2.3-rc.1+build.5").map(|version| version.display()),
            Some("1.2.3-rc.1".to_string())
        );
        for bad in [
            "", "1.2", "1.2.3.4", "v", "1.x.3", "1.2.3-", "1.2.3 rc", "latest",
        ] {
            assert!(Version::parse(bad).is_none(), "should reject {bad:?}");
        }
    }

    #[test]
    fn orders_versions_including_prereleases() {
        let parse = |raw: &str| Version::parse(raw).expect("version");
        assert_eq!(parse("1.0.0").compare(&parse("1.0.0")), Ordering::Equal);
        assert_eq!(parse("1.0.0").compare(&parse("1.0.1")), Ordering::Less);
        assert_eq!(parse("1.2.0").compare(&parse("1.1.9")), Ordering::Greater);
        assert_eq!(parse("2.0.0").compare(&parse("1.99.99")), Ordering::Greater);
        assert_eq!(parse("1.0.0-rc.1").compare(&parse("1.0.0")), Ordering::Less);
        assert_eq!(
            parse("1.0.0-rc.2").compare(&parse("1.0.0-rc.1")),
            Ordering::Greater
        );
        assert_eq!(
            parse("1.0.0-beta").compare(&parse("1.0.0-alpha")),
            Ordering::Greater
        );
        assert_eq!(
            parse("1.0.0-1").compare(&parse("1.0.0-alpha")),
            Ordering::Less
        );
        assert_eq!(
            parse("1.0.0-alpha").compare(&parse("1.0.0-alpha.1")),
            Ordering::Less
        );
    }

    #[test]
    fn classifies_versions_relative_to_running_binary() {
        let current = Version::parse("1.2.3").expect("current");
        assert_eq!(
            Status::from_versions(&current, &Version::parse("1.2.3").expect("latest")),
            Status::UpToDate
        );
        assert_eq!(
            Status::from_versions(&current, &Version::parse("1.2.4").expect("latest")),
            Status::UpdateAvailable
        );
        assert_eq!(
            Status::from_versions(&current, &Version::parse("1.2.2").expect("latest")),
            Status::Ahead
        );
    }

    #[test]
    fn resolves_endpoint_precedence() {
        assert_eq!(resolve_endpoint(None, None), DEFAULT_URL);
        assert_eq!(resolve_endpoint(None, Some("  ")), DEFAULT_URL);
        assert_eq!(
            resolve_endpoint(None, Some("https://mirror.example/release")),
            "https://mirror.example/release"
        );
        assert_eq!(
            resolve_endpoint(
                Some("https://flag.example/release"),
                Some("https://mirror.example/release")
            ),
            "https://flag.example/release"
        );
    }

    #[test]
    fn validate_api_allows_only_https_or_loopback() {
        assert!(crate::github_ci::validate_api("http://127.0.0.1:8080/latest").is_ok());
        assert!(crate::github_ci::validate_api("https://api.github.com/releases/latest").is_ok());
        assert!(crate::github_ci::validate_api("http://example.com/latest").is_err());
        assert!(crate::github_ci::validate_api("file:///tmp/release.json").is_err());
    }

    #[test]
    fn json_check_reports_update_and_sends_expected_headers() {
        let (url, handle) = serve(
            200,
            r#"{"tag_name":"v99.0.0","name":"H-Agent 99","html_url":"https://github.com/haijiawe/H-Agent/releases/tag/v99.0.0","published_at":"2026-12-29T00:00:00Z","prerelease":false}"#,
        );
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &strings(&["--json", "--url", &url, "--timeout", "5"]),
            &mut out,
            &mut err,
        );
        let request = handle.join().expect("mock server");
        assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
        let json: serde_json::Value = serde_json::from_slice(&out).expect("json output");
        assert_eq!(json["status"], "update_available");
        assert_eq!(json["updateAvailable"], true);
        assert_eq!(json["latest"], "99.0.0");
        assert_eq!(json["latestTag"], "v99.0.0");
        assert_eq!(json["releaseName"], "H-Agent 99");
        assert_eq!(
            json["releaseUrl"],
            "https://github.com/haijiawe/H-Agent/releases/tag/v99.0.0"
        );
        assert_eq!(json["endpoint"], url);
        assert!(
            request.starts_with("GET /releases/latest "),
            "request: {request}"
        );
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains("accept: application/vnd.github+json"));
        assert!(lower.contains("user-agent: h-agent/"), "request: {request}");
    }

    #[test]
    fn human_output_reports_up_to_date_and_ahead() {
        let (url, handle) = serve(200, &format!("{{\"tag_name\":\"{}\"}}", crate::VERSION));
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&strings(&["--url", &url]), &mut out, &mut err);
        let _ = handle.join();
        assert_eq!(code, EXIT_OK);
        let text = String::from_utf8(out).expect("utf8");
        assert!(text.contains("up to date:"), "output: {text}");

        let current = Version::parse(crate::VERSION).expect("current");
        let (old_url, old_handle) = serve(200, r#"{"tag_name":"v0.0.1"}"#);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&strings(&["--url", &old_url]), &mut out, &mut err);
        let _ = old_handle.join();
        assert_eq!(code, EXIT_OK);
        let text = String::from_utf8(out).expect("utf8");
        if current.compare(&Version::parse("0.0.1").expect("old")) == Ordering::Greater {
            assert!(text.contains("ahead of latest release:"), "output: {text}");
        }
    }

    #[test]
    fn http_error_uses_api_message_and_fails() {
        let (url, handle) = serve(403, r#"{"message":"API rate limit exceeded"}"#);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&strings(&["--url", &url]), &mut out, &mut err);
        let _ = handle.join();
        assert_eq!(code, EXIT_FAILURE);
        assert!(out.is_empty());
        let text = String::from_utf8(err).expect("utf8");
        assert!(text.contains("403"), "stderr: {text}");
        assert!(text.contains("API rate limit exceeded"), "stderr: {text}");
    }

    #[test]
    fn invalid_tag_and_missing_tag_fail_cleanly() {
        let (url, handle) = serve(200, r#"{"tag_name":"latest"}"#);
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            run(&strings(&["--url", &url]), &mut out, &mut err),
            EXIT_FAILURE
        );
        let _ = handle.join();
        assert!(String::from_utf8_lossy(&err).contains("not a semantic version"));

        let (url, handle) = serve(200, r#"{"message":"Not Found"}"#);
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            run(&strings(&["--url", &url]), &mut out, &mut err),
            EXIT_FAILURE
        );
        let _ = handle.join();
        assert!(String::from_utf8_lossy(&err).contains("Not Found"));
    }

    #[test]
    fn rejects_bad_flags_and_unsafe_endpoints_without_network() {
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            run(&strings(&["--timeout", "0"]), &mut out, &mut err),
            EXIT_USAGE
        );
        assert_eq!(run(&strings(&["--bogus"]), &mut out, &mut err), EXIT_USAGE);
        assert_eq!(run(&strings(&["--url"]), &mut out, &mut err), EXIT_USAGE);
        assert_eq!(
            run(
                &strings(&["--url", "http://example.com/latest"]),
                &mut out,
                &mut err
            ),
            EXIT_FAILURE
        );
        assert!(String::from_utf8_lossy(&err).contains("https"));
        let mut help = Vec::new();
        assert_eq!(
            run(&strings(&["--help"]), &mut help, &mut Vec::new()),
            EXIT_OK
        );
        assert!(String::from_utf8_lossy(&help).contains("usage: h-agent update"));
    }
}
