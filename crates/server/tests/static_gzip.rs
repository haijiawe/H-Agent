//! gzip negotiation for the embedded UI bundle.
//!
//! These cases pin the three things that make compression safe rather than merely
//! smaller: it only happens when the client asked for it, the bytes decode back to
//! what was on disk, and a cache is told the answer varies by `Accept-Encoding`.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use haijiawe_server::api::{Options, StaticSource};
use haijiawe_server::Server;

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Fixture {
    addr: String,
    token: String,
    _temp: TempGuard,
}

impl Fixture {
    fn start(label: &str) -> Self {
        Self::start_with(label, StaticSource::Embedded)
    }

    fn start_with(label: &str, static_source: StaticSource) -> Self {
        let data_dir = std::env::temp_dir().join(format!(
            "haijiawe-static-gzip-{}-{}-{}",
            label,
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&data_dir);
        fs::create_dir_all(&data_dir).expect("data dir");
        let options = Options {
            addr: "127.0.0.1:0".to_string(),
            data_dir: data_dir.clone(),
            version: "static-gzip-test".to_string(),
            static_source,
            ..Options::default()
        };
        let server = Server::new(options).expect("start server");
        let worker = server.clone();
        thread::spawn(move || {
            let _ = worker.listen_and_serve();
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let addr = loop {
            if let Some(addr) = server.addr() {
                break addr;
            }
            assert!(Instant::now() < deadline, "server did not bind");
            thread::sleep(Duration::from_millis(2));
        };
        Self {
            addr,
            token: server.token().to_string(),
            _temp: TempGuard(data_dir),
        }
    }

    /// One request, returning the raw response bytes plus the decoded header block.
    fn get(&self, path: &str, extra: &[(&str, &str)]) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let mut request = format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
            self.addr
        );
        for (name, value) in extra {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        let mut stream = TcpStream::connect(&self.addr).expect("connect");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        stream.write_all(request.as_bytes()).expect("write");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("read");
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("header terminator");
        let head = String::from_utf8(raw[..split].to_vec()).expect("utf8 head");
        let mut lines = head.split("\r\n");
        let status: u16 = lines
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .expect("status");
        let headers: Vec<(String, String)> = lines
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                Some((name.trim().to_string(), value.trim().to_string()))
            })
            .collect();
        (status, headers, raw[split + 4..].to_vec())
    }

    fn token_header(&self) -> (&'static str, String) {
        ("Authorization", format!("Bearer {}", self.token))
    }
}

fn header_of<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn gunzip(bytes: &[u8]) -> Vec<u8> {
    let mut decoder = flate2::read::GzDecoder::new(bytes);
    let mut out = Vec::new();
    decoder.read_to_end(&mut out).expect("decode gzip");
    out
}

#[test]
fn a_client_that_asks_for_gzip_gets_compressible_bytes_back() {
    let fixture = Fixture::start("gzip");
    let (auth_name, auth_value) = fixture.token_header();
    let (status, headers, body) = fixture.get(
        "/",
        &[
            (auth_name, auth_value.as_str()),
            ("Accept-Encoding", "gzip, deflate, br"),
        ],
    );
    assert_eq!(status, 200);
    // The embedded placeholder shell is small, so compression may be skipped:
    // what must never happen is a gzip header on bytes that are not gzip.
    let encoding = header_of(&headers, "Content-Encoding");
    if encoding == Some("gzip") {
        let decoded = gunzip(&body);
        assert!(!decoded.is_empty(), "decoded body must not be empty");
        assert_eq!(
            &decoded[..15],
            b"<!doctype html>",
            "gzip must decode to the shell"
        );
    } else {
        assert!(
            body.starts_with(b"<!doctype html>"),
            "without Content-Encoding the body must be the plain shell"
        );
    }
}

#[test]
fn a_client_that_does_not_ask_gets_plain_bytes() {
    let fixture = Fixture::start("plain");
    let (auth_name, auth_value) = fixture.token_header();
    let (status, headers, body) = fixture.get("/", &[(auth_name, auth_value.as_str())]);
    assert_eq!(status, 200);
    assert_eq!(header_of(&headers, "Content-Encoding"), None);
    assert!(body.starts_with(b"<!doctype html>"));
}

#[test]
fn q_zero_is_a_refusal_not_a_request() {
    let fixture = Fixture::start("qzero");
    let (auth_name, auth_value) = fixture.token_header();
    let (status, headers, body) = fixture.get(
        "/",
        &[
            (auth_name, auth_value.as_str()),
            ("Accept-Encoding", "gzip;q=0"),
        ],
    );
    assert_eq!(status, 200);
    assert_eq!(
        header_of(&headers, "Content-Encoding"),
        None,
        "q=0 is an explicit refusal; compressing anyway makes the body unreadable"
    );
    assert!(body.starts_with(b"<!doctype html>"));
}

#[test]
fn a_windows_drive_relative_static_path_falls_back_to_the_shell() {
    let base = std::env::temp_dir().join(format!(
        "haijiawe-static-dir-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    let site = base.join("site");
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&site).expect("site");
    fs::write(
        site.join("index.html"),
        "<!doctype html><title>shell</title>",
    )
    .expect("index");
    fs::write(base.join("secret.txt"), "TOP SECRET").expect("secret");

    let fixture = Fixture::start_with("drive-relative", StaticSource::Dir(site));
    // No Authorization on purpose: static assets are public, and the attack was
    // that this path reached a file outside the asset root *without* a token.
    let (status, _, body) = fixture.get("/C:../secret.txt", &[]);
    assert_eq!(status, 200);
    assert!(
        !body
            .windows(b"TOP SECRET".len())
            .any(|w| w == b"TOP SECRET"),
        "a drive-relative segment must not read beside the asset root"
    );
    assert!(
        body.windows(b"<!doctype html>".len())
            .any(|w| w == b"<!doctype html>"),
        "a refused asset path falls back to the SPA shell"
    );
    let _ = fs::remove_dir_all(base);
}

#[test]
fn every_static_answer_says_it_varies_by_encoding() {
    // A cache that saw only one variant would hand gzip to a client that cannot
    // read it, and the bug would look like a corrupt download.
    let fixture = Fixture::start("vary");
    let (auth_name, auth_value) = fixture.token_header();
    for extra in [
        vec![(auth_name, auth_value.as_str())],
        vec![
            (auth_name, auth_value.as_str()),
            ("Accept-Encoding", "gzip"),
        ],
    ] {
        let (status, headers, _) = fixture.get("/", &extra);
        assert_eq!(status, 200);
        assert_eq!(header_of(&headers, "Vary"), Some("Accept-Encoding"));
    }
}
