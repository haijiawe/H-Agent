use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::thread;

static SCRATCH: AtomicU64 = AtomicU64::new(0);

fn scratch_target(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "h-agent-update-{}-{tag}-{}",
        std::process::id(),
        SCRATCH.fetch_add(1, AtomicOrdering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir.join("h-agent.exe")
}

fn serve_sequence(listener: TcpListener, bodies: Vec<Vec<u8>>) -> thread::JoinHandle<Vec<String>> {
    thread::spawn(move || {
        let mut requests = Vec::new();
        for body in bodies {
            let (mut stream, _) = listener.accept().expect("accept");
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut request = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        request.extend_from_slice(&chunk[..read]);
                        if request.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                }
            }
            requests.push(String::from_utf8_lossy(&request).to_string());
            let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        }
        requests
    })
}

fn serve(status: u16, body: &str) -> (String, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let port = listener.local_addr().expect("addr").port();
    let body = body.to_string();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut request = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    request.extend_from_slice(&chunk[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
            }
        }
        let reason = if status == 200 { "OK" } else { "Error" };
        let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        String::from_utf8_lossy(&request).to_string()
    });
    (format!("http://127.0.0.1:{port}/releases/latest"), handle)
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let first = chunk[0] as u32;
        let second = chunk.get(1).copied().unwrap_or(0) as u32;
        let third = chunk.get(2).copied().unwrap_or(0) as u32;
        let combined = (first << 16) | (second << 8) | third;
        out.push(ALPHABET[((combined >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((combined >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[((combined >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(combined & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn ed25519_keypair() -> (String, Vec<u8>) {
    use ring::signature::KeyPair;
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).expect("keypair");
    let pair = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("pkcs8 key");
    (
        hex_encode(pair.public_key().as_ref()),
        pkcs8.as_ref().to_vec(),
    )
}

fn ed25519_sign(pkcs8: &[u8], message: &[u8]) -> Vec<u8> {
    let pair = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8).expect("pkcs8 key");
    pair.sign(message).as_ref().to_vec()
}

fn ed25519_key_and_signature(message: &[u8]) -> (String, Vec<u8>) {
    let (public_key, pkcs8) = ed25519_keypair();
    let signature = ed25519_sign(&pkcs8, message);
    (public_key, signature)
}

fn host_member() -> &'static str {
    if cfg!(windows) {
        "h-agent.exe"
    } else {
        "h-agent"
    }
}

fn zip_with_member(path: &str, data: &[u8]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        if path != "release/README.md" {
            writer
                .start_file("release/README.md", options)
                .expect("start readme");
            writer.write_all(b"docs").expect("write readme");
        }
        writer.start_file(path, options).expect("start binary");
        writer.write_all(data).expect("write binary");
        writer.finish().expect("finish zip");
    }
    cursor.into_inner()
}

fn tar_gz_with_members(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar = Vec::new();
    for (name, data) in entries {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        let size = format!("{:011o}\0", data.len());
        header[124..136].copy_from_slice(size.as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        header[148..156].copy_from_slice(b"        ");
        let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
        let checksum = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(checksum.as_bytes());
        tar.extend_from_slice(&header);
        tar.extend_from_slice(data);
        let padding = (512 - (data.len() % 512)) % 512;
        tar.extend(std::iter::repeat_n(0u8, padding));
    }
    tar.extend(std::iter::repeat_n(0u8, 1024));
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&tar).expect("gzip tar");
    encoder.finish().expect("finish gzip")
}

#[test]
fn parses_release_versions_and_rejects_garbage() {
    assert_eq!(
        Version::parse("v1.2.3"),
        Some(Version {
            major: 1,
            minor: 2,
            patch: 3,
            prerelease: None
        })
    );
    assert_eq!(
        Version::parse("1.2.3-rc.1+build.5").map(|version| version.display()),
        Some("1.2.3-rc.1".to_string())
    );
    for bad in [
        "", "1.2", "1.2.3.4", "v", "1.x.3", "1.2.3-", "1.2.3 rc", "latest",
    ] {
        assert!(Version::parse(bad).is_none(), "should reject {bad:?}");
    }
}

#[test]
fn orders_versions_including_prereleases() {
    let parse = |raw: &str| Version::parse(raw).expect("version");
    assert_eq!(parse("1.0.0").compare(&parse("1.0.0")), Ordering::Equal);
    assert_eq!(parse("1.0.0").compare(&parse("1.0.1")), Ordering::Less);
    assert_eq!(parse("1.2.0").compare(&parse("1.1.9")), Ordering::Greater);
    assert_eq!(parse("2.0.0").compare(&parse("1.99.99")), Ordering::Greater);
    assert_eq!(parse("1.0.0-rc.1").compare(&parse("1.0.0")), Ordering::Less);
    assert_eq!(
        parse("1.0.0-rc.2").compare(&parse("1.0.0-rc.1")),
        Ordering::Greater
    );
    assert_eq!(
        parse("1.0.0-beta").compare(&parse("1.0.0-alpha")),
        Ordering::Greater
    );
    assert_eq!(
        parse("1.0.0-1").compare(&parse("1.0.0-alpha")),
        Ordering::Less
    );
    assert_eq!(
        parse("1.0.0-alpha").compare(&parse("1.0.0-alpha.1")),
        Ordering::Less
    );
}

#[test]
fn classifies_versions_relative_to_running_binary() {
    let current = Version::parse("1.2.3").expect("current");
    assert_eq!(
        Status::from_versions(&current, &Version::parse("1.2.3").expect("latest")),
        Status::UpToDate
    );
    assert_eq!(
        Status::from_versions(&current, &Version::parse("1.2.4").expect("latest")),
        Status::UpdateAvailable
    );
    assert_eq!(
        Status::from_versions(&current, &Version::parse("1.2.2").expect("latest")),
        Status::Ahead
    );
}

#[test]
fn resolves_endpoint_precedence() {
    assert_eq!(resolve_endpoint(None, None), DEFAULT_URL);
    assert_eq!(resolve_endpoint(None, Some("  ")), DEFAULT_URL);
    assert_eq!(
        resolve_endpoint(None, Some("https://mirror.example/release")),
        "https://mirror.example/release"
    );
    assert_eq!(
        resolve_endpoint(
            Some("https://flag.example/release"),
            Some("https://mirror.example/release")
        ),
        "https://flag.example/release"
    );
}

#[test]
fn proxy_flag_is_parsed_and_invalid_proxy_rejected() {
    let mut out = Vec::new();
    let args = vec!["--proxy".to_string(), "http://127.0.0.1:7890".to_string()];
    let options = parse(&args, &mut out).expect("valid proxy");
    assert!(options.proxy.is_some());
    assert!(out.is_empty());
    let mut out = Vec::new();
    let args = vec!["--proxy".to_string(), "socks5://127.0.0.1:1".to_string()];
    assert_eq!(parse(&args, &mut out).unwrap_err(), EXIT_USAGE);
}

#[test]
fn validate_api_allows_only_https_or_loopback() {
    assert!(crate::github_ci::validate_api("http://127.0.0.1:8080/latest").is_ok());
    assert!(crate::github_ci::validate_api("https://api.github.com/releases/latest").is_ok());
    assert!(crate::github_ci::validate_api("http://example.com/latest").is_err());
    assert!(crate::github_ci::validate_api("file:///tmp/release.json").is_err());
}

#[test]
fn json_check_reports_update_and_sends_expected_headers() {
    let (url, handle) = serve(
        200,
        r#"{"tag_name":"v99.0.0","name":"H-Agent 99","html_url":"https://github.com/haijiawe/H-Agent/releases/tag/v99.0.0","published_at":"2026-12-29T00:00:00Z","prerelease":false}"#,
    );
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(
        &strings(&["--json", "--url", &url, "--timeout", "5"]),
        &mut out,
        &mut err,
    );
    let request = handle.join().expect("mock server");
    assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
    let json: serde_json::Value = serde_json::from_slice(&out).expect("json output");
    assert_eq!(json["status"], "update_available");
    assert_eq!(json["updateAvailable"], true);
    assert_eq!(json["latest"], "99.0.0");
    assert_eq!(json["latestTag"], "v99.0.0");
    assert_eq!(json["releaseName"], "H-Agent 99");
    assert_eq!(
        json["releaseUrl"],
        "https://github.com/haijiawe/H-Agent/releases/tag/v99.0.0"
    );
    assert_eq!(json["endpoint"], url);
    assert!(
        request.starts_with("GET /releases/latest "),
        "request: {request}"
    );
    let lower = request.to_ascii_lowercase();
    assert!(lower.contains("accept: application/vnd.github+json"));
    assert!(lower.contains("user-agent: h-agent/"), "request: {request}");
}

#[test]
fn human_output_reports_up_to_date_and_ahead() {
    let (url, handle) = serve(200, &format!("{{\"tag_name\":\"{}\"}}", crate::VERSION));
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(&strings(&["--url", &url]), &mut out, &mut err);
    let _ = handle.join();
    assert_eq!(code, EXIT_OK);
    let text = String::from_utf8(out).expect("utf8");
    assert!(text.contains("up to date:"), "output: {text}");

    let current = Version::parse(crate::VERSION).expect("current");
    let (old_url, old_handle) = serve(200, r#"{"tag_name":"v0.0.1"}"#);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(&strings(&["--url", &old_url]), &mut out, &mut err);
    let _ = old_handle.join();
    assert_eq!(code, EXIT_OK);
    let text = String::from_utf8(out).expect("utf8");
    if current.compare(&Version::parse("0.0.1").expect("old")) == Ordering::Greater {
        assert!(text.contains("ahead of latest release:"), "output: {text}");
    }
}

#[test]
fn http_error_uses_api_message_and_fails() {
    let (url, handle) = serve(403, r#"{"message":"API rate limit exceeded"}"#);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(&strings(&["--url", &url]), &mut out, &mut err);
    let _ = handle.join();
    assert_eq!(code, EXIT_FAILURE);
    assert!(out.is_empty());
    let text = String::from_utf8(err).expect("utf8");
    assert!(text.contains("403"), "stderr: {text}");
    assert!(text.contains("API rate limit exceeded"), "stderr: {text}");
}

#[test]
fn invalid_tag_and_missing_tag_fail_cleanly() {
    let (url, handle) = serve(200, r#"{"tag_name":"latest"}"#);
    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(
        run(&strings(&["--url", &url]), &mut out, &mut err),
        EXIT_FAILURE
    );
    let _ = handle.join();
    assert!(String::from_utf8_lossy(&err).contains("not a semantic version"));

    let (url, handle) = serve(200, r#"{"message":"Not Found"}"#);
    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(
        run(&strings(&["--url", &url]), &mut out, &mut err),
        EXIT_FAILURE
    );
    let _ = handle.join();
    assert!(String::from_utf8_lossy(&err).contains("Not Found"));
}

#[test]
fn rejects_bad_flags_and_unsafe_endpoints_without_network() {
    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(
        run(&strings(&["--timeout", "0"]), &mut out, &mut err),
        EXIT_USAGE
    );
    assert_eq!(run(&strings(&["--bogus"]), &mut out, &mut err), EXIT_USAGE);
    assert_eq!(run(&strings(&["--url"]), &mut out, &mut err), EXIT_USAGE);
    assert_eq!(
        run(
            &strings(&["--url", "http://example.com/latest"]),
            &mut out,
            &mut err
        ),
        EXIT_FAILURE
    );
    assert!(String::from_utf8_lossy(&err).contains("https"));
    let mut help = Vec::new();
    assert_eq!(
        run(&strings(&["--help"]), &mut help, &mut Vec::new()),
        EXIT_OK
    );
    assert!(String::from_utf8_lossy(&help).contains("usage: h-agent update"));
}

#[test]
fn selects_host_asset_and_parses_checksums() {
    let asset = |name: &str| ReleaseAsset {
        name: name.to_string(),
        browser_download_url: format!("https://example.test/{name}"),
        size: None,
        digest: None,
    };
    let assets = vec![
        asset("h-agent-x86_64-unknown-linux-gnu"),
        asset("h-agent-x86_64-unknown-linux-gnu.tar.gz"),
        asset("h-agent-x86_64-pc-windows-msvc.exe"),
        asset("h-agent-x86_64-unknown-linux-gnu.sha256"),
        asset("SHA256SUMS.txt"),
    ];
    assert_eq!(
        select_asset(&assets, None, "linux", "x86_64")
            .expect("linux asset")
            .name,
        "h-agent-x86_64-unknown-linux-gnu"
    );
    assert_eq!(
        select_asset(&assets, None, "windows", "x86_64")
            .expect("windows asset")
            .name,
        "h-agent-x86_64-pc-windows-msvc.exe"
    );
    assert_eq!(
        select_asset(&assets, Some("SHA256SUMS.txt"), "linux", "x86_64")
            .expect("explicit asset")
            .name,
        "SHA256SUMS.txt"
    );
    assert!(select_asset(&assets, Some("missing"), "linux", "x86_64").is_err());
    assert!(select_asset(&assets, None, "macos", "aarch64").is_err());

    let archives = vec![
        asset("h-agent-x86_64-unknown-linux-gnu.tar.gz"),
        asset("h-agent-x86_64-pc-windows-msvc.zip"),
    ];
    assert_eq!(
        select_asset(&archives, None, "linux", "x86_64")
            .expect("linux archive")
            .name,
        "h-agent-x86_64-unknown-linux-gnu.tar.gz"
    );
    assert_eq!(
        select_asset(&archives, None, "windows", "x86_64")
            .expect("windows archive")
            .name,
        "h-agent-x86_64-pc-windows-msvc.zip"
    );

    let hash = "a".repeat(64);
    let text = format!(
        "{}  h-agent-x86_64-unknown-linux-gnu\n{hash} *h-agent-windows.exe\n",
        "b".repeat(64)
    );
    assert_eq!(
        checksum_from_text(&text, "h-agent-windows.exe"),
        Some(hash.clone())
    );
    assert_eq!(checksum_from_text(&text, "other.bin"), None);
    assert_eq!(
        digest_sha256(&ReleaseAsset {
            digest: Some(format!("sha256:{hash}")),
            ..ReleaseAsset::default()
        }),
        Some(hash)
    );
    assert!(normalize_sha256("not-a-digest").is_none());
}

#[test]
fn install_verifies_backup_and_rolls_back() {
    let target = scratch_target("install");
    let backup = sibling_with_suffix(&target, ".bak");
    fs::write(&target, b"old binary").expect("write old");
    let new_bytes = b"new binary";
    let expected = sha256_hex(new_bytes);
    assert!(install_binary_at(&target, &backup, new_bytes, &"0".repeat(64)).is_err());
    assert_eq!(fs::read(&target).expect("target"), b"old binary");
    assert!(!backup.exists());

    install_binary_at(&target, &backup, new_bytes, &expected).expect("install");
    assert_eq!(fs::read(&target).expect("target"), new_bytes);
    assert_eq!(fs::read(&backup).expect("backup"), b"old binary");

    assert!(rollback_binary(&target, &backup).is_ok());
    assert_eq!(fs::read(&target).expect("target"), b"old binary");
    assert!(!backup.exists());
    assert!(rollback_binary(&target, &backup).is_err());
}

#[test]
fn install_cli_downloads_verifies_and_reports_json() {
    let target = scratch_target("cli-install");
    fs::write(&target, b"old binary").expect("write old");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let asset_bytes = b"fresh h-agent binary bytes";
    let sha = sha256_hex(asset_bytes);
    let release = format!(
        r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}}]}}"#,
        asset_bytes.len()
    );
    let handle = serve_sequence(listener, vec![release.into_bytes(), asset_bytes.to_vec()]);
    let url = format!("http://127.0.0.1:{port}/releases/latest");
    let target_text = target.display().to_string();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(
        &strings(&[
            "--json",
            "--install",
            "--asset",
            "h-agent-test",
            "--target",
            &target_text,
            "--url",
            &url,
            "--timeout",
            "5",
        ]),
        &mut out,
        &mut err,
    );
    let requests = handle.join().expect("server");
    assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
    let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
    assert_eq!(json["install"]["installed"], true);
    assert_eq!(json["install"]["asset"], "h-agent-test");
    assert_eq!(json["install"]["sha256"], sha);
    assert_eq!(fs::read(&target).expect("target"), asset_bytes);
    assert_eq!(
        fs::read(sibling_with_suffix(&target, ".bak")).expect("backup"),
        b"old binary"
    );
    assert!(requests.len() == 2, "requests: {requests:?}");
    assert!(requests[1].starts_with("GET /asset "), "{requests:?}");
}

#[test]
fn install_refuses_missing_checksum_and_bad_usage() {
    let target = scratch_target("no-checksum");
    fs::write(&target, b"old binary").expect("write old");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let release = format!(
        r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset"}}]}}"#
    );
    let handle = serve_sequence(listener, vec![release.into_bytes()]);
    let url = format!("http://127.0.0.1:{port}/releases/latest");
    let target_text = target.display().to_string();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(
        &strings(&[
            "--install",
            "--asset",
            "h-agent-test",
            "--target",
            &target_text,
            "--url",
            &url,
            "--timeout",
            "5",
        ]),
        &mut out,
        &mut err,
    );
    let _ = handle.join();
    assert_eq!(code, EXIT_FAILURE);
    let text = String::from_utf8_lossy(&err);
    assert!(text.contains("SHA-256"), "stderr: {text}");
    assert_eq!(fs::read(&target).expect("target"), b"old binary");

    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(
        run(&strings(&["--install", "--rollback"]), &mut out, &mut err),
        EXIT_USAGE
    );
    assert_eq!(
        run(&strings(&["--asset", "x"]), &mut out, &mut err),
        EXIT_USAGE
    );
    assert_eq!(
        run(
            &strings(&["--install", "--sha256", "abc"]),
            &mut out,
            &mut err
        ),
        EXIT_USAGE
    );
    assert_eq!(
        run(&strings(&["--target", "some-file"]), &mut out, &mut err),
        EXIT_USAGE
    );
}

#[test]
fn trusted_update_keys_accept_a_rotation_list_and_reject_bad_entries() {
    let (first, _) = ed25519_key_and_signature(b"one");
    let (second, _) = ed25519_key_and_signature(b"two");
    let parsed = parse_public_keys(&format!("{first}, {second};\n{first}")).expect("rotation list");
    assert_eq!(parsed, vec![first.clone(), second.clone()]);
    assert!(parse_public_keys("   ,;\n ").is_err());
    assert!(parse_public_keys(&format!("{first}, not-hex")).is_err());
    assert_eq!(
        resolve_public_keys(None, None, Some(&first)).expect("single env list"),
        vec![first.clone()]
    );
    assert_eq!(
        resolve_public_keys(Some(&second), Some(&first), Some(&second)).expect("flag wins"),
        vec![second.clone()]
    );
    assert_eq!(
        resolve_public_keys(None, Some("  "), None).expect("empty single"),
        Vec::<String>::new()
    );
}

#[test]
fn embedded_update_keys_and_revocation_are_applied() {
    let (first, _) = ed25519_key_and_signature(b"one");
    let (second, _) = ed25519_key_and_signature(b"two");
    let embedded = format!("{first}, {second}");
    assert_eq!(
        resolve_public_keys_with_policy(None, None, None, Some(&embedded), None)
            .expect("embedded list"),
        vec![first.clone(), second.clone()]
    );
    assert_eq!(
        resolve_public_keys_with_policy(None, None, None, Some(&embedded), Some(&first))
            .expect("first key revoked"),
        vec![second.clone()]
    );
    let err = resolve_public_keys_with_policy(
        None,
        None,
        None,
        Some(&embedded),
        Some(&format!("{first},{second}")),
    )
    .expect_err("all keys revoked");
    assert!(err.contains("revoked"), "{err}");
    assert!(
        resolve_public_keys_with_policy(None, None, None, Some(&embedded), Some("bad")).is_err()
    );
    assert!(
        resolve_public_keys_with_policy(Some(&second), None, None, Some("not-a-key"), None).is_ok()
    );
}

#[test]
fn verify_ed25519_any_matches_the_second_key_during_rotation() {
    let (signer, signature) = ed25519_key_and_signature(b"release bytes");
    let (other, _) = ed25519_key_and_signature(b"other");
    let keys = vec![other.clone(), signer.clone()];
    assert_eq!(
        verify_ed25519_any(b"release bytes", &signature, &keys).expect("second key"),
        signer
    );
    let wrong = vec![other.clone(), other];
    let err = verify_ed25519_any(b"release bytes", &signature, &wrong)
        .expect_err("no trusted key signed it");
    assert!(err.contains("2 trusted update keys"), "{err}");
    assert!(verify_ed25519_any(b"release bytes", &signature, &[]).is_err());
}

#[test]
fn accepts_minisign_public_key_and_signature_files() {
    let message = b"minisign release bytes";
    let (public_key, pkcs8) = ed25519_keypair();
    let signature = ed25519_sign(&pkcs8, message);
    let raw_key = decode_hex(&public_key).expect("key bytes");
    let key_id = [1u8, 2, 3, 4, 5, 6, 7, 8];
    let mut minisign_key = vec![b'E', b'd'];
    minisign_key.extend_from_slice(&key_id);
    minisign_key.extend_from_slice(&raw_key);
    let key_token = base64_encode(&minisign_key);
    assert_eq!(normalize_key_token(&key_token), Some(public_key.clone()));
    let mut minisign_sig = vec![b'E', b'd'];
    minisign_sig.extend_from_slice(&key_id);
    minisign_sig.extend_from_slice(&signature);
    let trusted_comment = "timestamp:0\tfile:h-agent";
    let mut global_message = signature.clone();
    global_message.extend_from_slice(trusted_comment.as_bytes());
    let global_signature = ed25519_sign(&pkcs8, &global_message);
    let file = format!(
            "untrusted comment: signature from minisign secret key\n{}\ntrusted comment: {trusted_comment}\n{}\n",
            base64_encode(&minisign_sig),
            base64_encode(&global_signature)
        );
    verify_ed25519(message, file.as_bytes(), &public_key).expect("minisign signature");
    let tampered_comment = file.replace("timestamp:0", "timestamp:1");
    assert!(verify_ed25519(message, tampered_comment.as_bytes(), &public_key).is_err());
    let mut bad_global = global_signature.clone();
    bad_global[0] ^= 0xff;
    let bad_file = format!(
            "untrusted comment: signature from minisign secret key\n{}\ntrusted comment: {trusted_comment}\n{}\n",
            base64_encode(&minisign_sig),
            base64_encode(&bad_global)
        );
    assert!(verify_ed25519(message, bad_file.as_bytes(), &public_key).is_err());
    assert_eq!(
        resolve_public_keys(None, Some(&key_token), None).expect("minisign key"),
        vec![public_key]
    );
}

#[test]
fn release_revocation_list_removes_keys_and_fails_closed() {
    let (first, _) = ed25519_key_and_signature(b"one");
    let (second, _) = ed25519_key_and_signature(b"two");
    let keys = vec![first.clone(), second.clone()];
    let list = format!("# rotated keys\n{first}  # old key\n");
    assert_eq!(
        apply_revocation_asset(&keys, list.as_bytes()).expect("first revoked"),
        vec![second.clone()]
    );
    let both = format!("{first}\n{second}\n");
    let err = apply_revocation_asset(&keys, both.as_bytes()).expect_err("all revoked");
    assert!(err.contains("revoked"), "{err}");
    assert!(apply_revocation_asset(&keys, b"not-a-key\n").is_err());
    assert!(apply_revocation_asset(&keys, &[0xff, 0xfe]).is_err());
    assert_eq!(
        apply_revocation_asset(&keys, b"# only comments\n\n").expect("empty list"),
        keys
    );
}

#[test]
fn release_revocation_asset_is_verified_before_it_narrows_trusted_keys() {
    let (signer, signer_key) = ed25519_keypair();
    let (other, _) = ed25519_keypair();
    let keys = vec![signer.clone(), other.clone()];
    let list = format!("{other}\n");
    let signature = ed25519_sign(&signer_key, list.as_bytes());
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let assets = vec![
        ReleaseAsset {
            name: REVOCATION_ASSET.to_string(),
            browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt"),
            ..ReleaseAsset::default()
        },
        ReleaseAsset {
            name: format!("{REVOCATION_ASSET}.sig"),
            browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt.sig"),
            ..ReleaseAsset::default()
        },
    ];
    let handle = serve_sequence(
        listener,
        vec![
            list.clone().into_bytes(),
            base64_encode(&signature).into_bytes(),
        ],
    );
    let kept = resolve_release_revocations(&Options::default(), &assets, keys.clone(), 5)
        .expect("signed revocation list");
    handle.join().expect("server");
    assert_eq!(kept, vec![signer.clone()]);

    let unsigned = vec![ReleaseAsset {
        name: REVOCATION_ASSET.to_string(),
        browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt"),
        ..ReleaseAsset::default()
    }];
    let err = resolve_release_revocations(&Options::default(), &unsigned, keys.clone(), 5)
        .expect_err("unsigned revocation list");
    assert!(err.contains("without a detached"), "{err}");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let assets = vec![
        ReleaseAsset {
            name: REVOCATION_ASSET.to_string(),
            browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt"),
            ..ReleaseAsset::default()
        },
        ReleaseAsset {
            name: format!("{REVOCATION_ASSET}.sig"),
            browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt.sig"),
            ..ReleaseAsset::default()
        },
    ];
    let wrong_signature = ed25519_sign(&signer_key, b"different list");
    let handle = serve_sequence(
        listener,
        vec![
            list.into_bytes(),
            base64_encode(&wrong_signature).into_bytes(),
        ],
    );
    let err = resolve_release_revocations(&Options::default(), &assets, keys.clone(), 5)
        .expect_err("bad revocation signature");
    handle.join().expect("server");
    assert!(err.contains("revocation list signature"), "{err}");

    let all_list = format!("{signer}\n{other}\n");
    let all_signature = ed25519_sign(&signer_key, all_list.as_bytes());
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let assets = vec![
        ReleaseAsset {
            name: REVOCATION_ASSET.to_string(),
            browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt"),
            ..ReleaseAsset::default()
        },
        ReleaseAsset {
            name: format!("{REVOCATION_ASSET}.sig"),
            browser_download_url: format!("http://127.0.0.1:{port}/revoked-keys.txt.sig"),
            ..ReleaseAsset::default()
        },
    ];
    let handle = serve_sequence(
        listener,
        vec![
            all_list.into_bytes(),
            base64_encode(&all_signature).into_bytes(),
        ],
    );
    let err = resolve_release_revocations(&Options::default(), &assets, keys.clone(), 5)
        .expect_err("all keys revoked");
    handle.join().expect("server");
    assert!(
        err.contains("all trusted update public keys are revoked"),
        "{err}"
    );
}

#[test]
fn accepts_a_real_prehashed_minisign_signature_with_trusted_comment() {
    let message = b"prehashed minisign release bytes";
    let pair = minisign::KeyPair::generate_unencrypted_keypair().expect("minisign keypair");
    let public = pair.pk.to_bytes();
    let public_key = hex_encode(&public[10..42]);
    let boxed = minisign::sign(
        None,
        &pair.sk,
        &message[..],
        Some("timestamp:0\tfile:h-agent"),
        None,
    )
    .expect("minisign sign");
    let text = boxed.to_string();
    verify_ed25519(message, text.as_bytes(), &public_key).expect("prehashed signature");
    assert!(verify_ed25519(b"tampered", text.as_bytes(), &public_key).is_err());
    let tampered = text.replace("timestamp:0", "timestamp:9");
    assert!(verify_ed25519(message, tampered.as_bytes(), &public_key).is_err());
}

#[test]
fn verifies_ed25519_signatures_in_hex_base64_and_raw_forms() {
    let message = b"release bytes";
    let (public_key, signature) = ed25519_key_and_signature(message);
    verify_ed25519(message, &signature, &public_key).expect("raw signature");
    verify_ed25519(message, hex_encode(&signature).as_bytes(), &public_key).expect("hex signature");
    let wrapped = format!("ed25519:{}\n", base64_encode(&signature));
    verify_ed25519(message, wrapped.as_bytes(), &public_key).expect("base64 signature");

    assert!(verify_ed25519(b"tampered", &signature, &public_key).is_err());
    assert!(verify_ed25519(message, b"not a signature", &public_key).is_err());
    assert!(verify_ed25519(message, &signature, &"0".repeat(64)).is_err());
    assert!(parse_ed25519_signature(b"AA==").is_none());
}

#[test]
fn install_cli_fetches_and_verifies_a_release_signature_sidecar() {
    let target = scratch_target("signature");
    fs::write(&target, b"old binary").expect("write old");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let asset_bytes = b"signed h-agent binary bytes";
    let sha = sha256_hex(asset_bytes);
    let (public_key, signature) = ed25519_key_and_signature(asset_bytes);
    let signature_text = base64_encode(&signature);
    let release = format!(
        r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}},{{"name":"h-agent-test.sig","browser_download_url":"http://127.0.0.1:{port}/asset.sig"}}]}}"#,
        asset_bytes.len()
    );
    let handle = serve_sequence(
        listener,
        vec![
            release.into_bytes(),
            asset_bytes.to_vec(),
            signature_text.into_bytes(),
        ],
    );
    let url = format!("http://127.0.0.1:{port}/releases/latest");
    let target_text = target.display().to_string();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(
        &strings(&[
            "--json",
            "--install",
            "--asset",
            "h-agent-test",
            "--pubkey",
            &public_key,
            "--target",
            &target_text,
            "--url",
            &url,
            "--timeout",
            "5",
        ]),
        &mut out,
        &mut err,
    );
    let requests = handle.join().expect("server");
    assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
    let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
    assert_eq!(json["install"]["signature"]["verified"], true);
    assert_eq!(json["install"]["signature"]["algorithm"], "ed25519");
    assert_eq!(json["install"]["signature"]["publicKey"], public_key);
    assert_eq!(json["install"]["signature"]["source"], "h-agent-test.sig");
    assert_eq!(fs::read(&target).expect("target"), asset_bytes);
    assert_eq!(requests.len(), 3, "requests: {requests:?}");
    assert!(requests[2].starts_with("GET /asset.sig "), "{requests:?}");
}

