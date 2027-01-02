use super::*;
use std::io::Cursor;

struct MockStream {
    input: Cursor<Vec<u8>>,
    output: Arc<std::sync::Mutex<Vec<u8>>>,
}

impl MockStream {
    fn new(server: &str) -> Self {
        Self::with_output(server, Arc::new(std::sync::Mutex::new(Vec::new())))
    }

    fn with_output(server: &str, output: Arc<std::sync::Mutex<Vec<u8>>>) -> Self {
        Self {
            input: Cursor::new(server.as_bytes().to_vec()),
            output,
        }
    }

    fn rendered(shared: &Arc<std::sync::Mutex<Vec<u8>>>) -> String {
        let bytes = shared.lock().expect("mock log").clone();
        String::from_utf8_lossy(&bytes).to_string()
    }
}

impl Read for MockStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for MockStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.output.lock().expect("mock log").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn spawn_token_server(
    responses: Vec<(u16, &'static str)>,
) -> (
    String,
    Arc<std::sync::Mutex<Vec<String>>>,
    std::thread::JoinHandle<()>,
) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind token server");
    let address = listener.local_addr().expect("token address").to_string();
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = Arc::clone(&requests);
    let server = std::thread::spawn(move || {
        for (status, body) in responses {
            let (mut stream, _) = listener.accept().expect("accept token request");
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            let head_end = loop {
                let read = stream.read(&mut chunk).expect("read token request");
                assert!(read > 0, "token client closed early");
                buffer.extend_from_slice(&chunk[..read]);
                if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                    break position + 4;
                }
            };
            let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
            let length = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|value| value.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            while buffer.len() < head_end + length {
                let read = stream.read(&mut chunk).expect("read token body");
                assert!(read > 0, "token client closed before body");
                buffer.extend_from_slice(&chunk[..read]);
            }
            let request_body =
                String::from_utf8_lossy(&buffer[head_end..head_end + length]).to_string();
            captured
                .lock()
                .expect("token log")
                .push(format!("{head}\n{request_body}"));
            let reason = match status {
                200 => "OK",
                400 => "Bad Request",
                _ => "Error",
            };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .expect("write token response");
        }
    });
    (format!("http://{address}/token"), requests, server)
}

fn refresh_config(token_url: String) -> OAuthRefreshConfig {
    OAuthRefreshConfig::new(
        token_url,
        "client-id".into(),
        Some("client-secret".into()),
        "refresh-secret".into(),
        Some("mail.read offline_access".into()),
    )
}

fn config() -> EmailConfig {
    EmailConfig {
        address: "user@example.com".into(),
        password: "secret".into(),
        oauth_token: None,
        oauth_refresh: None,
        imap_host: Some("imap.example.com".into()),
        imap_port: 993,
        imap_security: EmailSecurity::ImplicitTls,
        smtp_host: Some("smtp.example.com".into()),
        smtp_port: 465,
        smtp_security: EmailSecurity::ImplicitTls,
        ca_file: None,
    }
}

#[test]
fn parses_security_modes_and_starttls_capability() {
    assert_eq!(EmailSecurity::parse(None), Some(EmailSecurity::ImplicitTls));
    assert_eq!(
        EmailSecurity::parse(Some("STARTTLS")),
        Some(EmailSecurity::StartTls)
    );
    assert_eq!(
        EmailSecurity::parse(Some("implicit")),
        Some(EmailSecurity::ImplicitTls)
    );
    assert_eq!(EmailSecurity::parse(Some("plain")), None);
    assert_eq!(
        EmailSecurity::parse(Some("none")),
        Some(EmailSecurity::Plaintext)
    );
    assert!(advertises_starttls(
        "250-localhost\n250-STARTTLS\n250 AUTH LOGIN"
    ));
    assert!(!advertises_starttls(
        "250-localhost\n250 AUTH LOGIN\n250 XSTARTTLS"
    ));
}

#[test]
fn imap_starttls_upgrades_before_login_and_quotes_commands() {
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let post_log = Arc::clone(&log);
    let session = ImapSession::handshake_starttls(
        BufReader::new(MockStream::with_output(
            "* OK ready\r\na1 OK begin TLS\r\n",
            Arc::clone(&log),
        )),
        &config(),
        move |_mock: MockStream| {
            Ok::<MockStream, String>(MockStream::with_output("a1 OK logged in\r\n", post_log))
        },
    )
    .expect("scripted IMAP STARTTLS");
    drop(session.reader.into_inner());
    let output = MockStream::rendered(&log);
    let start = output.find("a1 STARTTLS\r\n").expect("STARTTLS command");
    let login = output
        .find("a1 LOGIN \"user@example.com\" \"secret\"\r\n")
        .expect("LOGIN after TLS");
    assert!(start < login, "{output}");
}

#[test]
fn smtp_starttls_reissues_ehlo_then_sends_mail() {
    let pre = "220 smtp ready\r\n\
                   250-localhost\r\n250 STARTTLS\r\n\
                   220 2.0.0 Ready to start TLS\r\n";
    let post = "250-localhost\r\n250 AUTH LOGIN\r\n\
                    334 VXNlcm5hbWU6\r\n\
                    334 UGFzc3dvcmQ6\r\n\
                    235 2.7.0 Authentication successful\r\n\
                    250 2.1.0 Ok\r\n\
                    250 2.1.5 Ok\r\n\
                    354 End data with <CR><LF>.<CR><LF>\r\n\
                    250 2.0.0 Ok queued\r\n\
                    221 Bye\r\n";
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let post_log = Arc::clone(&log);
    let mut session = SmtpSession::handshake_starttls(
        BufReader::new(MockStream::with_output(pre, Arc::clone(&log))),
        move |_mock: MockStream| Ok::<MockStream, String>(MockStream::with_output(post, post_log)),
    )
    .expect("scripted SMTP STARTTLS");
    let recipients = vec!["to@example.com".to_string()];
    let message = build_message("user@example.com", &recipients, "hi", "body");
    session
        .send_message("user@example.com", "secret", None, &recipients, &message)
        .expect("scripted SMTP send after STARTTLS");
    drop(session.reader.into_inner());
    let output = MockStream::rendered(&log);
    assert_eq!(output.matches("EHLO localhost\r\n").count(), 2, "{output}");
    let start = output.find("STARTTLS\r\n").expect("STARTTLS command");
    let auth = output.find("AUTH LOGIN\r\n").expect("AUTH LOGIN");
    assert!(start < auth, "{output}");
    assert!(
        output.contains("MAIL FROM:<user@example.com>\r\n"),
        "{output}"
    );
}

#[test]
fn smtp_starttls_refuses_a_server_that_does_not_advertise_it() {
    let server = "220 smtp ready\r\n250-localhost\r\n250 AUTH LOGIN\r\n";
    let error = SmtpSession::handshake_starttls(
        BufReader::new(MockStream::new(server)),
        |mock: MockStream| Ok::<MockStream, String>(mock),
    )
    .err()
    .expect("STARTTLS must be advertised");
    assert!(error.contains("does not advertise STARTTLS"), "{error}");
}

