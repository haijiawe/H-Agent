//! A tiny, allowlisting HTTP(S) proxy for a sandboxed child.
//!
//! Landlock can restrict a TCP `connect` to a port but not to a host. The proxy
//! closes that gap: the child may connect only to this listener, and every
//! CONNECT/absolute-URI request is checked against the operator's host allowlist
//! before any upstream socket is opened. TLS stays end-to-end because CONNECT is
//! relayed byte-for-byte after the check.
//!
//! The proxy can listen on TCP loopback (used by the Landlock-only fallback) or
//! on a Unix socket (used by the strict bwrap path, where the child lives in a
//! network namespace with no route to the host). In strict mode a tiny relay
//! inside the namespace turns the child's `HTTP_PROXY` TCP requests into Unix
//! socket connections, so UDP, direct DNS and same-port direct connections have
//! no route at all.
//!
//! Deliberately not a general web proxy: no authentication, no caching, no
//! rewriting beyond an absolute-form HTTP request line. It listens for one
//! sandbox at a time.

// macOS uses only the loopback TCP listener; the Unix-socket variants exist
// for Linux's strict bwrap path, so they are dead code when this file is
// compiled into the macOS backend.
#![cfg_attr(target_os = "macos", allow(dead_code))]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

const HEAD_LIMIT: usize = 16 * 1024;

pub(crate) struct AllowlistProxy {
    addr: Option<SocketAddr>,
    unix_path: Option<PathBuf>,
    stop: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl AllowlistProxy {
    pub(crate) fn start(allow: Vec<String>) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker = std::thread::Builder::new()
            .name("ae-sandbox-proxy".to_string())
            .spawn(move || accept_loop_tcp(listener, allow, worker_stop))?;
        Ok(Self {
            addr: Some(addr),
            unix_path: None,
            stop,
            worker: Mutex::new(Some(worker)),
        })
    }

    pub(crate) fn start_unix(path: PathBuf, allow: Vec<String>) -> std::io::Result<Self> {
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker = std::thread::Builder::new()
            .name("ae-sandbox-proxy-unix".to_string())
            .spawn(move || accept_loop_unix(listener, allow, worker_stop))?;
        Ok(Self {
            addr: None,
            unix_path: Some(path),
            stop,
            worker: Mutex::new(Some(worker)),
        })
    }

    /// TCP port for the SATF/Landlock path. Zero when this proxy is a Unix
    /// socket, because no child-facing TCP port exists in strict mode.
    pub(crate) fn port(&self) -> u16 {
        self.addr.map_or(0, |addr| addr.port())
    }

    pub(crate) fn tcp_url(&self) -> Option<String> {
        self.addr.map(|addr| format!("http://{addr}"))
    }

    pub(crate) fn socket_path(&self) -> Option<&Path> {
        self.unix_path.as_deref()
    }

    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the nonblocking accept loop immediately instead of waiting for
        // its next poll tick. Either listener kind wakes on a fresh connection.
        if let Some(addr) = self.addr {
            let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(200));
        } else if let Some(path) = &self.unix_path {
            let _ = UnixStream::connect(path);
        }
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(worker) = worker {
            let _ = worker.join();
        }
    }
}

