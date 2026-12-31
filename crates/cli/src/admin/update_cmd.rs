//! `h-agent update` — check, install or roll back an H-Agent release.
//!
//! The default check is read-only: it asks a release endpoint (GitHub's latest
//! release by default), parses the tag as a semantic version and compares it
//! with the running binary's version. `--install` explicitly downloads a
//! matching release asset, verifies its SHA-256, keeps the previous binary as
//! `<target>.bak` and swaps the new bytes in atomically; `--rollback` restores
//! that backup. Neither path runs an installer or a shell. With `--pubkey` or
//! `H_AGENT_UPDATE_PUBKEY`, `--install` also requires a detached Ed25519
//! signature over the downloaded asset bytes before touching the target.
//! Release archives (`.zip`, `.tar.gz`, `.tgz`) are accepted as assets: the
//! checksum and signature cover the archive bytes, then a single `h-agent`
//! (or `h-agent.exe`) member is extracted and installed.

use std::cmp::Ordering;
use std::ffi::OsString;
use std::fs;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use h_agent_core::sha256_hex;
use h_agent_net::{Client, ClientOptions, Proxy, Response};
use serde::{Deserialize, Serialize};

use crate::updatesignature::*;
use crate::{one_line, write_json, EXIT_FAILURE, EXIT_OK, EXIT_USAGE};

#[path = "update_auto.rs"]
mod update_auto;
#[path = "update_patch.rs"]
mod update_patch;

/// GitHub's latest-release endpoint. `--url` or `H_AGENT_UPDATE_URL` may point
/// at a mirror or an enterprise endpoint with the same release shape.
pub const DEFAULT_URL: &str = "https://api.github.com/repos/haijiawe/H-Agent/releases/latest";
/// Environment override for operators who mirror releases internally.
pub const ENV_URL: &str = "H_AGENT_UPDATE_URL";
/// Optional expected checksum for `--install`; `--sha256` takes precedence.
pub const ENV_SHA256: &str = "H_AGENT_UPDATE_SHA256";
/// Optional Ed25519 public key (64 hex characters) that requires a detached
/// release signature; `--pubkey` takes precedence.
pub const ENV_PUBKEY: &str = "H_AGENT_UPDATE_PUBKEY";

/// A comma/semicolon/whitespace-separated list of trusted 64-hex Ed25519 public
/// keys. Used during key rotation, when a release may be signed by any listed
/// key; `--pubkey` and `H_AGENT_UPDATE_PUBKEY` take precedence.
pub const ENV_PUBKEYS: &str = "H_AGENT_UPDATE_PUBKEYS";

/// Comma/semicolon/whitespace-separated trusted keys withdrawn by the
/// operator. Revoked keys are removed from whichever key set was selected.
pub const ENV_REVOKED_KEYS: &str = "H_AGENT_UPDATE_REVOKED_KEYS";

/// Comma/semicolon/whitespace-separated `key@YYYY-MM-DD` entries. A trusted
/// public key is dropped once the current UTC day reaches its expiry date.
pub const ENV_KEY_EXPIRY: &str = "H_AGENT_UPDATE_KEY_EXPIRY";
/// Optional path to a detached signature file; `--signature` takes precedence.
pub const ENV_SIGNATURE: &str = "H_AGENT_UPDATE_SIGNATURE";
const DEFAULT_TIMEOUT_SECS: u64 = 15;
const MAX_TIMEOUT_SECS: u64 = 120;
const MAX_BODY_BYTES: usize = 512 << 10;
const MAX_ASSET_BYTES: usize = 256 << 20;
const MAX_CHECKSUM_BYTES: usize = 1 << 20;
const MAX_SIGNATURE_BYTES: usize = 4096;
const MAX_ARCHIVE_ENTRIES: usize = 4096;
const MAX_TAR_STREAM_BYTES: u64 = 512 << 20;
const ERROR_CHARS: usize = 240;
const TAG_CHARS: usize = 120;
const NAME_CHARS: usize = 200;
const URL_CHARS: usize = 500;

pub const USAGE: &str = "usage: h-agent update [flags]
       h-agent update patch <old> <new> <out>
       h-agent update auto <status|enable|disable|run> [flags]

Check whether a newer H-Agent release exists. By default this is read-only:
it never downloads, installs or replaces the running binary.
`h-agent update patch` builds a binary delta patch from <old> to <new> for
release publishing; `--install --patch <file>` applies such a patch to the
current target instead of downloading the full asset.
`h-agent update auto enable` registers a per-user scheduled background check
(Windows Task Scheduler, launchd or a systemd user timer) that runs
`h-agent update auto run [--install]`; `auto status` reports the registration
and last result, and `auto disable` removes it.

