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

Check whether a newer H-Agent release exists. By default this is read-only:
it never downloads, installs or replaces the running binary.
`h-agent update patch` builds a binary delta patch from <old> to <new> for
release publishing; `--install --patch <file>` applies such a patch to the
current target instead of downloading the full asset.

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
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::thread;

    static SCRATCH: AtomicU64 = AtomicU64::new(0);

    fn scratch_target(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-update-{}-{tag}-{}",
            std::process::id(),
            SCRATCH.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create scratch dir");
        dir.join("h-agent.exe")
    }

    fn serve_sequence(
        listener: TcpListener,
        bodies: Vec<Vec<u8>>,
    ) -> thread::JoinHandle<Vec<String>> {
        thread::spawn(move || {
            let mut requests = Vec::new();
            for body in bodies {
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
                requests.push(String::from_utf8_lossy(&request).to_string());
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
            requests
        })
    }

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

    fn hex_encode(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn base64_encode(bytes: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let first = chunk[0] as u32;
            let second = chunk.get(1).copied().unwrap_or(0) as u32;
            let third = chunk.get(2).copied().unwrap_or(0) as u32;
            let combined = (first << 16) | (second << 8) | third;
            out.push(ALPHABET[((combined >> 18) & 0x3f) as usize] as char);
            out.push(ALPHABET[((combined >> 12) & 0x3f) as usize] as char);
            out.push(if chunk.len() > 1 {
                ALPHABET[((combined >> 6) & 0x3f) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                ALPHABET[(combined & 0x3f) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    fn ed25519_keypair() -> (String, Vec<u8>) {
        use ring::signature::KeyPair;
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).expect("keypair");
        let pair = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("pkcs8 key");
        (
            hex_encode(pair.public_key().as_ref()),
            pkcs8.as_ref().to_vec(),
        )
    }

    fn ed25519_sign(pkcs8: &[u8], message: &[u8]) -> Vec<u8> {
        let pair = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8).expect("pkcs8 key");
        pair.sign(message).as_ref().to_vec()
    }

    fn ed25519_key_and_signature(message: &[u8]) -> (String, Vec<u8>) {
        let (public_key, pkcs8) = ed25519_keypair();
        let signature = ed25519_sign(&pkcs8, message);
        (public_key, signature)
    }

    fn host_member() -> &'static str {
        if cfg!(windows) {
            "h-agent.exe"
        } else {
            "h-agent"
        }
    }

    fn zip_with_member(path: &str, data: &[u8]) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            if path != "release/README.md" {
                writer
                    .start_file("release/README.md", options)
                    .expect("start readme");
                writer.write_all(b"docs").expect("write readme");
            }
            writer.start_file(path, options).expect("start binary");
            writer.write_all(data).expect("write binary");
            writer.finish().expect("finish zip");
        }
        cursor.into_inner()
    }

    fn tar_gz_with_members(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = Vec::new();
        for (name, data) in entries {
            let mut header = [0u8; 512];
            header[..name.len()].copy_from_slice(name.as_bytes());
            header[100..108].copy_from_slice(b"0000644\0");
            header[108..116].copy_from_slice(b"0000000\0");
            header[116..124].copy_from_slice(b"0000000\0");
            let size = format!("{:011o}\0", data.len());
            header[124..136].copy_from_slice(size.as_bytes());
            header[136..148].copy_from_slice(b"00000000000\0");
            header[156] = b'0';
            header[257..263].copy_from_slice(b"ustar\0");
            header[263..265].copy_from_slice(b"00");
            header[148..156].copy_from_slice(b"        ");
            let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
            let checksum = format!("{sum:06o}\0 ");
            header[148..156].copy_from_slice(checksum.as_bytes());
            tar.extend_from_slice(&header);
            tar.extend_from_slice(data);
            let padding = (512 - (data.len() % 512)) % 512;
            tar.extend(std::iter::repeat_n(0u8, padding));
        }
        tar.extend(std::iter::repeat_n(0u8, 1024));
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&tar).expect("gzip tar");
        encoder.finish().expect("finish gzip")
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
    fn proxy_flag_is_parsed_and_invalid_proxy_rejected() {
        let mut out = Vec::new();
        let args = vec!["--proxy".to_string(), "http://127.0.0.1:7890".to_string()];
        let options = parse(&args, &mut out).expect("valid proxy");
        assert!(options.proxy.is_some());
        assert!(out.is_empty());
        let mut out = Vec::new();
        let args = vec!["--proxy".to_string(), "socks5://127.0.0.1:1".to_string()];
        assert_eq!(parse(&args, &mut out).unwrap_err(), EXIT_USAGE);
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

    #[test]
    fn selects_host_asset_and_parses_checksums() {
        let asset = |name: &str| ReleaseAsset {
            name: name.to_string(),
            browser_download_url: format!("https://example.test/{name}"),
            size: None,
            digest: None,
        };
        let assets = vec![
            asset("h-agent-x86_64-unknown-linux-gnu"),
            asset("h-agent-x86_64-unknown-linux-gnu.tar.gz"),
            asset("h-agent-x86_64-pc-windows-msvc.exe"),
            asset("h-agent-x86_64-unknown-linux-gnu.sha256"),
            asset("SHA256SUMS.txt"),
        ];
        assert_eq!(
            select_asset(&assets, None, "linux", "x86_64")
                .expect("linux asset")
                .name,
            "h-agent-x86_64-unknown-linux-gnu"
        );
        assert_eq!(
            select_asset(&assets, None, "windows", "x86_64")
                .expect("windows asset")
                .name,
            "h-agent-x86_64-pc-windows-msvc.exe"
        );
        assert_eq!(
            select_asset(&assets, Some("SHA256SUMS.txt"), "linux", "x86_64")
                .expect("explicit asset")
                .name,
            "SHA256SUMS.txt"
        );
        assert!(select_asset(&assets, Some("missing"), "linux", "x86_64").is_err());
        assert!(select_asset(&assets, None, "macos", "aarch64").is_err());

        let archives = vec![
            asset("h-agent-x86_64-unknown-linux-gnu.tar.gz"),
            asset("h-agent-x86_64-pc-windows-msvc.zip"),
        ];
        assert_eq!(
            select_asset(&archives, None, "linux", "x86_64")
                .expect("linux archive")
                .name,
            "h-agent-x86_64-unknown-linux-gnu.tar.gz"
        );
        assert_eq!(
            select_asset(&archives, None, "windows", "x86_64")
                .expect("windows archive")
                .name,
            "h-agent-x86_64-pc-windows-msvc.zip"
        );

        let hash = "a".repeat(64);
        let text = format!(
            "{}  h-agent-x86_64-unknown-linux-gnu\n{hash} *h-agent-windows.exe\n",
            "b".repeat(64)
        );
        assert_eq!(
            checksum_from_text(&text, "h-agent-windows.exe"),
            Some(hash.clone())
        );
        assert_eq!(checksum_from_text(&text, "other.bin"), None);
        assert_eq!(
            digest_sha256(&ReleaseAsset {
                digest: Some(format!("sha256:{hash}")),
                ..ReleaseAsset::default()
            }),
            Some(hash)
        );
        assert!(normalize_sha256("not-a-digest").is_none());
    }

    #[test]
    fn install_verifies_backup_and_rolls_back() {
        let target = scratch_target("install");
        let backup = sibling_with_suffix(&target, ".bak");
        fs::write(&target, b"old binary").expect("write old");
        let new_bytes = b"new binary";
        let expected = sha256_hex(new_bytes);
        assert!(install_binary_at(&target, &backup, new_bytes, &"0".repeat(64)).is_err());
        assert_eq!(fs::read(&target).expect("target"), b"old binary");
        assert!(!backup.exists());

        install_binary_at(&target, &backup, new_bytes, &expected).expect("install");
        assert_eq!(fs::read(&target).expect("target"), new_bytes);
        assert_eq!(fs::read(&backup).expect("backup"), b"old binary");

        assert!(rollback_binary(&target, &backup).is_ok());
        assert_eq!(fs::read(&target).expect("target"), b"old binary");
        assert!(!backup.exists());
        assert!(rollback_binary(&target, &backup).is_err());
    }

    #[test]
    fn install_cli_downloads_verifies_and_reports_json() {
        let target = scratch_target("cli-install");
        fs::write(&target, b"old binary").expect("write old");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let asset_bytes = b"fresh h-agent binary bytes";
        let sha = sha256_hex(asset_bytes);
        let release = format!(
            r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}}]}}"#,
            asset_bytes.len()
        );
        let handle = serve_sequence(listener, vec![release.into_bytes(), asset_bytes.to_vec()]);
        let url = format!("http://127.0.0.1:{port}/releases/latest");
        let target_text = target.display().to_string();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &strings(&[
                "--json",
                "--install",
                "--asset",
                "h-agent-test",
                "--target",
                &target_text,
                "--url",
                &url,
                "--timeout",
                "5",
            ]),
            &mut out,
            &mut err,
        );
        let requests = handle.join().expect("server");
        assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
        let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert_eq!(json["install"]["installed"], true);
        assert_eq!(json["install"]["asset"], "h-agent-test");
        assert_eq!(json["install"]["sha256"], sha);
        assert_eq!(fs::read(&target).expect("target"), asset_bytes);
        assert_eq!(
            fs::read(sibling_with_suffix(&target, ".bak")).expect("backup"),
            b"old binary"
        );
        assert!(requests.len() == 2, "requests: {requests:?}");
        assert!(requests[1].starts_with("GET /asset "), "{requests:?}");
    }

    #[test]
    fn install_refuses_missing_checksum_and_bad_usage() {
        let target = scratch_target("no-checksum");
        fs::write(&target, b"old binary").expect("write old");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let release = format!(
            r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset"}}]}}"#
        );
        let handle = serve_sequence(listener, vec![release.into_bytes()]);
        let url = format!("http://127.0.0.1:{port}/releases/latest");
        let target_text = target.display().to_string();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &strings(&[
                "--install",
                "--asset",
                "h-agent-test",
                "--target",
                &target_text,
                "--url",
                &url,
                "--timeout",
                "5",
            ]),
            &mut out,
            &mut err,
        );
        let _ = handle.join();
        assert_eq!(code, EXIT_FAILURE);
        let text = String::from_utf8_lossy(&err);
        assert!(text.contains("SHA-256"), "stderr: {text}");
        assert_eq!(fs::read(&target).expect("target"), b"old binary");

        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            run(&strings(&["--install", "--rollback"]), &mut out, &mut err),
            EXIT_USAGE
        );
        assert_eq!(
            run(&strings(&["--asset", "x"]), &mut out, &mut err),
            EXIT_USAGE
        );
        assert_eq!(
            run(
                &strings(&["--install", "--sha256", "abc"]),
                &mut out,
                &mut err
            ),
            EXIT_USAGE
        );
        assert_eq!(
            run(&strings(&["--target", "some-file"]), &mut out, &mut err),
            EXIT_USAGE
        );
    }

    #[test]
    fn trusted_update_keys_accept_a_rotation_list_and_reject_bad_entries() {
        let (first, _) = ed25519_key_and_signature(b"one");
        let (second, _) = ed25519_key_and_signature(b"two");
        let parsed =
            parse_public_keys(&format!("{first}, {second};\n{first}")).expect("rotation list");
        assert_eq!(parsed, vec![first.clone(), second.clone()]);
        assert!(parse_public_keys("   ,;\n ").is_err());
        assert!(parse_public_keys(&format!("{first}, not-hex")).is_err());
        assert_eq!(
            resolve_public_keys(None, None, Some(&first)).expect("single env list"),
            vec![first.clone()]
        );
        assert_eq!(
            resolve_public_keys(Some(&second), Some(&first), Some(&second)).expect("flag wins"),
            vec![second.clone()]
        );
        assert_eq!(
            resolve_public_keys(None, Some("  "), None).expect("empty single"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn embedded_update_keys_and_revocation_are_applied() {
        let (first, _) = ed25519_key_and_signature(b"one");
        let (second, _) = ed25519_key_and_signature(b"two");
        let embedded = format!("{first}, {second}");
        assert_eq!(
            resolve_public_keys_with_policy(None, None, None, Some(&embedded), None)
                .expect("embedded list"),
            vec![first.clone(), second.clone()]
        );
        assert_eq!(
            resolve_public_keys_with_policy(None, None, None, Some(&embedded), Some(&first))
                .expect("first key revoked"),
            vec![second.clone()]
        );
        let err = resolve_public_keys_with_policy(
            None,
            None,
            None,
            Some(&embedded),
            Some(&format!("{first},{second}")),
        )
        .expect_err("all keys revoked");
        assert!(err.contains("revoked"), "{err}");
        assert!(
            resolve_public_keys_with_policy(None, None, None, Some(&embedded), Some("bad"))
                .is_err()
        );
        assert!(resolve_public_keys_with_policy(
            Some(&second),
            None,
            None,
            Some("not-a-key"),
            None
        )
        .is_ok());
    }

    #[test]
    fn verify_ed25519_any_matches_the_second_key_during_rotation() {
        let (signer, signature) = ed25519_key_and_signature(b"release bytes");
        let (other, _) = ed25519_key_and_signature(b"other");
        let keys = vec![other.clone(), signer.clone()];
        assert_eq!(
            verify_ed25519_any(b"release bytes", &signature, &keys).expect("second key"),
            signer
        );
        let wrong = vec![other.clone(), other];
        let err = verify_ed25519_any(b"release bytes", &signature, &wrong)
            .expect_err("no trusted key signed it");
        assert!(err.contains("2 trusted update keys"), "{err}");
        assert!(verify_ed25519_any(b"release bytes", &signature, &[]).is_err());
    }

    #[test]
    fn accepts_minisign_public_key_and_signature_files() {
        let message = b"minisign release bytes";
        let (public_key, pkcs8) = ed25519_keypair();
        let signature = ed25519_sign(&pkcs8, message);
        let raw_key = decode_hex(&public_key).expect("key bytes");
        let key_id = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let mut minisign_key = vec![b'E', b'd'];
        minisign_key.extend_from_slice(&key_id);
        minisign_key.extend_from_slice(&raw_key);
        let key_token = base64_encode(&minisign_key);
        assert_eq!(normalize_key_token(&key_token), Some(public_key.clone()));
        let mut minisign_sig = vec![b'E', b'd'];
        minisign_sig.extend_from_slice(&key_id);
        minisign_sig.extend_from_slice(&signature);
        let trusted_comment = "timestamp:0\tfile:h-agent";
        let mut global_message = signature.clone();
        global_message.extend_from_slice(trusted_comment.as_bytes());
        let global_signature = ed25519_sign(&pkcs8, &global_message);
        let file = format!(
            "untrusted comment: signature from minisign secret key\n{}\ntrusted comment: {trusted_comment}\n{}\n",
            base64_encode(&minisign_sig),
            base64_encode(&global_signature)
        );
        verify_ed25519(message, file.as_bytes(), &public_key).expect("minisign signature");
        let tampered_comment = file.replace("timestamp:0", "timestamp:1");
        assert!(verify_ed25519(message, tampered_comment.as_bytes(), &public_key).is_err());
        let mut bad_global = global_signature.clone();
        bad_global[0] ^= 0xff;
        let bad_file = format!(
            "untrusted comment: signature from minisign secret key\n{}\ntrusted comment: {trusted_comment}\n{}\n",
            base64_encode(&minisign_sig),
            base64_encode(&bad_global)
        );
        assert!(verify_ed25519(message, bad_file.as_bytes(), &public_key).is_err());
        assert_eq!(
            resolve_public_keys(None, Some(&key_token), None).expect("minisign key"),
            vec![public_key]
        );
    }

    #[test]
    fn release_revocation_list_removes_keys_and_fails_closed() {
        let (first, _) = ed25519_key_and_signature(b"one");
        let (second, _) = ed25519_key_and_signature(b"two");
        let keys = vec![first.clone(), second.clone()];
        let list = format!("# rotated keys\n{first}  # old key\n");
        assert_eq!(
            apply_revocation_asset(&keys, list.as_bytes()).expect("first revoked"),
            vec![second.clone()]
        );
        let both = format!("{first}\n{second}\n");
        let err = apply_revocation_asset(&keys, both.as_bytes()).expect_err("all revoked");
        assert!(err.contains("revoked"), "{err}");
        assert!(apply_revocation_asset(&keys, b"not-a-key\n").is_err());
        assert!(apply_revocation_asset(&keys, &[0xff, 0xfe]).is_err());
        assert_eq!(
            apply_revocation_asset(&keys, b"# only comments\n\n").expect("empty list"),
            keys
        );
    }

    #[test]
    fn release_revocation_asset_is_verified_before_it_narrows_trusted_keys() {
        let (signer, signer_key) = ed25519_keypair();
        let (other, _) = ed25519_keypair();
        let keys = vec![signer.clone(), other.clone()];
        let list = format!("{other}\n");
        let signature = ed25519_sign(&signer_key, list.as_bytes());
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let assets = vec![
            ReleaseAsset {
                name: REVOCATION_ASSET.to_string(),
                browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt"),
                ..ReleaseAsset::default()
            },
            ReleaseAsset {
                name: format!("{REVOCATION_ASSET}.sig"),
                browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt.sig"),
                ..ReleaseAsset::default()
            },
        ];
        let handle = serve_sequence(
            listener,
            vec![
                list.clone().into_bytes(),
                base64_encode(&signature).into_bytes(),
            ],
        );
        let kept = resolve_release_revocations(&Options::default(), &assets, keys.clone(), 5)
            .expect("signed revocation list");
        handle.join().expect("server");
        assert_eq!(kept, vec![signer.clone()]);

        let unsigned = vec![ReleaseAsset {
            name: REVOCATION_ASSET.to_string(),
            browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt"),
            ..ReleaseAsset::default()
        }];
        let err = resolve_release_revocations(&Options::default(), &unsigned, keys.clone(), 5)
            .expect_err("unsigned revocation list");
        assert!(err.contains("without a detached"), "{err}");

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let assets = vec![
            ReleaseAsset {
                name: REVOCATION_ASSET.to_string(),
                browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt"),
                ..ReleaseAsset::default()
            },
            ReleaseAsset {
                name: format!("{REVOCATION_ASSET}.sig"),
                browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt.sig"),
                ..ReleaseAsset::default()
            },
        ];
        let wrong_signature = ed25519_sign(&signer_key, b"different list");
        let handle = serve_sequence(
            listener,
            vec![
                list.into_bytes(),
                base64_encode(&wrong_signature).into_bytes(),
            ],
        );
        let err = resolve_release_revocations(&Options::default(), &assets, keys.clone(), 5)
            .expect_err("bad revocation signature");
        handle.join().expect("server");
        assert!(err.contains("revocation list signature"), "{err}");

        let all_list = format!("{signer}\n{other}\n");
        let all_signature = ed25519_sign(&signer_key, all_list.as_bytes());
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let assets = vec![
            ReleaseAsset {
                name: REVOCATION_ASSET.to_string(),
                browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt"),
                ..ReleaseAsset::default()
            },
            ReleaseAsset {
                name: format!("{REVOCATION_ASSET}.sig"),
                browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt.sig"),
                ..ReleaseAsset::default()
            },
        ];
        let handle = serve_sequence(
            listener,
            vec![
                all_list.into_bytes(),
                base64_encode(&all_signature).into_bytes(),
            ],
        );
        let err = resolve_release_revocations(&Options::default(), &assets, keys.clone(), 5)
            .expect_err("all keys revoked");
        handle.join().expect("server");
        assert!(
            err.contains("all trusted update public keys are revoked"),
            "{err}"
        );
    }

    #[test]
    fn accepts_a_real_prehashed_minisign_signature_with_trusted_comment() {
        let message = b"prehashed minisign release bytes";
        let pair = minisign::KeyPair::generate_unencrypted_keypair().expect("minisign keypair");
        let public = pair.pk.to_bytes();
        let public_key = hex_encode(&public[10..42]);
        let boxed = minisign::sign(
            None,
            &pair.sk,
            &message[..],
            Some("timestamp:0\tfile:h-agent"),
            None,
        )
        .expect("minisign sign");
        let text = boxed.to_string();
        verify_ed25519(message, text.as_bytes(), &public_key).expect("prehashed signature");
        assert!(verify_ed25519(b"tampered", text.as_bytes(), &public_key).is_err());
        let tampered = text.replace("timestamp:0", "timestamp:9");
        assert!(verify_ed25519(message, tampered.as_bytes(), &public_key).is_err());
    }

    #[test]
    fn verifies_ed25519_signatures_in_hex_base64_and_raw_forms() {
        let message = b"release bytes";
        let (public_key, signature) = ed25519_key_and_signature(message);
        verify_ed25519(message, &signature, &public_key).expect("raw signature");
        verify_ed25519(message, hex_encode(&signature).as_bytes(), &public_key)
            .expect("hex signature");
        let wrapped = format!("ed25519:{}\n", base64_encode(&signature));
        verify_ed25519(message, wrapped.as_bytes(), &public_key).expect("base64 signature");

        assert!(verify_ed25519(b"tampered", &signature, &public_key).is_err());
        assert!(verify_ed25519(message, b"not a signature", &public_key).is_err());
        assert!(verify_ed25519(message, &signature, &"0".repeat(64)).is_err());
        assert!(parse_ed25519_signature(b"AA==").is_none());
    }

    #[test]
    fn install_cli_fetches_and_verifies_a_release_signature_sidecar() {
        let target = scratch_target("signature");
        fs::write(&target, b"old binary").expect("write old");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let asset_bytes = b"signed h-agent binary bytes";
        let sha = sha256_hex(asset_bytes);
        let (public_key, signature) = ed25519_key_and_signature(asset_bytes);
        let signature_text = base64_encode(&signature);
        let release = format!(
            r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}},{{"name":"h-agent-test.sig","browser_download_url":"http://127.0.0.1:{port}/asset.sig"}}]}}"#,
            asset_bytes.len()
        );
        let handle = serve_sequence(
            listener,
            vec![
                release.into_bytes(),
                asset_bytes.to_vec(),
                signature_text.into_bytes(),
            ],
        );
        let url = format!("http://127.0.0.1:{port}/releases/latest");
        let target_text = target.display().to_string();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &strings(&[
                "--json",
                "--install",
                "--asset",
                "h-agent-test",
                "--pubkey",
                &public_key,
                "--target",
                &target_text,
                "--url",
                &url,
                "--timeout",
                "5",
            ]),
            &mut out,
            &mut err,
        );
        let requests = handle.join().expect("server");
        assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
        let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert_eq!(json["install"]["signature"]["verified"], true);
        assert_eq!(json["install"]["signature"]["algorithm"], "ed25519");
        assert_eq!(json["install"]["signature"]["publicKey"], public_key);
        assert_eq!(json["install"]["signature"]["source"], "h-agent-test.sig");
        assert_eq!(fs::read(&target).expect("target"), asset_bytes);
        assert_eq!(requests.len(), 3, "requests: {requests:?}");
        assert!(requests[2].starts_with("GET /asset.sig "), "{requests:?}");
    }

    #[test]
    fn install_refuses_missing_or_invalid_signature_without_touching_target() {
        let target = scratch_target("bad-signature");
        fs::write(&target, b"old binary").expect("write old");
        let asset_bytes = b"unsigned h-agent binary bytes";
        let sha = sha256_hex(asset_bytes);

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let release = format!(
            r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}}]}}"#,
            asset_bytes.len()
        );
        let handle = serve_sequence(listener, vec![release.into_bytes(), asset_bytes.to_vec()]);
        let url = format!("http://127.0.0.1:{port}/releases/latest");
        let target_text = target.display().to_string();
        let (public_key, _) = ed25519_key_and_signature(asset_bytes);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &strings(&[
                "--install",
                "--asset",
                "h-agent-test",
                "--pubkey",
                &public_key,
                "--target",
                &target_text,
                "--url",
                &url,
                "--timeout",
                "5",
            ]),
            &mut out,
            &mut err,
        );
        let _ = handle.join();
        assert_eq!(code, EXIT_FAILURE);
        assert!(
            String::from_utf8_lossy(&err).contains("release signature"),
            "stderr: {}",
            String::from_utf8_lossy(&err)
        );
        assert_eq!(fs::read(&target).expect("target"), b"old binary");

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let release = format!(
            r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}},{{"name":"h-agent-test.sig","browser_download_url":"http://127.0.0.1:{port}/asset.sig"}}]}}"#,
            asset_bytes.len()
        );
        let wrong_signature = vec![0u8; 64];
        let handle = serve_sequence(
            listener,
            vec![release.into_bytes(), asset_bytes.to_vec(), wrong_signature],
        );
        let url = format!("http://127.0.0.1:{port}/releases/latest");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &strings(&[
                "--install",
                "--asset",
                "h-agent-test",
                "--pubkey",
                &public_key,
                "--target",
                &target_text,
                "--url",
                &url,
                "--timeout",
                "5",
            ]),
            &mut out,
            &mut err,
        );
        let _ = handle.join();
        assert_eq!(code, EXIT_FAILURE);
        assert!(
            String::from_utf8_lossy(&err).contains("signature verification failed"),
            "stderr: {}",
            String::from_utf8_lossy(&err)
        );
        assert_eq!(fs::read(&target).expect("target"), b"old binary");

        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            run(&strings(&["--pubkey", &public_key]), &mut out, &mut err),
            EXIT_USAGE
        );
        assert_eq!(
            run(
                &strings(&["--install", "--pubkey", "not-hex"]),
                &mut out,
                &mut err
            ),
            EXIT_USAGE
        );
        assert_eq!(
            run(
                &strings(&["--rollback", "--pubkey", &public_key]),
                &mut out,
                &mut err
            ),
            EXIT_USAGE
        );
        assert_eq!(
            run(&strings(&["--signature", "sig"]), &mut out, &mut err),
            EXIT_USAGE
        );
    }

    #[test]
    fn extracts_host_binary_from_zip_and_tar_gz_and_refuses_malformed_archives() {
        let member = format!("release/{}", host_member());
        let data = b"archive binary bytes";
        let zip = zip_with_member(&member, data);
        assert_eq!(
            extract_archive_binary("h-agent-test.zip", &zip).expect("zip"),
            data
        );
        let tar_gz =
            tar_gz_with_members(&[("release/README.md", b"docs"), (member.as_str(), data)]);
        assert_eq!(
            extract_archive_binary("h-agent-test.tar.gz", &tar_gz).expect("tar.gz"),
            data
        );
        assert_eq!(
            extract_archive_binary("h-agent-test.tgz", &tar_gz).expect("tgz"),
            data
        );

        let no_binary = zip_with_member("release/README.md", b"only docs");
        assert!(extract_archive_binary("h-agent-test.zip", &no_binary).is_err());
        let no_binary_tar = tar_gz_with_members(&[("release/README.md", b"only docs")]);
        assert!(extract_archive_binary("h-agent-test.tar.gz", &no_binary_tar).is_err());
        assert!(extract_archive_binary("h-agent-test.zip", b"not a zip").is_err());
        assert!(extract_archive_binary("h-agent-test.tar.gz", b"not gzip").is_err());
        assert!(
            extract_archive_binary("h-agent-test.tar.gz", &tar_gz[..tar_gz.len() / 2]).is_err()
        );
    }

    #[test]
    fn install_cli_extracts_verified_archive_and_leaves_target_on_bad_archive() {
        let target = scratch_target("archive");
        fs::write(&target, b"old binary").expect("write old");
        let binary = b"extracted h-agent binary";
        let member = format!("release/{}", host_member());
        let archive = zip_with_member(&member, binary);
        let sha = sha256_hex(&archive);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let release = format!(
            r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test.zip","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}}]}}"#,
            archive.len()
        );
        let handle = serve_sequence(listener, vec![release.into_bytes(), archive]);
        let url = format!("http://127.0.0.1:{port}/releases/latest");
        let target_text = target.display().to_string();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &strings(&[
                "--json",
                "--install",
                "--asset",
                "h-agent-test.zip",
                "--target",
                &target_text,
                "--url",
                &url,
                "--timeout",
                "5",
            ]),
            &mut out,
            &mut err,
        );
        let _ = handle.join();
        assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
        let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert_eq!(json["install"]["asset"], "h-agent-test.zip");
        assert_eq!(json["install"]["sha256"], sha);
        assert_eq!(fs::read(&target).expect("target"), binary);
        assert_eq!(
            fs::read(sibling_with_suffix(&target, ".bak")).expect("backup"),
            b"old binary"
        );

        let bad = b"not a zip archive";
        let bad_sha = sha256_hex(bad);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let release = format!(
            r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test.zip","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{bad_sha}"}}]}}"#,
            bad.len()
        );
        let handle = serve_sequence(listener, vec![release.into_bytes(), bad.to_vec()]);
        let url = format!("http://127.0.0.1:{port}/releases/latest");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &strings(&[
                "--install",
                "--asset",
                "h-agent-test.zip",
                "--target",
                &target_text,
                "--url",
                &url,
                "--timeout",
                "5",
            ]),
            &mut out,
            &mut err,
        );
        let _ = handle.join();
        assert_eq!(code, EXIT_FAILURE);
        assert!(
            String::from_utf8_lossy(&err).contains("archive zip"),
            "stderr: {}",
            String::from_utf8_lossy(&err)
        );
        assert_eq!(fs::read(&target).expect("target"), binary);
    }

    #[test]
    fn rollback_cli_restores_backup_and_prints_json() {
        let target = scratch_target("rollback");
        fs::write(&target, b"new binary").expect("write new");
        fs::write(sibling_with_suffix(&target, ".bak"), b"old binary").expect("write backup");
        let target_text = target.display().to_string();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &strings(&["--rollback", "--target", &target_text, "--json"]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
        let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert_eq!(json["rolledBack"], true);
        assert_eq!(json["restoredSha256"], sha256_hex(b"old binary"));
        assert_eq!(fs::read(&target).expect("target"), b"old binary");
    }

    #[test]
    fn install_cli_applies_a_delta_patch_without_downloading_the_asset() {
        let target = scratch_target("patch-install");
        let old: Vec<u8> = (0..40_000).map(|index| (index % 251) as u8).collect();
        let mut new = old[..20_000].to_vec();
        new.extend_from_slice(b"fresh bytes inserted by the new release");
        new.extend_from_slice(&old[20_000..]);
        fs::write(&target, &old).expect("write old target");
        let old_path = scratch_target("patch-old");
        let new_path = scratch_target("patch-new");
        let patch_path = scratch_target("patch-file");
        fs::write(&old_path, &old).expect("write old");
        fs::write(&new_path, &new).expect("write new");
        let old_text = old_path.display().to_string();
        let new_text = new_path.display().to_string();
        let patch_text = patch_path.display().to_string();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &strings(&["patch", &old_text, &new_text, &patch_text]),
            &mut out,
            &mut err,
        );
        assert_eq!(code, EXIT_OK, "patch: {}", String::from_utf8_lossy(&err));
        assert!(out.starts_with(b"patch:"));

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let sha = sha256_hex(&new);
        let release = format!(
            r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}}]}}"#,
            new.len()
        );
        let handle = serve_sequence(listener, vec![release.into_bytes()]);
        let url = format!("http://127.0.0.1:{port}/releases/latest");
        let target_text = target.display().to_string();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &strings(&[
                "--json",
                "--install",
                "--asset",
                "h-agent-test",
                "--patch",
                &patch_text,
                "--target",
                &target_text,
                "--url",
                &url,
                "--timeout",
                "5",
            ]),
            &mut out,
            &mut err,
        );
        let requests = handle.join().expect("server");
        assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
        let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert_eq!(json["install"]["installed"], true);
        assert_eq!(fs::read(&target).expect("target"), new);
        assert_eq!(
            fs::read(sibling_with_suffix(&target, ".bak")).expect("backup"),
            old
        );
        assert_eq!(requests.len(), 1, "requests: {requests:?}");
        assert!(
            requests[0].starts_with("GET /releases/latest "),
            "{requests:?}"
        );

        // A malformed or wrong patch must fail before touching the target.
        fs::write(&patch_path, b"not a patch").expect("write bad patch");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let release = format!(
            r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}}]}}"#,
            new.len()
        );
        let handle = serve_sequence(listener, vec![release.into_bytes()]);
        let url = format!("http://127.0.0.1:{port}/releases/latest");
        let before = fs::read(&target).expect("target");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &strings(&[
                "--install",
                "--asset",
                "h-agent-test",
                "--patch",
                &patch_text,
                "--target",
                &target_text,
                "--url",
                &url,
                "--timeout",
                "5",
            ]),
            &mut out,
            &mut err,
        );
        let _ = handle.join().expect("server");
        assert_eq!(code, EXIT_FAILURE);
        assert!(String::from_utf8_lossy(&err).contains("invalid update patch"));
        assert_eq!(fs::read(&target).expect("target"), before);

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&strings(&["--patch", &patch_text]), &mut out, &mut err);
        assert_eq!(code, EXIT_USAGE);
        let _ = fs::remove_file(&old_path);
        let _ = fs::remove_file(&new_path);
        let _ = fs::remove_file(&patch_path);
        let _ = fs::remove_file(&target);
        let _ = fs::remove_file(sibling_with_suffix(&target, ".bak"));
    }

    #[test]
    fn install_cli_auto_uses_release_patch_and_falls_back_to_full_asset() {
        let target = scratch_target("auto-patch");
        let old: Vec<u8> = (0..30_000).map(|index| (index % 251) as u8).collect();
        let mut new = old.clone();
        new.extend_from_slice(b"inserted new release bytes");
        let patch = update_patch::create_patch(&old, &new).expect("patch");
        let sha = sha256_hex(&new);
        let target_text = target.display().to_string();
        let run_case = |patch_bytes: Vec<u8>, with_full: bool| {
            fs::write(&target, &old).expect("reset target");
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let port = listener.local_addr().expect("addr").port();
            let release = format!(
                r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}},{{"name":"h-agent-test.patch","browser_download_url":"http://127.0.0.1:{port}/asset.patch"}}]}}"#,
                new.len()
            );
            let mut bodies = vec![release.into_bytes(), patch_bytes];
            if with_full {
                bodies.push(new.clone());
            }
            let handle = serve_sequence(listener, bodies);
            let mut out = Vec::new();
            let mut err = Vec::new();
            let code = run(
                &strings(&[
                    "--json",
                    "--install",
                    "--asset",
                    "h-agent-test",
                    "--target",
                    &target_text,
                    "--url",
                    &format!("http://127.0.0.1:{port}/releases/latest"),
                    "--timeout",
                    "5",
                ]),
                &mut out,
                &mut err,
            );
            let requests = handle.join().expect("server");
            (code, out, err, requests)
        };
        let (code, out, err, requests) = run_case(patch.clone(), false);
        assert_eq!(code, EXIT_OK, "{}", String::from_utf8_lossy(&err));
        let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert_eq!(json["install"]["patch"]["source"], "h-agent-test.patch");
        assert_eq!(fs::read(&target).expect("target"), new);
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert!(requests[1].starts_with("GET /asset.patch "), "{requests:?}");

        let (code, out, err, requests) = run_case(b"bad patch".to_vec(), true);
        assert_eq!(code, EXIT_OK, "{}", String::from_utf8_lossy(&err));
        let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert!(json["install"].get("patch").is_none());
        assert_eq!(fs::read(&target).expect("target"), new);
        assert_eq!(requests.len(), 3, "{requests:?}");
        assert!(requests[2].starts_with("GET /asset "), "{requests:?}");
        let _ = fs::remove_file(&target);
        let _ = fs::remove_file(sibling_with_suffix(&target, ".bak"));
        let _ = fs::remove_file(sibling_with_suffix(&target, ".old"));
    }
}
