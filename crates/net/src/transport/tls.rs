//! TLS and the socket a request travels over.
//!
//! Both transports expose the same blocking `Read`/`Write` surface, so the HTTP
//! layer above never branches on the scheme. rustls is driven directly rather
//! than through an adapter crate: the workspace already pays for `rustls`,
//! `ring` and `webpki-roots`, and a non-blocking adapter would drag in `tokio`.

use std::io::{self, BufReader, ErrorKind as IoErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use h_agent_core::{Error, Result};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};

use crate::http::read_head;
use crate::proxy::Proxy;
use crate::url::Url;

/// The message a closed connection reports. Callers that have their own
/// vocabulary (the provider) replace it at their boundary.
pub const ERR_ABORTED: &str = "net: connection aborted";

/// How often a blocking read wakes up to check the deadline and the cancel
/// flag. Small enough to abort promptly, large enough not to spin.
const READ_POLL: Duration = Duration::from_millis(200);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// Certificate roots: the pinned public bundle, optionally extended.
#[derive(Clone, Debug)]
pub struct Roots(rustls::RootCertStore);

impl Roots {
    /// Public roots only.
    pub fn public() -> Self {
        let mut store = rustls::RootCertStore::empty();
        store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Self(store)
    }

    /// Public roots plus every certificate in `ca_file`.
    ///
    /// A private CA *extends* the bundle; it never replaces it, so adding one
    /// cannot silently disable verification for public endpoints.
    pub fn with_ca_file(ca_file: &Path) -> Result<Self> {
        let mut roots = Self::public();
        let bytes = std::fs::read(ca_file).map_err(|e| {
            Error::new(
                h_agent_core::ErrorKind::Io,
                format!("net: cannot read CA file {}: {e}", ca_file.display()),
            )
        })?;
        let certs = parse_pem_certificates(&bytes).map_err(|e| {
            Error::new(
                e.kind(),
                format!("net: CA file {}: {}", ca_file.display(), e.message()),
            )
        })?;
        let (valid, rejected) = roots.0.add_parsable_certificates(certs);
        if valid == 0 {
            return Err(Error::new(
                h_agent_core::ErrorKind::Invalid,
                format!(
                    "net: no usable certificates in CA file {} ({rejected} rejected)",
                    ca_file.display()
                ),
            ));
        }
        Ok(roots)
    }

    /// Roots from an optional file, the common shape of a client option.
    pub fn from_option(ca_file: Option<&Path>) -> Result<Self> {
        match ca_file {
            Some(path) => Self::with_ca_file(path),
            None => Ok(Self::public()),
        }
    }

    fn store(&self) -> rustls::RootCertStore {
        self.0.clone()
    }

    /// Number of trust anchors in the store.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the store holds no trust anchors.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Decode every `CERTIFICATE` section of a PEM blob.
///
/// The error never echoes the body: a CA bundle can sit next to a private key.
pub fn parse_pem_certificates(bytes: &[u8]) -> Result<Vec<CertificateDer<'static>>> {
    let mut certs = Vec::new();
    for item in CertificateDer::pem_slice_iter(bytes) {
        match item {
            Ok(cert) => certs.push(cert),
            Err(e) => {
                return Err(Error::new(
                    h_agent_core::ErrorKind::Invalid,
                    format!("invalid CA PEM: {e}"),
                ))
            }
        }
    }
    if certs.is_empty() {
        return Err(Error::new(
            h_agent_core::ErrorKind::Invalid,
            "no certificates found in CA PEM".to_string(),
        ));
    }
    Ok(certs)
}

/// A connected socket. `Read`/`Write` work for both transports.
pub struct Connection {
    inner: Inner,
    closed: Arc<AtomicBool>,
    deadline: Option<Instant>,
    /// A plain-HTTP proxy needs `GET http://host/path`, not `GET /path`.
    absolute_form: bool,
    /// `Proxy-Authorization` for a plain-HTTP proxy; never used after CONNECT.
    proxy_authorization: Option<String>,
}