#[test]
fn email_oauth_profile_round_trips_and_rejects_bad_names_and_fields() {
    let dir = std::env::temp_dir().join(format!(
        "h-agent-email-profile-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|time| time.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let profile = EmailOAuthProfile {
        v: 1,
        provider: "google".to_string(),
        token_url: "https://oauth2.googleapis.com/token".to_string(),
        client_id: "client-id".to_string(),
        client_secret: Some("client-secret".to_string()),
        refresh_token: "refresh-secret".to_string(),
        scope: Some("https://mail.google.com/".to_string()),
    };
    save_profile(&dir, "work", &profile).expect("save profile");
    let saved_path = dir.join("email").join("oauth").join("work.json");
    assert!(saved_path.is_file());
    let raw = std::fs::read(&saved_path).expect("read saved profile");
    #[cfg(windows)]
    {
        assert!(
            raw.starts_with(b"H_AGENT_DPAPI_1\n"),
            "profile must be DPAPI-sealed"
        );
        assert!(!String::from_utf8_lossy(&raw).contains("refresh-secret"));
        assert!(!String::from_utf8_lossy(&raw).contains("client-secret"));
    }
    #[cfg(not(windows))]
    {
        assert!(String::from_utf8_lossy(&raw).contains("refresh-secret"));
    }
    let legacy_path = profile_path(&dir, "legacy").expect("legacy path");
    std::fs::create_dir_all(legacy_path.parent().expect("parent")).expect("legacy dir");
    std::fs::write(
        &legacy_path,
        serde_json::to_vec(&profile).expect("legacy json"),
    )
    .expect("write legacy profile");
    assert_eq!(
        load_profile(&dir, "legacy")
            .expect("load legacy")
            .expect("legacy"),
        profile
    );
    let loaded = load_profile(&dir, "work").expect("load").expect("profile");
    assert_eq!(loaded, profile);
    let debug = format!("{loaded:?}");
    assert!(!debug.contains("client-secret"), "{debug}");
    assert!(!debug.contains("refresh-secret"), "{debug}");
    for bad in [
        "",
        ".",
        "..",
        ".hidden",
        "-flag",
        "a/b",
        "a\\b",
        &"x".repeat(65),
    ] {
        assert!(validate_profile_name(bad).is_err(), "name {bad:?}");
    }
    assert!(validate_profile_name("work.mail-1").is_ok());
    assert!(save_profile(&dir, "bad/name", &profile).is_err());
    let mut invalid = profile.clone();
    invalid.refresh_token = "has space".to_string();
    assert!(save_profile(&dir, "invalid", &invalid).is_err());
    let path = profile_path(&dir, "broken").expect("path");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("profile dir");
    std::fs::write(&path, b"not json").expect("broken profile");
    assert!(load_profile(&dir, "broken").is_err());
    assert!(remove_profile(&dir, "work").expect("remove"));
    assert!(!remove_profile(&dir, "work").expect("remove absent"));
    assert!(load_profile(&dir, "work").expect("load absent").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oauth_refresh_config_redacts_secrets_and_encodes_form_fields() {
    let mut cfg = config();
    cfg.oauth_refresh = Some(refresh_config("https://login.example.com/token".into()));
    let text = format!("{cfg:?}");
    assert!(!text.contains("client-secret"), "{text}");
    assert!(!text.contains("refresh-secret"), "{text}");
    assert!(text.contains("refresh_token: \"<redacted>\""), "{text}");
    assert!(
        text.contains("client_secret: Some(\"<redacted>\")"),
        "{text}"
    );
    let encoded = oauth_form_encode(&[
        ("grant_type", "refresh_token"),
        ("scope", "mail.read offline_access"),
        ("raw", "a+b/c=d&e"),
    ]);
    assert_eq!(
        encoded,
        "grant_type=refresh_token&scope=mail.read%20offline_access&raw=a%2Bb%2Fc%3Dd%26e"
    );
    assert!(valid_http_url("https://login.example.com/token"));
    assert!(valid_http_url("http://127.0.0.1:8080/token"));
    assert!(!valid_http_url("ftp://login.example.com/token"));
    assert!(!valid_http_url("https://login.example.com/has space"));
}

#[test]
fn oauth_refresh_exchanges_token_once_and_reuses_the_cache() {
    let (token_url, requests, server) = spawn_token_server(vec![(
        200,
        r#"{"access_token":"fresh-token-abc","token_type":"Bearer","expires_in":3600}"#,
    )]);
    let mut cfg = config();
    cfg.password.clear();
    cfg.oauth_refresh = Some(refresh_config(token_url));
    let first = cfg.with_resolved_oauth().expect("first token exchange");
    assert_eq!(first.oauth_token.as_deref(), Some("fresh-token-abc"));
    let second = cfg.with_resolved_oauth().expect("cached token");
    assert_eq!(second.oauth_token.as_deref(), Some("fresh-token-abc"));
    server.join().expect("token server");
    let requests = requests.lock().expect("token requests");
    assert_eq!(requests.len(), 1, "{requests:?}");
    let request = &requests[0];
    assert!(request.starts_with("POST /token HTTP/1.1"), "{request}");
    assert!(request.contains("grant_type=refresh_token"), "{request}");
    assert!(
        request.contains("refresh_token=refresh-secret"),
        "{request}"
    );
    assert!(request.contains("client_id=client-id"), "{request}");
    assert!(request.contains("client_secret=client-secret"), "{request}");
    assert!(
        request.contains("scope=mail.read%20offline_access"),
        "{request}"
    );
}

#[test]
fn oauth_refresh_reports_provider_errors_without_leaking_secrets() {
    let (token_url, _requests, server) = spawn_token_server(vec![(
        400,
        r#"{"error":"invalid_grant","error_description":"refresh token revoked"}"#,
    )]);
    let mut cfg = config();
    cfg.password.clear();
    cfg.oauth_refresh = Some(refresh_config(token_url));
    let error = cfg
        .with_resolved_oauth()
        .expect_err("rejected refresh must fail");
    assert!(error.contains("invalid_grant"), "{error}");
    assert!(error.contains("refresh token revoked"), "{error}");
    assert!(!error.contains("refresh-secret"), "{error}");
    assert!(!error.contains("client-secret"), "{error}");
    server.join().expect("token server");

    let (token_url, _requests, server) = spawn_token_server(vec![(
        200,
        r#"{"access_token":"abc","token_type":"MAC","expires_in":3600}"#,
    )]);
    let mut cfg = config();
    cfg.password.clear();
    cfg.oauth_refresh = Some(refresh_config(token_url));
    let error = cfg
        .with_resolved_oauth()
        .expect_err("non-bearer token must fail");
    assert!(error.contains("unsupported token_type"), "{error}");
    server.join().expect("token server");
}

#[test]
fn email_tool_refreshes_once_and_authenticates_imap_with_xoauth2() {
    let (token_url, token_requests, token_server) = spawn_token_server(vec![(
        200,
        r#"{"access_token":"fresh-token-abc","token_type":"Bearer","expires_in":3600}"#,
    )]);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind IMAP");
    let port = listener.local_addr().expect("IMAP addr").port();
    let imap = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept IMAP");
            stream.write_all(b"* OK ready\r\n").expect("greeting");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            let mut line = String::new();
            reader.read_line(&mut line).expect("AUTHENTICATE");
            assert_eq!(line.trim_end(), "a1 AUTHENTICATE XOAUTH2");
            stream.write_all(b"+\r\n").expect("continuation");
            line.clear();
            reader.read_line(&mut line).expect("SASL response");
            let decoded =
                decode_base64_lenient(line.trim_end().as_bytes()).expect("base64 SASL response");
            let payload = String::from_utf8(decoded).expect("utf8 payload");
            assert!(
                payload.ends_with("auth=Bearer fresh-token-abc\x01\x01"),
                "{payload}"
            );
            stream.write_all(b"a1 OK logged in\r\n").expect("login ok");
            line.clear();
            reader.read_line(&mut line).expect("LIST");
            assert_eq!(line.trim_end(), "a2 LIST \"\" \"*\"");
            stream
                .write_all(b"* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\na2 OK LIST completed\r\n")
                .expect("LIST response");
        }
    });
    let mut cfg = config();
    cfg.password.clear();
    cfg.oauth_refresh = Some(refresh_config(token_url));
    cfg.imap_host = Some("127.0.0.1".into());
    cfg.imap_port = port;
    cfg.imap_security = EmailSecurity::Plaintext;
    let tool = EmailTool::new(Limits::default(), cfg);
    for call_id in ["list-1", "list-2"] {
        let result = tool.call(Call::new(call_id, "email", json!({"action":"list"}), "/ws"));
        assert!(!result.is_error, "{result:?}");
        assert!(result.output.contains("INBOX"), "{}", result.output);
    }
    imap.join().expect("IMAP thread");
    token_server.join().expect("token server");
    let token_requests = token_requests.lock().expect("token requests");
    assert_eq!(
        token_requests.len(),
        1,
        "two tool calls within token lifetime must share the refreshed token"
    );
}