#[test]
fn install_refuses_missing_or_invalid_signature_without_touching_target() {
    let target = scratch_target("bad-signature");
    fs::write(&target, b"old binary").expect("write old");
    let asset_bytes = b"unsigned h-agent binary bytes";
    let sha = sha256_hex(asset_bytes);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let release = format!(
        r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}}]}}"#,
        asset_bytes.len()
    );
    let handle = serve_sequence(listener, vec![release.into_bytes(), asset_bytes.to_vec()]);
    let url = format!("http://127.0.0.1:{port}/releases/latest");
    let target_text = target.display().to_string();
    let (public_key, _) = ed25519_key_and_signature(asset_bytes);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(
        &strings(&[
            "--install",
            "--asset",
            "h-agent-test",
            "--pubkey",
            &public_key,
            "--target",
            &target_text,
            "--url",
            &url,
            "--timeout",
            "5",
        ]),
        &mut out,
        &mut err,
    );
    let _ = handle.join();
    assert_eq!(code, EXIT_FAILURE);
    assert!(
        String::from_utf8_lossy(&err).contains("release signature"),
        "stderr: {}",
        String::from_utf8_lossy(&err)
    );
    assert_eq!(fs::read(&target).expect("target"), b"old binary");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let release = format!(
        r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}},{{"name":"h-agent-test.sig","browser_download_url":"http://127.0.0.1:{port}/asset.sig"}}]}}"#,
        asset_bytes.len()
    );
    let wrong_signature = vec![0u8; 64];
    let handle = serve_sequence(
        listener,
        vec![release.into_bytes(), asset_bytes.to_vec(), wrong_signature],
    );
    let url = format!("http://127.0.0.1:{port}/releases/latest");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(
        &strings(&[
            "--install",
            "--asset",
            "h-agent-test",
            "--pubkey",
            &public_key,
            "--target",
            &target_text,
            "--url",
            &url,
            "--timeout",
            "5",
        ]),
        &mut out,
        &mut err,
    );
    let _ = handle.join();
    assert_eq!(code, EXIT_FAILURE);
    assert!(
        String::from_utf8_lossy(&err).contains("signature verification failed"),
        "stderr: {}",
        String::from_utf8_lossy(&err)
    );
    assert_eq!(fs::read(&target).expect("target"), b"old binary");

    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(
        run(&strings(&["--pubkey", &public_key]), &mut out, &mut err),
        EXIT_USAGE
    );
    assert_eq!(
        run(
            &strings(&["--install", "--pubkey", "not-hex"]),
            &mut out,
            &mut err
        ),
        EXIT_USAGE
    );
    assert_eq!(
        run(
            &strings(&["--rollback", "--pubkey", &public_key]),
            &mut out,
            &mut err
        ),
        EXIT_USAGE
    );
    assert_eq!(
        run(&strings(&["--signature", "sig"]), &mut out, &mut err),
        EXIT_USAGE
    );
}

