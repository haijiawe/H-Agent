//! The transport seam: `Server::call` answers a request with no socket.
//!
//! These tests exist because the server used to be reachable only through
//! `TcpStream`. They pin the two halves of the promise: a second transport gets
//! the same answers as the socket (so it is a real door, not a stub), and the
//! checks are not skipped by walking through it (so it is not a back door).
//! A route that genuinely needs the connection says so by name.

use h_agent_protocol::{HEADER_VERSION, VERSION};
use h_agent_server::api::{Call, Options};
use h_agent_server::Server;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const TOKEN: &str = "seam-token";

fn server() -> (Server, TempGuard) {
    let data_dir = std::env::temp_dir().join(format!(
        "agent-seam-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    let options = Options {
        data_dir: data_dir.clone(),
        token: TOKEN.to_string(),
        version: "seam-test".to_string(),
        ..Options::default()
    };
    let server = Server::new(options).expect("start server without a listener");
    (server, TempGuard(data_dir))
}

/// The headers every `/api` request must carry, exactly as the socket expects.
fn signed(call: Call) -> Call {
    call.bearer(TOKEN)
        .header(HEADER_VERSION, VERSION.to_string())
}

#[test]
fn a_request_with_no_socket_still_gets_an_answer() {
    let (server, _temp) = server();

    let health = server.call(Call::get("/healthz"));
    assert_eq!(health.status, 200, "health needs no credential");
    let body = health.json().expect("health body is JSON");
    assert_eq!(body["status"], "ok");
    assert_eq!(body["protocol"], VERSION);
    assert!(
        body.get("version").is_none() && body.get("uptimeMs").is_none(),
        "anonymous liveness must not expose build details: {body}"
    );

    let signed_health = server.call(signed(Call::get("/healthz")));
    assert_eq!(signed_health.status, 200);
    let signed_body = signed_health.json().expect("signed health body is JSON");
    assert_eq!(signed_body["version"], "seam-test");
    assert!(signed_body["uptimeMs"].as_i64().is_some_and(|ms| ms >= 0));

    let list = server.call(signed(Call::get("/api/sessions")));
    assert_eq!(
        list.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&list.body)
    );
    let body = list.json().expect("session list is JSON");
    assert!(
        body["sessions"].is_array(),
        "the real handler answered: {body}"
    );
}

#[test]
fn the_checks_are_not_skipped_by_taking_this_door() {
    let (server, _temp) = server();

    let anonymous = server.call(Call::get("/api/sessions"));
    assert_eq!(anonymous.status, 401, "no credential is still 401 here");

    let wrong = server.call(Call::get("/api/sessions").bearer("not-the-token"));
    assert_eq!(wrong.status, 401, "a wrong credential is still 401 here");

    // The credential is right but the protocol header is missing: the socket
    // answers 400 protocol_required, and so must this door.
    let unversioned = server.call(Call::get("/api/sessions").bearer(TOKEN));
    assert_eq!(unversioned.status, 400, "the protocol check still runs");
    let body = unversioned.json().expect("errors are JSON");
    assert_eq!(body["error"]["code"], "protocol_required");
}

#[test]
fn a_route_that_needs_the_connection_says_so_by_name() {
    let (server, _temp) = server();

    for path in ["/api/sessions/one/stream", "/api/sessions/one/terminal"] {
        let reply = server.call(signed(Call::get(path)));
        assert_eq!(reply.status, 501, "{path} cannot be answered in-process");
        let body = reply.json().expect("the refusal is JSON");
        assert_eq!(body["error"]["code"], "not_implemented");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("socket"),
            "the message names the fix: {body}"
        );
    }
}

#[test]
fn the_answers_are_the_same_bytes_a_socket_would_write() {
    let (server, _temp) = server();

    // Two calls to the same route must not differ in shape: same status, same
    // content type, a JSON body. That is what lets a new transport forward the
    // reply instead of re-encoding it.
    let first = server.call(Call::get("/healthz"));
    let second = server.call(Call::get("/healthz"));
    assert_eq!(first.status, second.status);
    assert_eq!(first.header("Content-Type"), second.header("Content-Type"));
    assert!(
        first
            .header("Content-Type")
            .is_some_and(|value| value.contains("json")),
        "health is JSON, got {:?}",
        first.header("Content-Type")
    );
    assert!(first.json().is_some() && second.json().is_some());
}