#[test]
fn config_debug_redacts_password_and_validates_addresses() {
    let text = format!("{:?}", config());
    assert!(!text.contains("secret"), "{text}");
    assert!(text.contains("<redacted>"), "{text}");
    let mut oauth = config();
    oauth.oauth_token = Some("ya29.super-secret-token".into());
    let text = format!("{oauth:?}");
    assert!(!text.contains("super-secret-token"), "{text}");
    assert!(text.contains("oauth_token: Some(\"<redacted>\")"), "{text}");
    assert!(valid_oauth_token("ya29.token-123_456"));
    assert!(!valid_oauth_token(""));
    assert!(!valid_oauth_token("has space"));
    assert!(!valid_oauth_token("line\r\nbreak"));
    assert!(valid_address("user@example.com"));
    assert!(!valid_address("User <user@example.com>"));
    assert!(!valid_address("user@example.com\r\nBcc: x@example.com"));
    assert!(!valid_address("user@localhost"));
}

fn oauth_config() -> EmailConfig {
    let mut cfg = config();
    cfg.password.clear();
    cfg.oauth_token = Some("token-123".into());
    cfg
}

#[test]
fn imap_xoauth2_uses_continuation_and_encodes_sasl_payload() {
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let server = "* OK ready\r\n+ \r\na1 OK logged in\r\n";
    let session = ImapSession::handshake(
        BufReader::new(MockStream::with_output(server, Arc::clone(&log))),
        &oauth_config(),
    )
    .expect("scripted XOAUTH2 handshake");
    drop(session.reader.into_inner());
    let output = MockStream::rendered(&log);
    assert!(output.contains("a1 AUTHENTICATE XOAUTH2\r\n"), "{output}");
    assert!(!output.contains("LOGIN"), "{output}");
    let decoded = output
        .lines()
        .find_map(|line| {
            decode_base64_lenient(line.as_bytes()).filter(|bytes| bytes.starts_with(b"user="))
        })
        .expect("base64 SASL response line");
    assert_eq!(
        String::from_utf8(decoded).expect("utf8 payload"),
        "user=user@example.com\x01auth=Bearer token-123\x01\x01"
    );
}

#[test]
fn imap_xoauth2_acknowledges_error_challenge_before_rejecting() {
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let server = "* OK ready\r\n+ \r\n+ eyJzdGF0dXMiOiI0MDAifQ==\r\na1 NO AUTHENTICATE failed\r\n";
    let error = match ImapSession::handshake(
        BufReader::new(MockStream::with_output(server, Arc::clone(&log))),
        &oauth_config(),
    ) {
        Ok(_) => panic!("rejected token must fail"),
        Err(error) => error,
    };
    assert!(error.contains("AUTHENTICATE failed"), "{error}");
    let output = MockStream::rendered(&log);
    let auth_line = output
        .find("a1 AUTHENTICATE XOAUTH2\r\n")
        .expect("AUTHENTICATE command");
    let response = output
        .find("\r\n\r\n")
        .expect("empty ack after error challenge");
    assert!(auth_line < response, "{output}");
}

#[test]
fn smtp_xoauth2_uses_initial_response_and_sends_mail() {
    let server = "220 smtp ready\r\n250-localhost\r\n250 AUTH XOAUTH2 LOGIN\r\n\
                    235 2.7.0 Authentication successful\r\n\
                    250 2.1.0 Ok\r\n250 2.1.5 Ok\r\n354 End data\r\n\
                    250 2.0.0 Ok queued\r\n221 Bye\r\n";
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut session = SmtpSession::handshake(BufReader::new(MockStream::with_output(
        server,
        Arc::clone(&log),
    )))
    .expect("scripted SMTP handshake");
    let recipients = vec!["to@example.com".to_string()];
    let message = build_message("user@example.com", &recipients, "hi", "body");
    session
        .send_message(
            "user@example.com",
            "",
            Some("token-123"),
            &recipients,
            &message,
        )
        .expect("scripted XOAUTH2 SMTP send");
    drop(session.reader.into_inner());
    let output = MockStream::rendered(&log);
    let auth_line = output
        .lines()
        .find(|line| line.starts_with("AUTH XOAUTH2 "))
        .expect("AUTH XOAUTH2 line");
    let encoded = auth_line.trim_start_matches("AUTH XOAUTH2 ");
    let decoded = decode_base64_lenient(encoded.as_bytes()).expect("base64 SASL payload");
    assert_eq!(
        String::from_utf8(decoded).expect("utf8 payload"),
        "user=user@example.com\x01auth=Bearer token-123\x01\x01"
    );
    assert!(!output.contains("AUTH LOGIN"), "{output}");
    assert!(output.contains("MAIL FROM:<user@example.com>"), "{output}");
}

#[test]
fn smtp_xoauth2_error_challenge_sends_empty_ack_and_no_mail() {
    let server = "220 smtp ready\r\n250-localhost\r\n250 AUTH XOAUTH2\r\n\
                    334 eyJzdGF0dXMiOiI0MDAifQ==\r\n\
                    535 5.7.8 Authentication credentials invalid\r\n";
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut session = SmtpSession::handshake(BufReader::new(MockStream::with_output(
        server,
        Arc::clone(&log),
    )))
    .expect("scripted SMTP handshake");
    let recipients = vec!["to@example.com".to_string()];
    let message = build_message("user@example.com", &recipients, "hi", "body");
    let error = match session.send_message(
        "user@example.com",
        "",
        Some("token-123"),
        &recipients,
        &message,
    ) {
        Ok(()) => panic!("rejected token must fail"),
        Err(error) => error,
    };
    assert!(error.contains("XOAUTH2 rejected"), "{error}");
    drop(session.reader.into_inner());
    let output = MockStream::rendered(&log);
    assert!(output.contains("AUTH XOAUTH2 "), "{output}");
    assert!(output.ends_with("\r\n\r\n"), "{output}");
    assert!(!output.contains("MAIL FROM"), "{output}");
}

