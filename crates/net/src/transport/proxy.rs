//! HTTP proxy selection and the `CONNECT` handshake.
//!
//! Only `http://` proxies are supported: the connection to the proxy itself is
//! plain TCP, and HTTPS targets are tunnelled with `CONNECT` before TLS starts.
//! An `https://` proxy would need a second TLS configuration, so it is refused
//! rather than silently treated as plain HTTP.

use std::fmt;

use haijiawe_core::codec::base64_encode_padded;
use haijiawe_core::{Error, ErrorKind, Result};

use crate::url::{host_without_port, port_from_authority};

/// A parsed `http://[user:pass@]host[:port]` proxy.
#[derive(Clone, PartialEq, Eq)]
pub struct Proxy {
    host: String,
    port: u16,
    /// `Basic ...`, already encoded. `None` when the URL carried no userinfo.
    authorization: Option<String>,
}

impl Proxy {
    /// Parse a proxy URL. The default port is 80, like an HTTP URL.
    pub fn parse(input: &str) -> Result<Self> {
        let trimmed = input.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("https://") {
            return Err(invalid(
                "proxy: HTTPS proxies are not supported; use http://host:port",
            ));
        }
        if !lower.starts_with("http://") {
            return Err(invalid(format!("proxy: {input:?} must start with http://")));
        }
        let rest = &trimmed["http://".len()..];
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty() {
            return Err(invalid("proxy: URL names no host"));
        }
        let (userinfo, hostport) = match authority.rsplit_once('@') {
            Some((user, host)) => (Some(user), host),
            None => (None, authority),
        };
        let host = host_without_port(hostport);
        if host.is_empty() {
            return Err(invalid("proxy: URL names no host"));
        }
        let port = port_from_authority(hostport).unwrap_or(80);
        let authorization = userinfo.and_then(|user| {
            if user.is_empty() {
                None
            } else {
                let mut credential = percent_decode(user.as_bytes());
                // Basic credentials are `user:password`; a URL that names only
                // a user still needs the separator.
                if !credential.contains(&b':') {
                    credential.push(b':');
                }
                Some(format!("Basic {}", base64_encode_padded(&credential)))
            }
        });
        Ok(Self {
            host,
            port,
            authorization,
        })
    }

    /// `host:port`, ready for `to_socket_addrs`.
    pub fn address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// The `Proxy-Authorization` value, if the URL carried credentials.
    pub fn authorization(&self) -> Option<&str> {
        self.authorization.as_deref()
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Proxy")
            .field("host", &self.host)
            .field("port", &self.port)
            .field(
                "authorization",
                &self.authorization.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// True for loopback names that an environment proxy must not capture. Local
/// services (the web UI, mock OAuth servers, a local gateway) are not what a
/// user sets `HTTPS_PROXY` for, and sending them through it breaks them.
pub fn is_loopback(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    if bare.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(address) = bare.parse::<std::net::IpAddr>() {
        return address.is_loopback();
    }
    false
}

/// Whether `NO_PROXY`/`no_proxy` says to bypass the proxy for this host.
pub fn no_proxy_matches(entries: &[String], host: &str, port: u16) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    for entry in entries {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        if entry == "*" {
            return true;
        }
        let (entry_host, entry_port) = split_entry(entry);
        if let Some(wanted) = entry_port {
            if wanted != port {
                continue;
            }
        }
        let entry_host = entry_host.trim_start_matches('.');
        if entry_host.is_empty() {
            continue;
        }
        if bare.eq_ignore_ascii_case(entry_host)
            || bare
                .to_ascii_lowercase()
                .ends_with(&format!(".{}", entry_host.to_ascii_lowercase()))
        {
            return true;
        }
    }
    false
}

/// Split `example.com:8080` without mistaking an IPv6 literal for a port.
fn split_entry(entry: &str) -> (&str, Option<u16>) {
    if entry.starts_with('[') {
        if let Some(close) = entry.find(']') {
            let host = &entry[1..close];
            let after = &entry[close + 1..];
            let port = after.strip_prefix(':').and_then(|p| p.parse().ok());
            return (host, port);
        }
        return (entry, None);
    }
    match entry.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => {
            (host, port.parse().ok())
        }
        _ => (entry, None),
    }
}

/// Decode `%HH` in proxy userinfo. A malformed escape stays literal rather than
/// turning a typo into a different credential.
fn percent_decode(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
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

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::Invalid, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proxy_url_with_credentials_keeps_the_host_and_encodes_auth() {
        let proxy = Proxy::parse("http://alice:secret@127.0.0.1:8080").expect("proxy");
        assert_eq!(proxy.address(), "127.0.0.1:8080");
        assert_eq!(proxy.authorization(), Some("Basic YWxpY2U6c2VjcmV0"));
        assert!(!format!("{proxy:?}").contains("secret"));
    }

    #[test]
    fn proxy_credentials_are_percent_decoded_and_a_bare_user_gets_a_colon() {
        let proxy =
            Proxy::parse("http://alice%40example.com:p%40ss@127.0.0.1:8080").expect("proxy");
        assert_eq!(
            proxy.authorization(),
            Some("Basic YWxpY2VAZXhhbXBsZS5jb206cEBzcw==")
        );

        let proxy = Proxy::parse("http://alice@127.0.0.1:8080").expect("proxy");
        assert_eq!(proxy.authorization(), Some("Basic YWxpY2U6"));
    }

    #[test]
    fn a_proxy_without_a_port_defaults_to_80() {
        let proxy = Proxy::parse("http://proxy.example.test").expect("proxy");
        assert_eq!(proxy.address(), "proxy.example.test:80");
        assert_eq!(proxy.authorization(), None);
    }

    #[test]
    fn an_https_proxy_is_refused_instead_of_downgraded() {
        let error = Proxy::parse("https://proxy.example.test:8443").expect_err("must refuse");
        assert!(error.message().contains("HTTPS proxies are not supported"));
    }

    #[test]
    fn no_proxy_matches_exact_hosts_suffixes_ports_and_star() {
        let entries = vec![
            "localhost".to_string(),
            ".example.test".to_string(),
            "api.other.test:8443".to_string(),
            "[::1]:443".to_string(),
        ];
        assert!(no_proxy_matches(&entries, "localhost", 80));
        assert!(no_proxy_matches(&entries, "a.example.test", 443));
        assert!(no_proxy_matches(&entries, "api.other.test", 8443));
        assert!(!no_proxy_matches(&entries, "api.other.test", 443));
        assert!(!no_proxy_matches(&entries, "notexample.test", 443));
        assert!(no_proxy_matches(&entries, "[::1]", 443));
        assert!(no_proxy_matches(&["*".to_string()], "anything.test", 80));
    }

    #[test]
    fn loopback_detection_handles_ipv4_ipv6_and_localhost() {
        assert!(is_loopback("127.0.0.1"));
        assert!(is_loopback("[::1]"));
        assert!(is_loopback("localhost"));
        assert!(!is_loopback("10.0.0.1"));
    }
}
