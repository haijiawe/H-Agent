//! Malformed WebSocket frames must close the socket, not the listener.
//!
//! `read_client_frame` in `server.rs` is the second hand-written parser on the
//! network edge. Deterministic bytes keep a failing seed reproducible without a
//! fuzzing dependency, matching `parser_fuzz.rs` for HTTP.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use common::Fixture;
use haijiawe_server::WS_SUBPROTOCOL;

mod common;

fn upgrade(fixture: &Fixture, session: &str) -> TcpStream {
    let mut stream = TcpStream::connect(&fixture.addr).expect("connect ws");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    let request = format!(
        "GET /api/sessions/{session}/stream HTTP/1.1\r\n\
         Host: {}\r\n\
         Upgrade: websocket\r\n\
         Connection: keep-alive, Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Protocol: {WS_SUBPROTOCOL}\r\n\
         Origin: http://{}\r\n\
         Cookie: haijiawe_token={}\r\n\r\n",
        fixture.addr, fixture.addr, fixture.token
    );
    stream.write_all(request.as_bytes()).expect("send upgrade");
    let mut response = Vec::new();
    let mut byte = [0u8; 1];
    while !response.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).expect("handshake byte");
        response.push(byte[0]);
    }
    let head = String::from_utf8(response).expect("handshake utf8");
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    // A malformed frame may leave the parser waiting for bytes that will never
    // arrive; the test must not wait the handshake timeout for every case.
    stream
        .set_read_timeout(Some(Duration::from_millis(100)))
        .expect("frame timeout");
    stream
}

fn health(fixture: &Fixture) {
    let (status, body) = fixture.call("GET", "/api/capabilities", None);
    assert_eq!(status, 200, "{body}");
}

fn masked_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mask = [0x37, 0xfa, 0x21, 0x3d];
    let mut frame = vec![0x80 | opcode];
    if payload.len() < 126 {
        frame.push(0x80 | payload.len() as u8);
    } else {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    frame.extend_from_slice(&mask);
    for (index, byte) in payload.iter().enumerate() {
        frame.push(byte ^ mask[index & 3]);
    }
    frame
}

#[test]
fn malformed_websocket_frames_do_not_take_the_server_down() {
    let fixture = Fixture::start("haijiawe-ws-fuzz", "ws", "ws-fuzz-test");
    let session = fixture.create();
    health(&fixture);

    let mut state = 0x5eed_1234_abcd_0002u64;
    for case in 0..48 {
        let mut stream = upgrade(&fixture, &session);
        let frame = match case % 8 {
            // Unmasked client frames are a protocol error.
            0 => vec![0x81, 0x01, b'a'],
            // Fragmented control frames are unsupported.
            1 => vec![0x09, 0x80, 0, 0, 0, 0],
            // Reserved opcode.
            2 => masked_frame(0x3, &[0x00]),
            // A control frame longer than 125 bytes.
            3 => masked_frame(0x9, &[b'x'; 126]),
            // A length that claims more than the client cap.
            4 => {
                let mut frame = vec![0x81, 0x80 | 127];
                frame.extend_from_slice(&(1u64 << 40).to_be_bytes());
                frame.extend_from_slice(&[0x37, 0xfa, 0x21, 0x3d]);
                frame
            }
            // Random bytes, including no header at all in some cases.
            _ => {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let len = (state as usize) % 24;
                let mut bytes = Vec::with_capacity(len);
                for _ in 0..len {
                    state = state
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    bytes.push((state >> 32) as u8);
                }
                bytes
            }
        };
        let _ = stream.write_all(&frame);
        let _ = stream.flush();
        // The answer, if any, is irrelevant; closing is a valid rejection.
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response);
    }

    health(&fixture);
}