#[test]
fn oauth_accounts_authenticate_imap_and_send_smtp_over_plaintext_loopback() {
    let imap_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind IMAP");
    let imap_port = imap_listener.local_addr().expect("addr").port();
    let imap = std::thread::spawn(move || {
        let (mut stream, _) = imap_listener.accept().expect("accept IMAP");
        stream.write_all(b"* OK ready\r\n").expect("greeting");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut line = String::new();
        reader.read_line(&mut line).expect("AUTHENTICATE");
        assert_eq!(line.trim_end(), "a1 AUTHENTICATE XOAUTH2");
        stream.write_all(b"+\r\n").expect("continuation");
        line.clear();
        reader.read_line(&mut line).expect("SASL response");
        let decoded =
            decode_base64_lenient(line.trim_end().as_bytes()).expect("base64 SASL response");
        assert_eq!(
            String::from_utf8(decoded).expect("utf8 payload"),
            "user=user@example.com\x01auth=Bearer token-123\x01\x01"
        );
        stream.write_all(b"a1 OK logged in\r\n").expect("login ok");
    });
    let mut imap_cfg = oauth_config();
    imap_cfg.imap_host = Some("127.0.0.1".into());
    imap_cfg.imap_port = imap_port;
    imap_cfg.imap_security = EmailSecurity::Plaintext;
    let session = ImapSession::login(&imap_cfg, "127.0.0.1").expect("OAuth IMAP login");
    drop(session);
    imap.join().expect("IMAP thread");

    let smtp_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind SMTP");
    let smtp_port = smtp_listener.local_addr().expect("addr").port();
    let smtp = std::thread::spawn(move || {
        let (mut stream, _) = smtp_listener.accept().expect("accept SMTP");
        stream.write_all(b"220 smtp ready\r\n").expect("greeting");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut line = String::new();
        reader.read_line(&mut line).expect("EHLO");
        assert!(line.starts_with("EHLO "), "{line}");
        stream
            .write_all(b"250-localhost\r\n250 AUTH XOAUTH2\r\n")
            .expect("ehlo ok");
        line.clear();
        reader.read_line(&mut line).expect("AUTH XOAUTH2");
        let encoded = line
            .trim_end()
            .strip_prefix("AUTH XOAUTH2 ")
            .expect("AUTH XOAUTH2 initial response");
        let decoded = decode_base64_lenient(encoded.as_bytes()).expect("base64 SASL payload");
        assert_eq!(
            String::from_utf8(decoded).expect("utf8 payload"),
            "user=user@example.com\x01auth=Bearer token-123\x01\x01"
        );
        stream
            .write_all(b"235 2.7.0 Authentication successful\r\n")
            .expect("auth ok");
        line.clear();
        reader.read_line(&mut line).expect("MAIL FROM");
        assert!(line.starts_with("MAIL FROM:<user@example.com>"), "{line}");
        stream.write_all(b"250 2.1.0 Ok\r\n").expect("mail ok");
        line.clear();
        reader.read_line(&mut line).expect("RCPT TO");
        assert!(line.starts_with("RCPT TO:<to@example.com>"), "{line}");
        stream.write_all(b"250 2.1.5 Ok\r\n").expect("rcpt ok");
        line.clear();
        reader.read_line(&mut line).expect("DATA");
        assert_eq!(line.trim_end(), "DATA");
        stream.write_all(b"354 End data\r\n").expect("data prompt");
        loop {
            line.clear();
            reader.read_line(&mut line).expect("message line");
            if line == ".\r\n" || line == ".\n" {
                break;
            }
        }
        stream
            .write_all(b"250 2.0.0 Ok queued\r\n")
            .expect("queued");
        line.clear();
        reader.read_line(&mut line).expect("QUIT");
        assert_eq!(line.trim_end(), "QUIT");
        stream.write_all(b"221 Bye\r\n").expect("bye");
    });
    let mut smtp_cfg = oauth_config();
    smtp_cfg.smtp_host = Some("127.0.0.1".into());
    smtp_cfg.smtp_port = smtp_port;
    smtp_cfg.smtp_security = EmailSecurity::Plaintext;
    let tool = EmailTool::new(Limits::default(), smtp_cfg);
    let result = tool.call(Call::new(
        "oauth-send",
        "email",
        json!({"action":"send","to":["to@example.com"],"subject":"hi","body":"x"}),
        "/ws",
    ));
    assert!(!result.is_error, "{result:?}");
    smtp.join().expect("SMTP thread");
}

#[test]
fn parses_imap_list_and_search_responses() {
    let list = "* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n\
                    * LIST (\\Sent) NIL Sent\r\n\
                    * LIST (\\Drafts) \"/\" \"My \\\"Quoted\\\" Mail\"\r\n";
    let names: Vec<String> = list.lines().filter_map(parse_list_line).collect();
    assert_eq!(names, vec!["INBOX", "Sent", "My \"Quoted\" Mail"]);
    let search = "* SEARCH 2 7 15\r\na3 OK UID SEARCH completed\r\n";
    assert_eq!(parse_search_uids(search), vec![2, 7, 15]);
    assert_eq!(literal_size("* 1 FETCH (BODY[] {42}\r\n"), Some(42));
    assert_eq!(literal_size("* 1 FETCH (BODY[] {42+}\r\n"), Some(42));
    assert_eq!(literal_size("a1 OK done\r\n"), None);
}

#[test]
fn decodes_rfc2047_quoted_printable_and_base64_bodies() {
    assert_eq!(decode_rfc2047("=?UTF-8?B?5L2g5aW9?="), "你好");
    assert_eq!(decode_rfc2047("=?UTF-8?Q?Hello_World?="), "Hello World");
    assert_eq!(decode_rfc2047("plain subject"), "plain subject");
    let decoded = decode_quoted_printable(b"line=20one=\r\n=E4=BD=A0");
    assert_eq!(String::from_utf8_lossy(&decoded), "line one你");
    let b64 = h_agent_core::codec::base64_encode_padded(b"hello world");
    assert_eq!(decode_coalesced(&b64), b"hello world");
}

fn decode_coalesced(text: &str) -> Vec<u8> {
    decode_base64_lenient(text.as_bytes()).unwrap_or_default()
}

#[test]
fn extracts_plain_multipart_and_html_body_text() {
    let plain = b"From: a@example.com\r\nSubject: hi\r\n\r\nhello body\r\n";
    let (headers, body) = message_text(plain);
    assert_eq!(headers.get("subject").map(String::as_str), Some("hi"));
    assert_eq!(body, "hello body\r\n");

    let base64_body = h_agent_core::codec::base64_encode_padded(b"encoded text");
    let encoded = format!(
            "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{base64_body}"
        );
    let (_, body) = message_text(encoded.as_bytes());
    assert_eq!(body, "encoded text");

    let html = b"Content-Type: text/html\r\n\r\n<p>Hello <b>HTML</b></p>";
    let (_, body) = message_text(html);
    assert!(body.contains("Hello HTML"), "{body}");

    let multipart = b"Content-Type: multipart/alternative; boundary=\"b1\"\r\n\r\n\
--b1\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nplain part\r\n\
--b1\r\nContent-Type: text/html\r\n\r\n<p>html part</p>\r\n\
--b1--\r\n";
    let (_, body) = message_text(multipart);
    assert_eq!(body, "plain part");
}

#[test]
fn builds_utf8_message_with_encoded_subject_and_dot_stuffing() {
    let message = build_message(
        "user@example.com",
        &["to@example.com".to_string()],
        "你好",
        ".dot line\nsecond",
    );
    assert!(message.contains("To: to@example.com\r\n"), "{message}");
    assert!(message.contains("Subject: =?UTF-8?B?"), "{message}");
    assert!(
        message.contains("Content-Transfer-Encoding: base64"),
        "{message}"
    );
    assert!(header_message_id(&message).starts_with('<'), "{message}");
    let body_start = message.find("\r\n\r\n").expect("body separator") + 4;
    let decoded = decode_base64_lenient(&message.as_bytes()[body_start..]).expect("body base64");
    assert_eq!(String::from_utf8_lossy(&decoded), ".dot line\r\nsecond");
    assert_eq!(dot_stuff(".a\r\n..b\r\nc"), "..a\r\n...b\r\nc");
}

#[test]
fn imap_handshake_and_commands_quote_login_and_mailbox() {
    let server = "* OK ready\r\n\
                      a1 OK logged in\r\n\
                      a2 OK [READ-ONLY] EXAMINE completed\r\n";
    let mut session = ImapSession::handshake(BufReader::new(MockStream::new(server)), &config())
        .expect("scripted IMAP login");
    let response = session
        .command("EXAMINE \"My \\\"Box\\\"\"")
        .expect("scripted EXAMINE");
    assert!(response.text.contains("EXAMINE completed"));
    let output =
        String::from_utf8_lossy(&session.reader.into_inner().output.lock().expect("mock log"))
            .to_string();
    assert!(
        output.contains("a1 LOGIN \"user@example.com\" \"secret\"\r\n"),
        "{output}"
    );
    assert!(
        output.contains("a2 EXAMINE \"My \\\"Box\\\"\"\r\n"),
        "{output}"
    );
}