impl Drop for AllowlistProxy {
    fn drop(&mut self) {
        self.stop();
        if let Some(path) = &self.unix_path {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Common surface for the two child-facing socket types. Boxed so the HTTP
/// parser and relay stay identical for TCP and Unix sockets.
trait ProxyIo: Read + Write + Send {
    fn set_timeouts(&self) -> std::io::Result<()>;
    fn duplicate(&self) -> std::io::Result<Box<dyn ProxyIo>>;
    fn shutdown_write(&self) -> std::io::Result<()>;
}

impl ProxyIo for TcpStream {
    fn set_timeouts(&self) -> std::io::Result<()> {
        self.set_read_timeout(Some(Duration::from_secs(10)))?;
        self.set_write_timeout(Some(Duration::from_secs(10)))
    }

    fn duplicate(&self) -> std::io::Result<Box<dyn ProxyIo>> {
        Ok(Box::new(self.try_clone()?))
    }

    fn shutdown_write(&self) -> std::io::Result<()> {
        self.shutdown(std::net::Shutdown::Write)
    }
}

impl ProxyIo for UnixStream {
    fn set_timeouts(&self) -> std::io::Result<()> {
        self.set_read_timeout(Some(Duration::from_secs(10)))?;
        self.set_write_timeout(Some(Duration::from_secs(10)))
    }

    fn duplicate(&self) -> std::io::Result<Box<dyn ProxyIo>> {
        Ok(Box::new(self.try_clone()?))
    }

    fn shutdown_write(&self) -> std::io::Result<()> {
        self.shutdown(std::net::Shutdown::Write)
    }
}

fn accept_loop_tcp(listener: TcpListener, allow: Vec<String>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                // BSD/macOS accepts inherit O_NONBLOCK from the listener, so
                // the accepted stream must be switched back to blocking before
                // it is handed to a proxy connection thread. Otherwise a read
                // that races ahead of the next client bytes returns WouldBlock
                // and the relay silently gives up.
                let _ = stream.set_nonblocking(false);
                let allow = allow.clone();
                let _ = std::thread::Builder::new()
                    .name("ae-sandbox-proxy-conn".to_string())
                    .spawn(move || {
                        let _ = serve(Box::new(stream), &allow);
                    });
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }
}

fn accept_loop_unix(listener: UnixListener, allow: Vec<String>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                // Same BSD inheritance rule as the TCP listener: reset the
                // accepted stream to blocking before serving it.
                let _ = stream.set_nonblocking(false);
                let allow = allow.clone();
                let _ = std::thread::Builder::new()
                    .name("ae-sandbox-proxy-unix-conn".to_string())
                    .spawn(move || {
                        let _ = serve(Box::new(stream), &allow);
                    });
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }
}

fn serve(mut client: Box<dyn ProxyIo>, allow: &[String]) -> std::io::Result<()> {
    client.set_timeouts()?;
    let request = read_head(&mut *client)?;
    let Some((head, first, method, target)) = parse_request(&request) else {
        return reject(&mut *client, "400 Bad Request");
    };
    let (host, port, rewritten) = match method.as_str() {
        "CONNECT" => {
            let (host, port) = match split_host_port(&target, 443) {
                Some(value) => value,
                None => return reject(&mut *client, "400 Bad Request"),
            };
            (host, port, None)
        }
        _ => {
            let Some((host, port, path)) = absolute_uri(&target) else {
                return reject(
                    &mut *client,
                    "501 Only an absolute-form HTTP URI is proxied",
                );
            };
            let first = format!(
                "{method} {path} {}\r\n",
                first.rsplit_once(' ').map_or("", |(_, v)| v)
            );
            let mut rewritten = Vec::with_capacity(head.len());
            rewritten.extend_from_slice(first.as_bytes());
            // Every header line after the request line stays byte-for-byte.
            for line in head.split_inclusive(|byte| *byte == b'\n').skip(1) {
                rewritten.extend_from_slice(line);
            }
            (host, port, Some(rewritten))
        }
    };
    if !allowed(&host, allow) {
        return reject(&mut *client, "403 Host not in sandbox allowlist");
    }
    let upstream = match connect(&host, port) {
        Ok(stream) => stream,
        Err(_) => return reject(&mut *client, "502 Upstream connect failed"),
    };
    if method == "CONNECT" {
        client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
    } else if let Some(rewritten) = rewritten {
        let mut upstream = upstream;
        upstream.set_read_timeout(Some(Duration::from_secs(10)))?;
        upstream.write_all(&rewritten)?;
        return relay(client, upstream);
    }
    relay(client, upstream)
}

fn read_head(client: &mut dyn Read) -> std::io::Result<Vec<u8>> {
    let mut buffer = Vec::with_capacity(4096);
    let mut chunk = [0u8; 1024];
    while buffer.len() < HEAD_LIMIT {
        let read = client.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    if buffer.len() > HEAD_LIMIT {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "proxy request headers exceed the limit",
        ));
    }
    Ok(buffer)
}