impl Connection {
    /// Upgrade a plain HTTP-scheme connection to TLS in place, for protocols
    /// such as IMAP/SMTP `STARTTLS` that negotiate before wrapping the socket.
    /// The same cancel flag and deadline apply; an already-TLS connection is
    /// refused rather than double-wrapped.
    pub fn upgrade_tls(
        self,
        host: &str,
        roots: &Roots,
        deadline: Option<Instant>,
    ) -> Result<Connection> {
        let Connection {
            inner,
            closed,
            deadline: _,
            absolute_form: _,
            proxy_authorization: _,
        } = self;
        match inner {
            Inner::Plain(tcp) => {
                let tls = TlsStream::new(tcp, host, roots, closed.clone(), ERR_ABORTED, deadline)
                    .map_err(|e| transport(&format!("TLS handshake failed: {e}")))?;
                Ok(Connection {
                    inner: Inner::Tls(Box::new(tls)),
                    closed,
                    deadline,
                    absolute_form: false,
                    proxy_authorization: None,
                })
            }
            Inner::Tls(_) => Err(Error::new(
                h_agent_core::ErrorKind::Invalid,
                "net: connection already uses TLS".to_string(),
            )),
        }
    }

    pub(crate) fn absolute_form(&self) -> bool {
        self.absolute_form
    }

    pub(crate) fn proxy_authorization(&self) -> Option<&str> {
        self.proxy_authorization.as_deref()
    }
}

enum Inner {
    Plain(TcpStream),
    Tls(Box<TlsStream>),
}

/// Connect to `url` directly, performing the TLS handshake when the scheme is
/// https.
///
/// `deadline` bounds the whole exchange: when it passes, reads fail with
/// `TimedOut` instead of blocking forever. `None` means "no deadline, only the
/// cancel flag stops me", which is what a long-lived stream needs.
pub fn connect(
    url: &Url,
    roots: &Roots,
    closed: Arc<AtomicBool>,
    deadline: Option<Instant>,
) -> Result<Connection> {
    connect_via(url, roots, closed, deadline, None)
}

/// Like [`connect`], but route the request through an HTTP proxy.
///
/// HTTPS targets get a `CONNECT host:port` tunnel; plain HTTP keeps using the
/// proxy socket and the request line switches to the absolute form.
pub fn connect_via(
    url: &Url,
    roots: &Roots,
    closed: Arc<AtomicBool>,
    deadline: Option<Instant>,
    proxy: Option<&Proxy>,
) -> Result<Connection> {
    let target = format!("{}:{}", url.host, url.port);
    let (stream, absolute_form, proxy_authorization) = match proxy {
        Some(proxy) => {
            let mut stream = connect_tcp(&proxy.address(), deadline)?;
            if url.scheme.eq_ignore_ascii_case("https") {
                // The CONNECT exchange is part of the deadline too. Without a
                // timeout here a proxy that accepts TCP and then goes silent
                // would hang the whole request forever.
                let handshake = deadline
                    .map(|at| at.saturating_duration_since(Instant::now()))
                    .unwrap_or(Duration::from_secs(10))
                    .max(Duration::from_millis(1))
                    .min(Duration::from_secs(10));
                let _ = stream.set_read_timeout(Some(handshake));
                let _ = stream.set_write_timeout(Some(handshake));
                establish_tunnel(&mut stream, url, proxy)?;
                (stream, false, None)
            } else {
                (stream, true, proxy.authorization().map(str::to_string))
            }
        }
        None => (connect_tcp(&target, deadline)?, false, None),
    };
    let _ = stream.set_read_timeout(Some(READ_POLL));
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));

    let inner = if url.scheme.eq_ignore_ascii_case("https") {
        // rustls expects a bare DNS name or IP literal; URL hosts keep IPv6
        // brackets such as `[::1]`, so strip them for the TLS server name.
        let tls_host = url
            .host
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .unwrap_or(&url.host);
        Inner::Tls(Box::new(
            TlsStream::new(
                stream,
                tls_host,
                roots,
                closed.clone(),
                ERR_ABORTED,
                deadline,
            )
            .map_err(|e| transport(&e.to_string()))?,
        ))
    } else {
        Inner::Plain(stream)
    };

    Ok(Connection {
        inner,
        closed,
        deadline,
        absolute_form,
        proxy_authorization,
    })
}

