//! Session list, detail, event window, fork, archive, delete, and rename routes.

use super::*;
use h_agent_goal::{Goal, Status, StopReason};

/// The three goal routes share one translation from a log problem to a status:
/// a missing log is 404, an unreadable one is 500. Two routes disagreeing about
/// whether a session exists is worse than agreeing about an empty file.
fn goal_failure(problem: crate::goal_route::Problem) -> ApiFailure {
    match problem {
        crate::goal_route::Problem::NotFound => {
            ApiFailure::new(404, code::NOT_FOUND, "no such session")
        }
        crate::goal_route::Problem::Read => ApiFailure::new(
            500,
            code::LOG_READ_FAILED,
            "the session log could not be read",
        ),
    }
}

/// The recovery route keeps the same two answers as the goal route: a missing
/// or unreadable-format log is 404, a log that exists but could not be read is
/// 500. Both routes must agree about whether a session exists.
fn recovery_failure(problem: crate::recovery_route::Problem) -> ApiFailure {
    match problem {
        crate::recovery_route::Problem::NotFound => {
            ApiFailure::new(404, code::NOT_FOUND, "no such session")
        }
        crate::recovery_route::Problem::Read => ApiFailure::new(
            500,
            code::LOG_READ_FAILED,
            "the session log could not be read",
        ),
    }
}

/// The schedule routes distinguish the same three outcomes as the goal routes:
/// missing (404), a request the registry refuses (422/409), and a registry
/// that could not be read or written (500). A corrupted file must not look
/// like "nothing is scheduled".
fn schedule_failure(problem: crate::schedule_route::Problem) -> ApiFailure {
    match problem {
        crate::schedule_route::Problem::NotFound => {
            ApiFailure::new(404, code::NOT_FOUND, "no such scheduled task")
        }
        crate::schedule_route::Problem::Invalid(message) => {
            ApiFailure::new(422, code::UNPROCESSABLE, message)
        }
        crate::schedule_route::Problem::Conflict(message) => {
            ApiFailure::new(409, code::CONFLICT, message)
        }
        crate::schedule_route::Problem::Read(message) => ApiFailure::new(
            500,
            code::INTERNAL,
            format!("the schedule registry could not be read or written: {message}"),
        ),
    }
}

/// The provider write routes translate a CLI-side failure without ever reading
/// its config: a malformed request is 400, a line that needs a different
/// credential is 409, an unknown login handle is 404, and an unwired server is
/// 501. The message is the CLI's sentence; no token is allowed to be in it.
fn provider_admin_failure(error: crate::providers_route::AdminError) -> ApiFailure {
    use crate::providers_route::AdminErrorKind;
    let (status, code) = match error.kind {
        AdminErrorKind::BadRequest => (400, code::BAD_REQUEST),
        AdminErrorKind::Conflict => (409, code::CONFLICT),
        AdminErrorKind::NotFound => (404, code::NOT_FOUND),
        AdminErrorKind::Unavailable => (501, code::NOT_IMPLEMENTED),
        AdminErrorKind::Internal => (500, code::INTERNAL),
    };
    ApiFailure::new(status, code, error.message)
}

/// The maintenance routes use the same status vocabulary as the provider
/// panel: a server without a CLI is 501, a missing row is 404, a dirty tree is
/// 409, a malformed action is 422, and a failed git/snapshot operation is 500.
fn problem_failure(status: u16, message: &str) -> ApiFailure {
    let code = match status {
        404 => code::NOT_FOUND,
        409 => code::CONFLICT,
        422 => code::UNPROCESSABLE,
        501 => code::NOT_IMPLEMENTED,
        _ => code::INTERNAL,
    };
    ApiFailure::new(status, code, message.to_string())
}

fn maintenance_failure(problem: crate::maintenance_route::Problem) -> ApiFailure {
    problem_failure(problem.status(), problem.message())
}

/// The control routes speak the same vocabulary: a server without a CLI is
/// 501, a missing child or board is 404, a state that forbids the action is
/// 409, a malformed prompt is 422, and a failed process start is 500.
fn control_failure(problem: crate::control_route::Problem) -> ApiFailure {
    problem_failure(problem.status(), problem.message())
}

/// One path segment a team or board name may be. Deliberately narrower than
/// `h-agent-team::valid_name`: no dot, so `..` cannot be expressed at all, and
/// no uppercase, because board names are timestamps and slugs.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '-' | '_'))
        && !name.starts_with('-')
        && !name.ends_with('-')
}

impl Server {
    /// Fold one session log from disk. Returns `None` for an empty log (valid
    /// id, no events); a future-version log is still an error for the caller.
    fn fold_state_from_disk(
        &self,
        id: &str,
        path: &Path,
    ) -> std::result::Result<Option<SessionState>, FoldError> {
        let mut state = SessionState::new(id, path.to_path_buf());
        let mut saw_event = false;
        visit_values(path, |value| {
            // The version gate already ran in `visit_values`. A record whose
            // payload does not fit the v1 envelope is data this reader does not
            // understand, so skip it; a version mismatch has already failed the
            // whole file and never reaches this loop.
            let event = match Event::from_value(value) {
                Ok(event) => event,
                Err(error) if error.kind() == ErrorKind::Invalid => return Ok(()),
                Err(error) => return Err(error),
            };
            if event.seq == 0 {
                return Ok(());
            }
            saw_event = true;
            state.apply(&event);
            Ok(())
        })
        .map_err(|error| {
            if error.kind() == ErrorKind::UnsupportedVersion {
                FoldError::UnsupportedVersion
            } else {
                FoldError::Read
            }
        })?;
        if !saw_event {
            return Ok(None);
        }
        if state.created_at == 0 {
            state.created_at = now_millis();
        }
        if state.updated_at == 0 {
            state.updated_at = state.created_at;
        }
        Ok(Some(state))
    }

    fn insert_cached(
        &self,
        id: &str,
        state: SessionState,
        len: u64,
        modified: Option<SystemTime>,
    ) -> SessionSummary {
        let summary = state.summary();
        lock_states(&self.shared.states).insert(
            id.to_string(),
            CachedSession {
                state,
                summary: summary.clone(),
                len,
                modified,
            },
        );
        summary
    }

    fn fold_session_from_meta(
        &self,
        id: &str,
        path: &Path,
        metadata: &fs::Metadata,
    ) -> std::result::Result<SessionState, FoldError> {
        if !metadata.is_file() {
            return Err(FoldError::NotFound);
        }
        let len = metadata.len();
        let modified = metadata.modified().ok();
        if let Some(cached) = lock_states(&self.shared.states).get(id) {
            if cached.len == len && cached.modified == modified {
                return Ok(cached.state.clone());
            }
        }
        let Some(state) = self.fold_state_from_disk(id, path)? else {
            return Err(FoldError::NotFound);
        };
        // A writer outside this process can append between the metadata read
        // and `visit_values`. Only cache a state that still corresponds to the
        // same length/mtime we measured; otherwise leave the next reader to
        // fold again instead of trusting a half-updated view.
        if let Ok(after) = fs::metadata(path) {
            if after.len() == len && after.modified().ok() == modified {
                self.insert_cached(id, state.clone(), len, modified);
            }
        }
        Ok(state)
    }

