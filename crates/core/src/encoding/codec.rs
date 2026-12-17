//! Base64 and percent-decoding shapes the tree actually uses.
//!
//! There used to be five hand-written implementations (four in `server`, one in
//! `llm`) with different padding and error behaviour. A padding difference is
//! invisible until a WebSocket handshake or an attachment body fails in the
//! field, so the algorithms live here and callers choose the shape by name.

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use base64::Engine as _;

/// Standard base64 **with** padding, as RFC 6455 §4.2.2 requires for
/// `Sec-WebSocket-Accept`.
pub fn base64_encode_padded(data: &[u8]) -> String {
    STANDARD.encode(data)
}

/// How long [`base64_encode_padded`] will be for `bytes` bytes.
///
/// A caller that enforces a payload limit needs this *before* encoding: the
/// number a route limit sees is four characters per three bytes, not the byte
/// count, and the difference is a third. Kept here so the limit and the encoder
/// cannot drift apart.
pub fn base64_encoded_len(bytes: usize) -> usize {
    bytes.div_ceil(3).saturating_mul(4)
}

/// Strict standard base64, for an attachment body a client sent.
///
/// `None` for anything that is not exactly base64: a wrong character, a bad
/// length, padding in the middle, or whitespace. Being lenient here would mean
/// storing bytes that are not the ones the client thought it sent.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    STANDARD.decode(text).ok()
}

/// Unpadded base64, standard or URL-safe. The token and cursor want URL-safe;
/// every other caller here wants standard.
pub fn base64_encode(data: &[u8], url_safe: bool) -> String {
    if url_safe {
        URL_SAFE_NO_PAD.encode(data)
    } else {
        STANDARD_NO_PAD.encode(data)
    }
}

/// Unpadded base64url decoding. Padding is accepted when present because old
/// cursors in a resumed browser page may still carry it.
pub fn base64_url_decode(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text.trim_end_matches('=')).ok()
}

/// Percent-encode every byte except the RFC 3986 unreserved set. Used for
/// query values, form fields and OAuth parameters.
pub fn percent_encode(text: &str) -> String {
    percent_encode_allowing(text, b"")
}

/// Percent-encode a path while keeping `/` and `:` literal, for `file://` URIs
/// and other hierarchical path components.
pub fn percent_encode_path(text: &str) -> String {
    percent_encode_allowing(text, b"/:")
}

fn percent_encode_allowing(text: &str, extra: &[u8]) -> String {
    let mut out = String::with_capacity(text.len());
    for &byte in text.as_bytes() {
        let unreserved =
            matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~');
        if unreserved || extra.contains(&byte) {
            out.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// One hexadecimal digit's value, for `%HH`, PDF hex strings and digest parsing.
pub fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decode `%HH` escapes in raw bytes. A malformed escape stays literal rather
/// than turning a typo into a different path or credential.
pub fn percent_decode_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_digit(bytes[index + 1]), hex_digit(bytes[index + 2]))
            {
                out.push(high << 4 | low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    out
}

/// Decode `%HH` in a string as UTF-8, replacing bytes that are not valid UTF-8.
pub fn percent_decode(text: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(text.as_bytes())).into_owned()
}

/// Form-style percent-decoding: `+` also becomes a space. Used for query
/// parameters from an HTML form or `application/x-www-form-urlencoded` body.
pub fn percent_decode_form(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'+' {
            out.push(b' ');
            index += 1;
            continue;
        }
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_digit(bytes[index + 1]), hex_digit(bytes[index + 2]))
            {
                out.push(high << 4 | low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_padding_and_url_safety_do_not_drift() {
        assert_eq!(base64_encode_padded(b"hi"), "aGk=");
        assert_eq!(base64_encode_padded(b"hello"), "aGVsbG8=");
        assert_eq!(base64_encode(b"hi", false), "aGk");
        assert_eq!(base64_encode(b"hi", true), "aGk");
        assert_eq!(base64_decode("aGk=").as_deref(), Some(&b"hi"[..]));
        assert_eq!(base64_decode("aGk"), None, "unpadded is not standard input");
        assert_eq!(base64_decode("a G k ="), None, "whitespace is not accepted");
        assert_eq!(
            base64_decode("aG=k"),
            None,
            "padding in the middle is not accepted"
        );
        assert_eq!(
            base64_url_decode("aGk").as_deref(),
            Some(&b"hi"[..]),
            "url-safe decoder accepts unpadded input"
        );
    }

    #[test]
    fn the_predicted_length_is_the_encoded_length() {
        for bytes in 0..64usize {
            let data = vec![0xA5u8; bytes];
            assert_eq!(
                base64_encoded_len(bytes),
                base64_encode_padded(&data).len(),
                "{bytes} bytes"
            );
        }
        assert_eq!(base64_encoded_len(usize::MAX), usize::MAX);
    }
    #[test]
    fn percent_decoding_keeps_malformed_escapes_literal() {
        assert_eq!(percent_decode("a%20b%2"), "a b%2");
        assert_eq!(percent_decode("%GG"), "%GG");
        assert_eq!(percent_decode_bytes(b"%2F%zz"), b"/%zz");
        assert_eq!(percent_decode_form("a+b%20c"), "a b c");
        assert_eq!(hex_digit(b'f'), Some(15));
        assert_eq!(hex_digit(b'G'), None);
        assert_eq!(percent_encode("a b/c?d=e"), "a%20b%2Fc%3Fd%3De");
        assert_eq!(percent_encode_path("a b/c:d"), "a%20b/c:d");
    }
}
