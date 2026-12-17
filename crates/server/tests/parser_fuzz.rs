//! Malformed HTTP must be rejected, not fatal.
//!
//! The hand-written HTTP/1.1 reader in `server.rs` is on the network edge: a
//! client can send anything, and a panic there takes down every session in the
//! process. The protocol shape gate (`scripts/checks/check-protocol.cjs`) pins names
//! and fields; this test pins the other half — that a garbage request is an
//! error response or a closed connection, never a dead listener.
//!
//! Deterministic bytes on purpose: a failing seed is reproducible, and this
//! needs no fuzzing dependency.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use common::Fixture;
use serde_json::Value;

mod common;

fn health(fixture: &Fixture) -> Value {
    let (status, body) = fixture.call("GET", "/api/capabilities", None);
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).expect("capabilities json")
}

#[test]
fn malformed_http_requests_do_not_take_the_server_down() {
    let fixture = Fixture::start("agent-parser-fuzz", "http", "parser-fuzz-test");
    health(&fixture);

    let mut state = 0x5eed_1234_abcd_0001u64;
    for _ in 0..64 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let len = (state as usize) % 512;
        let mut bytes = Vec::with_capacity(len);
        for _ in 0..len {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            // A mix that reaches the request line, header and body parsers:
            // CR/LF, NUL, spaces and printable ASCII.
            bytes.push(match (state >> 32) % 8 {
                0 => b'\r',
                1 => b'\n',
                2 => 0,
                3 => b' ',
                4 => b':',
                5 => b'/',
                _ => b'a' + ((state >> 40) % 26) as u8,
            });
        }

        let mut stream = match TcpStream::connect(&fixture.addr) {
            Ok(stream) => stream,
            Err(_) => continue,
        };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
        let _ = stream.write_all(&bytes);
        let _ = stream.flush();
        // The answer, if any, is irrelevant: closing without one is a valid
        // rejection. Draining keeps the next connect from queueing behind it.
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response);
    }

    health(&fixture);
}