#[test]
fn smtp_auth_and_data_flow_over_scripted_stream() {
    let server = "220 smtp ready\r\n\
                      250-localhost\r\n250 AUTH LOGIN\r\n\
                      334 VXNlcm5hbWU6\r\n\
                      334 UGFzc3dvcmQ6\r\n\
                      235 2.7.0 Authentication successful\r\n\
                      250 2.1.0 Ok\r\n\
                      250 2.1.5 Ok\r\n\
                      354 End data with <CR><LF>.<CR><LF>\r\n\
                      250 2.0.0 Ok queued\r\n\
                      221 Bye\r\n";
    let mut session = SmtpSession::handshake(BufReader::new(MockStream::new(server)))
        .expect("scripted SMTP greeting");
    let recipients = vec!["to@example.com".to_string()];
    let message = build_message("user@example.com", &recipients, "hi", ".dot line");
    session
        .send_message("user@example.com", "secret", None, &recipients, &message)
        .expect("scripted SMTP send");
    let output =
        String::from_utf8_lossy(&session.reader.into_inner().output.lock().expect("mock log"))
            .to_string();
    assert!(output.contains("AUTH LOGIN\r\n"), "{output}");
    assert!(
        output.contains("MAIL FROM:<user@example.com>\r\n"),
        "{output}"
    );
    assert!(output.contains("RCPT TO:<to@example.com>\r\n"), "{output}");
    assert!(output.contains("DATA\r\n"), "{output}");
    assert!(output.contains("Subject: hi\r\n"), "{output}");
    assert!(
        output.contains("Content-Transfer-Encoding: base64\r\n"),
        "{output}"
    );
    assert!(output.contains("\r\nLmRvdCBsaW5l\r\n"), "{output}");
    assert!(!output.contains("secret"), "{output}");
    assert!(output.contains("QUIT\r\n"), "{output}");
}

#[test]
fn builds_html_alternative_messages_with_and_without_attachments() {
    let plain_only = build_message_with_parts(
        "user@example.com",
        &["to@example.com".to_string()],
        "news",
        "Plain fallback",
        Some("<p>Hello <b>HTML</b></p>"),
        &[],
    );
    assert!(
        plain_only.contains("Content-Type: multipart/alternative; boundary="),
        "{plain_only}"
    );
    assert!(
        plain_only.contains("Content-Type: text/plain; charset=utf-8"),
        "{plain_only}"
    );
    assert!(
        plain_only.contains("Content-Type: text/html; charset=utf-8"),
        "{plain_only}"
    );
    let (_, parsed_plain, parsed_attachments) = parse_message(plain_only.as_bytes());
    assert_eq!(parsed_plain, "Plain fallback");
    assert!(parsed_attachments.is_empty());
    let html_marker =
        "Content-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n";
    let html_start = plain_only.find(html_marker).expect("html part") + html_marker.len();
    let html_end = plain_only[html_start..]
        .find("\r\n--")
        .map(|offset| html_start + offset)
        .expect("html boundary");
    let html =
        decode_base64_lenient(&plain_only.as_bytes()[html_start..html_end]).expect("html base64");
    assert_eq!(String::from_utf8_lossy(&html), "<p>Hello <b>HTML</b></p>");

    let attachments = vec![OutgoingAttachment {
        name: "note.txt".into(),
        content_type: "text/plain".into(),
        bytes: b"attached".to_vec(),
    }];
    let mixed = build_message_with_parts(
        "user@example.com",
        &["to@example.com".to_string()],
        "news",
        "Plain fallback",
        Some("<p>Hello <b>HTML</b></p>"),
        &attachments,
    );
    assert!(
        mixed.contains("Content-Type: multipart/mixed; boundary="),
        "{mixed}"
    );
    assert!(
        mixed.contains("Content-Type: multipart/alternative; boundary="),
        "{mixed}"
    );
    let (_, parsed_plain, parsed_attachments) = parse_message(mixed.as_bytes());
    assert_eq!(parsed_plain, "Plain fallback");
    assert_eq!(parsed_attachments.len(), 1);
    assert_eq!(parsed_attachments[0].name, "note.txt");
    assert_eq!(parsed_attachments[0].bytes, b"attached");
}

#[test]
fn parse_bodies_derives_plain_text_from_html_and_validates_limits() {
    let args: EmailArgs = serde_json::from_value(json!({
        "action": "send",
        "html": "<p>Hello <b>HTML</b></p>"
    }))
    .expect("args");
    let (plain, html) = parse_bodies(&args, "send").expect("html only send");
    assert_eq!(plain, "Hello HTML");
    assert_eq!(html.as_deref(), Some("<p>Hello <b>HTML</b></p>"));

    let empty: EmailArgs = serde_json::from_value(json!({"action": "send"})).expect("args");
    assert!(parse_bodies(&empty, "send")
        .expect_err("send needs body or html")
        .contains("body or html"));
    assert!(
        parse_bodies(&empty, "draft").is_ok(),
        "empty draft parts are checked by draft"
    );
    let too_big: EmailArgs = serde_json::from_value(json!({
        "action": "send",
        "html": "x".repeat(MAX_BODY_BYTES + 1)
    }))
    .expect("args");
    assert!(parse_bodies(&too_big, "send")
        .expect_err("html limit")
        .contains("html exceeds"));
}

