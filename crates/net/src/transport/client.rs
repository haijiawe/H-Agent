//! A one-shot HTTP client: request in, bounded response out.
//!
//! Two deliberate choices:
//!
//! * A non-2xx status is **data**, not an error. The caller decides what a 404
//!   means; a transport failure is the only thing that returns `Err`.
//! * The body is always bounded. An unbounded fetch is how a tool turns a
//!   misconfigured URL into an out-of-memory kill.

use std::io::{BufReader, Read, Write};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use h_agent_core::{Error, ErrorKind, Result};

use crate::http::{find_header, parse_retry_after, read_head, status_slug, success_status, Body};
use crate::proxy::{is_loopback, no_proxy_matches, Proxy};
use crate::tls::{connect_via, Roots};
use crate::url::Url;

/// Default for the whole exchange: connect, request, response.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
/// Default body cap. Large enough for an article, small enough to stay a tool
/// result rather than a memory problem.
pub const DEFAULT_MAX_BYTES: usize = 2 << 20;
/// Redirects are followed a bounded number of times; a loop must terminate.
pub const MAX_REDIRECTS: usize = 5;

/// Client configuration.
#[derive(Clone, Debug)]
pub struct ClientOptions {
    pub timeout: Duration,
    pub max_bytes: usize,
    pub user_agent: String,
    pub max_redirects: usize,
    /// Extra PEM certificates, additively — see [`Roots::with_ca_file`].
    pub ca_file: Option<std::path::PathBuf>,
    /// Explicit proxy. `None` means read `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY`
    /// at construction; `Some` applies to every request and ignores `NO_PROXY`.
    pub proxy: Option<Proxy>,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
            max_bytes: DEFAULT_MAX_BYTES,
            user_agent: concat!("h/", env!("CARGO_PKG_VERSION")).to_string(),
            max_redirects: MAX_REDIRECTS,
            ca_file: None,
            proxy: None,
        }
    }
}

/// A complete response. `body` is already capped; `truncated` says whether the
/// cap cut it.
#[derive(Clone, Debug)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// The URL that produced this response, after redirects.
    pub url: String,
    pub body: Vec<u8>,
    pub truncated: bool,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }

    pub fn is_success(&self) -> bool {
        success_status(self.status)
    }

    /// The body as text, lossily decoded. Byte counts stay available on the
    /// `truncated` flag and `body.len()`.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// A one-line description of a non-2xx response, safe to show a model.
    pub fn error_summary(&self) -> String {
        let mut text = format!("HTTP {} {}", self.status, status_slug(self.status));
        if let Some(retry) = self.header("retry-after") {
            let wait = parse_retry_after(retry);
            if !wait.is_zero() {
                text.push_str(&format!(" (retry after {}s)", wait.as_secs()));
            }
        }
        text
    }
}

/// The client. Cheap to clone-share through an `Arc`.
pub struct Client {
    roots: Roots,
    options: ClientOptions,
    proxy_http: Option<Proxy>,
    proxy_https: Option<Proxy>,
    /// Environment proxies bypass loopback and honour `NO_PROXY`; an explicit
    /// `ClientOptions.proxy` is the operator's decision and applies everywhere.
    proxy_from_env: bool,
    no_proxy: Vec<String>,
}

/// Read the first non-empty proxy variable for a scheme, falling back to
/// `ALL_PROXY`. Uppercase and lowercase spellings are both accepted because
/// Windows and Unix environments disagree about which one they set.
fn proxy_from_env(upper: &str) -> Result<Option<Proxy>> {
    proxy_from_env_with(upper, |name| std::env::var(name).ok())
}

fn proxy_from_env_with<F>(upper: &str, get: F) -> Result<Option<Proxy>>
where
    F: Fn(&str) -> Option<String>,
{
    let lower = upper.to_ascii_lowercase();
    for name in [upper, lower.as_str(), "ALL_PROXY", "all_proxy"] {
        let Some(value) = get(name) else {
            continue;
        };
        if value.trim().is_empty() {
            continue;
        }
        return Proxy::parse(&value).map(Some).map_err(|error| {
            Error::new(
                ErrorKind::Invalid,
                format!("net: {name} is not a usable proxy: {}", error.message()),
            )
        });
    }
    Ok(None)
}