#[test]
fn extracts_host_binary_from_zip_and_tar_gz_and_refuses_malformed_archives() {
    let member = format!("release/{}", host_member());
    let data = b"archive binary bytes";
    let zip = zip_with_member(&member, data);
    assert_eq!(
        extract_archive_binary("h-agent-test.zip", &zip).expect("zip"),
        data
    );
    let tar_gz = tar_gz_with_members(&[("release/README.md", b"docs"), (member.as_str(), data)]);
    assert_eq!(
        extract_archive_binary("h-agent-test.tar.gz", &tar_gz).expect("tar.gz"),
        data
    );
    assert_eq!(
        extract_archive_binary("h-agent-test.tgz", &tar_gz).expect("tgz"),
        data
    );

    let no_binary = zip_with_member("release/README.md", b"only docs");
    assert!(extract_archive_binary("h-agent-test.zip", &no_binary).is_err());
    let no_binary_tar = tar_gz_with_members(&[("release/README.md", b"only docs")]);
    assert!(extract_archive_binary("h-agent-test.tar.gz", &no_binary_tar).is_err());
    assert!(extract_archive_binary("h-agent-test.zip", b"not a zip").is_err());
    assert!(extract_archive_binary("h-agent-test.tar.gz", b"not gzip").is_err());
    assert!(extract_archive_binary("h-agent-test.tar.gz", &tar_gz[..tar_gz.len() / 2]).is_err());
}