#[test]
fn plaintext_imap_and_smtp_skip_tls_and_complete_their_flows() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind IMAP");
    let port = listener.local_addr().expect("addr").port();
    let imap = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept IMAP");
        stream.write_all(b"* OK ready\r\n").expect("greeting");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut line = String::new();
        reader.read_line(&mut line).expect("LOGIN line");
        assert!(line.contains("LOGIN"), "{line}");
        stream
            .write_all(b"a1 OK logged in\r\n")
            .expect("login reply");
        line.clear();
        reader.read_line(&mut line).expect("SEARCH line");
        assert!(line.contains("EXAMINE \"INBOX\""), "{line}");
        stream
            .write_all(b"a2 OK [READ-ONLY] EXAMINE completed\r\n")
            .expect("examine reply");
        line.clear();
        reader.read_line(&mut line).expect("UID SEARCH line");
        assert!(
            line.contains("UID SEARCH FROM \"alice@example.com\" SINCE 01-Jan-2024"),
            "{line}"
        );
        stream
            .write_all(b"* SEARCH 9\r\na3 OK UID SEARCH completed\r\n")
            .expect("search reply");
        line.clear();
        reader.read_line(&mut line).expect("FETCH line");
        assert!(line.contains("UID FETCH 9"), "{line}");
        stream
            .write_all(
                b"* 9 FETCH (UID 9 BODY[HEADER.FIELDS (FROM TO SUBJECT DATE MESSAGE-ID)] {17}\r\n",
            )
            .expect("fetch literal head");
        stream
            .write_all(b"From: a@b.com\r\n\r\n)\r\na4 OK FETCH completed\r\n")
            .expect("fetch literal body");
    });
    let mut cfg = config();
    cfg.imap_host = Some("127.0.0.1".into());
    cfg.imap_port = port;
    cfg.imap_security = EmailSecurity::Plaintext;
    let tool = EmailTool::new(Limits::default(), cfg);
    let result = tool.call(Call::new(
        "search",
        "email",
        json!({"action":"search","query":"from:alice@example.com since:2024-01-01"}),
        "/ws",
    ));
    assert!(!result.is_error, "{result:?}");
    assert_eq!(
        result.meta.get("criteria"),
        Some(&json!("FROM \"alice@example.com\" SINCE 01-Jan-2024"))
    );
    imap.join().expect("IMAP thread");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind SMTP");
    let port = listener.local_addr().expect("addr").port();
    let smtp = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept SMTP");
        stream.write_all(b"220 smtp ready\r\n").expect("greeting");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut line = String::new();
        let reply = |stream: &mut std::net::TcpStream, reply: &[u8]| {
            stream.write_all(reply).expect("smtp reply");
        };
        reader.read_line(&mut line).expect("EHLO");
        assert!(line.starts_with("EHLO "), "{line}");
        reply(&mut stream, b"250-localhost\r\n250 AUTH LOGIN\r\n");
        line.clear();
        reader.read_line(&mut line).expect("AUTH LOGIN");
        assert_eq!(line.trim_end(), "AUTH LOGIN");
        reply(&mut stream, b"334 VXNlcm5hbWU6\r\n");
        line.clear();
        reader.read_line(&mut line).expect("user");
        assert_eq!(line.trim_end(), "dXNlckBleGFtcGxlLmNvbQ==");
        reply(&mut stream, b"334 UGFzc3dvcmQ6\r\n");
        line.clear();
        reader.read_line(&mut line).expect("password");
        assert_eq!(line.trim_end(), "c2VjcmV0");
        reply(&mut stream, b"235 2.7.0 Authentication successful\r\n");
        line.clear();
        reader.read_line(&mut line).expect("MAIL FROM");
        assert!(line.starts_with("MAIL FROM:<user@example.com>"), "{line}");
        reply(&mut stream, b"250 2.1.0 Ok\r\n");
        line.clear();
        reader.read_line(&mut line).expect("RCPT TO");
        assert!(line.starts_with("RCPT TO:<to@example.com>"), "{line}");
        reply(&mut stream, b"250 2.1.5 Ok\r\n");
        line.clear();
        reader.read_line(&mut line).expect("DATA");
        assert_eq!(line.trim_end(), "DATA");
        reply(&mut stream, b"354 End data\r\n");
        loop {
            line.clear();
            reader.read_line(&mut line).expect("message line");
            if line == ".\r\n" || line == ".\n" {
                break;
            }
        }
        reply(&mut stream, b"250 2.0.0 Ok queued\r\n");
        line.clear();
        reader.read_line(&mut line).expect("QUIT");
        assert_eq!(line.trim_end(), "QUIT");
        reply(&mut stream, b"221 Bye\r\n");
    });
    let mut cfg = config();
    cfg.smtp_host = Some("127.0.0.1".into());
    cfg.smtp_port = port;
    cfg.smtp_security = EmailSecurity::Plaintext;
    let tool = EmailTool::new(Limits::default(), cfg);
    let result = tool.call(Call::new(
        "send",
        "email",
        json!({"action":"send","to":["to@example.com"],"subject":"hi","html":"<p>Hello</p>"}),
        "/ws",
    ));
    assert!(!result.is_error, "{result:?}");
    assert_eq!(result.meta.get("html"), Some(&json!(true)));
    smtp.join().expect("SMTP thread");
}

#[test]
fn email_tool_rejects_bad_args_before_network_access() {
    let tool = EmailTool::new(Limits::default(), config());
    assert_eq!(tool.spec().name, "email");
    let call = Call::new("c1", "email", json!({"action":"read"}), "/ws");
    let result = tool.call(call);
    assert!(result.is_error, "{result:?}");
    assert_eq!(result.code, ERR_BAD_ARGS);

    let call = Call::new(
        "c2",
        "email",
        json!({"action":"send","to":["bad\r\nBcc: x@example.com"],"subject":"hi","body":"x"}),
        "/ws",
    );
    let result = tool.call(call);
    assert_eq!(result.code, ERR_BAD_ARGS);

    let mut no_smtp = config();
    no_smtp.smtp_host = None;
    let tool = EmailTool::new(Limits::default(), no_smtp);
    let result = tool.call(Call::new(
        "c3",
        "email",
        json!({"action":"send","to":["to@example.com"],"subject":"hi","body":"x"}),
        "/ws",
    ));
    assert_eq!(result.code, CODE_EMAIL_UNAVAILABLE);
}

