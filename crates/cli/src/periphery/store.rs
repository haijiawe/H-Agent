//! Small filesystem, hashing and header helpers shared by the periphery
//! bridge. Nothing here spawns processes or makes network calls.

use std::fs;
use std::path::Path;

use serde_json::Value;

pub fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

pub fn read_json(path: &Path) -> Option<Value> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(|err| format!("encode JSON: {err}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &bytes).map_err(|err| format!("write {}: {err}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|err| format!("rename {}: {err}", tmp.display()))
}

/// Hex string of `bytes` random bytes from the workspace CSPRNG.
pub fn random_token(bytes: usize) -> Result<String, String> {
    let mut out = String::with_capacity(bytes * 2);
    while out.len() < bytes * 2 {
        let id = h_agent_core::new_id().map_err(|err| err.message().to_string())?;
        out.push_str(&id);
    }
    out.truncate(bytes * 2);
    Ok(out)
}

pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    for index in 0..left.len().max(right.len()) {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        difference |= (a ^ b) as usize;
    }
    difference == 0
}

fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    fn nibble(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks(2) {
        out.push((nibble(pair[0])? << 4) | nibble(pair[1])?);
    }
    Some(out)
}

/// HMAC-SHA256 over `message`, returned as lowercase hex. The workspace core
/// owns SHA-256; this keeps the construction local so the server and CLI do
/// not need another crypto dependency.
pub fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        let digest = h_agent_core::sha256_hex(key);
        if let Some(bytes) = hex_bytes(&digest) {
            block[..bytes.len()].copy_from_slice(&bytes);
        }
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = h_agent_core::Sha256::new();
    inner.update(&block.map(|byte| byte ^ 0x36));
    inner.update(message);
    let inner_digest = hex_bytes(&inner.finish()).unwrap_or_default();
    let mut outer = h_agent_core::Sha256::new();
    outer.update(&block.map(|byte| byte ^ 0x5c));
    outer.update(&inner_digest);
    outer.finish()
}

pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    h_agent_core::codec::base64_decode(text)
}

pub fn parse_json_body(body: &[u8]) -> Result<Value, String> {
    serde_json::from_slice(body).map_err(|err| format!("body is not valid JSON: {err}"))
}

pub fn now_ms() -> i64 {
    h_agent_core::now_millis()
}

/// `x` clipped to at most `max` bytes on a UTF-8 boundary.
pub fn clip(text: &str, max: usize) -> String {
    h_agent_core::truncate_utf8(text, max).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_the_rfc_4231_vector() {
        let mac = hmac_sha256_hex(b"key", b"The quick brown fox jumps over the lazy dog");
        assert_eq!(
            mac,
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
    }

    #[test]
    fn hmac_handles_keys_longer_than_one_block() {
        let key = vec![0xaa; 131];
        let mac = hmac_sha256_hex(
            &key,
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            mac,
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn constant_time_eq_compares_length_and_bytes() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }
}