/// Connect to a resolved `host:port`, trying every address the resolver returns.
fn connect_tcp(address: &str, deadline: Option<Instant>) -> Result<TcpStream> {
    let addresses: Vec<_> = address
        .to_socket_addrs()
        .map_err(|e| transport(&format!("cannot resolve {address}: {e}")))?
        .collect();
    if addresses.is_empty() {
        return Err(transport(&format!("no address for {address}")));
    }

    // Try every resolved address, not just the first. On Windows `localhost`
    // and github.com both resolve to IPv6 first; a machine without an IPv6
    // route then fails even though the IPv4 address answers. The per-address
    // budget keeps a dead first address from eating the whole deadline.
    let budget = deadline
        .map(|at| at.saturating_duration_since(Instant::now()))
        .unwrap_or(Duration::from_secs(10))
        .min(Duration::from_secs(10));
    let per_address = (budget / addresses.len() as u32)
        .max(Duration::from_millis(1))
        .min(Duration::from_secs(10));
    let mut last_error = None;
    let mut connected = None;
    for socket_addr in &addresses {
        match TcpStream::connect_timeout(socket_addr, per_address) {
            Ok(stream) => {
                connected = Some(stream);
                break;
            }
            Err(error) => last_error = Some((*socket_addr, error)),
        }
    }
    match (connected, last_error) {
        (Some(stream), _) => Ok(stream),
        (None, Some((bad, error))) => Err(transport(&format!(
            "cannot connect to {address} ({bad}): {error}"
        ))),
        (None, None) => Err(transport(&format!(
            "cannot connect to {address}: no address was tried"
        ))),
    }
}

/// Send a CONNECT request and require a 2xx before any TLS bytes are sent.
///
/// The reader is dropped before returning: a proxy does not send tunnel data
/// until the client speaks, so there is nothing buffered past the response head.
fn establish_tunnel(stream: &mut TcpStream, url: &Url, proxy: &Proxy) -> Result<()> {
    let authority = format!("{}:{}", url.host, url.port);
    let mut request = format!(
        "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Connection: keep-alive\r\n"
    );
    if let Some(value) = proxy.authorization() {
        request.push_str(&format!("Proxy-Authorization: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|e| transport(&format!("cannot write proxy CONNECT: {e}")))?;
    stream
        .flush()
        .map_err(|e| transport(&format!("cannot flush proxy CONNECT: {e}")))?;

    let head = {
        let mut reader = BufReader::new(&mut *stream);
        read_head(&mut reader)
            .map_err(|e| transport(&format!("proxy CONNECT response: {}", e.message())))?
    };
    if !head.is_success() {
        let mut message = format!("proxy CONNECT {authority} failed: HTTP {}", head.status);
        if let Some(challenge) = head.header("proxy-authenticate") {
            message.push_str(&format!(" ({challenge})"));
        }
        return Err(transport(&message));
    }
    Ok(())
}

fn transport(message: &str) -> Error {
    Error::new(h_agent_core::ErrorKind::Io, format!("net: {message}"))
}

/// A TLS-wrapped socket over an already connected TCP stream.
///
/// Shared by the HTTP client and the provider client so both use one rustls
/// handshake, polling and shutdown path. `Read`/`Write` block; socket timeouts
/// wake the loop to check `closed` and `deadline`.
pub struct TlsStream {
    tcp: TcpStream,
    tls: rustls::ClientConnection,
    closed: Arc<AtomicBool>,
    abort_message: &'static str,
    deadline: Option<Instant>,
}

impl TlsStream {
    /// Perform the TLS handshake over `tcp` for `host`.
    ///
    /// `abort_message` is returned once `closed` is set; `deadline` bounds the
    /// handshake and later reads when present. Errors are plain `io::Error` so
    /// each caller can keep its own error vocabulary.
    pub fn new(
        tcp: TcpStream,
        host: &str,
        roots: &Roots,
        closed: Arc<AtomicBool>,
        abort_message: &'static str,
        deadline: Option<Instant>,
    ) -> io::Result<Self> {
        let name = ServerName::try_from(host.to_string())
            .map_err(|_| io::Error::new(IoErrorKind::InvalidInput, "invalid TLS server name"))?;
        // rustls 0.23.48+ marks the *ring* provider deprecated for lacking
        // post-quantum key exchange, but this project deliberately stays on
        // *ring* (no C/asm build dependency). Keep the explicit provider until
        // switching providers is a deliberate dependency decision.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| io::Error::new(IoErrorKind::InvalidData, format!("TLS setup: {e}")))?
            .with_root_certificates(roots.store())
            .with_no_client_auth();
        let tls = rustls::ClientConnection::new(Arc::new(config), name)
            .map_err(|e| io::Error::new(IoErrorKind::InvalidData, format!("TLS setup: {e}")))?;
        let mut stream = Self {
            tcp,
            tls,
            closed,
            abort_message,
            deadline,
        };
        while stream.tls.is_handshaking() {
            stream.pump()?;
        }
        Ok(stream)
    }

    /// Flush pending TLS records, read what is available, feed it to rustls.
    ///
    /// A socket timeout is not a failure — it is how the loop wakes up to check
    /// the deadline and the cancel flag.
    fn pump(&mut self) -> io::Result<()> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                IoErrorKind::ConnectionAborted,
                self.abort_message,
            ));
        }
        if let Some(deadline) = self.deadline {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    IoErrorKind::TimedOut,
                    "net: deadline passed",
                ));
            }
        }
        self.tls.write_tls(&mut self.tcp)?;
        match self.tls.read_tls(&mut self.tcp) {
            Ok(0) => {
                return Err(io::Error::new(
                    IoErrorKind::UnexpectedEof,
                    "TLS peer closed",
                ));
            }
            Ok(_) => {}
            Err(e) if matches!(e.kind(), IoErrorKind::WouldBlock | IoErrorKind::TimedOut) => {
                return Ok(());
            }
            Err(e) => return Err(e),
        }
        self.tls
            .process_new_packets()
            .map_err(|e| io::Error::new(IoErrorKind::InvalidData, e))?;
        Ok(())
    }
}