Flags:
  --json               print one JSON object instead of the human line
  --url <url>          releases endpoint to query (default: GitHub latest release;
                       environment H_AGENT_UPDATE_URL overrides the default)
  --timeout <seconds>  network timeout, 1-120 (default: 15)
  --proxy <url>        explicit http://[user:pass@]host[:port] proxy for the
                       release check and every download (default: HTTPS_PROXY /
                       HTTP_PROXY / ALL_PROXY from the environment)
  --install            with a newer release, download a matching asset, verify
                       its SHA-256, back up the target and replace it
  --asset <name>       release asset name to install instead of matching the
                       current platform automatically
  --patch <file>       with --install: apply a delta patch to the current
                       target, verify the reconstructed bytes against the
                       release SHA-256/signature, then install
  --sha256 <hex>       expected SHA-256 of the downloaded asset (default:
                       release asset digest, checksum asset, or
                       H_AGENT_UPDATE_SHA256)
  --pubkey <hex|token> require a detached Ed25519 signature from this 64-hex
                       public key or minisign public-key token (environment
                       H_AGENT_UPDATE_PUBKEY, or a rotation list in
                       H_AGENT_UPDATE_PUBKEYS; builds may embed a default list
                       with H_AGENT_EMBEDDED_UPDATE_PUBKEYS and withdraw keys
                       via H_AGENT_UPDATE_REVOKED_KEYS; H_AGENT_UPDATE_KEY_EXPIRY
                       takes key@YYYY-MM-DD entries and drops keys on/after that
                       UTC day, failing closed if none remain). When trusted keys are
                       configured, a release may also publish revoked-keys.txt
                       with a detached .sig/.ed25519/.minisig asset; it is
                       verified before narrowing the trusted list
  --signature <path>   detached signature file, hex/base64/raw 64 bytes, or a
                       minisign .minisig file (verifies legacy Ed/prehashed
                       ED primary signature and trusted-comment signature)
                       (default: H_AGENT_UPDATE_SIGNATURE, then <asset>.sig)
  --target <path>      binary path to replace (default: the running h-agent;
                       a backup is kept at <path>.bak)
  --rollback           restore <target>.bak over <target> without using the network
  --help               show this message

exit: 0 check or install/rollback completed (even when an update is available),
1 network, payload or install failure, 2 usage error
";

