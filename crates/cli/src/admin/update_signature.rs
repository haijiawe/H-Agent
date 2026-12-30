//! Ed25519/minisign release-signature parsing, key rotation and revocation.

use crate::updatecmd::{
    normalize_hex_key, ENV_KEY_EXPIRY, ENV_PUBKEY, ENV_PUBKEYS, ENV_REVOKED_KEYS,
};

pub(crate) fn decode_hex(raw: &str) -> Option<Vec<u8>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(trimmed.len() / 2);
    for pair in trimmed.as_bytes().as_chunks::<2>().0 {
        let text = std::str::from_utf8(pair).ok()?;
        out.push(u8::from_str_radix(text, 16).ok()?);
    }
    Some(out)
}

pub(crate) fn decode_base64_bytes(text: &str) -> Option<Vec<u8>> {
    let cleaned: String = text
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();
    let cleaned = cleaned.trim_end_matches('=');
    if cleaned.is_empty() || cleaned.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(cleaned.len() / 4 * 3 + 3);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for ch in cleaned.bytes() {
        let value = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32;
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    if bits > 0 && (buffer & ((1u32 << bits) - 1)) != 0 {
        return None;
    }
    Some(out)
}

pub(crate) fn decode_base64_signature(text: &str) -> Option<[u8; 64]> {
    let compact: String = text
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();
    if compact.trim_end_matches('=').len() != 86 {
        return None;
    }
    decode_base64_bytes(text)?.try_into().ok()
}

pub(crate) fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Accept either a 64-hex raw Ed25519 key or a minisign public-key token
/// (base64 `Ed` + 8-byte key id + 32-byte public key).
pub(crate) fn normalize_key_token(token: &str) -> Option<String> {
    let trimmed = token.trim();
    if let Some(key) = normalize_hex_key(trimmed) {
        return Some(key);
    }
    let bytes = decode_base64_bytes(trimmed)?;
    if bytes.len() == 42 && &bytes[..2] == b"Ed" {
        return Some(encode_hex(&bytes[10..42]));
    }
    None
}

pub(crate) fn parse_ed25519_signature(bytes: &[u8]) -> Option<[u8; 64]> {
    if bytes.len() == 64 {
        let mut raw = [0u8; 64];
        raw.copy_from_slice(bytes);
        return Some(raw);
    }
    let text = std::str::from_utf8(bytes).ok()?.trim();
    let text = text.strip_prefix("ed25519:").unwrap_or(text).trim();
    if text.len() == 128 && text.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return decode_hex(text)?.try_into().ok();
    }
    if let Some(signature) = decode_base64_signature(text) {
        return Some(signature);
    }
    None
}

/// A `.minisig` text file is verified through the minisign rules (legacy Ed
/// or prehashed ED file signature and the trusted-comment global signature)
/// instead of being reduced to its primary 64-byte signature.
pub(crate) fn verify_minisign(
    bytes: &[u8],
    signature_bytes: &[u8],
    key: &[u8],
) -> Option<Result<(), String>> {
    let text = std::str::from_utf8(signature_bytes).ok()?.trim();
    let looks_minisign = text.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with("untrusted comment:") || line.starts_with("trusted comment:")
    });
    if !looks_minisign {
        return None;
    }
    Some((|| {
        let boxed = minisign::SignatureBox::from_string(text)
            .map_err(|err| format!("minisign signature file: {err}"))?;
        let mut public = Vec::with_capacity(42);
        public.extend_from_slice(b"Ed");
        public.extend_from_slice(boxed.keynum());
        public.extend_from_slice(key);
        let public = minisign::PublicKey::from_bytes(&public)
            .map_err(|err| format!("minisign public key: {err}"))?;
        let mut reader = std::io::Cursor::new(bytes);
        minisign::verify(&public, &boxed, &mut reader, true, false, true)
            .map_err(|err| format!("minisign signature verification failed: {err}"))
    })())
}