fn parse_request(request: &[u8]) -> Option<(&[u8], String, String, String)> {
    let head_end = request
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
        .unwrap_or(request.len());
    let head = &request[..head_end];
    let first_line = head.split(|byte| *byte == b'\r').next()?;
    let first = std::str::from_utf8(first_line).ok()?;
    let mut parts = first.split(' ');
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let version = parts.next()?.to_string();
    if method.is_empty() || target.is_empty() || version.is_empty() {
        return None;
    }
    Some((head, format!("{method} {target} {version}"), method, target))
}

fn split_host_port(target: &str, default_port: u16) -> Option<(String, u16)> {
    let (host, port) = match target.rsplit_once(':') {
        Some((host, port)) if !host.ends_with(']') || host.starts_with('[') => {
            (host, port.parse().ok()?)
        }
        _ => (target, default_port),
    };
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    Some((host, port))
}

fn absolute_uri(target: &str) -> Option<(String, u16, String)> {
    let rest = target
        .strip_prefix("http://")
        .or_else(|| target.strip_prefix("https://"))?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, "/".to_string()),
    };
    let (host, port) = split_host_port(
        authority,
        if target.starts_with("https://") {
            443
        } else {
            80
        },
    )?;
    Some((host, port, path))
}

fn allowed(host: &str, allow: &[String]) -> bool {
    allow.iter().any(|pattern| {
        let pattern = pattern.trim().to_ascii_lowercase();
        if let Some(suffix) = pattern.strip_prefix("*.") {
            host.ends_with(&format!(".{suffix}"))
        } else {
            host == pattern
        }
    })
}

fn connect(host: &str, port: u16) -> std::io::Result<TcpStream> {
    let addrs = (host, port).to_socket_addrs()?;
    let mut last = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(5)) {
            Ok(stream) => {
                stream.set_read_timeout(Some(Duration::from_secs(10)))?;
                stream.set_write_timeout(Some(Duration::from_secs(10)))?;
                return Ok(stream);
            }
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no address")))
}

fn relay(mut client: Box<dyn ProxyIo>, mut upstream: TcpStream) -> std::io::Result<()> {
    let mut client_reader = client.duplicate()?;
    let mut upstream_writer = upstream.try_clone()?;
    let forward = std::thread::spawn(move || {
        let _ = std::io::copy(&mut client_reader, &mut upstream_writer);
    });
    let _ = std::io::copy(&mut upstream, &mut *client);
    // Half-close the client write side so an HTTP client reading to EOF can
    // finish even while the other direction is still waiting for client bytes.
    let _ = client.shutdown_write();
    let _ = forward.join();
    Ok(())
}