#[derive(Debug, Default)]
struct Options {
    json: bool,
    url: Option<String>,
    timeout_secs: u64,
    proxy: Option<Proxy>,
    install: bool,
    rollback: bool,
    asset: Option<String>,
    sha256: Option<String>,
    pubkey: Option<String>,
    signature: Option<String>,
    target: Option<String>,
    patch: Option<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    install: Option<InstallReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct InstallReport {
    installed: bool,
    asset: String,
    asset_url: String,
    sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    signature: Option<SignatureReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    patch: Option<PatchReport>,
    target: String,
    backup: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct PatchReport {
    source: String,
    patch_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SignatureReport {
    verified: bool,
    algorithm: String,
    public_key: String,
    source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct RollbackReport {
    rolled_back: bool,
    target: String,
    backup: String,
    restored_sha256: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct ReleaseAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    digest: Option<String>,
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
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

struct Checked {
    report: Report,
    assets: Vec<ReleaseAsset>,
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
            "--install" => options.install = true,
            "--rollback" => options.rollback = true,
            "--asset" => {
                let Some(value) = args.get(index) else {
                    return usage_error(stderr, "h-agent update: --asset needs a value");
                };
                if value.trim().is_empty() {
                    return usage_error(stderr, "h-agent update: --asset must not be empty");
                }
                options.asset = Some(value.clone());
                index += 1;
            }
            "--sha256" => {
                let Some(value) = args.get(index) else {
                    return usage_error(stderr, "h-agent update: --sha256 needs a value");
                };
                let Some(normalized) = normalize_sha256(value) else {
                    return usage_error(
                        stderr,
                        &format!(
                            "h-agent update: --sha256 must be 64 hex characters, got {value:?}"
                        ),
                    );
                };
                options.sha256 = Some(normalized);
                index += 1;
            }
            "--pubkey" => {
                let Some(value) = args.get(index) else {
                    return usage_error(stderr, "h-agent update: --pubkey needs a value");
                };
                let Some(normalized) = normalize_key_token(value) else {
                    return usage_error(
                        stderr,
                        &format!(
                            "h-agent update: --pubkey must be 64 hex characters or a minisign public key, got {value:?}"
                        ),
                    );
                };
                options.pubkey = Some(normalized);
                index += 1;
            }
            "--patch" => {
                let Some(value) = args.get(index) else {
                    return usage_error(stderr, "h-agent update: --patch needs a value");
                };
                if value.trim().is_empty() {
                    return usage_error(stderr, "h-agent update: --patch must not be empty");
                }
                options.patch = Some(value.clone());
                index += 1;
            }
            "--signature" => {
                let Some(value) = args.get(index) else {
                    return usage_error(stderr, "h-agent update: --signature needs a value");
                };
                if value.trim().is_empty() {
                    return usage_error(stderr, "h-agent update: --signature must not be empty");
                }
                options.signature = Some(value.clone());
                index += 1;
            }
            "--target" => {
                let Some(value) = args.get(index) else {
                    return usage_error(stderr, "h-agent update: --target needs a value");
                };
                if value.trim().is_empty() {
                    return usage_error(stderr, "h-agent update: --target must not be empty");
                }
                options.target = Some(value.clone());
                index += 1;
            }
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
            "--proxy" => {
                let Some(value) = args.get(index) else {
                    return usage_error(stderr, "h-agent update: --proxy needs a value");
                };
                let Some(parsed) = Proxy::parse(value.trim()).ok() else {
                    return usage_error(
                        stderr,
                        &format!("h-agent update: --proxy must be http://[user:pass@]host[:port], got {value:?}"),
                    );
                };
                options.proxy = Some(parsed);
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

fn normalize_sha256(raw: &str) -> Option<String> {
    normalize_hex_key(raw)
}

pub(crate) fn normalize_hex_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.len() == 64 && trimmed.chars().all(|ch| ch.is_ascii_hexdigit()) {
        Some(trimmed)
    } else {
        None
    }
}

fn validate_options(options: &Options, stderr: &mut dyn Write) -> Result<(), i32> {
    if options.install && options.rollback {
        return usage_error(
            stderr,
            "h-agent update: --install and --rollback cannot be combined",
        );
    }
    if options.rollback
        && (options.asset.is_some()
            || options.sha256.is_some()
            || options.pubkey.is_some()
            || options.signature.is_some()
            || options.patch.is_some())
    {
        return usage_error(
            stderr,
            "h-agent update: --rollback does not take --asset, --sha256, --pubkey, --signature or --patch",
        );
    }
    if !options.install
        && (options.asset.is_some()
            || options.sha256.is_some()
            || options.pubkey.is_some()
            || options.signature.is_some()
            || options.patch.is_some())
    {
        return usage_error(
            stderr,
            "h-agent update: --asset, --sha256, --pubkey, --signature and --patch require --install",
        );
    }
    if !options.install && !options.rollback && options.target.is_some() {
        return usage_error(
            stderr,
            "h-agent update: --target requires --install or --rollback",
        );
    }
    Ok(())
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

fn check_endpoint(
    endpoint: &str,
    timeout_secs: u64,
    proxy: Option<&Proxy>,
) -> Result<Checked, String> {
    let endpoint = crate::github_ci::validate_api(endpoint)?;
    let client = Client::new(ClientOptions {
        timeout: Duration::from_secs(timeout_secs),
        max_bytes: MAX_BODY_BYTES,
        proxy: proxy.cloned(),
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
    let report = Report {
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
        install: None,
    };
    Ok(Checked {
        report,
        assets: payload.assets,
    })
}

fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut raw: OsString = path.as_os_str().to_os_string();
    raw.push(suffix);
    PathBuf::from(raw)
}

fn is_checksum_sidecar(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".sha256")
        || lower.ends_with(".sha256sum")
        || lower.contains("sha256sums")
        || lower.contains("checksums")
        || lower.ends_with(".sig")
        || lower.ends_with(".asc")
}

fn has_any_token(lower: &str, tokens: &[&str]) -> bool {
    tokens.iter().any(|token| lower.contains(token))
}

fn is_archive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".tar.gz") || lower.ends_with(".tgz") || lower.ends_with(".zip")
}

fn matches_host_asset(name: &str, os: &str, arch: &str) -> bool {
    if is_checksum_sidecar(name) {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    let named = lower.contains("h-agent") || lower.contains("h_agent");
    if !named {
        return false;
    }
    let os_ok = match os {
        "windows" => has_any_token(&lower, &["windows", "win64", "win32"]),
        "darwin" => has_any_token(&lower, &["darwin", "macos", "apple"]),
        _ => lower.contains("linux"),
    };
    if !os_ok {
        return false;
    }
    if os == "windows" && !lower.ends_with(".exe") && !lower.ends_with(".zip") {
        return false;
    }
    match arch {
        "x86_64" => has_any_token(&lower, &["x86_64", "amd64", "x64"]),
        "aarch64" => has_any_token(&lower, &["aarch64", "arm64"]),
        other => lower.contains(other),
    }
}

fn select_asset<'a>(
    assets: &'a [ReleaseAsset],
    requested: Option<&str>,
    os: &str,
    arch: &str,
) -> Result<&'a ReleaseAsset, String> {
    if let Some(name) = requested {
        return assets
            .iter()
            .find(|asset| asset.name == name && !asset.browser_download_url.trim().is_empty())
            .ok_or_else(|| format!("release has no downloadable asset named {name:?}"));
    }
    let matching = |candidate: &&ReleaseAsset| {
        !candidate.browser_download_url.trim().is_empty()
            && matches_host_asset(&candidate.name, os, arch)
    };
    assets
        .iter()
        .filter(matching)
        .find(|asset| !is_archive_name(&asset.name))
        .or_else(|| assets.iter().find(matching))
        .ok_or_else(|| {
            let names: Vec<&str> = assets
                .iter()
                .map(|asset| asset.name.as_str())
                .filter(|name| !name.is_empty())
                .take(12)
                .collect();
            format!(
                "no release asset matches {os}/{arch}; pass --asset <name> (available: {})",
                if names.is_empty() {
                    "none".to_string()
                } else {
                    names.join(", ")
                }
            )
        })
}

fn digest_sha256(asset: &ReleaseAsset) -> Option<String> {
    let raw = asset.digest.as_deref()?;
    let trimmed = raw.trim();
    let without_prefix = trimmed.strip_prefix("sha256:").unwrap_or(trimmed);
    normalize_sha256(without_prefix)
}

fn checksum_from_text(text: &str, filename: &str) -> Option<String> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        let name = name.trim_start_matches('*');
        let base = name.rsplit('/').next().unwrap_or(name);
        if base == filename {
            if let Some(normalized) = normalize_sha256(hash) {
                return Some(normalized);
            }
        }
    }
    None
}

fn download_bytes(
    url: &str,
    timeout_secs: u64,
    cap: usize,
    proxy: Option<&Proxy>,
) -> Result<Vec<u8>, String> {
    let url = crate::github_ci::validate_api(url)?;
    let client = Client::new(ClientOptions {
        timeout: Duration::from_secs(timeout_secs),
        max_bytes: cap,
        proxy: proxy.cloned(),
        ..Default::default()
    })
    .map_err(|err| format!("download client: {}", clip(err.message(), ERROR_CHARS)))?;
    let headers = vec![
        (
            "User-Agent".to_string(),
            format!("h-agent/{}", crate::VERSION),
        ),
        ("Accept".to_string(), "application/octet-stream".to_string()),
    ];
    let response = client
        .get_with_headers(&url, &headers)
        .map_err(|err| format!("download {url}: {}", clip(err.message(), ERROR_CHARS)))?;
    if !response.is_success() {
        return Err(format!("download {url}: {}", response.error_summary()));
    }
    if response.body.is_empty() {
        return Err(format!("download {url}: empty response body"));
    }
    if response.body.len() > cap {
        return Err(format!(
            "download {url}: {} bytes exceeds the {} byte limit",
            response.body.len(),
            cap
        ));
    }
    Ok(response.body)
}

fn resolve_checksum(
    explicit: Option<&str>,
    assets: &[ReleaseAsset],
    asset: &ReleaseAsset,
    timeout_secs: u64,
    proxy: Option<&Proxy>,
) -> Result<String, String> {
    if let Some(value) = explicit {
        return normalize_sha256(value)
            .ok_or_else(|| "expected checksum is not 64 hex characters".to_string());
    }
    if let Ok(value) = std::env::var(ENV_SHA256) {
        if !value.trim().is_empty() {
            return normalize_sha256(&value)
                .ok_or_else(|| format!("{ENV_SHA256} must be 64 hex characters"));
        }
    }
    if let Some(digest) = digest_sha256(asset) {
        return Ok(digest);
    }
    for sidecar in assets.iter().filter(|candidate| {
        !candidate.browser_download_url.trim().is_empty()
            && is_checksum_sidecar(&candidate.name)
            && candidate.name.to_ascii_lowercase().contains("sha256")
    }) {
        if let Ok(bytes) = download_bytes(
            &sidecar.browser_download_url,
            timeout_secs,
            MAX_CHECKSUM_BYTES,
            proxy,
        ) {
            if let Ok(text) = String::from_utf8(bytes) {
                if let Some(hash) = checksum_from_text(&text, &asset.name) {
                    return Ok(hash);
                }
            }
        }
    }
    Err(
        "refusing to install without a SHA-256 checksum; pass --sha256 <hex>, set \
         H_AGENT_UPDATE_SHA256, or publish a SHA256SUMS asset"
            .to_string(),
    )
}

fn read_signature_file(path: &str) -> Result<(Vec<u8>, String), String> {
    let metadata = fs::metadata(path).map_err(|err| format!("read signature {path}: {err}"))?;
    if !metadata.is_file() {
        return Err(format!("signature {path} is not a file"));
    }
    if metadata.len() as usize > MAX_SIGNATURE_BYTES {
        return Err(format!(
            "signature {path} is {} bytes; limit is {MAX_SIGNATURE_BYTES}",
            metadata.len()
        ));
    }
    let bytes = fs::read(path).map_err(|err| format!("read signature {path}: {err}"))?;
    Ok((bytes, path.to_string()))
}

fn resolve_signature(
    options: &Options,
    assets: &[ReleaseAsset],
    asset: &ReleaseAsset,
    timeout_secs: u64,
) -> Result<(Vec<u8>, String), String> {
    if let Some(path) = options.signature.as_deref() {
        return read_signature_file(path.trim());
    }
    if let Ok(path) = std::env::var(ENV_SIGNATURE) {
        if !path.trim().is_empty() {
            return read_signature_file(path.trim());
        }
    }
    for suffix in [".sig", ".ed25519"] {
        let wanted = format!("{}{suffix}", asset.name);
        if let Some(sidecar) = assets.iter().find(|candidate| {
            candidate.name.eq_ignore_ascii_case(&wanted)
                && !candidate.browser_download_url.trim().is_empty()
        }) {
            let bytes = download_bytes(
                &sidecar.browser_download_url,
                timeout_secs,
                MAX_SIGNATURE_BYTES,
                options.proxy.as_ref(),
            )?;
            return Ok((bytes, sidecar.name.clone()));
        }
    }
    Err(format!(
        "refusing to install without a release signature; pass --signature <file>, set \
         {ENV_SIGNATURE}, or publish a {}.sig asset",
        asset.name
    ))
}

fn archive_binary_member(name: &str) -> bool {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    if cfg!(windows) {
        base.eq_ignore_ascii_case("h-agent.exe")
    } else {
        base.eq_ignore_ascii_case("h-agent")
    }
}

fn extract_from_zip(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|err| format!("archive zip: {err}"))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(format!(
            "archive zip has {} entries; limit is {MAX_ARCHIVE_ENTRIES}",
            archive.len()
        ));
    }
    let mut found: Option<Vec<u8>> = None;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|err| format!("archive zip entry {index}: {err}"))?;
        let name = entry
            .name()
            .map_err(|err| format!("archive zip entry {index}: {err}"))?
            .into_owned();
        if entry.is_dir() || !archive_binary_member(&name) {
            continue;
        }
        if entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            return Err(format!("archive zip member {name:?} is a symlink"));
        }
        if found.is_some() {
            return Err(format!(
                "archive zip contains more than one host h-agent binary (previous and {name})"
            ));
        }
        if entry.size() as usize > MAX_ASSET_BYTES {
            return Err(format!(
                "archive zip member {name:?} is {} bytes; limit is {MAX_ASSET_BYTES}",
                entry.size()
            ));
        }
        let mut data = Vec::with_capacity(entry.size() as usize);
        entry
            .read_to_end(&mut data)
            .map_err(|err| format!("archive zip member {name:?}: {err}"))?;
        if data.is_empty() || data.len() > MAX_ASSET_BYTES {
            return Err(format!(
                "archive zip member {name:?} is {} bytes; limit is 1-{MAX_ASSET_BYTES}",
                data.len()
            ));
        }
        found = Some(data);
    }
    found.ok_or_else(|| {
        "archive zip contains no host h-agent binary (expected h-agent or h-agent.exe)".to_string()
    })
}