pub(crate) fn parse_public_keys(raw: &str) -> Result<Vec<String>, String> {
    let mut keys = Vec::new();
    for token in raw.split(|ch: char| matches!(ch, ',' | ';') || ch.is_whitespace()) {
        if token.is_empty() {
            continue;
        }
        let key = normalize_key_token(token).ok_or_else(|| {
            format!("{ENV_PUBKEYS} contains {token:?}; each key must be 64 hex characters or a minisign public key")
        })?;
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    if keys.is_empty() {
        return Err(format!(
            "{ENV_PUBKEYS} must list at least one 64 hex character public key"
        ));
    }
    Ok(keys)
}

pub(crate) fn parse_revoked_keys(raw: &str) -> Result<Vec<String>, String> {
    let mut keys = Vec::new();
    for token in raw.split(|ch: char| matches!(ch, ',' | ';') || ch.is_whitespace()) {
        if token.is_empty() {
            continue;
        }
        let key = normalize_key_token(token).ok_or_else(|| {
            format!("{ENV_REVOKED_KEYS} contains {token:?}; each key must be 64 hex characters or a minisign public key")
        })?;
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    Ok(keys)
}

#[cfg(test)]
pub(crate) fn resolve_public_keys_with_policy(
    flag: Option<&str>,
    single: Option<&str>,
    multiple: Option<&str>,
    embedded: Option<&str>,
    revoked: Option<&str>,
) -> Result<Vec<String>, String> {
    resolve_public_keys_with_expiry(flag, single, multiple, embedded, revoked, None)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let shifted_month = if month > 2 {
        month as i64 - 3
    } else {
        month as i64 + 9
    };
    let doy = (153 * shifted_month + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn parse_expiry_date(raw: &str) -> Result<i64, String> {
    let mut parts = raw.split('-');
    let (Some(y), Some(m), Some(d), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(format!(
            "{ENV_KEY_EXPIRY} expiry {raw:?} must be YYYY-MM-DD"
        ));
    };
    let year = y
        .parse::<i64>()
        .ok()
        .filter(|_| y.len() == 4)
        .filter(|year| *year >= 1970)
        .ok_or_else(|| format!("{ENV_KEY_EXPIRY} expiry {raw:?} has an invalid year"))?;
    let month = m
        .parse::<u32>()
        .ok()
        .filter(|_| m.len() == 2)
        .filter(|month| (1..=12).contains(month))
        .ok_or_else(|| format!("{ENV_KEY_EXPIRY} expiry {raw:?} has an invalid month"))?;
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    let day = d
        .parse::<u32>()
        .ok()
        .filter(|_| d.len() == 2)
        .filter(|day| (1..=max_day).contains(day))
        .ok_or_else(|| format!("{ENV_KEY_EXPIRY} expiry {raw:?} has an invalid day"))?;
    Ok(days_from_civil(year, month, day))
}

fn current_utc_day() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| (elapsed.as_secs() / 86_400) as i64)
        .unwrap_or(0)
}

fn parse_key_expiry(raw: &str) -> Result<Vec<(String, i64)>, String> {
    let mut entries: Vec<(String, i64)> = Vec::new();
    for token in raw.split(|ch: char| matches!(ch, ',' | ';') || ch.is_whitespace()) {
        if token.is_empty() {
            continue;
        }
        let Some((key_token, date)) = token.rsplit_once('@') else {
            return Err(format!(
                "{ENV_KEY_EXPIRY} contains {token:?}; each entry must be key@YYYY-MM-DD"
            ));
        };
        let key = normalize_key_token(key_token).ok_or_else(|| {
            format!("{ENV_KEY_EXPIRY} contains invalid key {key_token:?}; each key must be 64 hex characters or a minisign public key")
        })?;
        let expiry = parse_expiry_date(date)?;
        if let Some((_, existing)) = entries.iter().find(|(known, _)| known == &key) {
            if *existing != expiry {
                return Err(format!(
                    "{ENV_KEY_EXPIRY} lists conflicting expiry dates for one key"
                ));
            }
            continue;
        }
        entries.push((key, expiry));
    }
    Ok(entries)
}

pub(crate) fn resolve_public_keys_with_expiry(
    flag: Option<&str>,
    single: Option<&str>,
    multiple: Option<&str>,
    embedded: Option<&str>,
    revoked: Option<&str>,
    expiry: Option<(&str, i64)>,
) -> Result<Vec<String>, String> {
    let mut keys = if let Some(value) = flag {
        normalize_key_token(value)
            .map(|key| vec![key])
            .ok_or_else(|| {
                "--pubkey must be 64 hex characters or a minisign public key".to_string()
            })?
    } else if let Some(value) = single.filter(|value| !value.trim().is_empty()) {
        normalize_key_token(value)
            .map(|key| vec![key])
            .ok_or_else(|| {
                format!("{ENV_PUBKEY} must be 64 hex characters or a minisign public key")
            })?
    } else if let Some(value) = multiple.filter(|value| !value.trim().is_empty()) {
        parse_public_keys(value)?
    } else if let Some(value) = embedded.filter(|value| !value.trim().is_empty()) {
        parse_public_keys(value)
            .map_err(|err| format!("embedded update public key list is invalid: {err}"))?
    } else {
        Vec::new()
    };
    if keys.is_empty() {
        return Ok(keys);
    }
    let revoked = match revoked.filter(|value| !value.trim().is_empty()) {
        Some(raw) => parse_revoked_keys(raw)?,
        None => Vec::new(),
    };
    if !revoked.is_empty() {
        keys.retain(|key| !revoked.contains(key));
        if keys.is_empty() {
            return Err("all trusted update public keys are revoked".to_string());
        }
    }
    if let Some((raw, now_day)) = expiry.filter(|(raw, _)| !raw.trim().is_empty()) {
        let entries = parse_key_expiry(raw)?;
        if !entries.is_empty() {
            keys.retain(|key| {
                !entries
                    .iter()
                    .any(|(expired_key, expiry)| expired_key == key && now_day >= *expiry)
            });
            if keys.is_empty() {
                return Err("all trusted update public keys are expired".to_string());
            }
        }
    }
    Ok(keys)
}

#[cfg(test)]
pub(crate) fn resolve_public_keys(
    flag: Option<&str>,
    single: Option<&str>,
    multiple: Option<&str>,
) -> Result<Vec<String>, String> {
    resolve_public_keys_with_policy(flag, single, multiple, None, None)
}

pub(crate) fn resolve_public_key(flag: Option<&str>) -> Result<Vec<String>, String> {
    let single = std::env::var(ENV_PUBKEY).ok();
    let multiple = std::env::var(ENV_PUBKEYS).ok();
    let revoked = std::env::var(ENV_REVOKED_KEYS).ok();
    let expired = std::env::var(ENV_KEY_EXPIRY).ok();
    resolve_public_keys_with_expiry(
        flag,
        single.as_deref(),
        multiple.as_deref(),
        option_env!("H_AGENT_EMBEDDED_UPDATE_PUBKEYS"),
        revoked.as_deref(),
        expired.as_deref().map(|raw| (raw, current_utc_day())),
    )
}

pub(crate) fn verify_ed25519(
    bytes: &[u8],
    signature_bytes: &[u8],
    public_key_hex: &str,
) -> Result<(), String> {
    let key = decode_hex(public_key_hex)
        .filter(|key| key.len() == 32)
        .ok_or_else(|| "release public key is not 32 bytes of hex".to_string())?;
    if let Some(result) = verify_minisign(bytes, signature_bytes, &key) {
        return result.map_err(|err| {
            format!(
                "release signature verification failed for public key {}: {err}",
                public_key_hex
            )
        });
    }
    let signature = parse_ed25519_signature(signature_bytes).ok_or_else(|| {
        "release signature is not hex, base64, raw Ed25519 (64 bytes) or a minisign .minisig file"
            .to_string()
    })?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &key)
        .verify(bytes, &signature)
        .map_err(|_| {
            format!(
                "release signature verification failed for public key {}",
                public_key_hex
            )
        })
}

pub(crate) fn verify_ed25519_any(
    bytes: &[u8],
    signature_bytes: &[u8],
    public_keys: &[String],
) -> Result<String, String> {
    if public_keys.is_empty() {
        return Err("no trusted release public key is configured".to_string());
    }
    if public_keys.len() == 1 {
        verify_ed25519(bytes, signature_bytes, &public_keys[0])?;
        return Ok(public_keys[0].clone());
    }
    let mut failures = Vec::new();
    for key in public_keys {
        match verify_ed25519(bytes, signature_bytes, key) {
            Ok(()) => return Ok(key.clone()),
            Err(err) => failures.push(err),
        }
    }
    Err(format!(
        "release signature did not verify against any of {} trusted update keys ({})",
        public_keys.len(),
        failures.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "0000000000000000000000000000000000000000000000000000000000000001";
    const SECOND: &str = "0000000000000000000000000000000000000000000000000000000000000002";

    #[test]
    fn key_expiry_drops_only_keys_at_or_after_their_utc_date() {
        let list = format!("{FIRST}, {SECOND}");
        let policy = format!("{FIRST}@2026-12-30, {SECOND}@2026-12-31");
        let day = |y: &str| parse_expiry_date(y).expect("date");
        let now = day("2026-12-30");
        assert_eq!(
            resolve_public_keys_with_expiry(
                None,
                None,
                Some(&list),
                None,
                None,
                Some((policy.as_str(), now)),
            )
            .expect("only first expired"),
            vec![SECOND.to_string()]
        );
        let err = resolve_public_keys_with_expiry(
            None,
            None,
            Some(&list),
            None,
            None,
            Some((policy.as_str(), day("2026-12-31"))),
        )
        .unwrap_err();
        assert!(err.contains("expired"), "{err}");
        assert_eq!(
            resolve_public_keys_with_expiry(
                None,
                None,
                Some(&list),
                None,
                None,
                Some((policy.as_str(), day("2026-12-29"))),
            )
            .expect("before expiry"),
            vec![FIRST.to_string(), SECOND.to_string()]
        );
    }

    #[test]
    fn key_expiry_rejects_bad_entries_and_ignores_unlisted_keys() {
        for bad in [
            FIRST.to_string(),
            format!("{FIRST}@2026-02-30"),
            format!("{FIRST}@2026-13-01"),
            format!("{FIRST}@26-01-01"),
            "not-a-key@2026-01-01".to_string(),
            format!("{FIRST}@2026-01-01, {FIRST}@2026-02-01"),
        ] {
            assert!(
                parse_key_expiry(&bad).is_err(),
                "accepted bad expiry policy {bad:?}"
            );
        }
        let list = format!("{FIRST}, {SECOND}");
        let policy = format!("{FIRST}@2020-01-01");
        assert_eq!(
            resolve_public_keys_with_expiry(
                None,
                None,
                Some(&list),
                None,
                None,
                Some((policy.as_str(), parse_expiry_date("2030-01-01").unwrap())),
            )
            .expect("unlisted second stays trusted"),
            vec![SECOND.to_string()]
        );
    }
}
