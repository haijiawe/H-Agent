//! Remote specs (npm, git, archive URLs), npm integrity digests, downloads and local source preparation.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RemoteSource {
    Npm {
        name: String,
        selector: String,
        registry: Option<String>,
    },
    Git {
        url: String,
        reference: Option<String>,
    },
    Archive {
        url: String,
    },
}

pub(super) fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let high = (bytes[index + 1] as char).to_digit(16);
            let low = (bytes[index + 2] as char).to_digit(16);
            if let (Some(high), Some(low)) = (high, low) {
                output.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
        }
        output.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

pub(super) fn is_http_url(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(rest) = lower.strip_prefix("https://") {
        rest
    } else if let Some(rest) = lower.strip_prefix("http://") {
        rest
    } else {
        return false;
    };
    !rest.is_empty() && !rest.starts_with('/')
}

pub(super) fn split_git_fragment(value: &str) -> (String, Option<String>) {
    match value.rsplit_once('#') {
        Some((url, reference)) if !reference.trim().is_empty() => {
            (url.trim().to_string(), Some(reference.trim().to_string()))
        }
        _ => (value.trim().to_string(), None),
    }
}

pub(super) fn is_archive_url_path(url: &str) -> bool {
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    path.ends_with(".tgz") || path.ends_with(".tar.gz") || path.ends_with(".tar")
}

pub(super) fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub(super) fn is_git_host(host: &str) -> bool {
    host == "github.com"
        || host.ends_with(".github.com")
        || host == "gitlab.com"
        || host == "bitbucket.org"
        || host == "codeberg.org"
        || host == "gitee.com"
}

pub(super) fn parse_npm_spec_parts(value: &str) -> Option<(String, String)> {
    let value = value.trim();
    if value.is_empty() || value.chars().any(char::is_whitespace) {
        return None;
    }
    let (name, selector) = if let Some(rest) = value.strip_prefix('@') {
        let (scope, package_and_selector) = rest.split_once('/')?;
        if scope.is_empty() || package_and_selector.is_empty() {
            return None;
        }
        let (package, selector) = match package_and_selector.rsplit_once('@') {
            Some((package, selector)) if !package.is_empty() => (package, selector),
            _ => (package_and_selector, ""),
        };
        if package.is_empty() || package.contains('/') {
            return None;
        }
        (format!("@{scope}/{package}"), selector.to_string())
    } else {
        match value.rsplit_once('@') {
            Some((name, selector)) if !name.is_empty() => (name.to_string(), selector.to_string()),
            _ => (value.to_string(), String::new()),
        }
    };
    let valid_name = !name.is_empty()
        && (name.starts_with('@') || !name.contains('/'))
        && (name.starts_with('@') || !name.contains('@'))
        && !name.contains('\\')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '@' | '/' | '.' | '_' | '-'));
    let valid_selector = selector.is_empty()
        || selector.chars().all(|ch| {
            ch.is_ascii_alphanumeric()
                || matches!(
                    ch,
                    '.' | '_' | '-' | '+' | '^' | '~' | '>' | '<' | '=' | '*' | '|'
                )
        });
    if !valid_name || !valid_selector {
        return None;
    }
    Some((name, selector))
}