fn parse_tar_octal(field: &[u8], what: &str) -> Result<u64, String> {
    let text =
        std::str::from_utf8(field).map_err(|_| format!("archive tar: {what} is not ASCII"))?;
    let text = text.trim_matches(|ch: char| ch == '\0' || ch == ' ');
    if text.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(text, 8).map_err(|_| format!("archive tar: invalid {what} {text:?}"))
}

fn read_tar_exact<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<(), String> {
    reader
        .read_exact(buf)
        .map_err(|err| format!("archive tar: truncated stream: {err}"))
}

fn skip_tar_bytes<R: Read>(reader: &mut R, mut count: u64) -> Result<(), String> {
    let mut buf = [0u8; 8192];
    while count > 0 {
        let take = count.min(buf.len() as u64) as usize;
        read_tar_exact(reader, &mut buf[..take])?;
        count -= take as u64;
    }
    Ok(())
}

fn tar_name(header: &[u8]) -> String {
    let field = |range: std::ops::Range<usize>| {
        let bytes = &header[range];
        let end = bytes
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..end]).into_owned()
    };
    let name = field(0..100);
    let prefix = field(345..500);
    if prefix.is_empty() {
        name
    } else {
        format!("{prefix}/{name}")
    }
}

fn verify_tar_checksum(header: &[u8]) -> Result<(), String> {
    let stored = parse_tar_octal(&header[148..156], "checksum")?;
    let mut sum: u64 = 0;
    for (index, byte) in header.iter().enumerate() {
        sum += if (148..156).contains(&index) {
            u64::from(b' ')
        } else {
            u64::from(*byte)
        };
    }
    if sum != stored {
        return Err(format!(
            "archive tar: header checksum mismatch (stored {stored}, computed {sum})"
        ));
    }
    Ok(())
}