/// Headers that may follow a redirect to another origin. Everything else —
/// `Authorization`, cookies, API-key headers — is dropped with the origin.
fn redirect_safe_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("user-agent")
        || name.eq_ignore_ascii_case("accept")
        || name.eq_ignore_ascii_case("accept-language")
}

impl Client {
    pub fn new(options: ClientOptions) -> Result<Self> {
        let roots = Roots::from_option(options.ca_file.as_deref())?;
        let (proxy_http, proxy_https, proxy_from_env) = match options.proxy.clone() {
            Some(proxy) => (Some(proxy.clone()), Some(proxy), false),
            None => (
                proxy_from_env("HTTP_PROXY")?,
                proxy_from_env("HTTPS_PROXY")?,
                true,
            ),
        };
        let no_proxy = std::env::var("NO_PROXY")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                std::env::var("no_proxy")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            })
            .map(|value| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|entry| !entry.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self {
            roots,
            options,
            proxy_http,
            proxy_https,
            proxy_from_env,
            no_proxy,
        })
    }

    pub fn options(&self) -> &ClientOptions {
        &self.options
    }

    /// The proxy for this URL, if any.
    fn proxy_for(&self, url: &Url) -> Option<&Proxy> {
        let proxy = if url.scheme.eq_ignore_ascii_case("https") {
            self.proxy_https.as_ref()
        } else {
            self.proxy_http.as_ref()
        }?;
        if self.proxy_from_env
            && (is_loopback(&url.host) || no_proxy_matches(&self.no_proxy, &url.host, url.port))
        {
            return None;
        }
        Some(proxy)
    }

    /// `GET url`, following redirects.
    pub fn get(&self, url: &str) -> Result<Response> {
        let parsed = Url::parse(url)?;
        self.execute("GET", parsed, None, &[])
    }

    /// `GET url` with extra request headers.
    ///
    /// Same redirect rule as [`Client::post_json_with_headers`]: credentials are
    /// dropped when a redirect leaves the origin, while browser-shaped headers
    /// (`User-Agent`, `Accept`, `Accept-Language`) are kept so a country-host
    /// redirect still looks like a browser.
    pub fn get_with_headers(&self, url: &str, headers: &[(String, String)]) -> Result<Response> {
        let parsed = Url::parse(url)?;
        self.execute("GET", parsed, None, headers)
    }

    /// `POST url` with a JSON body.
    pub fn post_json(&self, url: &str, payload: &[u8]) -> Result<Response> {
        self.post_json_with_headers(url, &[], payload)
    }

    /// `POST url` with a JSON body and extra request headers.
    ///
    /// The headers are for things the server cannot be asked to work without —
    /// an `Authorization` bearer token, for instance. Credentials are only sent
    /// to the configured endpoint and are never carried across a redirect to a
    /// different origin; browser-shaped headers are (see `Client::execute`).
    pub fn post_json_with_headers(
        &self,
        url: &str,
        headers: &[(String, String)],
        payload: &[u8],
    ) -> Result<Response> {
        self.post_with_headers(url, "application/json", headers, payload)
    }

    /// `PUT url` with a JSON body and extra request headers.
    ///
    /// Same credential rule as [`Client::post_json_with_headers`]. Kept beside
    /// the POST helper for REST endpoints that define update semantics as PUT
    /// (for example merging a pull request).
    pub fn put_json_with_headers(
        &self,
        url: &str,
        headers: &[(String, String)],
        payload: &[u8],
    ) -> Result<Response> {
        let parsed = Url::parse(url)?;
        self.execute(
            "PUT",
            parsed,
            Some(("application/json".to_string(), payload.to_vec())),
            headers,
        )
    }

    /// `POST url` with an arbitrary content type and body.
    pub fn post(&self, url: &str, content_type: &str, payload: &[u8]) -> Result<Response> {
        self.post_with_headers(url, content_type, &[], payload)
    }

    /// `POST url` with an arbitrary content type, body, and extra headers.
    pub fn post_with_headers(
        &self,
        url: &str,
        content_type: &str,
        headers: &[(String, String)],
        payload: &[u8],
    ) -> Result<Response> {
        let parsed = Url::parse(url)?;
        self.execute(
            "POST",
            parsed,
            Some((content_type.to_string(), payload.to_vec())),
            headers,
        )
    }

    fn execute(
        &self,
        method: &str,
        url: Url,
        body: Option<(String, Vec<u8>)>,
        headers: &[(String, String)],
    ) -> Result<Response> {
        let deadline = Instant::now() + self.options.timeout;
        let origin = url.origin();
        let mut current = url;
        let mut current_method = method.to_string();
        let mut current_body = body;
        let mut current_headers = headers.to_vec();
        let mut redirects = 0usize;

        loop {
            let response = self.once(
                &current_method,
                &current,
                current_body.as_ref(),
                &current_headers,
                deadline,
            )?;
            let is_redirect = matches!(response.status, 301 | 302 | 303 | 307 | 308);
            if !is_redirect || self.options.max_redirects == 0 {
                return Ok(response);
            }
            let Some(location) = response.header("location") else {
                return Ok(response);
            };
            redirects += 1;
            if redirects > self.options.max_redirects {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!(
                        "net: gave up after {} redirects at {}",
                        self.options.max_redirects, current
                    ),
                ));
            }
            let next = current.join(location)?;
            // A credential that was meant for one host must not be handed to
            // whatever host the redirect names: that is the whole point of
            // keeping it out of the URL. Browser-shaped headers are not
            // credentials and are kept, because some providers (Bing, for one)
            // redirect to a country host and reject the request without them.
            if next.origin() != origin {
                current_headers.retain(|(name, _)| redirect_safe_header(name));
            }
            // 303 always becomes a bodyless GET. 301/302 are treated the same
            // way for POST, which is what every browser and curl do in practice.
            if response.status == 303
                || (current_method == "POST" && matches!(response.status, 301 | 302))
            {
                current_method = "GET".to_string();
                current_body = None;
            }
            current = next;
        }
    }

    fn once(
        &self,
        method: &str,
        url: &Url,
        body: Option<&(String, Vec<u8>)>,
        headers: &[(String, String)],
        deadline: Instant,
    ) -> Result<Response> {
        let closed = Arc::new(AtomicBool::new(false));
        let proxy = self.proxy_for(url);
        let mut connection = connect_via(url, &self.roots, closed.clone(), Some(deadline), proxy)?;
        let target = if connection.absolute_form() {
            url.absolute_target()
        } else {
            url.request_target()
        };

        let mut request = Vec::with_capacity(512);
        request.extend_from_slice(
            format!(
                "{method} {target} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
                url.authority,
            )
            .as_bytes(),
        );
        let has_header = |wanted: &str| {
            headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(wanted))
        };
        if !has_header("user-agent") {
            let ua = format!("User-Agent: {}\r\n", self.options.user_agent);
            request.extend_from_slice(ua.as_bytes());
        }
        if !has_header("accept") {
            request.extend_from_slice(b"Accept: */*\r\n");
        }
        if let Some(value) = connection.proxy_authorization() {
            if !has_header("proxy-authorization") {
                let auth = format!("Proxy-Authorization: {value}\r\n");
                request.extend_from_slice(auth.as_bytes());
            }
        }
        if let Some((content_type, payload)) = body {
            request.extend_from_slice(
                format!(
                    "Content-Type: {content_type}\r\nContent-Length: {}\r\n",
                    payload.len()
                )
                .as_bytes(),
            );
        }
        for (name, value) in headers {
            request.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
        request.extend_from_slice(b"\r\n");
        if let Some((_, payload)) = body {
            request.extend_from_slice(payload);
        }

        connection
            .write_all(&request)
            .map_err(|e| Error::new(ErrorKind::Io, format!("net: cannot send request: {e}")))?;

        let mut reader = BufReader::new(connection);
        let head = read_head(&mut reader)?;
        let mode = head.body_mode();
        let mut body = Body::new(reader, mode, closed);

        let mut collected = Vec::new();
        let mut truncated = false;
        let cap = self.options.max_bytes.max(1);
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let wanted = (cap - collected.len()).min(chunk.len());
            if wanted == 0 {
                truncated = true;
                break;
            }
            match body.read(&mut chunk[..wanted]) {
                Ok(0) => break,
                Ok(n) => collected.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                    return Err(Error::new(
                        ErrorKind::Io,
                        format!("net: {} timed out after {:?}", url, self.options.timeout),
                    ))
                }
                Err(e) => {
                    // A body cut short is still a usable answer: report what was
                    // read and let the caller decide. Losing the head because the
                    // tail broke would hide a 200 that mostly worked.
                    if !collected.is_empty() {
                        truncated = true;
                        break;
                    }
                    return Err(Error::new(
                        ErrorKind::Io,
                        format!("net: cannot read response body: {e}"),
                    ));
                }
            }
        }

        Ok(Response {
            status: head.status,
            headers: head.headers,
            url: url.origin() + &url.request_target(),
            body: collected,
            truncated,
        })
    }
}

impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.origin(), self.request_target())
    }
}

/// Read at most `limit` bytes from `reader`, reporting whether it was cut.
pub fn read_bounded<R: Read>(reader: &mut R, limit: usize) -> Result<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let wanted = (limit.saturating_sub(out.len())).min(chunk.len());
        if wanted == 0 {
            return Ok((out, true));
        }
        match reader.read(&mut chunk[..wanted]) {
            Ok(0) => return Ok((out, false)),
            Ok(n) => out.extend_from_slice(&chunk[..n]),
            Err(e) => {
                return Err(Error::new(
                    ErrorKind::Io,
                    format!("net: cannot read stream: {e}"),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::proxy_from_env_with;

    #[test]
    fn proxy_env_prefers_the_uppercase_name_then_the_lowercase_then_all_proxy() {
        let mut env = HashMap::new();
        env.insert(
            "HTTPS_PROXY".to_string(),
            "http://127.0.0.1:1111".to_string(),
        );
        env.insert(
            "https_proxy".to_string(),
            "http://127.0.0.1:2222".to_string(),
        );
        let proxy = proxy_from_env_with("HTTPS_PROXY", |name| env.get(name).cloned())
            .expect("valid proxy")
            .expect("proxy");
        assert_eq!(proxy.address(), "127.0.0.1:1111");

        let mut env = HashMap::new();
        env.insert(
            "https_proxy".to_string(),
            "http://127.0.0.1:2222".to_string(),
        );
        let proxy = proxy_from_env_with("HTTPS_PROXY", |name| env.get(name).cloned())
            .expect("valid proxy")
            .expect("proxy");
        assert_eq!(proxy.address(), "127.0.0.1:2222");

        let mut env = HashMap::new();
        env.insert("ALL_PROXY".to_string(), "http://127.0.0.1:3333".to_string());
        let proxy = proxy_from_env_with("HTTPS_PROXY", |name| env.get(name).cloned())
            .expect("valid proxy")
            .expect("proxy");
        assert_eq!(proxy.address(), "127.0.0.1:3333");
    }

    #[test]
    fn an_invalid_proxy_env_value_is_an_error_not_a_silent_direct_connection() {
        let env = HashMap::from([(
            "HTTPS_PROXY".to_string(),
            "https://proxy.example.test:8443".to_string(),
        )]);
        let error = proxy_from_env_with("HTTPS_PROXY", |name| env.get(name).cloned())
            .expect_err("must refuse an HTTPS proxy");
        assert!(error.message().contains("HTTPS proxies are not supported"));
    }
}