pub(super) fn remote_source_from_spec(raw: &str) -> Option<RemoteSource> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(rest) = value.strip_prefix("npm:") {
        let (package_part, registry) = match rest.rsplit_once("?registry=") {
            Some((package_part, encoded)) => {
                let registry = percent_decode(encoded);
                if !is_http_url(&registry) {
                    return None;
                }
                (package_part, Some(registry))
            }
            None => (rest, None),
        };
        return parse_npm_spec_parts(package_part).map(|(name, selector)| RemoteSource::Npm {
            name,
            selector,
            registry,
        });
    }
    if let Some(rest) = value.strip_prefix("github:") {
        let (repo, reference) = split_git_fragment(rest);
        let repo = repo.trim_end_matches('/');
        if repo.is_empty() || repo.matches('/').count() != 1 {
            return None;
        }
        let suffix = if repo.ends_with(".git") { "" } else { ".git" };
        return Some(RemoteSource::Git {
            url: format!("https://github.com/{repo}{suffix}"),
            reference,
        });
    }
    if let Some(rest) = value.strip_prefix("git+") {
        let (url, reference) = split_git_fragment(rest);
        if url.is_empty() {
            return None;
        }
        return Some(RemoteSource::Git { url, reference });
    }
    if value.starts_with("git@") {
        let (url, reference) = split_git_fragment(value);
        return Some(RemoteSource::Git { url, reference });
    }
    if value.starts_with("http://") || value.starts_with("https://") || value.starts_with("ssh://")
    {
        if is_archive_url_path(value) {
            return Some(RemoteSource::Archive {
                url: value.to_string(),
            });
        }
        if value.starts_with("ssh://")
            || value
                .split(['?', '#'])
                .next()
                .unwrap_or(value)
                .to_ascii_lowercase()
                .ends_with(".git")
            || is_git_host(&url_host(value))
        {
            let (url, reference) = split_git_fragment(value);
            return Some(RemoteSource::Git { url, reference });
        }
        return Some(RemoteSource::Archive {
            url: value.to_string(),
        });
    }
    if value.starts_with('.')
        || value.starts_with('/')
        || value.starts_with('\\')
        || value.contains(':')
        || value.contains('\\')
    {
        return None;
    }
    parse_npm_spec_parts(value).map(|(name, selector)| RemoteSource::Npm {
        name,
        selector,
        registry: None,
    })
}

pub(super) fn npm_package_candidates(name: &str) -> Vec<String> {
    let mut candidates = vec![name.to_string()];
    if !name.starts_with('@') {
        for (index, _) in name.match_indices('-') {
            let scope = &name[..index];
            let package = &name[index + 1..];
            if !scope.is_empty() && !package.is_empty() {
                candidates.push(format!("@{scope}/{package}"));
            }
        }
        // H-Agent plugin ids replace `/` in scoped npm names with `-`;
        // longer scopes such as `@deepseek-ai/...` should be tried before
        // shorter accidental splits.
        candidates[1..].sort_by(|left, right| {
            let left_scope = left.split('/').next().unwrap_or(left).len();
            let right_scope = right.split('/').next().unwrap_or(right).len();
            right_scope.cmp(&left_scope).then_with(|| left.cmp(right))
        });
    }
    candidates
}

pub(super) fn npm_registries() -> Result<Vec<String>, String> {
    for key in [
        "H_AGENT_NPM_REGISTRY",
        "NPM_CONFIG_REGISTRY",
        "npm_config_registry",
    ] {
        if let Ok(value) = std::env::var(key) {
            let trimmed = value.trim().trim_end_matches('/').to_string();
            if trimmed.is_empty() {
                continue;
            }
            if !is_http_url(&trimmed) {
                return Err(format!(
                    "{key} is not an absolute http(s) registry URL: {trimmed:?}"
                ));
            }
            return Ok(vec![trimmed]);
        }
    }
    Ok(vec![
        "https://registry.npmjs.org".to_string(),
        "https://registry.npmmirror.com".to_string(),
    ])
}

pub(super) fn percent_encode_component(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 8);
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'~') {
            output.push(*byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(output, "%{byte:02X}");
        }
    }
    output
}

/// Digests a registry manifest offers for the tarball. Missing digests are
/// `None`; an all-`None` set is rejected at download time instead of silently
/// installing an unverified archive.
#[derive(Default)]
pub(super) struct NpmDigests {
    pub(super) shasum: Option<String>,
    pub(super) sha256: Option<String>,
    pub(super) sha512: Option<String>,
}

impl NpmDigests {
    pub(super) fn is_empty(&self) -> bool {
        self.shasum.is_none() && self.sha256.is_none() && self.sha512.is_none()
    }
}