#[test]
fn send_receipt_replays_without_sending_twice_and_reads_reject_the_key() {
    let dir = std::env::temp_dir().join(format!(
        "agent-email-receipt-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|time| time.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let mut without_smtp = config();
    without_smtp.smtp_host = None;
    let tool = EmailTool::new(Limits::default(), without_smtp)
        .with_receipts(dir.join("receipts"), "session-1");
    assert!(
        tool.spec().schema["properties"]
            .get("idempotencyKey")
            .is_some(),
        "a receipted email tool must advertise the optional key"
    );

    let args = json!({
        "action": "send",
        "to": ["to@example.com"],
        "subject": "hi",
        "body": "x",
        "idempotencyKey": "mail-1"
    });
    let first = tool.call(Call::new("c1", "email", args.clone(), "/ws"));
    assert_eq!(first.code, CODE_EMAIL_UNAVAILABLE);
    assert_eq!(first.meta.get("idempotentReplay"), Some(&json!(false)));

    let replay = tool.call(Call::new("c2", "email", args, "/ws"));
    assert_eq!(replay.code, CODE_EMAIL_UNAVAILABLE);
    assert_eq!(replay.output, first.output);
    assert_eq!(replay.meta.get("idempotentReplay"), Some(&json!(true)));

    let list = tool.call(Call::new(
        "c3",
        "email",
        json!({"action": "list", "idempotencyKey": "read-1"}),
        "/ws",
    ));
    assert_eq!(list.code, ERR_BAD_ARGS);
    assert!(
        list.output.contains("only applies to write actions"),
        "{}",
        list.output
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parse_message_extracts_attachments_and_rfc2231_filenames() {
    let pdf = h_agent_core::codec::base64_encode_padded(b"%PDF-1.4 sample");
    let blob = h_agent_core::codec::base64_encode_padded(b"abc\0def");
    let raw = format!(
            "From: a@example.com\r\nSubject: report\r\n\
             Content-Type: multipart/mixed; boundary=\"m1\"\r\n\r\n\
             --m1\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSee attached.\r\n\
             --m1\r\nContent-Type: application/pdf; name=\"fallback.pdf\"\r\n\
             Content-Disposition: attachment; filename=\"fallback.pdf\"; filename*=UTF-8''%E6%8A%A5%E5%91%8A.pdf\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{pdf}\r\n\
             --m1\r\nContent-Type: application/octet-stream\r\n\
             Content-Disposition: attachment; filename=\"data.bin\"\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{blob}\r\n\
             --m1--\r\n"
        );
    let (headers, text, attachments) = parse_message(raw.as_bytes());
    assert_eq!(headers.get("subject").map(String::as_str), Some("report"));
    assert_eq!(text, "See attached.");
    assert_eq!(attachments.len(), 2);
    assert_eq!(attachments[0].name, "报告.pdf");
    assert_eq!(attachments[0].content_type, "application/pdf");
    assert_eq!(attachments[0].bytes, b"%PDF-1.4 sample");
    assert_eq!(attachments[1].name, "data.bin");
    assert_eq!(attachments[1].bytes, b"abc\0def");

    assert_eq!(
        select_attachment(&attachments, Some("DATA.BIN"))
            .expect("case-insensitive match")
            .name,
        "data.bin"
    );
    assert!(select_attachment(&attachments, None).is_err());
    assert!(select_attachment(&attachments, Some("missing.pdf")).is_err());
    assert_eq!(
        select_attachment(&attachments[..1], None)
            .expect("single attachment needs no name")
            .name,
        "报告.pdf"
    );
}

#[test]
fn builds_multipart_message_with_attachments_that_parse_back() {
    let attachments = vec![OutgoingAttachment {
        name: "报告.pdf".into(),
        content_type: "application/pdf".into(),
        bytes: b"%PDF-1.4 body".to_vec(),
    }];
    let message = build_message_with_attachments(
        "user@example.com",
        &["to@example.com".to_string()],
        "report",
        "hello\nworld",
        &attachments,
    );
    assert!(
        message.contains("Content-Type: multipart/mixed; boundary="),
        "{message}"
    );
    assert!(
            message.contains("Content-Disposition: attachment; filename=\"__.pdf\"; filename*=UTF-8''%E6%8A%A5%E5%91%8A.pdf"),
            "{message}"
        );
    assert!(!message.contains("secret"), "{message}");
    let (_, text, parsed) = parse_message(message.as_bytes());
    assert_eq!(text, "hello\r\nworld");
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].name, "报告.pdf");
    assert_eq!(parsed[0].content_type, "application/pdf");
    assert_eq!(parsed[0].bytes, b"%PDF-1.4 body");
}

#[test]
fn smtp_uses_auth_plain_when_only_plain_is_advertised() {
    assert!(advertises_auth("250-AUTH LOGIN PLAIN", "PLAIN"));
    assert!(advertises_auth("250 AUTH=PLAIN LOGIN", "PLAIN"));
    assert!(!advertises_auth("250 AUTH LOGIN", "PLAIN"));
    let server = "220 smtp ready\r\n\
                      250-localhost\r\n250 AUTH PLAIN\r\n\
                      235 2.7.0 Authentication successful\r\n\
                      250 2.1.0 Ok\r\n\
                      250 2.1.5 Ok\r\n\
                      354 End data\r\n\
                      250 2.0.0 Ok queued\r\n\
                      221 Bye\r\n";
    let mut session = SmtpSession::handshake(BufReader::new(MockStream::new(server)))
        .expect("scripted SMTP greeting");
    let recipients = vec!["to@example.com".to_string()];
    let message = build_message("user@example.com", &recipients, "hi", "body");
    session
        .send_message("user@example.com", "secret", None, &recipients, &message)
        .expect("scripted SMTP PLAIN send");
    let output =
        String::from_utf8_lossy(&session.reader.into_inner().output.lock().expect("mock log"))
            .to_string();
    assert!(!output.contains("AUTH LOGIN\r\n"), "{output}");
    let line = output
        .lines()
        .find(|line| line.starts_with("AUTH PLAIN "))
        .expect("AUTH PLAIN line");
    let token = line.trim_start_matches("AUTH PLAIN ");
    let decoded = decode_base64_lenient(token.as_bytes()).expect("PLAIN token");
    assert_eq!(
        String::from_utf8_lossy(&decoded),
        "\0user@example.com\0secret"
    );
    assert!(!output.contains("secret\r\n"), "{output}");
}

#[test]
fn imap_append_sends_literal_after_continuation_and_write_commands_flow() {
    let server = "* OK ready\r\n\
                      a1 OK logged in\r\n\
                      + Ready for literal data\r\n\
                      a2 OK [APPENDUID 1 42] APPEND completed\r\n\
                      a3 OK [READ-WRITE] SELECT completed\r\n\
                      a4 OK UID STORE completed\r\n\
                      a5 OK UID EXPUNGE completed\r\n\
                      a6 OK UID MOVE completed\r\n";
    let mut session = ImapSession::handshake(BufReader::new(MockStream::new(server)), &config())
        .expect("scripted IMAP login");
    session
        .append("\"Drafts\"", "\\Draft", b"hello draft")
        .expect("scripted APPEND");
    session
        .command("SELECT \"INBOX\"")
        .expect("scripted SELECT");
    session
        .command("UID STORE 7 +FLAGS.SILENT (\\Seen)")
        .expect("scripted STORE");
    session
        .command("UID EXPUNGE 7")
        .expect("scripted UID EXPUNGE");
    session
        .command("UID MOVE 7 \"Archive\"")
        .expect("scripted UID MOVE");
    let output =
        String::from_utf8_lossy(&session.reader.into_inner().output.lock().expect("mock log"))
            .to_string();
    assert!(
        output.contains("a2 APPEND \"Drafts\" (\\Draft) {11}\r\n"),
        "{output}"
    );
    assert!(output.contains("\r\nhello draft\r\n"), "{output}");
    assert!(output.contains("a3 SELECT \"INBOX\"\r\n"), "{output}");
    assert!(
        output.contains("a4 UID STORE 7 +FLAGS.SILENT (\\Seen)\r\n"),
        "{output}"
    );
    assert!(output.contains("a5 UID EXPUNGE 7\r\n"), "{output}");
    assert!(output.contains("a6 UID MOVE 7 \"Archive\"\r\n"), "{output}");
}

#[test]
fn workspace_attachment_io_rejects_traversal_and_reads_files() {
    let workspace = std::env::temp_dir().join(format!(
        "agent-email-attachments-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|time| time.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&workspace);
    std::fs::create_dir_all(&workspace).expect("temp workspace");
    let workspace_text = workspace.to_string_lossy().to_string();
    let (relative, saved) = write_workspace_file(&workspace_text, "nested/report.pdf", b"pdf-data")
        .expect("safe write");
    assert_eq!(relative, "nested/report.pdf");
    assert_eq!(std::fs::read(&saved).expect("saved bytes"), b"pdf-data");
    assert!(write_workspace_file(&workspace_text, "../escape.pdf", b"x").is_err());
    assert!(write_workspace_file(&workspace_text, "/abs/path.pdf", b"x").is_err());
    assert!(write_workspace_file(&workspace_text, "nested/../../escape.pdf", b"x").is_err());

    std::fs::write(workspace.join("notes.txt"), b"hello notes").expect("notes file");
    let loaded = load_outgoing_attachments(&workspace_text, Some(&["notes.txt".to_string()]))
        .expect("load attachment");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].name, "notes.txt");
    assert_eq!(loaded[0].content_type, "text/plain");
    assert_eq!(loaded[0].bytes, b"hello notes");
    assert!(
        load_outgoing_attachments(&workspace_text, Some(&["../notes.txt".to_string()])).is_err()
    );
    assert!(
        load_outgoing_attachments(&workspace_text, Some(&["missing.txt".to_string()])).is_err()
    );
    assert!(load_outgoing_attachments(&workspace_text, Some(&["nested".to_string()])).is_err());

    let mut without_imap = config();
    without_imap.imap_host = None;
    let tool = EmailTool::new(Limits::default(), without_imap.clone());
    for args in [
        json!({"action":"draft","body":"x"}),
        json!({"action":"mark","uid":"1","seen":true}),
        json!({"action":"move","uid":"1","target":"Archive"}),
        json!({"action":"delete","uid":"1"}),
        json!({"action":"attachment","uid":"1","path":"out.bin"}),
    ] {
        let result = tool.call(Call::new("c", "email", args, &workspace_text));
        assert_eq!(result.code, CODE_EMAIL_UNAVAILABLE, "{result:?}");
    }
    let tool = EmailTool::new(Limits::default(), config());
    let result = tool.call(Call::new(
        "c-draft-empty",
        "email",
        json!({"action":"draft"}),
        &workspace_text,
    ));
    assert_eq!(result.code, ERR_BAD_ARGS, "{result:?}");
    let result = tool.call(Call::new(
            "c-send-escape",
            "email",
            json!({"action":"send","to":["to@example.com"],"subject":"hi","body":"x","attachments":["../escape.txt"]}),
            &workspace_text,
        ));
    assert_eq!(result.code, ERR_BAD_ARGS, "{result:?}");
    let _ = std::fs::remove_dir_all(&workspace);
}

fn scripted_imap(
    capabilities: &'static str,
    commands: Vec<&'static str>,
) -> (u16, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind scripted IMAP");
    let port = listener.local_addr().expect("addr").port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept scripted IMAP");
        stream.write_all(b"* OK ready\r\n").expect("greeting");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut line = String::new();
        reader.read_line(&mut line).expect("LOGIN");
        assert!(line.starts_with("a1 LOGIN "), "{line}");
        stream.write_all(b"a1 OK logged in\r\n").expect("login ok");
        line.clear();
        reader.read_line(&mut line).expect("CAPABILITY");
        assert_eq!(line.trim_end(), "a2 CAPABILITY");
        stream
            .write_all(
                format!("* CAPABILITY {capabilities}\r\na2 OK CAPABILITY completed\r\n").as_bytes(),
            )
            .expect("capability ok");
        for (index, expected) in commands.iter().enumerate() {
            let tag = format!("a{}", index + 3);
            line.clear();
            reader.read_line(&mut line).expect("command");
            assert_eq!(line.trim_end(), format!("{tag} {expected}"));
            stream
                .write_all(format!("{tag} OK completed\r\n").as_bytes())
                .expect("command ok");
        }
    });
    (port, server)
}