impl Read for TlsStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.closed.load(Ordering::Relaxed) {
                return Err(io::Error::new(
                    IoErrorKind::ConnectionAborted,
                    self.abort_message,
                ));
            }
            match self.tls.reader().read(buf) {
                Ok(n) if n > 0 => return Ok(n),
                Ok(_) => {}
                Err(e) if e.kind() == IoErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
            self.pump()?;
        }
    }
}

impl Write for TlsStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.tls.writer().write(buf)?;
        self.tls.write_tls(&mut self.tcp)?;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tls.write_tls(&mut self.tcp)?;
        self.tcp.flush()
    }
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.inner {
            Inner::Plain(stream) => read_with_deadline(stream, buf, &self.closed, self.deadline),
            Inner::Tls(stream) => stream.read(buf),
        }
    }
}

impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match &mut self.inner {
            Inner::Plain(stream) => stream.write(buf),
            Inner::Tls(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.inner {
            Inner::Plain(stream) => stream.flush(),
            Inner::Tls(stream) => stream.flush(),
        }
    }
}

/// A plain socket read that honours the deadline and the cancel flag, using the
/// same wake-up-and-retry shape as the TLS path.
fn read_with_deadline(
    stream: &mut TcpStream,
    buf: &mut [u8],
    closed: &AtomicBool,
    deadline: Option<Instant>,
) -> io::Result<usize> {
    loop {
        if closed.load(Ordering::Relaxed) {
            return Err(io::Error::new(IoErrorKind::ConnectionAborted, ERR_ABORTED));
        }
        match stream.read(buf) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == IoErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), IoErrorKind::WouldBlock | IoErrorKind::TimedOut) => {
                if let Some(deadline) = deadline {
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            IoErrorKind::TimedOut,
                            "net: deadline passed",
                        ));
                    }
                }
                continue;
            }
            Err(e) => return Err(e),
        }
    }
}