    /// The per-session event-window index, created on first page read.
    pub(super) fn event_index(&self, id: &str) -> Arc<Mutex<EventLogIndex>> {
        let mut indexes = lock_event_indexes(&self.shared.event_indexes);
        Arc::clone(
            indexes
                .entry(id.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(EventLogIndex::new()))),
        )
    }

    pub(super) fn fold_session(&self, id: &str) -> std::result::Result<SessionState, FoldError> {
        if !valid_session_id(id) {
            return Err(FoldError::NotFound);
        }
        let path = self.session_path(id);
        let metadata = fs::metadata(&path).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                FoldError::NotFound
            } else {
                FoldError::Read
            }
        })?;
        self.fold_session_from_meta(id, &path, &metadata)
    }

    /// Cache-hit list fold: returns only the precomputed summary so a cached
    /// list row never clones the full session projection.
    fn fold_summary_from_disk(
        &self,
        id: &str,
        path: &Path,
        metadata: &fs::Metadata,
    ) -> std::result::Result<Option<SessionSummary>, FoldError> {
        if !metadata.is_file() {
            return Ok(None);
        }
        let len = metadata.len();
        let modified = metadata.modified().ok();
        if let Some(cached) = lock_states(&self.shared.states).get(id) {
            if cached.len == len && cached.modified == modified {
                return Ok(Some(cached.summary.clone()));
            }
        }
        let Some(state) = self.fold_state_from_disk(id, path)? else {
            return Ok(None);
        };
        let summary = state.summary();
        if let Ok(after) = fs::metadata(path) {
            if after.len() == len && after.modified().ok() == modified {
                lock_states(&self.shared.states).insert(
                    id.to_string(),
                    CachedSession {
                        state,
                        summary: summary.clone(),
                        len,
                        modified,
                    },
                );
            }
        }
        Ok(Some(summary))
    }

    pub(super) fn session_path(&self, id: &str) -> PathBuf {
        self.shared.log_dir.join(format!("{id}.jsonl"))
    }

    /// List rows for `GET /api/sessions`. Walks the log directory once, reusing
    /// `DirEntry` metadata (cheap on Windows) and the cached summary on a hit.
    pub(super) fn list_session_summaries(
        &self,
    ) -> std::result::Result<Vec<SessionSummary>, FoldError> {
        let entries = match fs::read_dir(&self.shared.log_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(FoldError::Read),
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".jsonl") else {
                continue;
            };
            if !valid_session_id(id) {
                continue;
            }
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => return Err(FoldError::Read),
            };
            let path = entry.path();
            match self.fold_summary_from_disk(id, &path, &metadata) {
                Ok(Some(summary)) => out.push(summary),
                // A valid id whose log is empty is not a session yet; skip it.
                Ok(None) => continue,
                // A future log is an error for the whole list, not a row to
                // silently omit: the caller would otherwise see a shorter list
                // and no reason to distrust it.
                Err(error) => return Err(error),
            }
        }
        out.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(out)
    }

    pub(super) fn list_sessions(&self) -> std::result::Result<Vec<SessionState>, FoldError> {
        let entries = match fs::read_dir(&self.shared.log_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(FoldError::Read),
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".jsonl") else {
                continue;
            };
            if !valid_session_id(id) {
                continue;
            }
            match self.fold_session(id) {
                Ok(state) => out.push(state),
                // A valid id whose log is empty is not a session yet; skip it.
                Err(FoldError::NotFound) => continue,
                // A future log is an error for the whole list, not a row to
                // silently omit: the caller would otherwise see a shorter list
                // and no reason to distrust it.
                Err(error) => return Err(error),
            }
        }
        out.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(out)
    }

    /// The snapshot `GET /api/capabilities` answers with.
    ///
    /// Two of its three vocabulary sections are filled here rather than by the
    /// caller, because this crate is where they live: the event types are
    /// `h_agent_core::EventType::ALL` and the routes are [`crate::ROUTES`]. A
    /// caller that had to remember them would eventually not, and the panel
    /// would say "0 event types" on a build that writes thirty-three — which
    /// reads as "this build is broken", not "someone forgot a line".
    ///
    /// `tools` is *not* filled here: listing them means building the tool
    /// objects, and `h-agent-tool` is a layer above this one. Whoever wired the
    /// tools is the only party that knows what it registered.
    pub(super) fn capability_report(&self) -> crate::capabilities::Report {
        let mut report = self.shared.options.capabilities.clone();
        report.events = h_agent_core::EventType::ALL
            .iter()
            .map(|typ| typ.as_str().to_string())
            .collect();
        report.routes = crate::routes::entries();
        report
    }

    pub(super) fn handle_api(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        match segments.first().copied() {
            Some("capabilities") if segments.len() == 1 => self.handle_capabilities(request),
            Some("index") => self.handle_index(request, segments),
            Some("doctor") if segments.len() == 1 => self.handle_doctor(request),
            Some("wizard") => self.handle_wizard(request, segments),
            Some("desktop") => self.handle_desktop(request, segments),
            Some("providers") => self.handle_providers(request, segments),
            Some("github") => self.handle_github(request, segments),
            Some("market") => self.dispatch_market(request, segments),
            Some("skills") => self.dispatch_skills(request, segments),
            Some("mcp") => self.dispatch_mcp(request, segments),
            Some("teams") => self.handle_teams(request, segments),
            Some("workspaces") => self.handle_workspaces(request, segments),
            Some("schedules") => self.handle_schedules(request, segments),
            Some("permissions") if segments.len() == 1 => self.handle_permissions(request),
            Some("workbenches") => self.dispatch_workbenches(request, segments),
            Some("plugins") => self.dispatch_plugins(request, segments),
            Some("presents") if segments.len() == 1 => self.handle_presents(request),
            Some("memory") => self.handle_memory(request, segments),
            Some("usage") if segments.len() == 1 => self.handle_usage_overview(request),
            Some("search") if segments.len() == 1 => self.handle_search(request),
            Some("sessions") => self.handle_sessions(request, segments),
            Some("periphery") => self.handle_periphery(request, segments),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn handle_capabilities(&self, request: &Request) -> ApiResult<Response> {
        match request.method.as_str() {
            "GET" => Ok(Response::json(200, &self.capability_report())),
            _ => Err(method_not_allowed("GET")),
        }
    }

    /// Routes that authenticate themselves instead of using the process
    /// bearer token. Shared with the socket transport so `Server::call` sees
    /// the same table.
    pub(super) fn public_periphery(
        &self,
        request: &Request,
        segments: &[&str],
    ) -> Option<Response> {
        let public = matches!(
            (request.method.as_str(), segments),
            ("POST", ["webhooks", _])
                | ("POST", ["im", _, "inbound"])
                | ("GET", ["shares", _])
                | ("POST", ["shares", _, "messages"])
                | ("GET", ["periphery", "ui", ..])
                // Native plugin client modules are loaded with a browser
                // dynamic `import()`, which cannot attach the host bearer
                // header. They are installed code (same trust as the host's own
                // JS bundle) and carry no user data; the plugin's actual tools
                // and routes stay behind the normal token check.
                | ("GET", ["periphery", "client", ..])
        );
        if !public {
            return None;
        }
        Some(self.forward_periphery(request, segments))
    }

    fn forward_periphery(&self, request: &Request, segments: &[&str]) -> Response {
        let Some(admin) = self.shared.options.periphery_admin.as_ref() else {
            return Response::json(
                503,
                &json!({
                    "error": {
                        "code": code::NOT_IMPLEMENTED,
                        "message": "the periphery bridge is not available in this process"
                    }
                }),
            );
        };
        let answer = admin.handle(crate::periphery::Request {
            method: request.method.clone(),
            segments: segments.iter().map(|part| (*part).to_string()).collect(),
            headers: request.headers.clone(),
            body: request.body.clone(),
        });
        Response {
            status: answer.status,
            headers: answer.headers,
            body: answer.body,
        }
    }

    fn handle_periphery(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        if self.shared.options.periphery_admin.is_none() {
            return Err(ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "the periphery bridge is not available in this process",
            ));
        }
        // Authenticated writes share the same Origin and JSON-body gate as
        // every other POST route; public deliveries were dispatched earlier in
        // `public_periphery` and never reach this function.
        if request.method == "POST" {
            self.prepare_post(request)?;
        }
        Ok(self.forward_periphery(request, segments))
    }

    fn handle_index(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        let admin = || {
            self.shared.options.index_admin.as_ref().ok_or_else(|| {
                ApiFailure::new(
                    501,
                    code::NOT_IMPLEMENTED,
                    "the session index is not available in this process",
                )
            })
        };
        match (segments.len(), request.method.as_str()) {
            (1, "GET") => admin()?
                .stats()
                .map(|report| Response::json(200, &report))
                .map_err(|message| {
                    ApiFailure::new(
                        500,
                        code::INTERNAL,
                        format!("the session index could not be read: {message}"),
                    )
                }),
            (1, _) => Err(method_not_allowed("GET")),
            (2, "POST") if segments[1] == "rebuild" => {
                self.prepare_post(request)?;
                admin()?
                    .rebuild()
                    .map(|report| Response::json(200, &report))
                    .map_err(|message| {
                        ApiFailure::new(
                            500,
                            code::INTERNAL,
                            format!("the session index could not be rebuilt: {message}"),
                        )
                    })
            }
            (2, _) if segments[1] == "rebuild" => Err(method_not_allowed("POST")),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn handle_doctor(&self, request: &Request) -> ApiResult<Response> {
        match request.method.as_str() {
            "GET" => {
                let admin = self.shared.options.doctor_admin.as_ref().ok_or_else(|| {
                    ApiFailure::new(
                        501,
                        code::NOT_IMPLEMENTED,
                        "environment diagnostics are not available in this process",
                    )
                })?;
                admin
                    .report()
                    .map(|report| Response::json(200, &report))
                    .map_err(|message| {
                        ApiFailure::new(
                            500,
                            code::INTERNAL,
                            format!("environment diagnostics could not run: {message}"),
                        )
                    })
            }
            _ => Err(method_not_allowed("GET")),
        }
    }

    fn handle_wizard(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        let subpath = match segments {
            [_, subpath] => *subpath,
            _ => return Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        };
        match subpath {
            "state" if request.method == "GET" => self.wizard_state(request),
            "state" => Err(method_not_allowed("GET")),
            "workspace" if request.method == "POST" => self.wizard_workspace(request),
            "workspace" => Err(method_not_allowed("POST")),
            "smoke" if request.method == "POST" => self.wizard_smoke(request),
            "smoke" => Err(method_not_allowed("POST")),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    /// `GET /api/wizard/state`: snapshot readiness plus a local folder check.
    /// The optional `?workspace=` candidate is checked for existence and
    /// writability; no folder choice is persisted here.
    fn wizard_state(&self, request: &Request) -> ApiResult<Response> {
        let candidate = request.query("workspace").unwrap_or_default();
        let reply = crate::wizard_route::state_reply(&self.shared.options.providers, candidate);
        Ok(Response::json(200, &reply))
    }

    /// `POST /api/wizard/workspace`: validate the named folder exists and accepts
    /// a write. The choice itself stays on the browser side; this route only
    /// probes the path the panel names.
    fn wizard_workspace(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::wizard_route::WorkspaceRequest =
            self.parse_json(request)?.unwrap_or_default();
        let check = crate::wizard_route::check_workspace(&body.path);
        Ok(Response::json(200, &check))
    }

    /// `POST /api/wizard/smoke`: one minimal real request through the existing
    /// probe seam. An unwired seam returns `ran:false` instead of pretending a
    /// call went out; every failure maps to a typed reason code.
    fn wizard_smoke(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::wizard_route::SmokeRequest = self.parse_json(request)?.unwrap_or_default();
        let snapshot = &self.shared.options.providers;
        let Some(admin) = self.shared.options.provider_admin.as_ref() else {
            let reply = crate::wizard_route::map_admin_error(
                &crate::providers_route::AdminError::unavailable(
                    "provider administration is not available in this process",
                ),
            );
            return Ok(Response::json(200, &reply));
        };
        let probe_request = crate::providers_route::ProbeRequest {
            provider: body.provider,
            account: body.account,
            model: body.model,
        };
        let reply = match admin.probe(probe_request) {
            Ok(probe) => crate::wizard_route::map_probe(&probe, snapshot),
            Err(error) => crate::wizard_route::map_admin_error(&error),
        };
        Ok(Response::json(200, &reply))
    }

    fn handle_desktop(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        let admin = || {
            self.shared.options.desktop_admin.as_ref().ok_or_else(|| {
                ApiFailure::new(
                    501,
                    code::NOT_IMPLEMENTED,
                    "desktop preview is not available in this process",
                )
            })
        };
        match (segments.len(), request.method.as_str()) {
            (2, "GET") if segments[1] == "state" => admin()?
                .state()
                .map(|state| Response::json(200, &state))
                .map_err(|message| {
                    ApiFailure::new(
                        500,
                        code::INTERNAL,
                        format!("desktop state could not be read: {message}"),
                    )
                }),
            (2, "GET") if segments[1] == "frame" => {
                let monitor = match request.query("monitor") {
                    None => None,
                    Some(raw) => Some(raw.parse::<u32>().map_err(|_| {
                        ApiFailure::new(
                            400,
                            code::BAD_REQUEST,
                            "monitor must be a non-negative integer",
                        )
                    })?),
                };
                let frame = admin()?.frame(monitor).map_err(|message| {
                    ApiFailure::new(
                        500,
                        code::INTERNAL,
                        format!("the desktop could not be captured: {message}"),
                    )
                })?;
                Ok(Response::new(200, frame.bytes)
                    .header("Content-Type", "image/bmp")
                    .header("X-Content-Type-Options", "nosniff")
                    .header("Cache-Control", "no-store"))
            }
            (2, _) if segments[1] == "state" || segments[1] == "frame" => {
                Err(method_not_allowed("GET"))
            }
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn handle_github(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        match (segments.len(), request.method.as_str()) {
            (2, "GET") if segments[1] == "credential" => self.handle_github_credential(),
            (2, "POST") if segments[1] == "credential" => {
                self.handle_github_credential_save(request)
            }
            (2, "DELETE") if segments[1] == "credential" => {
                self.handle_github_credential_remove(request)
            }
            (2, _) if segments[1] == "credential" => Err(method_not_allowed("GET, POST, DELETE")),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn dispatch_market(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        match (segments.len(), request.method.as_str()) {
            (1, "GET") => self.handle_market(),
            (2, "POST") if segments[1] == "search" => self.handle_market_search(request),
            (2, "POST") if segments[1] == "install" => self.handle_market_install(request),
            (2, "POST") if segments[1] == "remove" => self.handle_market_remove(request),
            (2, "POST") if segments[1] == "rollback" => self.handle_market_rollback(request),
            (1, _) => Err(method_not_allowed("GET")),
            (2, _) => Err(method_not_allowed("POST")),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn dispatch_skills(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        match (segments.len(), request.method.as_str()) {
            (1, "GET") => self.handle_skills(),
            (1, "PUT") => self.handle_skill_roots(request),
            (1, "POST") => self.handle_skill_create(request),
            (2, "GET") => self.handle_skill_detail(segments[1]),
            (2, "POST") if segments[1] == "install" => self.handle_skill_install(request),
            (2, "PUT") => self.handle_skill_update(request, segments[1]),
            (2, "DELETE") => self.handle_skill_delete(request, segments[1]),
            (3, "POST") if segments[2] == "enable" => {
                self.handle_skill_toggle(request, segments[1], true)
            }
            (3, "POST") if segments[2] == "disable" => {
                self.handle_skill_toggle(request, segments[1], false)
            }
            (3, "POST") if segments[2] == "open" => self.handle_skill_open(request, segments[1]),
            (1, _) => Err(method_not_allowed("GET, PUT, POST")),
            (2, _) if segments[1] == "install" => Err(method_not_allowed("POST")),
            (2, _) => Err(method_not_allowed("GET, PUT, DELETE")),
            (3, _) => Err(method_not_allowed("POST")),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn dispatch_mcp(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        match (segments.len(), request.method.as_str()) {
            (1, "GET") => self.handle_mcp(),
            (2, "GET") if segments[1] == "import" => self.handle_mcp_import_scan(),
            (2, "GET") if segments[1] == "log" => self.handle_mcp_log(request),
            (2, "POST") if segments[1] == "install" => self.handle_mcp_install(request),
            (2, "POST") if segments[1] == "import" => self.handle_mcp_import(request),
            (2, "PUT") => self.handle_mcp_update(request, segments[1]),
            (3, "POST") if segments[2] == "enable" => {
                self.handle_mcp_toggle(request, segments[1], true)
            }
            (3, "POST") if segments[2] == "disable" => {
                self.handle_mcp_toggle(request, segments[1], false)
            }
            (3, "POST") if segments[2] == "remove" => self.handle_mcp_remove(request, segments[1]),
            (3, "POST") if segments[2] == "probe" => self.handle_mcp_probe(request, segments[1]),
            (3, "GET") if segments[2] == "oauth" => self.handle_mcp_oauth_status(segments[1]),
            (4, "POST") if segments[2] == "oauth" && segments[3] == "login" => {
                self.handle_mcp_oauth_login(request, segments[1])
            }
            (4, "POST") if segments[2] == "oauth" && segments[3] == "logout" => {
                self.handle_mcp_oauth_logout(request, segments[1])
            }
            (1, _) => Err(method_not_allowed("GET")),
            (2, _) if segments[1] == "install" => Err(method_not_allowed("POST")),
            (2, _) if segments[1] == "import" => Err(method_not_allowed("GET, POST")),
            (2, _) => Err(method_not_allowed("PUT")),
            (3, _) => Err(method_not_allowed("POST, GET")),
            (4, _) => Err(method_not_allowed("POST")),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    pub(in crate::server) fn handle_mcp_import_scan(&self) -> ApiResult<Response> {
        let admin = self.capability_admin()?;
        let scan = admin.scan_mcp_imports().map_err(control_failure)?;
        Ok(Response::json(200, &scan))
    }

    pub(in crate::server) fn handle_mcp_import(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::McpImportRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.from.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "import needs a source",
            ));
        }
        if body.ids.is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "import needs at least one selected server",
            ));
        }
        let admin = self.capability_admin()?;
        let scan = admin.scan_mcp_imports().map_err(control_failure)?;
        if !scan.sources.iter().any(|source| source.kind == body.from) {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "unknown MCP import source",
            ));
        }
        let reply = admin.import_mcp(&body).map_err(control_failure)?;
        Ok(Response::json(201, &reply))
    }

    fn handle_teams(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        match segments.len() {
            1 => match request.method.as_str() {
                "GET" => Ok(Response::json(200, &self.team_boards()?)),
                "POST" => self.handle_team_dispatch(request),
                _ => Err(method_not_allowed("GET, POST")),
            },
            2 => match request.method.as_str() {
                "GET" if segments[1] == "roster" => self.handle_team_roster(),
                "GET" => self.handle_team_board(segments[1]),
                _ => Err(method_not_allowed("GET, POST")),
            },
            3 if segments[2] == "tasks" => match request.method.as_str() {
                "POST" => self.handle_team_enqueue(request, segments[1]),
                _ => Err(method_not_allowed("POST")),
            },
            3 if segments[2] == "retry" => match request.method.as_str() {
                "POST" => self.handle_team_retry(request, segments[1]),
                _ => Err(method_not_allowed("POST")),
            },
            3 if segments[2] == "stop" => match request.method.as_str() {
                "POST" => self.handle_team_stop(request, segments[1]),
                _ => Err(method_not_allowed("POST")),
            },
            3 if segments[2] == "log" => match request.method.as_str() {
                "GET" => self.handle_team_log(segments[1]),
                _ => Err(method_not_allowed("GET")),
            },
            5 if segments[2] == "tasks" && segments[4] == "retry" => {
                match request.method.as_str() {
                    "POST" => self.handle_team_task_retry(request, segments[1], segments[3]),
                    _ => Err(method_not_allowed("POST")),
                }
            }
            5 if segments[2] == "tasks" && segments[4] == "reopen" => {
                match request.method.as_str() {
                    "POST" => self.handle_team_task_reopen(request, segments[1], segments[3]),
                    _ => Err(method_not_allowed("POST")),
                }
            }
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn handle_workspaces(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        let admin = || {
            self.shared.options.folder_admin.as_ref().ok_or_else(|| {
                ApiFailure::new(
                    501,
                    code::NOT_IMPLEMENTED,
                    "a folder chooser is not available in this process",
                )
            })
        };
        match (segments.len(), request.method.as_str()) {
            (2, "POST") if segments[1] == "pick" => {
                self.prepare_post(request)?;
                let body: crate::folder_route::PickRequest =
                    self.parse_json(request)?.unwrap_or_default();
                admin()?
                    .begin_pick(body)
                    .map(|start| Response::json(202, &start))
                    .map_err(provider_admin_failure)
            }
            (3, "GET") if segments[1] == "pick" => admin()?
                .pick_status(segments[2])
                .map(|status| Response::json(200, &status))
                .map_err(provider_admin_failure),
            (2, _) if segments[1] == "pick" => Err(method_not_allowed("POST")),
            (3, _) if segments[1] == "pick" => Err(method_not_allowed("GET")),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such route")),
        }
    }

    fn handle_schedules(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        let data_dir = self.shared.options.data_dir.clone();
        match (segments.len(), request.method.as_str()) {
            (1, "GET") => Ok(Response::json(
                200,
                &crate::schedule_route::report(&data_dir, now_millis()),
            )),
            (1, "POST") => {
                self.prepare_post(request)?;
                let body: crate::schedule_route::AddRequest =
                    self.parse_json(request)?.ok_or_else(|| {
                        ApiFailure::new(
                            422,
                            code::UNPROCESSABLE,
                            "a scheduled task needs a rule and a prompt",
                        )
                    })?;
                crate::schedule_route::add(&data_dir, &body, now_millis())
                    .map(|report| Response::json(201, &report))
                    .map_err(schedule_failure)
            }
            (2, "DELETE") => {
                self.prepare_post(request)?;
                crate::schedule_route::remove(&data_dir, segments[1], now_millis())
                    .map(|report| Response::json(200, &report))
                    .map_err(schedule_failure)
            }
            (2, "PATCH") => {
                self.prepare_post(request)?;
                let body: crate::schedule_route::UpdateRequest =
                    self.parse_json(request)?.ok_or_else(|| {
                        ApiFailure::new(
                            422,
                            code::UNPROCESSABLE,
                            "a schedule update needs at least one field",
                        )
                    })?;
                crate::schedule_route::update(&data_dir, segments[1], &body, now_millis())
                    .map(|report| Response::json(200, &report))
                    .map_err(schedule_failure)
            }
            (3, "POST") if segments[2] == "run" => {
                self.prepare_post(request)?;
                crate::schedule_route::run(&data_dir, segments[1], now_millis())
                    .map(|report| Response::json(200, &report))
                    .map_err(schedule_failure)
            }
            (1, _) => Err(method_not_allowed("GET, POST")),
            (2, _) => Err(method_not_allowed("DELETE, PATCH")),
            (3, _) => Err(method_not_allowed("POST")),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn handle_permissions(&self, request: &Request) -> ApiResult<Response> {
        match request.method.as_str() {
            "GET" => Ok(Response::json(
                200,
                &super::permissions::catalog(
                    self.shared.options.capabilities.mode.as_str(),
                    self.shared.options.default_approve.as_str(),
                ),
            )),
            _ => Err(method_not_allowed("GET")),
        }
    }

    fn dispatch_workbenches(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        match (segments.len(), request.method.as_str()) {
            (1, "GET") => self.handle_workbenches(),
            (1, "POST") => self.handle_workbench_create(request),
            (2, "GET") => self.handle_workbench_detail(segments[1]),
            (2, "PUT") => self.handle_workbench_update(request, segments[1]),
            (2, "DELETE") => self.handle_workbench_delete(request, segments[1]),
            (3, "GET") if segments[2] == "plugins" => self.handle_workbench_plugins(segments[1]),
            (3, "PUT") if segments[2] == "plugins" => {
                self.handle_workbench_plugins_save(request, segments[1])
            }
            (1, _) => Err(method_not_allowed("GET, POST")),
            (2, _) => Err(method_not_allowed("GET, PUT, DELETE")),
            (3, _) if segments[2] == "plugins" => Err(method_not_allowed("GET, PUT")),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    /// The live catalog. A CLI-backed server asks its scanner so a pack saved
    /// from the settings page appears without a restart; an embedded server
    /// keeps the startup snapshot it was given.
    pub(super) fn workbench_infos(&self) -> Vec<h_agent_protocol::WorkbenchInfo> {
        self.shared
            .options
            .control_admin
            .as_ref()
            .and_then(|admin| admin.workbenches().ok())
            .unwrap_or_else(|| self.shared.options.workbenches.clone())
    }

    fn workbench_admin(&self) -> ApiResult<&Arc<dyn crate::control_route::Admin>> {
        self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "agent definitions are not editable in this process",
            )
        })
    }

    fn handle_workbenches(&self) -> ApiResult<Response> {
        Ok(Response::json(
            200,
            &h_agent_protocol::WorkbenchCatalog {
                workbenches: self.workbench_infos(),
                approvals: self.shared.options.approvals.clone(),
                default_approve: self.shared.options.default_approve.clone(),
            },
        ))
    }

    fn handle_workbench_detail(&self, slug: &str) -> ApiResult<Response> {
        let admin = self.workbench_admin()?;
        let detail = admin.workbench_detail(slug).map_err(control_failure)?;
        Ok(Response::json(200, &detail))
    }

    fn handle_workbench_create(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: h_agent_protocol::WorkbenchDraft =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        let admin = self.workbench_admin()?;
        let detail = admin.save_workbench(&body).map_err(control_failure)?;
        Ok(Response::json(201, &detail))
    }

    fn handle_workbench_update(&self, request: &Request, slug: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let mut body: h_agent_protocol::WorkbenchDraft =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.slug.trim().is_empty() {
            body.slug = slug.to_string();
        }
        if body.slug != slug {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a saved definition cannot change its slug; create a new one instead",
            ));
        }
        let admin = self.workbench_admin()?;
        let detail = admin.save_workbench(&body).map_err(control_failure)?;
        Ok(Response::json(200, &detail))
    }

    fn handle_workbench_plugins(&self, slug: &str) -> ApiResult<Response> {
        let admin = self.workbench_admin()?;
        let config = admin.workbench_plugins(slug).map_err(control_failure)?;
        Ok(Response::json(200, &config))
    }

    fn handle_workbench_plugins_save(&self, request: &Request, slug: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: h_agent_protocol::WorkbenchPluginsDraft =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        let admin = self.workbench_admin()?;
        let config = admin
            .save_workbench_plugins(slug, &body)
            .map_err(control_failure)?;
        Ok(Response::json(200, &config))
    }

    fn handle_workbench_delete(&self, request: &Request, slug: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.workbench_admin()?;
        let reply = admin.delete_workbench(slug).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    fn dispatch_plugins(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        if segments.len() >= 3 && segments[2] == "route" {
            return self.handle_plugin_route(request, segments);
        }
        match (segments.len(), request.method.as_str()) {
            (1, "GET") => {
                let admin = self.plugin_admin()?;
                let catalog = admin.plugins().map_err(control_failure)?;
                Ok(Response::json(200, &catalog))
            }
            (2, "POST") if segments[1] == "reload" => {
                self.prepare_post(request)?;
                let admin = self.plugin_admin()?;
                let catalog = admin.reload_plugins().map_err(control_failure)?;
                Ok(Response::json(200, &catalog))
            }
            (2, "POST") if segments[1] == "import" => {
                self.prepare_post(request)?;
                let body: crate::control_route::PluginImportRequest =
                    self.parse_json(request)?.ok_or_else(|| {
                        ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
                    })?;
                let admin = self.plugin_admin()?;
                let reply = admin.import_plugin(&body).map_err(control_failure)?;
                Ok(Response::json(200, &reply))
            }
            (3, "POST") if segments[2] == "enable" => {
                self.handle_plugin_toggle(request, segments[1], true)
            }
            (3, "POST") if segments[2] == "disable" => {
                self.handle_plugin_toggle(request, segments[1], false)
            }
            (3, "POST") if segments[2] == "remove" => {
                self.handle_plugin_remove(request, segments[1])
            }
            (3, "POST") if segments[2] == "update" => {
                self.handle_plugin_update(request, segments[1])
            }
            (3, "POST") if segments[2] == "call" => self.handle_plugin_call(request, segments[1]),
            (1, _) => Err(method_not_allowed("GET")),
            (2, _) | (3, _) => Err(method_not_allowed("POST")),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn handle_plugin_call(&self, request: &Request, name: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::PluginCallRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        let admin = self.plugin_admin()?;
        let reply = admin.call_plugin(name, &body).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    fn handle_plugin_route(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        if !matches!(request.method.as_str(), "GET" | "HEAD") && !self.origin_allowed(request) {
            return Err(ApiFailure::new(
                403,
                code::FORBIDDEN,
                "missing or foreign Origin header",
            ));
        }
        let name = segments[1];
        let path = if segments.len() <= 3 {
            "/".to_string()
        } else {
            format!("/{}", segments[3..].join("/"))
        };
        // Never forward the host bearer credential or cookies to a plugin; the
        // plugin gets the end-user request headers it may need to answer.
        let headers = request
            .headers
            .iter()
            .filter(|(header, _)| {
                !matches!(
                    header.to_ascii_lowercase().as_str(),
                    "authorization" | "cookie" | "host" | "content-length" | "connection"
                )
            })
            .map(|(header, value)| (header.to_ascii_lowercase(), value.clone()))
            .collect();
        let body = String::from_utf8_lossy(&request.body).into_owned();
        let route = crate::control_route::PluginRouteRequest {
            method: request.method.clone(),
            path,
            query: request
                .query
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            headers,
            body,
        };
        let admin = self.plugin_admin()?;
        let reply = admin.plugin_route(name, &route).map_err(control_failure)?;
        let mut response = Response::new(reply.status, reply.body.into_bytes());
        for (header, value) in reply.headers {
            let lower = header.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "content-length"
                    | "transfer-encoding"
                    | "connection"
                    | "x-h-agent-protocol"
                    | "x-h-agent-version"
            ) {
                continue;
            }
            response = response.header(&header, value);
        }
        Ok(response)
    }

    fn plugin_admin(&self) -> ApiResult<&Arc<dyn crate::control_route::Admin>> {
        self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "the plugin catalog is not available in this process",
            )
        })
    }

    fn handle_presents(&self, request: &Request) -> ApiResult<Response> {
        match request.method.as_str() {
            "GET" => Ok(Response::json(
                200,
                &crate::present_route::Report::read(&self.shared.options.data_dir),
            )),
            _ => Err(method_not_allowed("GET")),
        }
    }

    fn handle_memory(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        let data_dir = self.shared.options.data_dir.clone();
        match (segments.len(), request.method.as_str()) {
            (1, "GET") => {
                let scope = request
                    .query("scope")
                    .unwrap_or(h_agent_protocol::memory_scope::GLOBAL);
                let workspace = request.query("workspace").unwrap_or("");
                crate::memory_route::report(&data_dir, scope, workspace)
                    .map(|report| Response::json(200, &report))
                    .map_err(memory_failure)
            }
            (1, "POST") => {
                self.prepare_post(request)?;
                let body: MemoryRememberRequest = self.parse_json(request)?.ok_or_else(|| {
                    ApiFailure::new(422, code::UNPROCESSABLE, "a memory needs a text")
                })?;
                let kind = match body.kind.as_deref() {
                    None => None,
                    Some(value) if value.trim().is_empty() => None,
                    Some(value) => match h_agent_protocol::MemoryKind::parse(value) {
                        Some(h_agent_protocol::MemoryKind::Todo) => {
                            Some(h_agent_protocol::MemoryKind::Todo)
                        }
                        Some(h_agent_protocol::MemoryKind::Fact) => None,
                        None => {
                            return Err(ApiFailure::new(
                                422,
                                code::UNPROCESSABLE,
                                "kind must be 'fact' or 'todo'",
                            ))
                        }
                    },
                };
                crate::memory_route::remember_with_expiry(
                    &data_dir,
                    &body.scope,
                    &body.workspace,
                    &body.text,
                    now_millis(),
                    &crate::memory_route::Provenance {
                        source_session: body.source_session,
                        confidence: body.confidence,
                        kind,
                    },
                    body.ttl_seconds,
                )
                .map(|entry| Response::json(201, &entry))
                .map_err(memory_failure)
            }
            (2, "GET") if segments[1] == "explain" => {
                let scope = request
                    .query("scope")
                    .unwrap_or(h_agent_protocol::memory_scope::GLOBAL);
                let workspace = request.query("workspace").unwrap_or("");
                let query = request.query("query").unwrap_or("");
                crate::memory_recall::explain(&data_dir, scope, workspace, query)
                    .map(|explain| Response::json(200, &explain))
                    .map_err(memory_failure)
            }
            (2, "GET") if segments[1] == "history" => {
                let scope = request
                    .query("scope")
                    .unwrap_or(h_agent_protocol::memory_scope::GLOBAL);
                let workspace = request.query("workspace").unwrap_or("");
                crate::memory_route::review(&data_dir, scope, workspace)
                    .map(|review| Response::json(200, &review))
                    .map_err(memory_failure)
            }
            (2, "POST") if segments[1] == "forget" => {
                self.prepare_post(request)?;
                let body: MemoryForgetRequest = self.parse_json(request)?.ok_or_else(|| {
                    ApiFailure::new(
                        422,
                        code::UNPROCESSABLE,
                        "which memory should be forgotten?",
                    )
                })?;
                crate::memory_route::forget(&data_dir, &body.id, now_millis())
                    .map(|row| Response::json(200, &row))
                    .map_err(memory_failure)
            }
            (2, "POST") if segments[1] == "compact" => {
                self.prepare_post(request)?;
                let body: MemoryCompactRequest = self.parse_json(request)?.ok_or_else(|| {
                    ApiFailure::new(422, code::UNPROCESSABLE, "a compact request needs a scope")
                })?;
                crate::memory_route::compact(
                    &data_dir,
                    &body.scope,
                    &body.workspace,
                    body.dry_run,
                    now_millis(),
                )
                .map(|report| Response::json(200, &report))
                .map_err(memory_failure)
            }
            (2, "POST") if segments[1] == "purge" => {
                self.prepare_post(request)?;
                let body: MemoryPurgeRequest = self.parse_json(request)?.ok_or_else(|| {
                    ApiFailure::new(422, code::UNPROCESSABLE, "a purge request needs a scope")
                })?;
                crate::memory_route::purge(&data_dir, &body.scope, &body.workspace, body.dry_run)
                    .map(|report| Response::json(200, &report))
                    .map_err(memory_failure)
            }
            (1, _) => Err(method_not_allowed("GET, POST")),
            (2, _) => Err(method_not_allowed("POST")),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn handle_search(&self, request: &Request) -> ApiResult<Response> {
        if request.method != "GET" {
            return Err(method_not_allowed("GET"));
        }
        let query = request.query("q").unwrap_or("").trim();
        if query.is_empty() {
            return Err(ApiFailure::new(
                400,
                code::BAD_REQUEST,
                "the q parameter is required: an empty query matches every message",
            ));
        }
        let limit = parse_positive(
            request.query("limit"),
            SEARCH_LIMIT_DEFAULT,
            SEARCH_LIMIT_MAX,
            "limit must be a positive integer",
        )?;
        crate::search_route::search(&self.shared.options.data_dir, query, limit)
            .map(|report| Response::json(200, &report))
            .map_err(|error| {
                ApiFailure::new(
                    500,
                    code::LOG_READ_FAILED,
                    format!("the session logs could not be read: {}", error.0),
                )
            })
    }

    fn handle_sessions(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        match segments.len() {
            1 => match request.method.as_str() {
                "GET" => self.handle_list(request),
                "POST" => self.handle_create(request),
                _ => Err(method_not_allowed("GET, POST")),
            },
            2 => match request.method.as_str() {
                "GET" => self.handle_detail(segments[1]),
                _ => Err(method_not_allowed("GET")),
            },
            3 => self.handle_session_action(request, segments),
            4 if segments[2] == "pr" && segments[3] == "publish" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_pr_publish(request, segments[1])
            }
            4 if segments[2] == "ci" && segments[3] == "rerun" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_ci_rerun(request, segments[1])
            }
            4 if segments[2] == "ci" && segments[3] == "review" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_ci_review(request, segments[1])
            }
            4 if segments[2] == "ci" && segments[3] == "comment" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_ci_comment(request, segments[1])
            }
            4 if segments[2] == "ci" && segments[3] == "merge" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_ci_merge(request, segments[1])
            }
            4 if segments[2] == "goal" && segments[3] == "end" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_goal_end(request, segments[1])
            }
            4 if segments[2] == "inbox" && segments[3] == "cancel" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_inbox_cancel(request, segments[1])
            }
            4 if segments[2] == "inbox" && segments[3] == "move" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_inbox_move(request, segments[1])
            }
            4 if segments[2] == "inbox" && segments[3] == "pause" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_inbox_pause(request, segments[1])
            }
            4 if segments[2] == "inbox" && segments[3] == "edit" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_inbox_edit(request, segments[1])
            }
            4 if segments[2] == "inbox" && segments[3] == "steer" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_inbox_steer(request, segments[1])
            }
            4 if segments[2] == "approvals" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_approval(request, segments[1], segments[3])
            }
            4 if segments[2] == "checkpoints" => {
                if request.method != "DELETE" {
                    return Err(method_not_allowed("DELETE"));
                }
                self.handle_checkpoint_discard(request, segments[1], segments[3])
            }
            5 if segments[2] == "checkpoints" && segments[4] == "restore" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_checkpoint_restore(request, segments[1], segments[3])
            }
            5 if segments[2] == "subagents" && segments[4] == "prompt" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_subagent_prompt(request, segments[1], segments[3])
            }
            5 if segments[2] == "subagents" && segments[4] == "interrupt" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_subagent_interrupt(request, segments[1], segments[3])
            }
            5 if segments[2] == "subagents" && segments[4] == "retry" => {
                if request.method != "POST" {
                    return Err(method_not_allowed("POST"));
                }
                self.handle_subagent_retry(request, segments[1], segments[3])
            }
            4 if segments[2] == "attachments" => {
                if request.method != "GET" {
                    return Err(method_not_allowed("GET"));
                }
                self.handle_attachment(segments[1], segments[3])
            }
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn session_methods(action: &str) -> Option<&'static str> {
        match action {
            "events" | "log" | "inbox" | "todos" | "usage" | "activity" | "delivery"
            | "recovery" | "checkpoints" | "files" | "diff" | "search" | "stream" | "guard" => {
                Some("GET")
            }
            "delete" | "fork" | "messages" | "retry" | "cancel" | "steer" | "workbench"
            | "approve" | "permission" | "rename" | "archive" | "command" | "compact"
            | "feedback" | "revert" | "title" => Some("POST"),
            "goal" | "subagents" | "worktrees" | "ci" => Some("GET, POST"),
            "file" => Some("GET, PUT"),
            _ => None,
        }
    }

    fn handle_session_action(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        match request.method.as_str() {
            "GET" => self.handle_session_get(request, segments),
            "POST" => self.handle_session_post(request, segments),
            "PUT" => self.handle_session_put(request, segments),
            _ => self.handle_session_method_not_allowed(segments),
        }
    }

    fn handle_session_get(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        match segments[2] {
            "events" => self.handle_events(request, segments[1]),
            "log" => self.handle_session_log(segments[1]),
            "goal" => self.handle_goal(segments[1]),
            "inbox" => self.handle_inbox(segments[1]),
            "todos" => self.handle_todos(segments[1]),
            "usage" => self.handle_usage(segments[1]),
            "recovery" => self.handle_recovery(segments[1]),
            "activity" => self.handle_activity(request, segments[1]),
            "subagents" => self.handle_subagents(segments[1]),
            "delivery" => self.handle_delivery(segments[1]),
            "ci" => self.handle_ci_status(request, segments[1]),
            "guard" => self.handle_guard(segments[1]),
            "worktrees" => self.handle_worktrees(request, segments[1]),
            "checkpoints" => self.handle_checkpoints(segments[1]),
            "files" => self.handle_workspace_files(request, segments[1]),
            "file" => self.handle_workspace_file(request, segments[1]),
            "diff" => self.handle_workspace_diff(request, segments[1]),
            "search" => self.handle_workspace_search(request, segments[1]),
            _ => self.handle_session_method_not_allowed(segments),
        }
    }

    fn handle_session_post(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        match segments[2] {
            "delete" => self.handle_delete(request, segments[1]),
            "fork" => self.handle_fork(request, segments[1]),
            "messages" => self.handle_post_message(request, segments[1]),
            "retry" => self.handle_retry_turn(request, segments[1]),
            "cancel" => self.handle_cancel(request, segments[1]),
            "steer" => self.handle_steer(request, segments[1]),
            "workbench" => self.handle_switch_workbench(request, segments[1]),
            "approve" => self.handle_set_approve(request, segments[1]),
            "permission" => self.handle_set_permission(request, segments[1]),
            "rename" => self.handle_rename(request, segments[1]),
            "title" => self.handle_regenerate_title(request, segments[1]),
            "archive" => self.handle_archive(request, segments[1]),
            "command" => self.handle_command(request, segments[1]),
            "compact" => self.handle_compact(request, segments[1]),
            "feedback" => self.handle_feedback(request, segments[1]),
            "goal" => self.handle_goal_start(request, segments[1]),
            "subagents" => self.handle_subagent_spawn(request, segments[1]),
            "worktrees" => self.handle_worktrees(request, segments[1]),
            "ci" if segments.len() == 4 && segments[3] == "rerun" => {
                self.handle_ci_rerun(request, segments[1])
            }
            "ci" if segments.len() == 4 && segments[3] == "review" => {
                self.handle_ci_review(request, segments[1])
            }
            "ci" if segments.len() == 4 && segments[3] == "comment" => {
                self.handle_ci_comment(request, segments[1])
            }
            "ci" if segments.len() == 4 && segments[3] == "merge" => {
                self.handle_ci_merge(request, segments[1])
            }
            "revert" => self.handle_workspace_revert(request, segments[1]),
            _ => self.handle_session_method_not_allowed(segments),
        }
    }

    fn handle_session_put(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        match segments[2] {
            "file" => self.handle_workspace_write(request, segments[1]),
            _ => self.handle_session_method_not_allowed(segments),
        }
    }

    fn handle_session_method_not_allowed(&self, segments: &[&str]) -> ApiResult<Response> {
        match Self::session_methods(segments[2]) {
            Some(methods) => Err(method_not_allowed(methods)),
            None => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn provider_admin(&self) -> ApiResult<&crate::providers_route::AdminHandle> {
        self.shared.options.provider_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "provider administration is not available in this process",
            )
        })
    }

    fn handle_providers(&self, request: &Request, segments: &[&str]) -> ApiResult<Response> {
        match (segments.len(), request.method.as_str()) {
            (1, "GET") => self.provider_report(),
            (1, _) => Err(method_not_allowed("GET")),
            (2, "GET") if segments[1] == "custom" => self.provider_custom_get(),
            (2, "POST") if segments[1] == "custom" => self.provider_custom_save(request),
            (3, "DELETE") if segments[1] == "custom" => {
                self.provider_custom_delete(request, segments[2])
            }
            (2, "POST") if segments[1] == "select" => self.provider_select(request),
            (2, "POST") if segments[1] == "key" => self.provider_key(request),
            (2, "POST") if segments[1] == "oauth" => self.provider_oauth(request),
            (2, "POST") if segments[1] == "probe" => self.provider_probe(request),
            (2, "POST") if segments[1] == "defaults" => self.provider_defaults(request),
            (2, "POST") if segments[1] == "effort" => self.provider_effort(request),
            (2, "POST") if segments[1] == "model" => self.provider_model(request),
            (2, "GET") if segments[1] == "model" => self.provider_model_get(),
            (2, "GET") if segments[1] == "catalog" => self.provider_catalog(request),
            (3, "POST") if segments[1] == "catalog" && segments[2] == "draft" => {
                self.provider_catalog_draft(request)
            }
            (3, "GET") if segments[1] == "oauth" => self.provider_oauth_status(segments[2]),
            (2, "GET") if segments[1] == "models" => {
                Ok(Response::json(200, &self.observed_models()))
            }
            (2, _) if segments[1] == "models" => Err(method_not_allowed("GET")),
            (2, _) if segments[1] == "catalog" => Err(method_not_allowed("GET")),
            (2, _)
                if matches!(
                    segments[1],
                    "select" | "key" | "oauth" | "probe" | "defaults" | "model" | "effort"
                ) =>
            {
                Err(method_not_allowed("POST"))
            }
            (3, _) if segments[1] == "catalog" && segments[2] == "draft" => {
                Err(method_not_allowed("POST"))
            }
            (3, _) if segments[1] == "oauth" => Err(method_not_allowed("GET")),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn provider_report(&self) -> ApiResult<Response> {
        let mut report = serde_json::to_value(&self.shared.options.providers).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("encode the provider report: {error}"),
            )
        })?;
        if let (Some(admin), Some(defaults)) = (
            self.shared.options.provider_admin.as_ref(),
            report
                .get_mut("defaults")
                .and_then(serde_json::Value::as_object_mut),
        ) {
            if let Some(effort) = admin.live_effort() {
                defaults.insert(
                    "reasoningEffort".to_string(),
                    serde_json::Value::String(effort),
                );
            }
        }
        Ok(Response::json(200, &report))
    }

    fn provider_custom_get(&self) -> ApiResult<Response> {
        self.provider_admin()?
            .custom_providers()
            .map(|reply| Response::json(200, &reply))
            .map_err(provider_admin_failure)
    }

    fn provider_custom_save(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::providers_route::CustomProviderRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(
                    422,
                    code::UNPROCESSABLE,
                    "a custom provider needs an id, base URL and at least one model",
                )
            })?;
        self.provider_admin()?
            .save_custom_provider(body)
            .map(|reply| Response::json(200, &reply))
            .map_err(provider_admin_failure)
    }

    fn provider_custom_delete(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        self.provider_admin()?
            .delete_custom_provider(id)
            .map(|reply| Response::json(200, &reply))
            .map_err(provider_admin_failure)
    }

    fn provider_select(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::providers_route::SelectRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(
                    422,
                    code::UNPROCESSABLE,
                    "a provider switch needs a provider",
                )
            })?;
        self.provider_admin()?
            .select(body)
            .map(|mutation| Response::json(200, &mutation))
            .map_err(provider_admin_failure)
    }

    fn provider_key(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::providers_route::KeyRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(
                    422,
                    code::UNPROCESSABLE,
                    "an API key needs a provider and a key",
                )
            })?;
        self.provider_admin()?
            .set_key(body)
            .map(|mutation| Response::json(200, &mutation))
            .map_err(provider_admin_failure)
    }

    fn provider_oauth(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::providers_route::OAuthRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "a browser login needs a provider")
            })?;
        self.provider_admin()?
            .begin_oauth(body)
            .map(|start| Response::json(202, &start))
            .map_err(provider_admin_failure)
    }

    fn provider_probe(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::providers_route::ProbeRequest =
            self.parse_json(request)?.unwrap_or_default();
        self.provider_admin()?
            .probe(body)
            .map(|reply| Response::json(200, &reply))
            .map_err(provider_admin_failure)
    }

    fn provider_defaults(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::providers_route::DefaultsRequest =
            self.parse_json(request)?.unwrap_or_default();
        self.provider_admin()?
            .write_defaults(body)
            .map(|reply| Response::json(200, &reply))
            .map_err(provider_admin_failure)
    }

    fn provider_effort(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::providers_route::EffortRequest =
            self.parse_json(request)?.unwrap_or_default();
        self.provider_admin()?
            .select_effort(body)
            .map(|reply| Response::json(200, &reply))
            .map_err(provider_admin_failure)
    }

    fn provider_model(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::providers_route::ModelSwitchRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(
                    400,
                    code::BAD_REQUEST,
                    "POST /api/providers/model needs a JSON object",
                )
            })?;
        self.provider_admin()?
            .select_model(&body.model)
            .map(|reply| Response::json(200, &reply))
            .map_err(provider_admin_failure)
    }

    fn provider_model_get(&self) -> ApiResult<Response> {
        self.provider_admin()?
            .current_model()
            .map(|reply| Response::json(200, &reply))
            .map_err(provider_admin_failure)
    }

    fn provider_catalog(&self, request: &Request) -> ApiResult<Response> {
        let body = crate::providers_route::CatalogRequest {
            provider: request.query("provider").unwrap_or("").trim().to_string(),
            account: request.query("account").unwrap_or("").trim().to_string(),
        };
        self.provider_admin()?
            .catalog(body)
            .map(|reply| Response::json(200, &reply))
            .map_err(provider_admin_failure)
    }

    fn provider_catalog_draft(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::providers_route::DraftCatalogRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(
                    400,
                    code::BAD_REQUEST,
                    "POST /api/providers/catalog/draft needs a JSON object",
                )
            })?;
        self.provider_admin()?
            .catalog_draft(body)
            .map(|reply| Response::json(200, &reply))
            .map_err(provider_admin_failure)
    }

    fn provider_oauth_status(&self, id: &str) -> ApiResult<Response> {
        self.provider_admin()?
            .oauth_status(id)
            .map(|status| Response::json(200, &status))
            .map_err(provider_admin_failure)
    }
}

#[path = "sessions_admin.rs"]
mod admin_routes;
#[path = "sessions_session.rs"]
mod session_routes;
