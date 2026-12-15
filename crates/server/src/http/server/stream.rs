//! WebSocket session stream: upgrade, backlog, live events, ping/pong.

use super::*;

impl Server {
    /// Handle a WebSocket upgrade. Returns `Ok(None)` once the socket has been
    /// hijacked; the caller must not write another HTTP response to it. Policy
    /// failures before the upgrade stay ordinary HTTP statuses (401/403/400).
    pub(super) fn handle_stream(
        &self,
        request: &Request,
        stream: &mut TcpStream,
        id: &str,
    ) -> ApiResult<Option<Response>> {
        // Auth and protocol were already checked in dispatch. Origin and method
        // are re-checked here because a WS client is a browser crossing origins.
        if let Some(reason) = upgrade_allowed(request) {
            return Err(ApiFailure::bad("not a valid WebSocket upgrade")
                .with_details(json!({ "reason": reason })));
        }
        if !self.origin_allowed(request) {
            return Err(
                ApiFailure::new(403, code::FORBIDDEN, "missing or foreign Origin header")
                    .with_details(json!({ "origin": request.header("Origin").unwrap_or("") })),
            );
        }
        let after = match request.query("after") {
            None => 0,
            Some(value) => value
                .parse::<u64>()
                .map_err(|_| ApiFailure::bad("after must be a non-negative integer"))?,
        };
        let state = self.fold_session(id).map_err(fold_failure)?;
        self.ws_upgrade(request, stream)?;

        self.run_stream(stream, &state, after);
        Ok(None)
    }

    /// Check what a WebSocket upgrade from a browser must satisfy, then write
    /// the 101. Split out because the terminal is the second socket this server
    /// offers and the handshake is the part that must not diverge: a browser
    /// refuses a connection whose `Sec-WebSocket-Accept` is one byte wrong.
    pub(super) fn ws_upgrade(&self, request: &Request, stream: &mut TcpStream) -> ApiResult<()> {
        // Auth and protocol were already checked in dispatch. Origin and method
        // are re-checked here because a WS client is a browser crossing origins.
        if let Some(reason) = upgrade_allowed(request) {
            return Err(ApiFailure::bad("not a valid WebSocket upgrade")
                .with_details(json!({ "reason": reason })));
        }
        if !self.origin_allowed(request) {
            return Err(
                ApiFailure::new(403, code::FORBIDDEN, "missing or foreign Origin header")
                    .with_details(json!({ "origin": request.header("Origin").unwrap_or("") })),
            );
        }
        let key = request.header("Sec-WebSocket-Key").unwrap_or("").trim();
        let mut handshake_input = key.as_bytes().to_vec();
        handshake_input.extend_from_slice(WS_GUID.as_bytes());
        let accept = base64_encode_padded(&sha1(&handshake_input));
        // RFC 6455 §4.2.2: once the server selects a subprotocol it must name it
        // in the response, or the browser fails the connection itself.
        let selected = match ws_subprotocol(request) {
            Some(_) => format!("Sec-WebSocket-Protocol: {WS_SUBPROTOCOL}\r\n"),
            None => String::new(),
        };
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\n\
             {selected}\
             X-HAIJIWE-Protocol: 1\r\n\r\n"
        );
        stream
            .write_all(response.as_bytes())
            .and_then(|_| stream.flush())
            .map_err(|error| {
                ApiFailure::new(
                    500,
                    code::INTERNAL,
                    format!("could not complete the WebSocket handshake: {error}"),
                )
            })
    }
}