fn extract_from_tar_gz(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut reader = BufReader::new(decoder);
    let mut found: Option<Vec<u8>> = None;
    let mut entries = 0usize;
    let mut consumed: u64 = 0;
    let mut long_name: Option<String> = None;
    loop {
        let mut header = [0u8; 512];
        read_tar_exact(&mut reader, &mut header).map_err(|err| format!("archive tar.gz: {err}"))?;
        consumed = consumed.saturating_add(512);
        if consumed > MAX_TAR_STREAM_BYTES {
            return Err(format!(
                "archive tar.gz exceeds the {MAX_TAR_STREAM_BYTES} byte expanded limit"
            ));
        }
        if header.iter().all(|byte| *byte == 0) {
            break;
        }
        verify_tar_checksum(&header)?;
        entries += 1;
        if entries > MAX_ARCHIVE_ENTRIES {
            return Err(format!(
                "archive tar.gz has more than {MAX_ARCHIVE_ENTRIES} entries"
            ));
        }
        let size = parse_tar_octal(&header[124..136], "size")?;
        let padding = (512 - (size % 512)) % 512;
        let typeflag = header[156];
        if typeflag == b'L' {
            if size > 4096 {
                return Err("archive tar.gz long-name record is too large".to_string());
            }
            let mut data = vec![0u8; size as usize];
            read_tar_exact(&mut reader, &mut data)?;
            skip_tar_bytes(&mut reader, padding)?;
            consumed = consumed.saturating_add(size + padding);
            let name = data
                .split(|byte| *byte == 0)
                .next()
                .unwrap_or_default()
                .to_vec();
            long_name = Some(String::from_utf8_lossy(&name).into_owned());
            continue;
        }
        let name = long_name.take().unwrap_or_else(|| tar_name(&header));
        let is_regular = typeflag == b'0' || typeflag == 0;
        if is_regular && archive_binary_member(&name) {
            if found.is_some() {
                return Err(format!(
                    "archive tar.gz contains more than one host h-agent binary (previous and {name})"
                ));
            }
            if size == 0 || size > MAX_ASSET_BYTES as u64 {
                return Err(format!(
                    "archive tar.gz member {name:?} is {size} bytes; limit is 1-{MAX_ASSET_BYTES}"
                ));
            }
            let mut data = vec![0u8; size as usize];
            read_tar_exact(&mut reader, &mut data)?;
            skip_tar_bytes(&mut reader, padding)?;
            consumed = consumed.saturating_add(size + padding);
            found = Some(data);
        } else {
            skip_tar_bytes(&mut reader, size)?;
            skip_tar_bytes(&mut reader, padding)?;
            consumed = consumed.saturating_add(size + padding);
        }
    }
    found.ok_or_else(|| {
        "archive tar.gz contains no host h-agent binary (expected h-agent or h-agent.exe)"
            .to_string()
    })
}