#[test]
fn install_cli_extracts_verified_archive_and_leaves_target_on_bad_archive() {
    let target = scratch_target("archive");
    fs::write(&target, b"old binary").expect("write old");
    let binary = b"extracted h-agent binary";
    let member = format!("release/{}", host_member());
    let archive = zip_with_member(&member, binary);
    let sha = sha256_hex(&archive);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let release = format!(
        r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test.zip","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}}]}}"#,
        archive.len()
    );
    let handle = serve_sequence(listener, vec![release.into_bytes(), archive]);
    let url = format!("http://127.0.0.1:{port}/releases/latest");
    let target_text = target.display().to_string();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(
        &strings(&[
            "--json",
            "--install",
            "--asset",
            "h-agent-test.zip",
            "--target",
            &target_text,
            "--url",
            &url,
            "--timeout",
            "5",
        ]),
        &mut out,
        &mut err,
    );
    let _ = handle.join();
    assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
    let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
    assert_eq!(json["install"]["asset"], "h-agent-test.zip");
    assert_eq!(json["install"]["sha256"], sha);
    assert_eq!(fs::read(&target).expect("target"), binary);
    assert_eq!(
        fs::read(sibling_with_suffix(&target, ".bak")).expect("backup"),
        b"old binary"
    );

    let bad = b"not a zip archive";
    let bad_sha = sha256_hex(bad);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let release = format!(
        r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test.zip","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{bad_sha}"}}]}}"#,
        bad.len()
    );
    let handle = serve_sequence(listener, vec![release.into_bytes(), bad.to_vec()]);
    let url = format!("http://127.0.0.1:{port}/releases/latest");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(
        &strings(&[
            "--install",
            "--asset",
            "h-agent-test.zip",
            "--target",
            &target_text,
            "--url",
            &url,
            "--timeout",
            "5",
        ]),
        &mut out,
        &mut err,
    );
    let _ = handle.join();
    assert_eq!(code, EXIT_FAILURE);
    assert!(
        String::from_utf8_lossy(&err).contains("archive zip"),
        "stderr: {}",
        String::from_utf8_lossy(&err)
    );
    assert_eq!(fs::read(&target).expect("target"), binary);
}