fn plaintext_config(port: u16) -> EmailConfig {
    let mut cfg = config();
    cfg.imap_host = Some("127.0.0.1".into());
    cfg.imap_port = port;
    cfg.imap_security = EmailSecurity::Plaintext;
    cfg
}

#[test]
fn imap_capabilities_parse_untagged_and_bracket_forms() {
    let server = "* OK ready\r\na1 OK logged in\r\n* CAPABILITY imap4rev1 move uidplus\r\na2 OK CAPABILITY completed\r\n";
    let mut session = ImapSession::handshake(BufReader::new(MockStream::new(server)), &config())
        .expect("scripted handshake");
    assert!(session.capabilities.is_empty());
    session.ensure_capabilities();
    assert!(session.has_capability("MOVE"));
    assert!(session.has_capability("uidplus"));
    assert!(!session.has_capability("IDLE"));

    let bracketed =
        "* OK ready\r\na1 OK logged in\r\na2 OK [CAPABILITY IMAP4rev1 UIDPLUS] done\r\n";
    let mut session = ImapSession::handshake(BufReader::new(MockStream::new(bracketed)), &config())
        .expect("scripted handshake");
    session.ensure_capabilities();
    assert!(session.has_capability("UIDPLUS"));
    assert!(!session.has_capability("MOVE"));

    let refused = "* OK ready\r\na1 OK logged in\r\na2 NO CAPABILITY refused\r\n";
    let mut session = ImapSession::handshake(BufReader::new(MockStream::new(refused)), &config())
        .expect("scripted handshake");
    session.ensure_capabilities();
    assert!(!session.has_capability("MOVE"));
    assert!(!session.has_capability("UIDPLUS"));
}

#[test]
fn move_falls_back_to_copy_store_and_expunge_without_move_capability() {
    let (port, server) = scripted_imap(
        "IMAP4rev1 UIDPLUS",
        vec![
            "SELECT \"INBOX\"",
            "UID COPY 7 \"Archive\"",
            "UID STORE 7 +FLAGS.SILENT (\\Deleted)",
            "UID EXPUNGE 7",
        ],
    );
    let tool = EmailTool::new(Limits::default(), plaintext_config(port));
    let result = tool.call(Call::new(
        "m1",
        "email",
        json!({"action":"move","uid":"7","target":"Archive"}),
        "/ws",
    ));
    server.join().expect("IMAP server");
    assert!(!result.is_error, "{result:?}");
    assert_eq!(result.meta.get("mechanism"), Some(&json!("copy+delete")));
    assert!(result.output.contains("Moved UID 7"), "{}", result.output);
}

#[test]
fn move_uses_uid_move_when_advertised() {
    let (port, server) = scripted_imap(
        "IMAP4rev1 MOVE UIDPLUS",
        vec!["SELECT \"INBOX\"", "UID MOVE 7 \"Archive\""],
    );
    let tool = EmailTool::new(Limits::default(), plaintext_config(port));
    let result = tool.call(Call::new(
        "m2",
        "email",
        json!({"action":"move","uid":"7","target":"Archive"}),
        "/ws",
    ));
    server.join().expect("IMAP server");
    assert!(!result.is_error, "{result:?}");
    assert_eq!(result.meta.get("mechanism"), Some(&json!("move")));
}

#[test]
fn delete_falls_back_to_mailbox_expunge_without_uidplus() {
    let (port, server) = scripted_imap(
        "IMAP4rev1",
        vec![
            "SELECT \"INBOX\"",
            "UID STORE 9 +FLAGS.SILENT (\\Deleted)",
            "EXPUNGE",
        ],
    );
    let tool = EmailTool::new(Limits::default(), plaintext_config(port));
    let result = tool.call(Call::new(
        "d1",
        "email",
        json!({"action":"delete","uid":"9"}),
        "/ws",
    ));
    server.join().expect("IMAP server");
    assert!(!result.is_error, "{result:?}");
    assert_eq!(result.meta.get("expunge"), Some(&json!("mailbox")));
}

#[test]
fn delete_uses_uid_expunge_when_uidplus_is_advertised() {
    let (port, server) = scripted_imap(
        "IMAP4rev1 UIDPLUS",
        vec![
            "SELECT \"INBOX\"",
            "UID STORE 9 +FLAGS.SILENT (\\Deleted)",
            "UID EXPUNGE 9",
        ],
    );
    let tool = EmailTool::new(Limits::default(), plaintext_config(port));
    let result = tool.call(Call::new(
        "d2",
        "email",
        json!({"action":"delete","uid":"9"}),
        "/ws",
    ));
    server.join().expect("IMAP server");
    assert!(!result.is_error, "{result:?}");
    assert_eq!(result.meta.get("expunge"), Some(&json!("uid")));
}

#[test]
fn host_validation_accepts_ipv6_literals_and_rejects_bad_hosts() {
    assert!(valid_host("[::1]"));
    assert!(valid_host("[2001:db8::1]"));
    assert!(valid_host("::1"));
    assert!(valid_host("imap.example.com"));
    assert!(valid_host("127.0.0.1"));
    for bad in [
        "",
        "[::1",
        "::1]",
        "[not-an-ip]",
        "[127.0.0.1]",
        "bad host",
        "host:993",
        ".example.com",
        "example.com.",
    ] {
        assert!(!valid_host(bad), "{bad:?}");
    }
    assert_eq!(host_in_url("[::1]"), "[::1]");
    assert_eq!(host_in_url("::1"), "[::1]");
    assert_eq!(host_in_url("imap.example.com"), "imap.example.com");
    assert_eq!(host_for_tls("[::1]"), "::1");
    assert_eq!(host_for_tls("imap.example.com"), "imap.example.com");
}

#[test]
fn plaintext_imap_connects_over_bracketed_ipv6_loopback() {
    let Ok(listener) = std::net::TcpListener::bind("[::1]:0") else {
        return;
    };
    let port = listener.local_addr().expect("addr").port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept IPv6 IMAP");
        stream.write_all(b"* OK ready\r\n").expect("greeting");
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut line = String::new();
        reader.read_line(&mut line).expect("LOGIN");
        assert!(line.starts_with("a1 LOGIN "), "{line}");
        stream.write_all(b"a1 OK logged in\r\n").expect("login ok");
    });
    let mut cfg = plaintext_config(port);
    cfg.imap_host = Some("[::1]".into());
    let session = ImapSession::login(&cfg, "[::1]").expect("IPv6 loopback IMAP login");
    assert_eq!(session.tag, 1);
    server.join().expect("IPv6 IMAP server");
}