fn extract_archive_binary(asset_name: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
    let lower = asset_name.to_ascii_lowercase();
    if lower.ends_with(".zip") {
        extract_from_zip(bytes)
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        extract_from_tar_gz(bytes)
    } else {
        Ok(bytes.to_vec())
    }
}

fn resolve_target(explicit: Option<&str>) -> Result<PathBuf, String> {
    let target = match explicit {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()
            .map_err(|err| format!("cannot locate the running h-agent binary: {err}"))?,
    };
    if target.as_os_str().is_empty() || target.file_name().is_none() {
        return Err("update target must name a file".to_string());
    }
    let parent = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        return Err(format!(
            "update target directory {} does not exist",
            parent.display()
        ));
    }
    Ok(target)
}

fn backup_binary(target: &Path, backup: &Path) -> Result<(), String> {
    let temp = sibling_with_suffix(backup, &format!(".tmp-{}", std::process::id()));
    fs::copy(target, &temp).map_err(|err| format!("back up {}: {err}", target.display()))?;
    if backup.exists() {
        fs::remove_file(backup)
            .map_err(|err| format!("replace backup {}: {err}", backup.display()))?;
    }
    fs::rename(&temp, backup).map_err(|err| {
        let _ = fs::remove_file(&temp);
        format!("move backup into {}: {err}", backup.display())
    })
}

fn mark_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
fn install_binary_at(
    target: &Path,
    backup: &Path,
    bytes: &[u8],
    expected_sha256: &str,
) -> Result<(), String> {
    if bytes.is_empty() {
        return Err("downloaded asset is empty".to_string());
    }
    let actual = sha256_hex(bytes);
    if actual != expected_sha256 {
        return Err(format!(
            "checksum mismatch: expected {expected_sha256}, got {actual}"
        ));
    }
    install_bytes_at(target, backup, bytes)
}

fn install_bytes_at(target: &Path, backup: &Path, bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() {
        return Err("downloaded binary is empty".to_string());
    }
    let parent = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.is_dir() {
        return Err(format!(
            "update target directory {} does not exist",
            parent.display()
        ));
    }
    let temp = sibling_with_suffix(target, &format!(".download-{}", std::process::id()));
    fs::write(&temp, bytes).map_err(|err| format!("write {}: {err}", temp.display()))?;
    mark_executable(&temp);
    let had_target = target.exists();
    if had_target {
        if let Err(error) = backup_binary(target, backup) {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
    }
    let old = sibling_with_suffix(target, &format!(".old-{}", std::process::id()));
    if had_target {
        if let Err(error) = fs::rename(target, &old) {
            let _ = fs::remove_file(&temp);
            return Err(format!("move current binary aside: {error}"));
        }
    }
    if let Err(error) = fs::rename(&temp, target) {
        let _ = fs::remove_file(&temp);
        if had_target {
            let _ = fs::rename(&old, target);
        }
        return Err(format!("install {}: {error}", target.display()));
    }
    if had_target {
        let _ = fs::remove_file(&old);
    }
    Ok(())
}

fn rollback_binary(target: &Path, backup: &Path) -> Result<String, String> {
    if !backup.is_file() {
        return Err(format!("no backup found at {}", backup.display()));
    }
    let bytes =
        fs::read(backup).map_err(|err| format!("read backup {}: {err}", backup.display()))?;
    if bytes.is_empty() {
        return Err(format!("backup {} is empty", backup.display()));
    }
    let restored = sha256_hex(&bytes);
    let old = sibling_with_suffix(target, &format!(".rollback-{}", std::process::id()));
    let had_target = target.exists();
    if had_target {
        fs::rename(target, &old).map_err(|err| format!("move current binary aside: {err}"))?;
    }
    if let Err(error) = fs::rename(backup, target) {
        if had_target {
            let _ = fs::rename(&old, target);
        }
        return Err(format!("restore {}: {error}", target.display()));
    }
    if had_target {
        let _ = fs::remove_file(&old);
    }
    mark_executable(target);
    Ok(restored)
}

const REVOCATION_ASSET: &str = "revoked-keys.txt";
const REVOCATION_MAX_BYTES: usize = 64 << 10;

/// Parse a release-published revocation list: one key per line or token,
/// supporting 64-hex keys and minisign public-key tokens; `#` starts a comment.
fn parse_revocation_asset(bytes: &[u8]) -> Result<Vec<String>, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "release revocation list is not UTF-8".to_string())?;
    let mut revoked = Vec::new();
    for line in text.lines() {
        let body = line.split('#').next().unwrap_or("").trim();
        if body.is_empty() {
            continue;
        }
        for token in body.split(|ch: char| matches!(ch, ',' | ';') || ch.is_whitespace()) {
            if token.is_empty() {
                continue;
            }
            let key = normalize_key_token(token).ok_or_else(|| {
                format!("release revocation list contains {token:?}; expected 64 hex characters or a minisign public key")
            })?;
            if !revoked.contains(&key) {
                revoked.push(key);
            }
        }
    }
    Ok(revoked)
}

