//! Server construction, listen loop, request dispatch, auth, and protocol checks.

use super::*;

/// Upper bound on live socket workers per server. Idle connections are refused
/// above this rather than queued, so a stalled peer can never grow threads
/// without bound while still leaving room for normal browser tabs and SSE.
const MAX_CONCURRENT_CONNECTIONS: usize = 256;

/// Keeps one slot in `Shared::active_connections` until its worker exits.
struct ConnectionGuard {
    shared: Arc<Shared>,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.shared
            .active_connections
            .fetch_sub(1, Ordering::AcqRel);
    }
}

fn reject_overloaded(mut stream: TcpStream) {
    let _ = stream.set_nonblocking(true);
    let _ = std::io::Write::write_all(
        &mut stream,
        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
}

impl Server {
    /// Reserve a worker slot before spawning a socket thread. Idle or stalled
    /// connections hold their slot until the handler returns, so the loopback
    /// listener has a hard ceiling on live threads.
    fn try_acquire_connection(&self) -> Option<ConnectionGuard> {
        let shared = &self.shared;
        shared
            .active_connections
            .try_update(Ordering::AcqRel, Ordering::Acquire, |active| {
                (active < MAX_CONCURRENT_CONNECTIONS).then_some(active + 1)
            })
            .ok()
            .map(|_| ConnectionGuard {
                shared: Arc::clone(shared),
            })
    }

    pub fn new(options: Options) -> Result<Self> {
        if options.data_dir.as_os_str().is_empty() {
            return Err(Error::new(ErrorKind::Invalid, "data_dir is required"));
        }
        let data_dir = abs_path(&options.data_dir);
        fs::create_dir_all(&data_dir)?;
        let log_dir = data_dir.join(SESSIONS_DIR);
        fs::create_dir_all(&log_dir)?;

        let token = match options.token.trim() {
            "" => load_or_create_token(&data_dir)?,
            supplied => supplied.to_string(),
        };

        let assets = match &options.static_source {
            StaticSource::Dir(path) => StaticAssets::Dir(path.clone()),
            StaticSource::Embedded => StaticAssets::Embedded,
        };
        Ok(Self {
            shared: Arc::new(Shared {
                limiter: RateLimiter::new(options.rate_limit),
                options,
                token,
                log_dir,
                started: Instant::now(),
                state: Arc::new(Mutex::new(ServerState::default())),
                session_locks: Mutex::new(HashMap::new()),
                approval_timers: Mutex::new(HashMap::new()),
                writers: Mutex::new(HashMap::new()),
                states: Mutex::new(HashMap::new()),
                event_indexes: Mutex::new(HashMap::new()),
                stopping: AtomicBool::new(false),
                assets,
                active_connections: AtomicUsize::new(0),
            }),
        })
    }

    /// The write lock for one session. Returned as an `Arc` so the caller keeps
    /// the mutex alive while the map entry may be removed by a concurrent
    /// delete; locking the returned value is the critical section.
    pub(super) fn session_lock(&self, id: &str) -> Arc<Mutex<()>> {
        let mut locks = lock_session_locks(&self.shared.session_locks);
        Arc::clone(
            locks
                .entry(id.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    /// The bearer token clients must send. Generated once and persisted under
    /// `data_dir/token` so a restart does not invalidate open browser tabs.
    pub fn token(&self) -> &str {
        &self.shared.token
    }

    /// The bound address, available after `listen_and_serve` starts. Tests poll
    /// this instead of guessing a port when the configured port is 0.
    pub fn addr(&self) -> Option<String> {
        self.shared
            .state
            .lock()
            .ok()
            .and_then(|state| state.addr.clone())
    }

    /// Like `addr`, but an unbound server is an error rather than an Option.
    pub fn bound_addr(&self) -> Result<String> {
        self.addr().ok_or_else(|| {
            Error::new(
                ErrorKind::Conflict,
                "server: not listening yet; call listen_and_serve first",
            )
        })
    }

    /// Graceful stop: the accept loop and the per-session pump threads observe
    /// this flag; in-flight requests finish their current response.
    ///
    /// An in-flight **turn** is cancelled rather than abandoned: the server
    /// flips both the runner's own flag and the `TurnContext` token, then waits
    /// up to five seconds for the workers to append their `turn/end` and leave
    /// the runner map. Without this a Ctrl+C during a model call left an open
    /// turn for the next process to discover as a crash.
    ///
    /// A runner that ignores cancellation keeps the process waiting only for
    /// that bound, then the error says how many are still running. The caller
    /// (the web entry point) is exiting either way, but the log is honest about
    /// what it could close.
    pub fn shutdown(&self) -> Result<()> {
        self.shared.stopping.store(true, Ordering::Release);
        lock_state(&self.shared.state).runs.cancel_all();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let active = lock_state(&self.shared.state).runs.len();
            if active == 0 {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(Error::new(
                    ErrorKind::Conflict,
                    format!("server: shutdown left {active} turn(s) running"),
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Bind and serve on the caller's thread. Only loopback addresses are
    /// accepted: the bearer token travels in a header, so a non-loopback
    /// listener would expose it to every host on the network.
    pub fn listen_and_serve(&self) -> Result<()> {
        let (host, port) = split_addr(&self.shared.options.addr);
        if !is_loopback_host(&host) {
            return Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "server: refusing to bind {:?}: protocol 1 is loopback only",
                    self.shared.options.addr
                ),
            ));
        }
        let listener = TcpListener::bind((host.as_str(), port))
            .map_err(|error| Error::new(ErrorKind::Io, format!("server: bind: {error}")))?;
        self.serve_listener(listener)
    }

    /// Serve a caller-supplied listener. Useful when a test already owns the
    /// socket; the loopback check still applies to the bound address.
    pub fn serve_listener(&self, listener: TcpListener) -> Result<()> {
        let bound = listener
            .local_addr()
            .map_err(|error| Error::new(ErrorKind::Io, format!("server: local_addr: {error}")))?;
        if !is_loopback_ip(bound.ip()) {
            return Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "server: refusing to bind {:?}: protocol 1 is loopback only",
                    bound.to_string()
                ),
            ));
        }
        let mut addr = bound.to_string();
        if let Some(rest) = addr.strip_prefix("0.0.0.0:") {
            addr = format!("127.0.0.1:{rest}");
        }
        if let Ok(mut state) = self.shared.state.lock() {
            state.addr = Some(addr);
        }
        // Non-blocking accept lets shutdown() stop the loop without a
        // cross-thread socket close, which is not portable on Windows.
        listener.set_nonblocking(true)?;
        while !self.shared.stopping.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let Some(slot) = self.try_acquire_connection() else {
                        reject_overloaded(stream);
                        continue;
                    };
                    let worker = self.clone();
                    thread::spawn(move || {
                        let _slot = slot;
                        worker.handle_connection(stream);
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        Ok(())
    }

    pub(super) fn handle_connection(&self, mut stream: TcpStream) {
        // The listener is non-blocking so shutdown can stop the accept loop.
        // Windows can carry that flag into the accepted socket; if it does,
        // the first read returns WouldBlock before the client's request
        // arrives and the server answers a valid request with 400. A worker
        // owns a single connection, so blocking here is the right mode.
        // These three settings are the connection's liveness bound: if the OS
        // refuses them, serving the socket could park a worker forever.
        if stream.set_nonblocking(false).is_err()
            || stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .is_err()
            || stream
                .set_write_timeout(Some(Duration::from_secs(30)))
                .is_err()
        {
            return;
        }

        let peer_loopback = stream
            .peer_addr()
            .map(|addr| is_loopback_ip(addr.ip()))
            .unwrap_or(false);
        let response = if !peer_loopback {
            Some(error_response(
                403,
                code::FORBIDDEN,
                "this API only accepts loopback peers",
                None,
                None,
            ))
        } else {
            match read_request(&mut stream) {
                Ok(request) => self.dispatch(&request, &mut stream),
                Err(_) => Some(error_response(
                    400,
                    code::BAD_REQUEST,
                    "could not read request",
                    None,
                    None,
                )),
            }
        };
        // A WebSocket upgrade has already written its handshake and owns the
        // socket; writing another HTTP response would corrupt the frame stream.
        if let Some(response) = response {
            let _ = response.write_to(&mut stream);
        }
    }

    pub(super) fn dispatch(&self, request: &Request, stream: &mut TcpStream) -> Option<Response> {
        self.route(request, Some(stream))
    }

    /// The whole routing table, with the connection optional.
    ///
    /// `None` is the in-process transport ([`Server::call`]): every route that
    /// only reads and writes values answers exactly as it does on a socket, and
    /// the two that hand the connection to a protocol (`stream`, `terminal`) say
    /// so instead of pretending. One table, so a second transport cannot drift
    /// from the socket's behaviour — and cannot skip `authorize` or the protocol
    /// check by taking this path.
    fn route(&self, request: &Request, stream: Option<&mut TcpStream>) -> Option<Response> {
        if request.path == "/healthz" {
            return Some(
                self.handle_health(request)
                    .unwrap_or_else(|failure| failure.into_response()),
            );
        }
        let is_api = request.path == "/api" || request.path.starts_with("/api/");
        if !is_api {
            return Some(self.serve_static(request));
        }
        // External deliveries and read-only share links carry their own
        // credential (webhook HMAC, IM secret, share token) or are public UI
        // assets; they are dispatched before the process bearer token check.
        {
            let rest = request.path.trim_start_matches("/api/");
            let segments: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
            if let Some(response) = self.public_periphery(request, &segments) {
                return Some(response);
            }
        }
        if let Err(failure) = self
            .authorize(request)
            .and_then(|_| self.check_protocol(request))
        {
            return Some(failure.into_response());
        }
        let rest = request.path.trim_start_matches("/api/");
        let segments: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
        if segments.len() == 3
            && request.method == "GET"
            && (segments[2] == "stream" || segments[2] == "terminal" || segments[2] == "pty")
        {
            let Some(stream) = stream else {
                return Some(error_response(
                    501,
                    code::NOT_IMPLEMENTED,
                    "this route hands the connection to a protocol; answer it on a socket",
                    None,
                    None,
                ));
            };
            return if segments[2] == "stream" {
                match self.handle_stream(request, stream, segments[1]) {
                    Ok(None) => None, // upgraded: handle_stream owns the connection now
                    Ok(Some(response)) => Some(response),
                    Err(failure) => Some(failure.into_response()),
                }
            } else if segments[2] == "pty" {
                match self.handle_pty(request, stream, segments[1]) {
                    Ok(None) => None, // upgraded: handle_pty owns the connection now
                    Ok(Some(response)) => Some(response),
                    Err(failure) => Some(failure.into_response()),
                }
            } else {
                match self.handle_terminal(request, stream, segments[1]) {
                    Ok(None) => None, // upgraded: handle_terminal owns the connection now
                    Ok(Some(response)) => Some(response),
                    Err(failure) => Some(failure.into_response()),
                }
            };
        }
        if segments.len() == 1 && segments[0] == "shutdown" {
            if request.method != "POST" {
                return Some(method_not_allowed("POST").into_response());
            }
            if let Err(failure) = self.prepare_post(request) {
                return Some(failure.into_response());
            }
            // `shutdown` waits up to five seconds for runners to append
            // `turn/end`; answering first keeps the caller from seeing a timeout
            // on a stop that is already in progress.
            let server = self.clone();
            thread::spawn(move || {
                let _ = server.shutdown();
            });
            return Some(Response::json(202, &json!({ "stopping": true })));
        }
        Some(
            self.handle_api(request, &segments)
                .unwrap_or_else(|failure| failure.into_response()),
        )
    }

    /// Answer one request without a socket.
    ///
    /// This is the transport seam, not a second way into the server: `call`
    /// goes through the same table, the same `authorize`, the same protocol
    /// check and the same handlers the socket runs, so a new transport cannot
    /// skip a check by taking this door. What it cannot do is keep a connection
    /// open: `stream` and `terminal` answer `501 not_implemented` here, by name,
    /// instead of hanging or pretending the turn started.
    ///
    /// ```no_run
    /// # use h_agent_server::{api::{Call, Options}, Server};
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let options = Options::default();
    /// let server = Server::new(options)?;
    /// let reply = server.call(Call::get("/healthz"));
    /// assert_eq!(reply.status, 200);
    /// # Ok(())
    /// # }
    /// ```
    pub fn call(&self, call: crate::api::Call) -> crate::api::Reply {
        let request = Request {
            method: call.method,
            path: call.path,
            query: call.query.into_iter().collect(),
            headers: call.headers,
            body: call.body,
        };
        match self.route(&request, None) {
            Some(response) => crate::api::Reply {
                status: response.status,
                headers: response.headers,
                body: response.body,
            },
            // A route that took the connection has already answered 501 when the
            // connection was absent; this arm only guards a future one that
            // upgrades without saying so, so the caller still gets a status.
            None => crate::api::Reply {
                status: 501,
                headers: Vec::new(),
                body: Vec::new(),
            },
        }
    }

    pub(super) fn handle_health(&self, request: &Request) -> ApiResult<Response> {
        if request.method != "GET" {
            return Err(method_not_allowed("GET"));
        }
        // Liveness is public: an unauthenticated caller only sees that the
        // process is alive and which wire protocol it speaks. Build version and
        // uptime stay behind the same token as the rest of the control plane.
        if self.authorize(request).is_err() {
            return Ok(Response::json(
                200,
                &json!({ "status": "ok", "protocol": VERSION }),
            ));
        }
        let uptime = self.shared.started.elapsed().as_millis() as i64;
        Ok(Response::json(
            200,
            &Health {
                status: "ok".to_string(),
                protocol: VERSION,
                version: self.shared.options.version.clone(),
                uptime_ms: uptime,
            },
        ))
    }

    pub(super) fn authorize(&self, request: &Request) -> ApiResult<()> {
        if let Some(value) = request.header("Authorization") {
            let trimmed = value.trim();
            // `get` is the byte-boundary-safe form: a header with a non-ASCII
            // character at byte 7 must be a 401, not a string-slice panic. The
            // server token is generated from ASCII, so a non-ASCII credential
            // cannot match it.
            if trimmed.is_ascii() {
                if let Some(candidate) = trimmed
                    .get(..7)
                    .filter(|prefix| prefix.eq_ignore_ascii_case("bearer "))
                    .and_then(|_| trimmed.get(7..))
                {
                    let candidate = candidate.trim();
                    if constant_time_eq(candidate.as_bytes(), self.shared.token.as_bytes()) {
                        return Ok(());
                    }
                }
            }
        }
        if let Some(cookies) = request.header("Cookie") {
            for part in cookies.split(';') {
                if let Some((name, value)) = part.trim().split_once('=') {
                    if name == TOKEN_COOKIE
                        && constant_time_eq(value.trim().as_bytes(), self.shared.token.as_bytes())
                    {
                        return Ok(());
                    }
                }
            }
        }
        Err(ApiFailure::new(
            401,
            code::UNAUTHORIZED,
            "missing or invalid token",
        ))
    }

    pub(super) fn check_protocol(&self, request: &Request) -> ApiResult<()> {
        let value = request.header(HEADER_VERSION).unwrap_or("").trim();
        if value.is_empty() {
            // A page cannot set request headers on a WebSocket handshake, so the
            // subprotocol list is the only version signal a browser has. Accept
            // it there and echo the choice in the 101; every other request must
            // send the header the contract names.
            if ws_subprotocol(request).is_some() {
                return Ok(());
            }
            // The wire contract names protocol failures distinctly from a
            // generic bad request; the frozen protocol crate has no constant
            // for them, so the wire strings are spelled out here.
            return Err(ApiFailure::new(
                400,
                "protocol_required",
                "the X-H-Agent-Protocol header is required",
            ));
        }
        let mut parts = value.split(',');
        let first = parts.next().unwrap_or("").trim();
        if first.parse::<u32>().ok() != Some(VERSION as u32) {
            return Err(ApiFailure::new(
                400,
                "protocol_unsupported",
                format!("protocol {first:?} is not supported; this server speaks 1"),
            )
            .with_details(json!({ "version": VERSION })));
        }
        Ok(())
    }

    pub(super) fn prepare_post(&self, request: &Request) -> ApiResult<()> {
        if !self.origin_allowed(request) {
            return Err(
                ApiFailure::new(403, code::FORBIDDEN, "missing or foreign Origin header")
                    .with_details(json!({ "origin": request.header("Origin").unwrap_or("") })),
            );
        }
        if !request.body.is_empty() {
            let media = request
                .header("Content-Type")
                .unwrap_or("")
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if media != "application/json" {
                return Err(ApiFailure::new(
                    415,
                    code::UNSUPPORTED_MEDIA,
                    "request body must be application/json",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn origin_allowed(&self, request: &Request) -> bool {
        let Some(origin) = request.header("Origin") else {
            return false;
        };
        let Some((scheme, rest)) = origin.split_once("://") else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("http") {
            return false;
        }
        let authority = rest.split('/').next().unwrap_or("");
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host.trim_matches(&['[', ']'][..]), port),
            None => (authority.trim_matches(&['[', ']'][..]), ""),
        };
        let host = host.to_ascii_lowercase();
        if !matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1") {
            return false;
        }
        let expected = request
            .header("Host")
            .and_then(|host| host.rsplit_once(':').map(|(_, port)| port))
            .filter(|port| !port.is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.addr()
                    .and_then(|addr| addr.rsplit_once(':').map(|(_, p)| p.to_string()))
            })
            .unwrap_or_default();
        port == expected
    }

    pub(super) fn parse_json<T: DeserializeOwned>(
        &self,
        request: &Request,
    ) -> ApiResult<Option<T>> {
        if request.body.iter().all(|byte| byte.is_ascii_whitespace()) {
            return Ok(None);
        }
        if request.body.len() > MAX_BODY {
            return Err(ApiFailure::bad(format!(
                "request body exceeds {MAX_BODY} bytes"
            )));
        }
        serde_json::from_slice(&request.body)
            .map(Some)
            .map_err(|_| ApiFailure::bad("request body is not valid JSON"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_slots_are_capped_and_released_when_workers_exit() {
        let data_dir = std::env::temp_dir().join(format!(
            "h-agent-connection-cap-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        let server = Server::new(Options {
            data_dir: data_dir.clone(),
            token: "test-token".into(),
            ..Options::default()
        })
        .expect("server");
        let mut guards = Vec::with_capacity(MAX_CONCURRENT_CONNECTIONS);
        for _ in 0..MAX_CONCURRENT_CONNECTIONS {
            guards.push(server.try_acquire_connection().expect("slot below cap"));
        }
        assert!(
            server.try_acquire_connection().is_none(),
            "one connection beyond the cap must be refused"
        );
        guards.pop();
        assert!(server.try_acquire_connection().is_some());
        drop(guards);
        assert_eq!(
            server.shared.active_connections.load(Ordering::Acquire),
            0,
            "dropping every guard returns the server to zero live workers"
        );
        let _ = std::fs::remove_dir_all(&data_dir);
    }
}