#[test]
fn rollback_cli_restores_backup_and_prints_json() {
    let target = scratch_target("rollback");
    fs::write(&target, b"new binary").expect("write new");
    fs::write(sibling_with_suffix(&target, ".bak"), b"old binary").expect("write backup");
    let target_text = target.display().to_string();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(
        &strings(&["--rollback", "--target", &target_text, "--json"]),
        &mut out,
        &mut err,
    );
    assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
    let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
    assert_eq!(json["rolledBack"], true);
    assert_eq!(json["restoredSha256"], sha256_hex(b"old binary"));
    assert_eq!(fs::read(&target).expect("target"), b"old binary");
}

#[test]
fn install_cli_applies_a_delta_patch_without_downloading_the_asset() {
    let target = scratch_target("patch-install");
    let old: Vec<u8> = (0..40_000).map(|index| (index % 251) as u8).collect();
    let mut new = old[..20_000].to_vec();
    new.extend_from_slice(b"fresh bytes inserted by the new release");
    new.extend_from_slice(&old[20_000..]);
    fs::write(&target, &old).expect("write old target");
    let old_path = scratch_target("patch-old");
    let new_path = scratch_target("patch-new");
    let patch_path = scratch_target("patch-file");
    fs::write(&old_path, &old).expect("write old");
    fs::write(&new_path, &new).expect("write new");
    let old_text = old_path.display().to_string();
    let new_text = new_path.display().to_string();
    let patch_text = patch_path.display().to_string();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(
        &strings(&["patch", &old_text, &new_text, &patch_text]),
        &mut out,
        &mut err,
    );
    assert_eq!(code, EXIT_OK, "patch: {}", String::from_utf8_lossy(&err));
    assert!(out.starts_with(b"patch:"));

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let sha = sha256_hex(&new);
    let release = format!(
        r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}}]}}"#,
        new.len()
    );
    let handle = serve_sequence(listener, vec![release.into_bytes()]);
    let url = format!("http://127.0.0.1:{port}/releases/latest");
    let target_text = target.display().to_string();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(
        &strings(&[
            "--json",
            "--install",
            "--asset",
            "h-agent-test",
            "--patch",
            &patch_text,
            "--target",
            &target_text,
            "--url",
            &url,
            "--timeout",
            "5",
        ]),
        &mut out,
        &mut err,
    );
    let requests = handle.join().expect("server");
    assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
    let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
    assert_eq!(json["install"]["installed"], true);
    assert_eq!(fs::read(&target).expect("target"), new);
    assert_eq!(
        fs::read(sibling_with_suffix(&target, ".bak")).expect("backup"),
        old
    );
    assert_eq!(requests.len(), 1, "requests: {requests:?}");
    assert!(
        requests[0].starts_with("GET /releases/latest "),
        "{requests:?}"
    );

    // A malformed or wrong patch must fail before touching the target.
    fs::write(&patch_path, b"not a patch").expect("write bad patch");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let release = format!(
        r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}}]}}"#,
        new.len()
    );
    let handle = serve_sequence(listener, vec![release.into_bytes()]);
    let url = format!("http://127.0.0.1:{port}/releases/latest");
    let before = fs::read(&target).expect("target");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(
        &strings(&[
            "--install",
            "--asset",
            "h-agent-test",
            "--patch",
            &patch_text,
            "--target",
            &target_text,
            "--url",
            &url,
            "--timeout",
            "5",
        ]),
        &mut out,
        &mut err,
    );
    let _ = handle.join().expect("server");
    assert_eq!(code, EXIT_FAILURE);
    assert!(String::from_utf8_lossy(&err).contains("invalid update patch"));
    assert_eq!(fs::read(&target).expect("target"), before);

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(&strings(&["--patch", &patch_text]), &mut out, &mut err);
    assert_eq!(code, EXIT_USAGE);
    let _ = fs::remove_file(&old_path);
    let _ = fs::remove_file(&new_path);
    let _ = fs::remove_file(&patch_path);
    let _ = fs::remove_file(&target);
    let _ = fs::remove_file(sibling_with_suffix(&target, ".bak"));
}