/// Remove revoked keys from the trusted set. An empty result fails closed so a
/// release cannot quietly turn signature checking off by revoking every key.
fn apply_revocation_asset(public_keys: &[String], bytes: &[u8]) -> Result<Vec<String>, String> {
    let revoked = parse_revocation_asset(bytes)?;
    let keys: Vec<String> = public_keys
        .iter()
        .filter(|key| !revoked.contains(key))
        .cloned()
        .collect();
    if !public_keys.is_empty() && keys.is_empty() {
        return Err(
            "all trusted update public keys are revoked by the release revocation list".to_string(),
        );
    }
    Ok(keys)
}

/// Download and verify a release-published `revoked-keys.txt` with its detached
/// signature before it can narrow the trusted key set. A list without a
/// signature, or with a bad signature, fails before the release is installed.
fn resolve_release_revocations(
    options: &Options,
    assets: &[ReleaseAsset],
    public_keys: Vec<String>,
    timeout_secs: u64,
) -> Result<Vec<String>, String> {
    if public_keys.is_empty() {
        return Ok(public_keys);
    }
    let Some(list) = assets.iter().find(|candidate| {
        candidate.name.eq_ignore_ascii_case(REVOCATION_ASSET)
            && !candidate.browser_download_url.trim().is_empty()
    }) else {
        return Ok(public_keys);
    };
    let signature = assets
        .iter()
        .find(|candidate| {
            let name = candidate.name.to_ascii_lowercase();
            (name == format!("{REVOCATION_ASSET}.sig")
                || name == format!("{REVOCATION_ASSET}.ed25519")
                || name == format!("{REVOCATION_ASSET}.minisig"))
                && !candidate.browser_download_url.trim().is_empty()
        })
        .ok_or_else(|| {
            format!("release publishes {REVOCATION_ASSET} without a detached .sig asset; refusing unsigned revocation")
        })?;
    let list_bytes = download_bytes(
        &list.browser_download_url,
        timeout_secs,
        REVOCATION_MAX_BYTES,
        options.proxy.as_ref(),
    )?;
    let signature_bytes = download_bytes(
        &signature.browser_download_url,
        timeout_secs,
        MAX_SIGNATURE_BYTES,
        options.proxy.as_ref(),
    )?;
    verify_ed25519_any(&list_bytes, &signature_bytes, &public_keys)
        .map_err(|err| format!("release revocation list signature: {err}"))?;
    apply_revocation_asset(&public_keys, &list_bytes)
}