impl Server {
    /// Snapshot first, then the backlog in (after, cur], then events that arrive
    /// while the socket is open. The file is the only publisher: polling it on
    /// the configured interval keeps live delivery in step with every writer,
    /// including other processes appending to the same log.
    fn run_stream(&self, stream: &mut TcpStream, state: &SessionState, after: u64) {
        let snapshot = SnapshotFrame {
            kind: kind::SNAPSHOT.to_string(),
            protocol: VERSION,
            last_seq: state.last_seq,
            session: state.stream_session(),
        };
        if send_ws_json(stream, &snapshot).is_err() {
            return;
        }
        let mut cursor = after.max(state.last_seq);
        let mut tail = match Tail::open(&state.path) {
            Ok(tail) => tail,
            Err(_) => {
                close_ws(stream, 1011, "session log unreadable");
                return;
            }
        };
        let (backlog, mut tail_offset) = match tail.read_after(0) {
            Ok(backlog) => backlog,
            Err(_) => {
                close_ws(stream, 1011, "session log unreadable");
                return;
            }
        };
        for (seq, value) in backlog.into_iter().filter_map(|value| {
            value
                .get("seq")
                .and_then(Value::as_u64)
                .map(|seq| (seq, value))
        }) {
            if seq <= after || seq > cursor {
                continue;
            }
            let frame = EventFrame {
                kind: kind::EVENT.to_string(),
                protocol: VERSION,
                event: value,
            };
            if send_ws_json(stream, &frame).is_err() {
                return;
            }
        }

        let poll = self.shared.options.poll_interval;
        let ping = self.shared.options.ping_interval;
        let delta_interval = self.shared.options.delta_interval;
        let mut last_ping = Instant::now();
        let mut missed_pongs = 0u32;
        let mut delta_clock = Instant::now();
        let read_timeout = poll.max(Duration::from_millis(10));
        let _ = stream.set_read_timeout(Some(read_timeout));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

        loop {
            if self.shared.stopping.load(Ordering::Acquire) {
                close_ws(stream, 1000, "server shutting down");
                return;
            }

            // Drain advisory deltas on the batch interval. The authoritative
            // text still arrives as an assistant/message event; losing a delta
            // never changes what is stored.
            if delta_clock.elapsed() >= delta_interval {
                let pending: Vec<(u32, u32, u64, String, String)> = {
                    let mut shared = lock_state(&self.shared.state);
                    // A delta is advisory, but its seq is the seq its backing
                    // assistant/message will take, not the last durable seq. A
                    // client that is caught up already holds `last_seq`, and the
                    // stream machine drops any delta with `seq <= lastSeq`; using
                    // the current last seq therefore dropped every frame until
                    // the final event arrived. The next seq keeps the delta alive
                    // and lets the event replace it when it lands (api.md §4.8).
                    let delta_seq = self.last_seq(&state.id).saturating_add(1);
                    let queue = shared.deltas.entry(state.id.clone()).or_default();
                    queue
                        .drain(..)
                        .map(|(turn, step, text, reasoning)| {
                            (turn, step, delta_seq, text, reasoning)
                        })
                        .collect()
                };
                for (turn, step, seq, text, reasoning) in pending {
                    let frame = DeltaFrame {
                        kind: kind::DELTA.to_string(),
                        protocol: VERSION,
                        turn,
                        step,
                        seq,
                        text,
                        reasoning,
                    };
                    if send_ws_json(stream, &frame).is_err() {
                        return;
                    }
                }
                delta_clock = Instant::now();
            }

            // Tail the log: anything past the cursor is a live event.
            let new_events = match tail.read_after(tail_offset) {
                Ok((values, next_offset)) => {
                    tail_offset = next_offset;
                    values
                }
                Err(_) => {
                    close_ws(stream, 1011, "session log unreadable");
                    return;
                }
            };
            for value in new_events {
                let Some(seq) = value.get("seq").and_then(Value::as_u64) else {
                    continue;
                };
                if seq <= cursor {
                    continue;
                }
                cursor = seq;
                let frame = EventFrame {
                    kind: kind::EVENT.to_string(),
                    protocol: VERSION,
                    event: value,
                };
                if send_ws_json(stream, &frame).is_err() {
                    return;
                }
            }

            if last_ping.elapsed() >= ping {
                if missed_pongs >= 2 {
                    // A missed keepalive is a clean drop, not a server failure:
                    // api.md §4.8 pins 1000 for this case. 1011 is for a real
                    // server failure or a client too slow to read.
                    close_ws(stream, 1000, "client did not answer pings");
                    return;
                }
                missed_pongs += 1;
                // The server's 30 s liveness probe is an RFC 6455 control ping,
                // not a JSON text frame. Control pongs arrive as ClientFrame::Pong.
                if write_ws_frame(stream, OP_PING, &[]).is_err() {
                    return;
                }
                last_ping = Instant::now();
            }

            match read_client_frame(stream) {
                Ok(ClientFrame::Text(bytes)) => {
                    let parsed: Option<Value> = serde_json::from_slice(&bytes).ok();
                    match parsed.and_then(|value| {
                        value
                            .get("kind")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    }) {
                        Some(kind) if kind == kind::PING => {
                            let pong = PongFrame {
                                kind: kind::PONG.to_string(),
                                protocol: VERSION,
                            };
                            if send_ws_json(stream, &pong).is_err() {
                                return;
                            }
                        }
                        Some(kind) if kind == kind::PONG => missed_pongs = 0,
                        _ => {
                            close_ws(stream, 1002, "unsupported text frame");
                            return;
                        }
                    }
                }
                Ok(ClientFrame::Ping) => {
                    if write_ws_frame(stream, OP_PONG, &[]).is_err() {
                        return;
                    }
                }
                Ok(ClientFrame::Pong) => missed_pongs = 0,
                Ok(ClientFrame::Close) => {
                    close_ws(stream, 1000, "");
                    return;
                }
                Ok(ClientFrame::Unsupported) => {
                    close_ws(stream, 1002, "unsupported frame");
                    return;
                }
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        || error.kind() == io::ErrorKind::TimedOut => {}
                Err(_) => return,
            }
        }
    }