pub(super) fn parse_npm_manifest(
    bytes: &[u8],
    selector: &str,
) -> Result<(String, String, NpmDigests), String> {
    let document: Value = serde_json::from_slice(bytes)
        .map_err(|err| format!("invalid npm registry response: {err}"))?;
    let versions = document
        .get("versions")
        .and_then(Value::as_object)
        .ok_or_else(|| "npm registry response has no versions map".to_string())?;
    let version = if selector.is_empty() {
        document
            .get("dist-tags")
            .and_then(|tags| tags.get("latest"))
            .and_then(Value::as_str)
            .ok_or_else(|| "npm package has no latest dist-tag".to_string())?
            .to_string()
    } else if let Some(tag) = document
        .get("dist-tags")
        .and_then(|tags| tags.get(selector))
        .and_then(Value::as_str)
    {
        tag.to_string()
    } else if versions.contains_key(selector) {
        selector.to_string()
    } else {
        return Err(format!(
            "version or dist-tag {selector:?} was not found in the npm registry response"
        ));
    };
    let manifest = versions
        .get(&version)
        .ok_or_else(|| format!("npm registry response has no manifest for version {version:?}"))?;
    let dist = manifest
        .get("dist")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("npm manifest for {version:?} has no dist object"))?;
    let tarball = dist
        .get("tarball")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("npm manifest for {version:?} has no dist.tarball"))?
        .to_string();
    if !is_http_url(&tarball) {
        return Err(format!(
            "npm manifest for {version:?} names a non-http tarball URL: {tarball:?}"
        ));
    }
    let mut digests = NpmDigests {
        shasum: dist
            .get("shasum")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| value.to_ascii_lowercase()),
        ..NpmDigests::default()
    };
    if let Some(integrity) = dist.get("integrity").and_then(Value::as_str) {
        for part in integrity.split_whitespace() {
            if let Some(encoded) = part.strip_prefix("sha256-") {
                if let Some(bytes) = base64_decode(encoded) {
                    if bytes.len() == 32 {
                        digests.sha256 = Some(hex_encode(&bytes));
                    }
                }
            } else if let Some(encoded) = part.strip_prefix("sha512-") {
                if let Some(bytes) = base64_decode(encoded) {
                    if bytes.len() == 64 {
                        digests.sha512 = Some(hex_encode(&bytes));
                    }
                }
            }
        }
    }
    Ok((version, tarball, digests))
}

pub(super) fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

pub(super) fn sha512_hex(data: &[u8]) -> String {
    hex_encode(ring::digest::digest(&ring::digest::SHA512, data).as_ref())
}

pub(super) fn base64_decode(value: &str) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in value.bytes() {
        if byte == b'=' {
            break;
        }
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        } as u32;
        buffer = (buffer << 6) | digit;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    Some(output)
}