fn install_release(
    options: &Options,
    assets: &[ReleaseAsset],
    timeout_secs: u64,
) -> Result<InstallReport, String> {
    let asset = select_asset(
        assets,
        options.asset.as_deref(),
        std::env::consts::OS,
        std::env::consts::ARCH,
    )?
    .clone();
    let asset_url = crate::github_ci::validate_api(&asset.browser_download_url)
        .map_err(|err| format!("asset {}: {err}", asset.name))?;
    if let Some(size) = asset.size {
        if size == 0 || size as usize > MAX_ASSET_BYTES {
            return Err(format!(
                "asset {} is {size} bytes; allowed range is 1-{MAX_ASSET_BYTES}",
                asset.name
            ));
        }
    }
    let public_keys = resolve_public_key(options.pubkey.as_deref())?;
    let public_keys = resolve_release_revocations(options, assets, public_keys, timeout_secs)?;
    let expected = resolve_checksum(
        options.sha256.as_deref(),
        assets,
        &asset,
        timeout_secs,
        options.proxy.as_ref(),
    )?;
    let target = resolve_target(options.target.as_deref())?;
    let mut patch_report = None;
    let bytes = if let Some(patch_path) = options.patch.as_deref() {
        let patch =
            fs::read(patch_path).map_err(|err| format!("cannot read patch {patch_path}: {err}"))?;
        let old = fs::read(&target)
            .map_err(|err| format!("cannot read current target {}: {err}", target.display()))?;
        let rebuilt = update_patch::apply_patch(&old, &patch)?;
        patch_report = Some(PatchReport {
            source: patch_path.to_string(),
            patch_bytes: patch.len(),
        });
        rebuilt
    } else if let Some(patch_asset) = assets
        .iter()
        .find(|candidate| candidate.name == format!("{}.patch", asset.name))
    {
        let auto = (|| -> Result<Vec<u8>, String> {
            let patch_url = crate::github_ci::validate_api(&patch_asset.browser_download_url)
                .map_err(|err| format!("patch asset {}: {err}", patch_asset.name))?;
            let patch = download_bytes(
                &patch_url,
                timeout_secs,
                MAX_ASSET_BYTES,
                options.proxy.as_ref(),
            )?;
            let old = fs::read(&target)
                .map_err(|err| format!("cannot read current target {}: {err}", target.display()))?;
            patch_report = Some(PatchReport {
                source: patch_asset.name.clone(),
                patch_bytes: patch.len(),
            });
            update_patch::apply_patch(&old, &patch)
        })();
        match auto {
            Ok(rebuilt) => rebuilt,
            Err(_) => {
                patch_report = None;
                download_bytes(
                    &asset_url,
                    timeout_secs,
                    MAX_ASSET_BYTES,
                    options.proxy.as_ref(),
                )?
            }
        }
    } else {
        download_bytes(
            &asset_url,
            timeout_secs,
            MAX_ASSET_BYTES,
            options.proxy.as_ref(),
        )?
    };
    if let Some(size) = asset.size {
        if bytes.len() as u64 != size {
            return Err(format!(
                "asset {} size mismatch: release says {size} bytes, got {}",
                asset.name,
                bytes.len()
            ));
        }
    }
    let signature = if public_keys.is_empty() {
        None
    } else {
        let (signature_bytes, source) = resolve_signature(options, assets, &asset, timeout_secs)?;
        let matched = verify_ed25519_any(&bytes, &signature_bytes, &public_keys)?;
        Some(SignatureReport {
            verified: true,
            algorithm: "ed25519".to_string(),
            public_key: matched,
            source: clip(&source, NAME_CHARS),
        })
    };
    let actual = sha256_hex(&bytes);
    if actual != expected {
        return Err(format!(
            "checksum mismatch: expected {expected}, got {actual}"
        ));
    }
    let binary = extract_archive_binary(&asset.name, &bytes)?;
    let backup = sibling_with_suffix(&target, ".bak");
    install_bytes_at(&target, &backup, &binary)?;
    Ok(InstallReport {
        installed: true,
        asset: clip(&asset.name, NAME_CHARS),
        asset_url,
        sha256: expected,
        signature,
        patch: patch_report,
        target: target.display().to_string(),
        backup: backup.display().to_string(),
    })
}

fn render_human(report: &Report) -> String {
    let mut line = match report.status {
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
    };
    if let Some(install) = &report.install {
        line.push_str(&format!(
            "; installed {} to {} (backup {}, sha256 {}",
            install.asset, install.target, install.backup, install.sha256
        ));
        if let Some(signature) = &install.signature {
            line.push_str(&format!(
                ", {} signature verified from {}",
                signature.algorithm, signature.source
            ));
        }
        if let Some(patch) = &install.patch {
            line.push_str(&format!(", delta patch {}", patch.source));
        }
        line.push(')');
    }
    line
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    if args.first().map(String::as_str) == Some("auto") {
        return update_auto::run_auto_command(&args[1..], stdout, stderr);
    }
    if crate::wants_help(args) {
        let _ = stdout.write_all(USAGE.as_bytes());
        return EXIT_OK;
    }
    if args.first().map(String::as_str) == Some("patch") {
        return update_patch::run_patch_command(&args[1..], stdout, stderr);
    }
    let options = match parse(args, stderr) {
        Ok(options) => options,
        Err(code) => return code,
    };
    if let Err(code) = validate_options(&options, stderr) {
        return code;
    }
    if options.rollback {
        let target = match resolve_target(options.target.as_deref()) {
            Ok(target) => target,
            Err(error) => {
                let _ = writeln!(stderr, "h-agent update: {error}");
                return EXIT_FAILURE;
            }
        };
        let backup = sibling_with_suffix(&target, ".bak");
        let restored = match rollback_binary(&target, &backup) {
            Ok(restored) => restored,
            Err(error) => {
                let _ = writeln!(stderr, "h-agent update: {error}");
                return EXIT_FAILURE;
            }
        };
        let report = RollbackReport {
            rolled_back: true,
            target: target.display().to_string(),
            backup: backup.display().to_string(),
            restored_sha256: restored.clone(),
        };
        if options.json {
            return if write_json(stdout, stderr, "update", &report) == EXIT_OK {
                EXIT_OK
            } else {
                EXIT_FAILURE
            };
        }
        let _ = writeln!(
            stdout,
            "rolled back: {} restored from {} (sha256 {restored})",
            target.display(),
            backup.display()
        );
        return EXIT_OK;
    }
    let env_value = std::env::var(ENV_URL).ok();
    let endpoint = resolve_endpoint(options.url.as_deref(), env_value.as_deref());
    let checked = match check_endpoint(&endpoint, options.timeout_secs, options.proxy.as_ref()) {
        Ok(checked) => checked,
        Err(error) => {
            let _ = writeln!(stderr, "h-agent update: {error}");
            return EXIT_FAILURE;
        }
    };
    let mut report = checked.report;
    if options.install && report.update_available {
        match install_release(&options, &checked.assets, options.timeout_secs) {
            Ok(install) => report.install = Some(install),
            Err(error) => {
                let _ = writeln!(stderr, "h-agent update: {error}");
                return EXIT_FAILURE;
            }
        }
    }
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
#[path = "update_cmd_test.rs"]
mod tests;