#[test]
fn install_cli_auto_uses_release_patch_and_falls_back_to_full_asset() {
    let target = scratch_target("auto-patch");
    let old: Vec<u8> = (0..30_000).map(|index| (index % 251) as u8).collect();
    let mut new = old.clone();
    new.extend_from_slice(b"inserted new release bytes");
    let patch = update_patch::create_patch(&old, &new).expect("patch");
    let sha = sha256_hex(&new);
    let target_text = target.display().to_string();
    let run_case = |patch_bytes: Vec<u8>, with_full: bool| {
        fs::write(&target, &old).expect("reset target");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let release = format!(
            r#"{{"tag_name":"v99.0.0","assets":[{{"name":"h-agent-test","browser_download_url":"http://127.0.0.1:{port}/asset","size":{},"digest":"sha256:{sha}"}},{{"name":"h-agent-test.patch","browser_download_url":"http://127.0.0.1:{port}/asset.patch"}}]}}"#,
            new.len()
        );
        let mut bodies = vec![release.into_bytes(), patch_bytes];
        if with_full {
            bodies.push(new.clone());
        }
        let handle = serve_sequence(listener, bodies);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &strings(&[
                "--json",
                "--install",
                "--asset",
                "h-agent-test",
                "--target",
                &target_text,
                "--url",
                &format!("http://127.0.0.1:{port}/releases/latest"),
                "--timeout",
                "5",
            ]),
            &mut out,
            &mut err,
        );
        let requests = handle.join().expect("server");
        (code, out, err, requests)
    };
    let (code, out, err, requests) = run_case(patch.clone(), false);
    assert_eq!(code, EXIT_OK, "{}", String::from_utf8_lossy(&err));
    let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
    assert_eq!(json["install"]["patch"]["source"], "h-agent-test.patch");
    assert_eq!(fs::read(&target).expect("target"), new);
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert!(requests[1].starts_with("GET /asset.patch "), "{requests:?}");

    let (code, out, err, requests) = run_case(b"bad patch".to_vec(), true);
    assert_eq!(code, EXIT_OK, "{}", String::from_utf8_lossy(&err));
    let json: serde_json::Value = serde_json::from_slice(&out).expect("json");
    assert!(json["install"].get("patch").is_none());
    assert_eq!(fs::read(&target).expect("target"), new);
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert!(requests[2].starts_with("GET /asset "), "{requests:?}");
    let _ = fs::remove_file(&target);
    let _ = fs::remove_file(sibling_with_suffix(&target, ".bak"));
    let _ = fs::remove_file(sibling_with_suffix(&target, ".old"));
}