pub(super) fn sha1_hex(data: &[u8]) -> String {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.as_chunks::<64>().0 {
        let mut words = [0u32; 80];
        for (index, word) in words.iter_mut().take(16).enumerate() {
            let offset = index * 4;
            *word = u32::from_be_bytes([
                chunk[offset],
                chunk[offset + 1],
                chunk[offset + 2],
                chunk[offset + 3],
            ]);
        }
        for index in 16..80 {
            words[index] =
                (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
                    .rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (index, word) in words.iter().enumerate() {
            let (function, constant) = match index {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(function)
                .wrapping_add(e)
                .wrapping_add(constant)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }
    format!("{h0:08x}{h1:08x}{h2:08x}{h3:08x}{h4:08x}")
}

pub(super) struct NpmResolved {
    registry: String,
    package: String,
    version: String,
    tarball: String,
    digests: NpmDigests,
}

pub(super) fn resolve_npm_package(
    name: &str,
    selector: &str,
    registry_override: Option<&str>,
) -> Result<NpmResolved, String> {
    let registries = match registry_override {
        Some(registry) if !registry.trim().is_empty() => {
            if !is_http_url(registry.trim()) {
                return Err(format!(
                    "npm registry is not an absolute http(s) URL: {registry:?}"
                ));
            }
            vec![registry.trim().trim_end_matches('/').to_string()]
        }
        _ => npm_registries()?,
    };
    let client = h_agent_net::Client::new(h_agent_net::ClientOptions {
        timeout: Duration::from_secs(30),
        max_bytes: 32 << 20,
        user_agent: concat!("h-agent/", env!("CARGO_PKG_VERSION")).to_string(),
        ..h_agent_net::ClientOptions::default()
    })
    .map_err(|err| format!("create npm registry HTTP client: {err}"))?;
    let candidates = npm_package_candidates(name);
    let mut failures = Vec::new();
    for registry in &registries {
        for candidate in &candidates {
            let url = format!(
                "{}/{}",
                registry.trim_end_matches('/'),
                percent_encode_component(candidate)
            );
            let response = match client.get(&url) {
                Ok(response) => response,
                Err(error) => {
                    failures.push(format!("{registry}: {error}"));
                    break;
                }
            };
            if response.status == 404 || response.status == 403 || response.status == 401 {
                continue;
            }
            if !response.is_success() {
                failures.push(format!(
                    "{registry} ({candidate}): {}",
                    response.error_summary()
                ));
                continue;
            }
            if response.truncated {
                failures.push(format!(
                    "{registry} ({candidate}): metadata exceeded the {} byte limit",
                    32 << 20
                ));
                continue;
            }
            match parse_npm_manifest(&response.body, selector) {
                Ok((version, tarball, digests)) => {
                    return Ok(NpmResolved {
                        registry: registry.clone(),
                        package: candidate.clone(),
                        version,
                        tarball,
                        digests,
                    });
                }
                Err(error) => failures.push(format!("{registry} ({candidate}): {error}")),
            }
        }
    }
    let spec = if selector.is_empty() {
        name.to_string()
    } else {
        format!("{name}@{selector}")
    };
    Err(format!(
        "could not resolve npm package {spec:?}: {}",
        if failures.is_empty() {
            "package was not found in any configured npm registry".to_string()
        } else {
            failures.join("; ")
        }
    ))
}

pub(super) fn download_bounded(url: &str, label: &str) -> Result<Vec<u8>, String> {
    let client = h_agent_net::Client::new(h_agent_net::ClientOptions {
        timeout: Duration::from_secs(120),
        max_bytes: usize::try_from(MAX_SOURCE_BYTES).unwrap_or(usize::MAX),
        user_agent: concat!("h-agent/", env!("CARGO_PKG_VERSION")).to_string(),
        ..h_agent_net::ClientOptions::default()
    })
    .map_err(|err| format!("create HTTP client for {label}: {err}"))?;
    let response = client
        .get(url)
        .map_err(|err| format!("download {label} from {url}: {err}"))?;
    if !response.is_success() {
        return Err(format!(
            "download {label} from {url}: {}",
            response.error_summary()
        ));
    }
    if response.truncated || response.body.len() as u64 > MAX_SOURCE_BYTES {
        return Err(format!(
            "{label} is larger than the {MAX_SOURCE_BYTES} byte plugin import limit"
        ));
    }
    Ok(response.body)
}

/// Resolve the extracted archive root and clean up `scratch` on failure.
pub(super) fn extracted_root(scratch: &Path, source: &Path) -> Result<PathBuf, String> {
    let root = match archive_package_root(scratch) {
        Ok(root) => root,
        Err(err) => {
            let _ = fs::remove_dir_all(scratch);
            return Err(format!("cannot import {}: {err}", source.display()));
        }
    };
    match root.canonicalize() {
        Ok(root) => Ok(root),
        Err(err) => {
            let _ = fs::remove_dir_all(scratch);
            Err(format!(
                "cannot resolve extracted plugin root in {}: {err}",
                source.display()
            ))
        }
    }
}

pub(super) fn extract_archive_bytes_to_root(
    bytes: &[u8],
    scratch: &Path,
    label: &str,
) -> Result<PathBuf, String> {
    h_agent_market::extract_to(bytes, scratch)
        .map_err(|err| format!("cannot unpack {label}: {err}"))?;
    let root =
        archive_package_root(scratch).map_err(|err| format!("cannot import {label}: {err}"))?;
    root.canonicalize()
        .map_err(|err| format!("cannot resolve {label}: {err}"))
}

pub(super) fn tail_text(value: &str, limit: usize) -> String {
    let trimmed = value.trim();
    if trimmed.len() <= limit {
        return trimmed.to_string();
    }
    let mut start = trimmed.len() - limit;
    while !trimmed.is_char_boundary(start) && start < trimmed.len() {
        start += 1;
    }
    format!("…{}", &trimmed[start..])
}

pub(super) fn clone_git_source(
    url: &str,
    reference: Option<&str>,
    scratch: &Path,
) -> Result<PathBuf, String> {
    fs::create_dir_all(scratch)
        .map_err(|err| format!("create git clone workspace {}: {err}", scratch.display()))?;
    let repo = scratch.join("repo");
    let mut command = std::process::Command::new("git");
    command.arg("clone").arg("--depth").arg("1");
    if let Some(reference) = reference {
        command.arg("--branch").arg(reference);
    }
    command
        .arg("--")
        .arg(url)
        .arg(&repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "http:https:ssh:git");
    let output = command
        .output()
        .map_err(|err| format!("run git clone {url}: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "git clone {url} failed: {}",
            tail_text(&format!("{stderr}\n{stdout}"), 800)
        ));
    }
    let root = archive_package_root(scratch)
        .map_err(|err| format!("cannot import git repository {url}: {err}"))?;
    root.canonicalize()
        .map_err(|err| format!("cannot resolve cloned repository {url}: {err}"))
}

pub(super) fn materialize_remote_source(
    remote: &RemoteSource,
    scratch: &Path,
    raw: &str,
) -> Result<PathBuf, String> {
    match remote {
        RemoteSource::Npm {
            name,
            selector,
            registry,
        } => {
            if selector
                .chars()
                .any(|ch| matches!(ch, '^' | '~' | '>' | '<' | '=' | '*' | '|'))
            {
                return Err(format!(
                    "npm version range {selector:?} is not supported; specify an exact version or a dist-tag such as `latest`"
                ));
            }
            let resolved = resolve_npm_package(name, selector, registry.as_deref())?;
            if resolved.digests.is_empty() {
                return Err(format!(
                    "npm package {}@{} has no supported integrity digest (sha512, sha256, or shasum); refusing to install an unverified tarball (registry {})",
                    resolved.package, resolved.version, resolved.registry
                ));
            }
            let bytes = download_bounded(
                &resolved.tarball,
                &format!("npm package {}@{}", resolved.package, resolved.version),
            )?;
            if let Some(expected) = resolved.digests.sha512.as_deref() {
                let actual = sha512_hex(&bytes);
                if !actual.eq_ignore_ascii_case(expected) {
                    return Err(format!(
                        "npm tarball {}@{} failed SHA-512 integrity verification: expected {expected}, got {actual} (registry {})",
                        resolved.package, resolved.version, resolved.registry
                    ));
                }
            }
            if let Some(expected) = resolved.digests.sha256.as_deref() {
                let actual = h_agent_market::sha256_hex(&bytes);
                if !actual.eq_ignore_ascii_case(expected) {
                    return Err(format!(
                        "npm tarball {}@{} failed SHA-256 integrity verification: expected {expected}, got {actual} (registry {})",
                        resolved.package, resolved.version, resolved.registry
                    ));
                }
            }
            if let Some(expected) = resolved.digests.shasum.as_deref() {
                let actual = sha1_hex(&bytes);
                if !actual.eq_ignore_ascii_case(expected) {
                    return Err(format!(
                        "npm tarball {}@{} failed SHA-1 verification: expected {expected}, got {actual} (registry {})",
                        resolved.package, resolved.version, resolved.registry
                    ));
                }
            }
            extract_archive_bytes_to_root(&bytes, scratch, raw)
        }
        RemoteSource::Archive { url } => {
            let bytes = download_bounded(url, raw)?;
            extract_archive_bytes_to_root(&bytes, scratch, raw)
        }
        RemoteSource::Git { url, reference } => {
            clone_git_source(url, reference.as_deref(), scratch)
        }
    }
}

pub(super) fn prepare_import_source(
    options: &ImportOptions,
) -> Result<(PathBuf, PathBuf, Option<PathBuf>), String> {
    let raw_source = options.source.to_string_lossy().trim().to_string();
    let looks_remote = !options.source.exists()
        && !raw_source.starts_with("./")
        && !raw_source.starts_with("../")
        && !raw_source.starts_with(".\\")
        && !raw_source.starts_with("..\\")
        && !raw_source.starts_with('/')
        && !raw_source.starts_with('\\')
        && !raw_source
            .as_bytes()
            .get(1)
            .map(|byte| *byte == b':')
            .unwrap_or(false);
    if looks_remote {
        if let Some(remote) = remote_source_from_spec(&raw_source) {
            let recorded = PathBuf::from(&raw_source);
            let scratch = options.data_dir.join(format!(
                ".import-source-{}-{}.tmp",
                std::process::id(),
                nanos()
            ));
            let prepared = materialize_remote_source(&remote, &scratch, &raw_source);
            let root = match prepared {
                Ok(root) => root,
                Err(err) => {
                    let _ = fs::remove_dir_all(&scratch);
                    return Err(err);
                }
            };
            let root = match root.canonicalize() {
                Ok(root) => root,
                Err(err) => {
                    let _ = fs::remove_dir_all(&scratch);
                    return Err(format!(
                        "cannot resolve downloaded plugin {}: {err}",
                        raw_source
                    ));
                }
            };
            return Ok((root, recorded, Some(scratch)));
        }
    }
    let source = options
        .source
        .canonicalize()
        .map_err(|err| format!("cannot read {}: {err}", options.source.display()))?;
    if source.is_dir() {
        return Ok((source.clone(), source, None));
    }
    if is_single_document_file(&source) {
        let metadata = fs::metadata(&source)
            .map_err(|err| format!("cannot read {}: {err}", source.display()))?;
        if metadata.len() > MAX_SOURCE_BYTES {
            return Err(format!(
                "{} is {} bytes, larger than the {} byte plugin import limit",
                source.display(),
                metadata.len(),
                MAX_SOURCE_BYTES
            ));
        }
        let stamp = format!("{}-{}", std::process::id(), nanos());
        let scratch = options.data_dir.join(format!(".import-source-{stamp}.tmp"));
        fs::create_dir_all(&scratch)
            .map_err(|err| format!("create {}: {err}", scratch.display()))?;
        let file_name = source
            .file_name()
            .ok_or_else(|| format!("{} has no file name", source.display()))?;
        let copy = scratch.join(file_name);
        if let Err(err) = fs::copy(&source, &copy) {
            let _ = fs::remove_dir_all(&scratch);
            return Err(format!("copy {}: {err}", source.display()));
        }
        return Ok((scratch.clone(), source, Some(scratch)));
    }
    if is_vsix_archive(&source) {
        let metadata = fs::metadata(&source)
            .map_err(|err| format!("cannot read {}: {err}", source.display()))?;
        if metadata.len() > MAX_SOURCE_BYTES {
            return Err(format!(
                "{} is {} bytes, larger than the {} byte plugin import limit",
                source.display(),
                metadata.len(),
                MAX_SOURCE_BYTES
            ));
        }
        let bytes = fs::read(&source)
            .map_err(|err| format!("cannot read VSIX {}: {err}", source.display()))?;
        let stamp = format!("{}-{}", std::process::id(), nanos());
        let scratch = options.data_dir.join(format!(".import-source-{stamp}.tmp"));
        if scratch.exists() {
            let _ = fs::remove_dir_all(&scratch);
        }
        extract_vsix_to(&bytes, &scratch).map_err(|err| {
            let _ = fs::remove_dir_all(&scratch);
            format!("cannot unpack VSIX {}: {err}", source.display())
        })?;
        return Ok((extracted_root(&scratch, &source)?, source, Some(scratch)));
    }
    if !is_tar_archive(&source) {
        return Err(format!(
            "{} is not a directory, export file, VSIX or .tar/.tar.gz/.tgz archive",
            source.display()
        ));
    }
    let metadata =
        fs::metadata(&source).map_err(|err| format!("cannot read {}: {err}", source.display()))?;
    if metadata.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "{} is {} bytes, larger than the {} byte plugin import limit",
            source.display(),
            metadata.len(),
            MAX_SOURCE_BYTES
        ));
    }
    let bytes = fs::read(&source)
        .map_err(|err| format!("cannot read archive {}: {err}", source.display()))?;
    let stamp = format!("{}-{}", std::process::id(), nanos());
    let scratch = options.data_dir.join(format!(".import-source-{stamp}.tmp"));
    if scratch.exists() {
        let _ = fs::remove_dir_all(&scratch);
    }
    h_agent_market::extract_to(&bytes, &scratch).map_err(|err| {
        let _ = fs::remove_dir_all(&scratch);
        format!("cannot unpack {}: {err}", source.display())
    })?;
    Ok((extracted_root(&scratch, &source)?, source, Some(scratch)))
}
