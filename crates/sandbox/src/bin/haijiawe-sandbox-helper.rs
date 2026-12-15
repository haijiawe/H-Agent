//! Test child for the sandbox integration tests.
//!
//! The test binary is deliberately a separate executable: a test that needs a
//! grandchild has to start one, and `timeout.exe`/`tasklist.exe` are exactly the
//! host tools the sandbox may refuse. Every mode here is a deterministic,
//! self-contained process that writes a file when it reaches a point.

// Grandchildren are intentionally not waited on: they must stay alive so the
// test can prove that closing or aborting the job object is what kills them.
// Reaping them here would make the containment test pass for the wrong reason.
#![allow(clippy::zombie_processes)]

use std::process::Command;
use std::time::Duration;

fn main() {
    // Be the sandbox wrapper when h asks this process to be one: the Windows
    // enforcer re-execs itself with a spec in the environment, and whatever binary
    // hosts that must answer here before it parses its own arguments.
    haijiawe_sandbox::maybe_exec_helper();
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        std::process::exit(2);
    }
    match args[1].as_str() {
        "emit" => {
            let marker = &args[2];
            let _ = std::fs::write(marker, std::process::id().to_string());
            sleep_forever();
        }
        "spawn" => {
            let marker = &args[2];
            let grandchild_marker = &args[3];
            let child = Command::new(std::env::current_exe().expect("current exe"))
                .args(["grandchild", grandchild_marker])
                .spawn()
                .expect("spawn grandchild");
            let pid = child.id().to_string();
            let _ = std::fs::write(marker, &pid);
            let _ = std::fs::write(format!("{marker}.grandchild"), &pid);
            sleep_forever();
        }
        "grandchild" => {
            std::thread::sleep(Duration::from_millis(2000));
            let _ = std::fs::write(&args[2], b"alive");
            sleep_forever();
        }
        "spawn-many" => {
            let count: usize = args[2].parse().expect("count");
            let marker = &args[3];
            let mut spawned = 0usize;
            for _ in 0..count {
                if Command::new(std::env::current_exe().expect("current exe"))
                    .args(["sleep", "60000"])
                    .spawn()
                    .is_ok()
                {
                    spawned += 1;
                }
            }
            let _ = std::fs::write(marker, spawned.to_string());
            sleep_forever();
        }
        "allocate" => {
            let megabytes: usize = args[2].parse().expect("megabytes");
            let bytes = megabytes * 1024 * 1024;
            let data = vec![0u8; bytes];
            // Touch one byte per page so the commit charge is real, not just a
            // reservation that a lazy allocator could hand out for free.
            let mut checksum = 0u64;
            for chunk in data.chunks(4096) {
                checksum = checksum.wrapping_add(chunk[0] as u64);
            }
            println!("{checksum}");
        }
        "sleep" => {
            let milliseconds: u64 = args[2].parse().expect("milliseconds");
            std::thread::sleep(Duration::from_millis(milliseconds));
        }
        "write" => {
            // The file-backed half of containment: this exits instead of sleeping,
            // so a test can ask "did the write succeed" from the exit status alone.
            let path = &args[2];
            if let Err(error) = std::fs::write(path, b"written") {
                eprintln!("write {path}: {error}");
                std::process::exit(3);
            }
        }
        "temp" => {
            // Report where TMP/TEMP actually point and whether that directory is
            // writable. The sandbox rewrites both variables to its private scratch
            // root before spawning the child.
            let directory = std::env::temp_dir();
            let path = directory.join("temp-marker.txt");
            let outcome = match std::fs::write(&path, b"temp-ok") {
                Ok(()) => format!("wrote: {}", path.display()),
                Err(error) => format!("denied: {}: {error}", path.display()),
            };
            let _ = std::fs::write(&args[2], outcome);
        }
        "connect" => {
            // Network containment is only observable from inside: the test listens
            // on loopback, and this child reports whether the connect was allowed.
            let address = &args[2];
            let marker = &args[3];
            let outcome: String = match std::net::TcpStream::connect_timeout(
                &address.parse().expect("socket address"),
                Duration::from_secs(3),
            ) {
                Ok(_) => "connected".to_string(),
                Err(error) => format!("refused: {}", error.kind()),
            };
            let _ = std::fs::write(marker, outcome);
        }
        "proxy" => {
            // Ask the sandbox's relay for an absolute-form HTTP URI. The proxy
            // checks the host allowlist and connects upstream from the host
            // namespace, which is the only way out of the empty net namespace.
            let target = &args[2];
            let marker = &args[3];
            let outcome = match proxy_request(target) {
                Ok(status) => status,
                Err(error) => format!("proxy error: {error}"),
            };
            let _ = std::fs::write(marker, outcome);
        }
        "udp" => {
            // UDP has no proxy equivalent. In strict mode the child net namespace
            // has no route to the host, so a datagram to the host's loopback port
            // must time out rather than reach the listener outside.
            let address = &args[2];
            let marker = &args[3];
            let outcome = match std::net::UdpSocket::bind("127.0.0.1:0") {
                Ok(socket) => {
                    let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
                    match socket.send_to(b"ping", address) {
                        Ok(_) => match socket.recv_from(&mut [0u8; 8]) {
                            Ok(_) => "connected".to_string(),
                            Err(error) => format!("refused: {}", error.kind()),
                        },
                        Err(error) => format!("refused: {}", error.kind()),
                    }
                }
                Err(error) => format!("refused: {}", error.kind()),
            };
            let _ = std::fs::write(marker, outcome);
        }
        "read" => {
            // Read containment is only observable from inside: the test grants one
            // path and withholds another, and this child reports which one it could
            // open.
            let target = &args[2];
            let marker = &args[3];
            let outcome = match std::fs::read_to_string(target) {
                Ok(text) => format!("read: {}", text.trim()),
                Err(error) => format!("denied: {}", error.kind()),
            };
            let _ = std::fs::write(marker, outcome);
        }
        other => {
            eprintln!("unknown helper mode {other:?}");
            std::process::exit(2);
        }
    }
}

fn proxy_request(target: &str) -> Result<String, String> {
    use std::io::{Read, Write};
    let proxy = std::env::var("HTTP_PROXY").map_err(|error| format!("HTTP_PROXY: {error}"))?;
    let address = proxy
        .strip_prefix("http://")
        .ok_or_else(|| format!("unexpected proxy URL {proxy:?}"))?;
    let mut stream = std::net::TcpStream::connect_timeout(
        &address
            .parse()
            .map_err(|error| format!("proxy address: {error}"))?,
        Duration::from_secs(5),
    )
    .map_err(|error| format!("connect proxy: {error}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|error| format!("read timeout: {error}"))?;
    let request = format!("GET {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("write request: {error}"))?;
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .map_err(|error| format!("read response: {error}"))?;
    let first = response.split(|byte| *byte == b'\r').next().unwrap_or(&[]);
    Ok(String::from_utf8_lossy(first).into_owned())
}

fn sleep_forever() -> ! {
    std::thread::sleep(Duration::from_secs(120));
    std::process::exit(0)
}