fn reject(client: &mut dyn Write, reason: &str) -> std::io::Result<()> {
    client.write_all(
        format!("HTTP/1.1 {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_response_head(reader: &mut impl Read) -> String {
        // Read byte-by-byte until the blank line so tunneled bytes that arrive
        // in the same TCP segment (common on macOS) stay in the stream for the
        // caller's read_exact instead of being swallowed by a wide read.
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            reader
                .read_exact(&mut byte)
                .expect("read the proxy response head");
            head.push(byte[0]);
        }
        String::from_utf8_lossy(&head).into_owned()
    }

    #[test]
    fn exact_and_wildcard_hosts_match_but_suffix_tricks_do_not() {
        let allow = vec!["api.example.com".to_string(), "*.trusted.test".to_string()];
        assert!(allowed("api.example.com", &allow));
        assert!(allowed("a.trusted.test", &allow));
        assert!(!allowed("trusted.test", &allow));
        assert!(!allowed("evilapi.example.com", &allow));
        assert!(!allowed("api.example.com.evil.test", &allow));
    }

    #[test]
    fn connect_targets_and_absolute_uris_parse_with_default_ports() {
        assert_eq!(
            split_host_port("api.example.com:8443", 443),
            Some(("api.example.com".to_string(), 8443))
        );
        assert_eq!(
            split_host_port("api.example.com", 443),
            Some(("api.example.com".to_string(), 443))
        );
        assert_eq!(
            absolute_uri("http://api.example.com/a?b=1"),
            Some(("api.example.com".to_string(), 80, "/a?b=1".to_string()))
        );
        assert_eq!(
            absolute_uri("https://api.example.com"),
            Some(("api.example.com".to_string(), 443, "/".to_string()))
        );
        assert!(absolute_uri("ftp://api.example.com").is_none());
    }

    #[test]
    fn an_allowed_connect_relays_and_a_denied_one_gets_403() {
        let upstream = TcpListener::bind("127.0.0.1:0").expect("bind upstream");
        let upstream_addr = upstream.local_addr().expect("upstream address");
        let upstream_worker = std::thread::spawn(move || {
            let (mut stream, _) = upstream.accept().expect("accept upstream");
            let mut request = [0u8; 4];
            stream
                .read_exact(&mut request)
                .expect("read the tunneled request");
            assert_eq!(&request, b"ping");
            stream.write_all(b"pong").expect("write the tunneled reply");
        });
        let proxy = AllowlistProxy::start(vec!["localhost".to_string()]).expect("start proxy");
        let mut client = TcpStream::connect(("127.0.0.1", proxy.port())).expect("connect proxy");
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        client
            .write_all(
                format!(
                    "CONNECT localhost:{} HTTP/1.1\r\nHost: localhost\r\n\r\n",
                    upstream_addr.port()
                )
                .as_bytes(),
            )
            .expect("send CONNECT");
        let reply = read_response_head(&mut client);
        assert!(
            reply.starts_with("HTTP/1.1 200"),
            "the allowed CONNECT must be established: {reply}"
        );
        client.write_all(b"ping").expect("send tunneled bytes");
        let mut answer = [0u8; 4];
        client.read_exact(&mut answer).expect("read tunneled bytes");
        assert_eq!(&answer, b"pong");
        upstream_worker.join().expect("join upstream");

        let mut denied = TcpStream::connect(("127.0.0.1", proxy.port())).expect("connect proxy");
        denied
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        denied
            .write_all(
                b"CONNECT blocked.example.com:80 HTTP/1.1\r\nHost: blocked.example.com\r\n\r\n",
            )
            .expect("send a denied CONNECT");
        let reply = read_response_head(&mut denied);
        assert!(
            reply.starts_with("HTTP/1.1 403"),
            "a host outside the allowlist must be rejected: {reply}"
        );
    }

    #[test]
    fn a_unix_socket_proxies_the_same_request() {
        let upstream = TcpListener::bind("127.0.0.1:0").expect("bind upstream");
        let upstream_addr = upstream.local_addr().expect("upstream address");
        let upstream_worker = std::thread::spawn(move || {
            let (mut stream, _) = upstream.accept().expect("accept upstream");
            let mut request = [0u8; 4];
            stream
                .read_exact(&mut request)
                .expect("read the tunneled request");
            assert_eq!(&request, b"ping");
            stream.write_all(b"pong").expect("write the tunneled reply");
        });
        let path =
            std::env::temp_dir().join(format!("agent-proxy-test-{}.sock", std::process::id()));
        let _proxy = AllowlistProxy::start_unix(path.clone(), vec!["localhost".to_string()])
            .expect("start unix proxy");
        let mut client = UnixStream::connect(&path).expect("connect unix proxy");
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        client
            .write_all(
                format!(
                    "CONNECT localhost:{} HTTP/1.1\r\nHost: localhost\r\n\r\n",
                    upstream_addr.port()
                )
                .as_bytes(),
            )
            .expect("send CONNECT");
        let reply = read_response_head(&mut client);
        assert!(
            reply.starts_with("HTTP/1.1 200"),
            "the allowed CONNECT over the unix socket must be established: {reply}"
        );
        client.write_all(b"ping").expect("send tunneled bytes");
        let mut answer = [0u8; 4];
        client.read_exact(&mut answer).expect("read tunneled bytes");
        assert_eq!(&answer, b"pong");
        upstream_worker.join().expect("join upstream");
    }
}