    // -----------------------------------------------------------------------
    // Static UI. Hash-routed apps request /some/route on refresh; a missing
    // file falls back to index.html rather than a 404. /api/* is routed before
    // this method in dispatch and can never be swallowed by the fallback.
    // -----------------------------------------------------------------------
    pub(super) fn serve_static(&self, request: &Request) -> Response {
        if request.method != "GET" && request.method != "HEAD" {
            return method_not_allowed("GET, HEAD").into_response();
        }
        let head_only = request.method == "HEAD";
        let relative = request.path.trim_start_matches('/');
        let clean = clean_static_path(relative);
        let is_asset = clean.starts_with("assets/");
        let cache = if is_asset {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        let mut response = match &self.shared.assets {
            StaticAssets::Dir(root) => match safe_static_file(root, &clean) {
                Some(path) => match fs::read(&path) {
                    Ok(bytes) => maybe_gzip(request, static_response(&clean, bytes, head_only)),
                    Err(_) => maybe_gzip(
                        request,
                        static_response("index.html", shell_bytes(root), head_only),
                    ),
                },
                None => maybe_gzip(
                    request,
                    static_response("index.html", shell_bytes(root), head_only),
                ),
            },
            StaticAssets::Embedded => {
                let lookup = if clean.is_empty() {
                    "index.html"
                } else {
                    clean.as_str()
                };
                match EMBEDDED_ASSETS.iter().find(|(name, _)| *name == lookup) {
                    Some((_, bytes)) => {
                        maybe_gzip(request, static_response(lookup, bytes.to_vec(), head_only))
                    }
                    None => {
                        let shell = EMBEDDED_ASSETS
                            .iter()
                            .find(|(name, _)| *name == "index.html")
                            .map(|(_, bytes)| bytes.to_vec())
                            .unwrap_or_default();
                        maybe_gzip(request, static_response("index.html", shell, head_only))
                    }
                }
            }
        };
        response = response.header("Cache-Control", cache);
        response = response.header("X-Content-Type-Options", "nosniff");
        // The URL `haijiawe web` prints carries the token as a query parameter, and
        // the contract's browser mechanism is the HttpOnly `haijiawe_token` cookie.
        // Nothing bridged the two, so the UI could read history over REST (it
        // sets `Authorization` from the URL) and never open its stream: a
        // browser cannot put a token on a WebSocket handshake. Setting the
        // cookie here is what makes the printed URL work end to end. Only the
        // shell is served this way, and only for a token that matches; a wrong
        // token gets no cookie rather than an error, so the page still loads and
        // the API keeps answering 401.
        if let Some(candidate) = request.query("token") {
            if constant_time_eq(candidate.as_bytes(), self.shared.token.as_bytes()) {
                response = response.header(
                    "Set-Cookie",
                    format!(
                        "{TOKEN_COOKIE}={}; HttpOnly; SameSite=Strict; Path=/",
                        self.shared.token
                    ),
                );
            }
        }
        response
    }
}
