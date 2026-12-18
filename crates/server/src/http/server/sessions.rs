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
        let read_path = path.clone();
        let mut state = SessionState::new(id, path);
        let mut saw_event = false;
        visit_values(&read_path, |value| {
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
            return Err(FoldError::NotFound);
        }
        if state.created_at == 0 {
            state.created_at = now_millis();
        }
        if state.updated_at == 0 {
            state.updated_at = state.created_at;
        }
        // A writer outside this process can append between the metadata read
        // and `visit_values`. Only cache a state that still corresponds to the
        // same length/mtime we measured; otherwise leave the next reader to
        // fold again instead of trusting a half-updated view.
        if let Ok(after) = fs::metadata(&state.path) {
            if after.len() == len && after.modified().ok() == modified {
                lock_states(&self.shared.states).insert(
                    id.to_string(),
                    CachedSession {
                        state: state.clone(),
                        len,
                        modified,
                    },
                );
            }
        }
        Ok(state)
    }

    pub(super) fn session_path(&self, id: &str) -> PathBuf {
        self.shared.log_dir.join(format!("{id}.jsonl"))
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
            Some("presents") if segments.len() == 1 => self.handle_presents(request),
            Some("memory") => self.handle_memory(request, segments),
            Some("search") if segments.len() == 1 => self.handle_search(request),
            Some("sessions") => self.handle_sessions(request, segments),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
    }

    fn handle_capabilities(&self, request: &Request) -> ApiResult<Response> {
        match request.method.as_str() {
            "GET" => Ok(Response::json(200, &self.capability_report())),
            _ => Err(method_not_allowed("GET")),
        }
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
            (2, "POST") if segments[1] == "install" => self.handle_mcp_install(request),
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
            (2, _) => Err(method_not_allowed("PUT")),
            (3, _) => Err(method_not_allowed("POST, GET")),
            (4, _) => Err(method_not_allowed("POST")),
            _ => Err(ApiFailure::new(404, code::NOT_FOUND, "no such endpoint")),
        }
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
                _ => Err(method_not_allowed("GET")),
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
            (1, _) => Err(method_not_allowed("GET, POST")),
            (2, _) => Err(method_not_allowed("GET, PUT, DELETE")),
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

    fn handle_workbench_delete(&self, request: &Request, slug: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.workbench_admin()?;
        let reply = admin.delete_workbench(slug).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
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
                crate::memory_route::remember_with_provenance(
                    &data_dir,
                    &body.scope,
                    &body.workspace,
                    &body.text,
                    now_millis(),
                    &crate::memory_route::Provenance {
                        source_session: body.source_session,
                        confidence: body.confidence,
                    },
                )
                .map(|entry| Response::json(201, &entry))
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
            | "checkpoints" | "files" | "diff" | "search" | "stream" => Some("GET"),
            "delete" | "fork" | "messages" | "retry" | "cancel" | "steer" | "workbench"
            | "approve" | "permission" | "rename" | "archive" | "command" | "compact"
            | "feedback" | "revert" => Some("POST"),
            "goal" | "subagents" | "worktrees" => Some("GET, POST"),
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
            "activity" => self.handle_activity(request, segments[1]),
            "subagents" => self.handle_subagents(segments[1]),
            "delivery" => self.handle_delivery(segments[1]),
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
            "archive" => self.handle_archive(request, segments[1]),
            "command" => self.handle_command(request, segments[1]),
            "compact" => self.handle_compact(request, segments[1]),
            "feedback" => self.handle_feedback(request, segments[1]),
            "goal" => self.handle_goal_start(request, segments[1]),
            "subagents" => self.handle_subagent_spawn(request, segments[1]),
            "worktrees" => self.handle_worktrees(request, segments[1]),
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

    /// One session's goal, folded from its own log.
    ///
    /// Read-only in the strict sense: `goal_route::read` opens the file for
    /// reading and creates nothing, which matters because
    /// `h_agent_session::Store::open` would create the file it cannot find and a
    /// GET must not manufacture a session. A goal that was never set is
    /// `{"goal":null}` -- a fact, not a 404; only a missing log is a 404.
    pub(super) fn handle_goal(&self, id: &str) -> ApiResult<Response> {
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let reply = crate::goal_route::read(&self.session_path(id)).map_err(goal_failure)?;
        Ok(Response::json(200, &reply))
    }

    /// Record a new goal at the end of a session log.
    ///
    /// The read of "is there already an active goal?" and the append run under
    /// one session lock. Without that, two concurrent starts could both see no
    /// goal and write two `goal/created` lines; the fold would keep the last
    /// one, but the first would still be in the log as a goal nobody chose.
    ///
    /// The response is the fold after the append, not a view built from the
    /// request. That is the same rule the read route follows: the log is the
    /// only thing that says what happened.
    pub(super) fn handle_goal_start(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let body: crate::goal_route::StartRequest = self
            .parse_json(request)?
            .ok_or_else(|| ApiFailure::new(422, code::UNPROCESSABLE, "a goal needs a text"))?;
        let text = body.text.trim();
        if text.is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a goal needs a text: say what to keep working on",
            ));
        }
        if text.len() > MAX_TEXT {
            return Err(ApiFailure::bad(format!(
                "goal text exceeds {MAX_TEXT} bytes"
            )));
        }
        let max_rounds = body.max_rounds.unwrap_or(h_agent_goal::DEFAULT_MAX_ROUNDS);
        if max_rounds == 0 {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "maxRounds must be at least 1, or the goal can never run",
            ));
        }

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let log = self.session_path(id);
        let current = crate::goal_route::read_folded(&log).map_err(goal_failure)?;
        if current
            .as_ref()
            .is_some_and(|goal| goal.status == Status::Active)
        {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "this session already pursues an active goal",
            ));
        }
        let goal_id = h_agent_core::new_id().map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("could not allocate a goal id: {error}"),
            )
        })?;
        let goal = Goal::new(goal_id, text, max_rounds);
        h_agent_goal::validate(&goal).map_err(|error| {
            ApiFailure::new(422, code::UNPROCESSABLE, error.message().to_string())
        })?;
        let event = h_agent_goal::goal_created(id, &goal);
        self.append_locked(id, &event).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("could not append the goal: {error}"),
            )
        })?;
        drop(_guard);
        drop(_slot);

        let reply = crate::goal_route::read(&log).map_err(goal_failure)?;
        Ok(Response::json(201, &reply))
    }

    /// Record that the active goal is over. Only the operator's three reasons
    /// are accepted here; `exhausted` belongs to the turn loop's budget check.
    pub(super) fn handle_goal_end(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let body: crate::goal_route::EndRequest = self.parse_json(request)?.ok_or_else(|| {
            ApiFailure::new(422, code::UNPROCESSABLE, "a goal end needs a reason")
        })?;
        let reason = match body.reason.trim() {
            "complete" => StopReason::Complete,
            "blocked" => StopReason::Blocked,
            "cancelled" => StopReason::Cancelled,
            other => {
                return Err(ApiFailure::new(
                    422,
                    code::UNPROCESSABLE,
                    format!("reason {other:?} is not one of complete, blocked or cancelled"),
                ))
            }
        };
        let note = body
            .note
            .as_deref()
            .map(str::trim)
            .filter(|note| !note.is_empty());
        if note.map(str::len).unwrap_or(0) > MAX_NOTE {
            return Err(ApiFailure::bad(format!("note exceeds {MAX_NOTE} bytes")));
        }

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let log = self.session_path(id);
        let current = crate::goal_route::read_folded(&log).map_err(goal_failure)?;
        let Some(goal) = current.filter(|goal| goal.status == Status::Active) else {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "this session has no active goal to end",
            ));
        };
        let event = h_agent_goal::goal_ended(id, &goal, reason, note);
        self.append_locked(id, &event).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("could not append the goal end: {error}"),
            )
        })?;
        drop(_guard);
        drop(_slot);

        let reply = crate::goal_route::read(&log).map_err(goal_failure)?;
        Ok(Response::json(200, &reply))
    }

    /// One session's two durable input queues, folded from `agent/inbox`.
    ///
    /// Read-only: no store is opened, no file is created, and a session with no
    /// queued message is `{"nextTurn":[],"nextStep":[]}` rather than a 404. Only
    /// a missing or unreadable log prevents an answer, and those are not the
    /// same failure.
    pub(super) fn handle_inbox(&self, id: &str) -> ApiResult<Response> {
        let state = self.fold_session(id).map_err(fold_failure)?;
        Ok(Response::json(
            200,
            &crate::inbox_route::Reply::from_inbox(&state.inbox, state.last_seq),
        ))
    }

    /// Remove one still-pending queued message by id.
    ///
    /// The fold and the splice run under one session lock. Without that, two
    /// cancels could both read the same queue and the second splice would
    /// address a row the first one already moved; the event fold would skip it
    /// and the operator would be told a message was gone when it was not.
    /// Shared preflight for the inbox POST routes: auth/origin, a session id,
    /// and one JSON body with a route-specific 422 sentence when it is missing.
    fn prepare_inbox_post<T: serde::de::DeserializeOwned>(
        &self,
        request: &Request,
        id: &str,
        missing: &str,
    ) -> ApiResult<T> {
        self.prepare_post(request)?;
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        self.parse_json(request)?
            .ok_or_else(|| ApiFailure::new(422, code::UNPROCESSABLE, missing))
    }

    /// Append one inbox move while the session lock is held, mapping store
    /// failures to the route's 500 sentence.
    fn append_inbox_rows(
        &self,
        id: &str,
        events: &[h_agent_core::Event],
        what: &str,
    ) -> ApiResult<u64> {
        let seqs = self.append_batch_locked(id, events).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("could not append the queue {what}: {error}"),
            )
        })?;
        Ok(seqs.last().copied().unwrap_or(0))
    }

    fn inbox_message_id(raw: &str, missing: &str) -> ApiResult<String> {
        let message_id = raw.trim();
        if message_id.is_empty() {
            return Err(ApiFailure::new(422, code::UNPROCESSABLE, missing));
        }
        Ok(message_id.to_string())
    }

    pub(super) fn handle_inbox_cancel(&self, request: &Request, id: &str) -> ApiResult<Response> {
        let body: crate::inbox_route::CancelRequest = self.prepare_inbox_post(
            request,
            id,
            "a queue cancel needs the id of a pending message",
        )?;
        let message_id =
            Self::inbox_message_id(&body.id, "a queue cancel needs the id of a pending message")?;

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        let Some(event) = h_agent_agent::inbox::remove(id, &state.inbox, &message_id) else {
            return Err(ApiFailure::new(
                404,
                code::NOT_FOUND,
                "no such pending message",
            ));
        };
        let seq = self.append_inbox_rows(id, std::slice::from_ref(&event), "cancel")?;
        drop(_guard);
        drop(_slot);
        Ok(Response::json(
            200,
            &crate::inbox_route::CancelReply {
                id: message_id.to_string(),
                cancelled: true,
                seq,
            },
        ))
    }

    /// Move one still-pending message inside its own queue.
    ///
    /// The fold and the splice run under the same session lock as cancel, for the
    /// same reason: the destination index is relative to the snapshot the route
    /// just read. A cross-queue move is refused rather than guessed -- moving a
    /// `next-step` message to `next-turn` would change when the model sees it,
    /// and that is a different promise than reordering.
    pub(super) fn handle_inbox_move(&self, request: &Request, id: &str) -> ApiResult<Response> {
        let body: crate::inbox_route::MoveRequest = self.prepare_inbox_post(
            request,
            id,
            "a queue move needs a message id and a destination index",
        )?;
        let message_id = Self::inbox_message_id(
            &body.id,
            "a queue move needs a message id and a destination index",
        )?;

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        let Some((target, from)) = state.inbox.find(&message_id) else {
            return Err(ApiFailure::new(
                404,
                code::NOT_FOUND,
                "no such pending message",
            ));
        };
        let len = state.inbox.queue(target).len();
        if body.to_index >= len {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                format!("toIndex must be below {len} for this queue"),
            ));
        }
        if body.to_index == from {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "the message is already at that index",
            ));
        }
        let Some(event) =
            h_agent_agent::inbox::move_item(id, &state.inbox, &message_id, body.to_index)
        else {
            return Err(ApiFailure::new(
                404,
                code::NOT_FOUND,
                "no such pending message",
            ));
        };
        let seq = self.append_inbox_rows(id, std::slice::from_ref(&event), "move")?;
        drop(_guard);
        drop(_slot);
        Ok(Response::json(
            200,
            &crate::inbox_route::MoveReply {
                id: message_id.to_string(),
                to_index: body.to_index,
                seq,
            },
        ))
    }

    /// Edit one still-pending message's text without removing it from its
    /// queue. Id, source, timestamp and order stay put.
    pub(super) fn handle_inbox_edit(&self, request: &Request, id: &str) -> ApiResult<Response> {
        let body: crate::inbox_route::EditRequest =
            self.prepare_inbox_post(request, id, "a queue edit needs a message id and new text")?;
        let message_id =
            Self::inbox_message_id(&body.id, "a queue edit needs a message id and new text")?;
        validate_text(&body.text)?;
        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        let Some(event) = h_agent_agent::inbox::edit(id, &state.inbox, &message_id, &body.text)
        else {
            return Err(ApiFailure::new(
                404,
                code::NOT_FOUND,
                "no such pending message",
            ));
        };
        let seq = self.append_inbox_rows(id, std::slice::from_ref(&event), "edit")?;
        drop(_guard);
        drop(_slot);
        Ok(Response::json(
            200,
            &crate::inbox_route::EditReply {
                id: message_id.to_string(),
                seq,
            },
        ))
    }

    /// Convert one queued `next-turn` message into `next-step` ("Steer" in the
    /// queue dock). Only while a turn is running: there is no running step to
    /// steer otherwise.
    pub(super) fn handle_inbox_steer(&self, request: &Request, id: &str) -> ApiResult<Response> {
        let body: crate::inbox_route::SteerRequest = self.prepare_inbox_post(
            request,
            id,
            "a queue steer needs the id of a pending message",
        )?;
        let message_id =
            Self::inbox_message_id(&body.id, "a queue steer needs the id of a pending message")?;
        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        if state.status() != status::RUNNING {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "steer is unavailable when no turn is running",
            ));
        }
        let Some((target, _)) = state.inbox.find(&message_id) else {
            return Err(ApiFailure::new(
                404,
                code::NOT_FOUND,
                "no such pending message",
            ));
        };
        if target != h_agent_agent::inbox::Target::NextTurn {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "only a queued next-turn message can be steered",
            ));
        }
        let Some(events) = h_agent_agent::inbox::steer_to_next_step(id, &state.inbox, &message_id)
        else {
            return Err(ApiFailure::new(
                404,
                code::NOT_FOUND,
                "no such pending message",
            ));
        };
        let seq = self.append_inbox_rows(id, &events, "steer")?;
        drop(_guard);
        drop(_slot);
        Ok(Response::json(
            200,
            &crate::inbox_route::SteerReply {
                id: message_id.to_string(),
                seq,
            },
        ))
    }

    /// Pause or resume delivery for both queues.
    ///
    /// The state is one `agent/inbox` row, so a second process sees the same
    /// answer and a restart cannot lose it. A no-op request appends nothing and
    /// replies `seq: 0`; that is different from "a row was written at seq 0",
    /// which the log never assigns. Pausing never cancels a turn that is already
    /// running; it stops the next claim.
    pub(super) fn handle_inbox_pause(&self, request: &Request, id: &str) -> ApiResult<Response> {
        let body: crate::inbox_route::PauseRequest =
            self.prepare_inbox_post(request, id, "a queue pause needs a paused boolean")?;

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        if state.inbox.paused == body.paused {
            return Ok(Response::json(
                200,
                &crate::inbox_route::PauseReply {
                    paused: body.paused,
                    seq: 0,
                },
            ));
        }
        let event = h_agent_agent::inbox::set_paused(id, body.paused);
        let seq = self.append_inbox_rows(id, std::slice::from_ref(&event), "pause")?;
        drop(_guard);
        drop(_slot);
        Ok(Response::json(
            200,
            &crate::inbox_route::PauseReply {
                paused: body.paused,
                seq,
            },
        ))
    }

    /// One session's current plan, folded from the `todo_write` calls in its log.
    ///
    /// This is a read and nothing else, so it answers on a session that has never
    /// run a turn. A session that never called `todo_write` is
    /// `{"todos":[],"updatedAtSeq":0}` -- a fact, not a 404; only a missing
    /// log is a 404, and an unreadable one is never an empty list.
    pub(super) fn handle_todos(&self, id: &str) -> ApiResult<Response> {
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let plan =
            crate::activity_route::read_plan(&self.session_path(id)).map_err(activity_failure)?;
        Ok(Response::json(200, &plan))
    }

    /// Every tool call in this session's log with the outcome the log records.
    ///
    /// A `tool/call` with no matching `tool/result` is
    /// `running`: the log has no conclusion, which covers both a call
    /// still executing and a process that died in the middle of one. Reporting
    /// either as a success would be a claim the log does not make.
    pub(super) fn handle_activity(&self, request: &Request, id: &str) -> ApiResult<Response> {
        // 上限与默认值都在这里：?limit= 说的是「要多少条」，不是「从哪条开始」，
        // 所以非正数直接拒绝，而不是悄悄当成默认值。
        let limit = parse_positive(
            request.query("limit"),
            100,
            500,
            "limit must be a positive integer",
        )?;
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let activity = crate::activity_route::read_activity(&self.session_path(id), limit)
            .map_err(activity_failure)?;
        Ok(Response::json(200, &activity))
    }

    /// The workspace a session was started in, or the failure that says why it
    /// could not be read.
    ///
    /// The workspace is taken from the session's own `session/start` record and
    /// never from the process or the request: the UI should see exactly the tree
    /// the agent was given, no wider and no narrower.
    pub(super) fn session_workspace(&self, id: &str) -> ApiResult<String> {
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let workspace = crate::workspace_route::workspace_of(&self.session_path(id))
            .map_err(workspace_failure)?;
        Ok(workspace)
    }

    /// Whether this session may change bytes on disk.
    ///
    /// The process flag is only the default for a session with nothing recorded.
    /// Once a permission preset has moved the sandbox, that folded value wins:
    /// a `read-only` session must not have an editor or a worktree action write
    /// on its behalf. An unknown mode fails closed rather than guessing.
    pub(super) fn session_writes(&self, id: &str) -> ApiResult<bool> {
        let state = self.fold_session(id).map_err(fold_failure)?;
        let sandbox = state.sandbox.trim();
        if sandbox.is_empty() {
            return Ok(self.shared.options.workspace_write);
        }
        Ok(matches!(sandbox, "workspace-write" | "full-access"))
    }

    /// The maintenance admin for this process, or the failure that says why the
    /// route cannot answer. A server embedded without a CLI has no way to spawn
    /// git, so it refuses instead of reporting an empty worktree list.
    fn maintenance_admin(&self) -> ApiResult<&crate::maintenance_route::AdminHandle> {
        self.shared
            .options
            .maintenance_admin
            .as_ref()
            .ok_or_else(|| {
                ApiFailure::new(
                    501,
                    code::NOT_IMPLEMENTED,
                    "workspace maintenance is not available in this process",
                )
            })
    }

    /// `GET|POST /api/sessions/{id}/worktrees`.
    ///
    /// GET lists only what lives under the workspace or the harness's own
    /// worktree root. POST is one of four named actions; the name is an argv
    /// element in the CLI, never a shell fragment, and the workspace comes from
    /// the session log rather than from the request.
    pub(super) fn handle_worktrees(&self, request: &Request, id: &str) -> ApiResult<Response> {
        let workspace = self.session_workspace(id)?;
        let admin = self.maintenance_admin()?;
        match request.method.as_str() {
            "GET" => admin
                .worktrees(&workspace)
                .map(|report| Response::json(200, &report))
                .map_err(maintenance_failure),
            "POST" => {
                if !self.session_writes(id)? {
                    return Err(ApiFailure::new(
                        403,
                        code::FORBIDDEN,
                        "this session may not edit the workspace",
                    ));
                }
                self.prepare_post(request)?;
                let body: crate::maintenance_route::WorktreeRequest =
                    self.parse_json(request)?.ok_or_else(|| {
                        ApiFailure::new(
                            422,
                            code::UNPROCESSABLE,
                            "a worktree action needs `action` and `name`",
                        )
                    })?;
                let action = body.action.trim().to_ascii_lowercase();
                if !crate::maintenance_route::valid_worktree_action(&action) {
                    return Err(ApiFailure::new(
                        422,
                        code::UNPROCESSABLE,
                        "action must be create, remove, merge or reclaim",
                    ));
                }
                let name = body.name.trim();
                if name.is_empty() {
                    return Err(ApiFailure::new(
                        422,
                        code::UNPROCESSABLE,
                        "a worktree action needs a name",
                    ));
                }
                admin
                    .worktree_action(&workspace, &action, name)
                    .map(|report| Response::json(200, &report))
                    .map_err(maintenance_failure)
            }
            _ => Err(method_not_allowed("GET, POST")),
        }
    }

    /// `GET /api/sessions/{id}/checkpoints`.
    ///
    /// A missing `.h-agent/checkpoints` directory is an empty list; a directory
    /// that exists but cannot be read is a diagnostic, because those are
    /// different facts and one of them means "your snapshots are still there".
    pub(super) fn handle_checkpoints(&self, id: &str) -> ApiResult<Response> {
        let workspace = self.session_workspace(id)?;
        self.maintenance_admin()?
            .checkpoints(&workspace)
            .map(|report| Response::json(200, &report))
            .map_err(maintenance_failure)
    }

    /// `POST /api/sessions/{id}/checkpoints/{checkpointId}/restore`.
    ///
    /// Restoring writes file bytes, so it obeys the same permission as a save.
    /// The reply says `partial:true` when any path failed; the UI must not turn
    /// that into "restored".
    pub(super) fn handle_checkpoint_restore(
        &self,
        request: &Request,
        id: &str,
        checkpoint_id: &str,
    ) -> ApiResult<Response> {
        let (admin, workspace) = self.checkpoint_target(request, id, checkpoint_id)?;
        admin
            .restore_checkpoint(&workspace, checkpoint_id)
            .map(|reply| Response::json(200, &reply))
            .map_err(maintenance_failure)
    }

    /// `DELETE /api/sessions/{id}/checkpoints/{checkpointId}`.
    pub(super) fn handle_checkpoint_discard(
        &self,
        request: &Request,
        id: &str,
        checkpoint_id: &str,
    ) -> ApiResult<Response> {
        let (admin, workspace) = self.checkpoint_target(request, id, checkpoint_id)?;
        admin
            .discard_checkpoint(&workspace, checkpoint_id)
            .map(|report| Response::json(200, &report))
            .map_err(maintenance_failure)
    }

    /// Shared guard for checkpoint write routes: the caller must be allowed to
    /// edit the session's workspace, the request must be a POST, and the
    /// checkpoint id must be present before an admin handle is opened.
    fn checkpoint_target(
        &self,
        request: &Request,
        id: &str,
        checkpoint_id: &str,
    ) -> ApiResult<(&crate::maintenance_route::AdminHandle, String)> {
        if !self.session_writes(id)? {
            return Err(ApiFailure::new(
                403,
                code::FORBIDDEN,
                "this session may not edit the workspace",
            ));
        }
        self.prepare_post(request)?;
        let workspace = self.session_workspace(id)?;
        if checkpoint_id.trim().is_empty() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such checkpoint"));
        }
        let admin = self.maintenance_admin()?;
        Ok((admin, workspace))
    }

    /// One directory of the session's workspace.
    ///
    /// Read-only and process-free: it names the tree the agent is working in so
    /// the editor pane can show it. Nothing here can write, so the policy, the
    /// approval prompt and the `tool/call` record still cover every change.
    pub(super) fn handle_workspace_files(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        let workspace = self.session_workspace(id)?;
        // `?q=` is the composer's `@` picker: a bounded path search. Without
        // it the route keeps its original meaning, one directory listing.
        if let Some(query) = request.query("q") {
            let limit = parse_positive(
                request.query("limit"),
                crate::workspace_route::SEARCH_PATH_LIMIT_DEFAULT,
                crate::workspace_route::SEARCH_PATH_LIMIT_MAX,
                "limit must be a positive integer",
            )?;
            return crate::workspace_route::search_paths(&workspace, query, limit)
                .map(|found| Response::json(200, &found.to_json()))
                .map_err(workspace_failure);
        }
        let path = request.query("path").unwrap_or("");
        let listing = match &self.shared.options.workspace_backend {
            Some(backend) => backend.list(&workspace, path),
            None => crate::workspace_route::list_dir(&workspace, path),
        }
        .map_err(workspace_failure)?;
        Ok(Response::json(200, &listing.to_json()))
    }

    /// One file of the session's workspace, as text.
    ///
    /// A binary file is answered as `{"binary":true,"text":""}` rather than as an
    /// error: the file exists and the reader is entitled to be told that, instead
    /// of being told the path was wrong.
    pub(super) fn handle_workspace_file(&self, request: &Request, id: &str) -> ApiResult<Response> {
        let workspace = self.session_workspace(id)?;
        let Some(path) = request.query("path") else {
            return Err(ApiFailure::new(
                400,
                code::BAD_REQUEST,
                "the path parameter is required",
            ));
        };
        if path.trim().is_empty() {
            return Err(ApiFailure::new(
                400,
                code::BAD_REQUEST,
                "the path parameter is required",
            ));
        }
        let body = match &self.shared.options.workspace_backend {
            Some(backend) => backend.read(&workspace, path),
            None => crate::workspace_route::read_file(&workspace, path),
        }
        .map_err(workspace_failure)?;
        Ok(Response::json(200, &body.to_json()))
    }

    /// Save an edited buffer back into the session's workspace.
    ///
    /// A person saving a file is not the model calling a tool, so this is not a
    /// `tool/call`: the policy and the approval prompt constrain what the model
    /// may do unwatched, and the person at the keyboard is who they protect. What
    /// a save does need is to be reviewable, which is what the `file/write` event
    /// buys — a record of which bytes replaced which digest, so a later
    /// disagreement between "what the agent read" and "what is on disk" has an
    /// explanation instead of only a suspicion.
    ///
    /// A refused save appends nothing. The write happens first and the event
    /// second, because a line describing bytes that never landed is worse than a
    /// file whose save failed loudly.
    pub(super) fn handle_workspace_write(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        if !self.session_writes(id)? {
            return Err(ApiFailure::new(
                403,
                code::FORBIDDEN,
                "this session may not edit the workspace",
            ));
        }
        self.prepare_post(request)?;
        let workspace = self.session_workspace(id)?;
        let Some(body) = self.parse_json::<FileWriteRequest>(request)? else {
            return Err(ApiFailure::new(
                400,
                code::BAD_REQUEST,
                "a body with path and text is required",
            ));
        };
        if body.path.trim().is_empty() {
            return Err(ApiFailure::new(
                400,
                code::BAD_REQUEST,
                "the path is required",
            ));
        }
        let written = match &self.shared.options.workspace_backend {
            Some(backend) => backend.write(
                &workspace,
                &body.path,
                &body.text,
                body.expected_sha256.as_deref(),
            ),
            None => crate::workspace_route::write_file(
                &workspace,
                &body.path,
                &body.text,
                body.expected_sha256.as_deref(),
            ),
        }
        .map_err(workspace_failure)?;

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        let mut event = Event::new(
            id,
            EventType::FILE_WRITE,
            Some(json!({
                "path": written.path,
                "bytes": written.bytes,
                "sha256": written.sha256,
            })),
        );
        // The turn in flight, or nothing when the session is idle: a save is not
        // part of a turn and saying it was one would be a claim about ordering
        // the log cannot support.
        event.turn = state.turns.running;
        self.append_locked(id, &event).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("the file was saved but its record could not be appended: {error}"),
            )
        })?;
        Ok(Response::json(200, &written.to_json()))
    }

    /// Put one file back to its committed bytes.
    ///
    /// It obeys the same permission as a save (`Options.workspace_write`): a
    /// session whose tools may not touch the workspace must not have its editor
    /// rewrite it either, or the two faces of one session would describe
    /// different trees and the quiet one would win.
    ///
    /// The event is `file/revert`, not `file/write`: both move bytes, but a reader
    /// asking "did a person type this, or did they throw their edit away" needs an
    /// answer the log can give.
    pub(super) fn handle_workspace_revert(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        if !self.session_writes(id)? {
            return Err(ApiFailure::new(
                403,
                code::FORBIDDEN,
                "this session may not edit the workspace",
            ));
        }
        self.prepare_post(request)?;
        let workspace = self.session_workspace(id)?;
        let Some(body) = self.parse_json::<FileRevertRequest>(request)? else {
            return Err(ApiFailure::new(
                400,
                code::BAD_REQUEST,
                "a body with a path is required",
            ));
        };
        if body.path.trim().is_empty() {
            return Err(ApiFailure::new(
                400,
                code::BAD_REQUEST,
                "the path is required",
            ));
        }
        let written = match &self.shared.options.workspace_backend {
            Some(backend) => backend.revert(&workspace, &body.path),
            None => crate::workspace_route::revert_file(&workspace, &body.path),
        }
        .map_err(workspace_failure)?;

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        let mut event = Event::new(
            id,
            EventType::FILE_REVERT,
            Some(json!({
                "path": written.path,
                "bytes": written.bytes,
                "sha256": written.sha256,
            })),
        );
        event.turn = state.turns.running;
        self.append_locked(id, &event).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("the file was restored but its record could not be appended: {error}"),
            )
        })?;
        Ok(Response::json(200, &written.to_json()))
    }
    ///
    /// A workspace that is not a repository, or a machine with no `git`, answers
    /// with an empty list: "nothing is versioned here" is a fact about the tree,
    /// not a failure of the request.
    ///
    /// With `?path=`, the same route answers one file's unified diff instead of
    /// the list. One route rather than two because the question is the same --
    /// "what changed" -- and the answer is the same shape with more detail; two
    /// routes would let the list and the detail disagree about which files are
    /// changed.
    pub(super) fn handle_workspace_diff(&self, request: &Request, id: &str) -> ApiResult<Response> {
        let workspace = self.session_workspace(id)?;
        match request.query("path") {
            Some(path) if !path.trim().is_empty() => {
                let diff = match &self.shared.options.workspace_backend {
                    Some(backend) => backend.diff(&workspace, path),
                    None => crate::workspace_route::diff_for(&workspace, path),
                }
                .map_err(workspace_failure)?;
                Ok(Response::json(200, &diff.to_json()))
            }
            _ => {
                let changes = match &self.shared.options.workspace_backend {
                    Some(backend) => backend.changes(&workspace),
                    None => crate::workspace_route::list_diff(&workspace),
                }
                .map_err(workspace_failure)?;
                let files: Vec<serde_json::Value> =
                    changes.iter().map(|change| change.to_json()).collect();
                Ok(Response::json(200, &serde_json::json!({ "files": files })))
            }
        }
    }

    /// Text search across every file in that workspace.
    ///
    /// Bounded on purpose: the query may be one character, and a workspace may
    /// contain a directory with fifty thousand files in it. The answer says how
    /// many files were read and whether the caps were reached, so "no matches"
    /// and "not looked at" do not wear the same sentence.
    pub(super) fn handle_workspace_search(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        let workspace = self.session_workspace(id)?;
        let query = request.query("q").unwrap_or_default();
        if query.trim().is_empty() {
            return Err(workspace_failure(
                crate::workspace_route::Problem::EmptyQuery,
            ));
        }
        let limit = request
            .query("limit")
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(crate::workspace_route::MAX_MATCHES);
        let found = match &self.shared.options.workspace_backend {
            Some(backend) => backend.search(&workspace, query, limit),
            None => crate::workspace_route::search(&workspace, query, limit),
        }
        .map_err(workspace_failure)?;
        Ok(Response::json(200, &found.to_json()))
    }

    /// The subagent tree of one session, joined with each child's timing.
    ///
    /// A read: it starts no process and appends nothing. A session that has run
    /// but delegated nothing answers with an empty tree, because "no children"
    /// is a fact about a session that exists; only a session with no log at all
    /// is a 404.
    pub(super) fn handle_subagents(&self, id: &str) -> ApiResult<Response> {
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let reply =
            crate::subagent_route::read(&self.shared.options.data_dir, id).map_err(|problem| {
                match problem {
                    crate::subagent_route::Problem::NotFound => {
                        ApiFailure::new(404, code::NOT_FOUND, "no such session")
                    }
                    // The log is there but the walk could not read it. Reporting
                    // that as "no such session" would blame the caller for the disk.
                    crate::subagent_route::Problem::Read(message) => ApiFailure::new(
                        500,
                        code::LOG_READ_FAILED,
                        format!("the subagent tree could not be read: {message}"),
                    ),
                }
            })?;
        Ok(Response::json(200, &reply))
    }

    /// `POST /api/sessions/{id}/subagents`: create one new child.
    ///
    /// The server chooses the child id and sibling name, records the
    /// `subagent/catalog` row itself (it is this log's writer), then asks the
    /// CLI to start a process for that id. The child writes its own log; it
    /// never appends to this one. If the process cannot start, the catalog row
    /// is still a true record that a child was created and failed to launch.
    /// The caller may ask for a `continuable` child; that mode is what makes a
    /// later `…/prompt` possible after an interruption or a spent budget.
    pub(super) fn handle_subagent_spawn(
        &self,
        request: &Request,
        parent: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(parent) || !self.session_path(parent).is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let parsed: crate::control_route::SubagentSpawnBody =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        let prompt = parsed.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a new subagent needs a non-empty prompt",
            ));
        }
        // Tools and the handoff sheet are both the caller's choice; check them
        // here so a typo is a 422 and no child process is started. The CLI
        // re-resolves the spec against the same builtin list when it starts.
        let data_dir = &self.shared.options.data_dir;
        let tools = match &parsed.tools {
            None => String::from("read-only"),
            Some(names) => {
                let wanted: Vec<String> = names
                    .iter()
                    .map(|name| name.trim().to_string())
                    .filter(|name| !name.is_empty())
                    .collect();
                let resolved = if wanted.iter().any(|name| name == "all") {
                    if wanted.iter().any(|name| name != "all") {
                        return Err(ApiFailure::new(
                            422,
                            code::UNPROCESSABLE,
                            "\"all\" cannot be combined with other tool names",
                        ));
                    }
                    h_agent_subagent::tools::available_names(data_dir)
                } else {
                    h_agent_subagent::tools::resolve_tool_names(&wanted)
                };
                if resolved.is_empty() {
                    String::from("none")
                } else {
                    let available = h_agent_subagent::tools::available_names(data_dir);
                    if let Some(unknown) = resolved
                        .iter()
                        .find(|name| !available.iter().any(|known| known == *name))
                    {
                        return Err(ApiFailure::new(
                            422,
                            code::UNPROCESSABLE,
                            format!(
                                "unknown tool {unknown:?}; available here: {}",
                                available.join(", ")
                            ),
                        ));
                    }
                    resolved.join(",")
                }
            }
        };
        let brief = match &parsed.brief {
            None | Some(serde_json::Value::Null) => String::new(),
            Some(value) => {
                let sheet = h_agent_subagent::brief::Brief::parse(value)
                    .map_err(|message| ApiFailure::new(422, code::UNPROCESSABLE, message))?;
                if sheet.is_empty() {
                    String::new()
                } else {
                    serde_json::to_string(value).map_err(|error| {
                        ApiFailure::new(
                            422,
                            code::UNPROCESSABLE,
                            format!("brief could not be stored: {error}"),
                        )
                    })?
                }
            }
        };
        let Some(admin) = self.shared.options.control_admin.as_ref() else {
            return Err(ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner for subagents",
            ));
        };
        let nodes = h_agent_subagent::list::descendants(&self.shared.options.data_dir, parent)
            .map_err(|error| {
                ApiFailure::new(
                    500,
                    code::LOG_READ_FAILED,
                    format!("the subagent tree could not be read: {}", error.message()),
                )
            })?;
        let mut names = std::collections::BTreeSet::new();
        let mut stack = nodes;
        while let Some(node) = stack.pop() {
            if let Some(name) = node.entry.name {
                names.insert(name);
            }
            stack.extend(node.children);
        }
        let name = h_agent_subagent::names::reserve(&names, None)
            .map_err(|error| ApiFailure::new(500, code::INTERNAL, error.message()))?;
        // A child id is not a session id: subagent paths enforce the
        // `<stamp>-<hex>` shape, and a session-shaped `s_…` id would be refused
        // by `h-agent subagent start` after the catalog row had already been
        // written. Mint the child-shaped id here, from the same rule the
        // subagent runner uses.
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as i64)
            .unwrap_or(0);
        let child = h_agent_subagent::new_child_id(now_ms)
            .map_err(|error| ApiFailure::new(500, code::INTERNAL, error.message()))?;
        // The mode is the caller's one real choice: a continuable child can be
        // resumed after an interruption or a spent token budget, a one-shot child
        // cannot. The catalog row must record the same mode the process is
        // started with, because `prompt` later trusts this row.
        let mode = match parsed.mode.trim() {
            "" | "one-shot" => h_agent_subagent::Mode::OneShot,
            "continuable" => h_agent_subagent::Mode::Continuable,
            other => {
                return Err(ApiFailure::new(
                    422,
                    code::UNPROCESSABLE,
                    format!("mode must be one-shot or continuable, not {other:?}"),
                ))
            }
        };
        let request = crate::control_route::SubagentSpawnRequest {
            prompt,
            label: parsed.label.trim().to_string(),
            mode: mode.as_str().to_string(),
            tools,
            brief,
        };
        let reply = admin
            .spawn_subagent(parent, &child, &name, &request)
            .map_err(control_failure)?;
        let entry =
            h_agent_subagent::CatalogEntry::new(child.clone(), mode).with_name(name.clone());
        let mut event = Event::new(
            parent,
            EventType::SUBAGENT_CATALOG,
            Some(entry.to_payload()),
        );
        event.turn = 0;
        self.append_locked(parent, &event).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!(
                    "the subagent catalog row could not be written: {}",
                    error.message()
                ),
            )
        })?;
        Ok(Response::json(202, &reply))
    }

    /// `POST /api/sessions/{id}/subagents/{child}/prompt`: append one turn to
    /// an existing continuable child. The parent relation and the child mode
    /// come from the parent's own catalog rows, not from the caller. The CLI
    /// starts a second process; this route answers 202 once that process exists,
    /// because the model's answer belongs to the child log, not to HTTP.
    pub(super) fn handle_subagent_prompt(
        &self,
        request: &Request,
        parent: &str,
        child: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(parent) || !self.session_path(parent).is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        if !h_agent_subagent::is_child_id(child) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such child"));
        }
        let mode = crate::control_route::child_mode(&self.shared.options.data_dir, parent, child)
            .map_err(control_failure)?
            .ok_or_else(|| ApiFailure::new(404, code::NOT_FOUND, "no such child"))?;
        if mode != h_agent_subagent::Mode::Continuable {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "this child is one-shot; only a continuable child accepts another turn",
            ));
        }
        // The catalog row can outlive the log (a child log deleted by hand).
        // A prompt process that can only fail is a 409 here, not a 202 that
        // sends the operator to a log file to discover it.
        if !h_agent_subagent::child_log_path(&self.shared.options.data_dir, child).is_file() {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "this child has no session log to resume",
            ));
        }
        let body: crate::control_route::PromptRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "a prompt needs a text body")
            })?;
        let text = body.text.trim();
        if text.is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "the prompt is empty",
            ));
        }
        if text.len() > 16 * 1024 {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "the prompt is longer than 16 KiB",
            ));
        }
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot prompt a child",
            )
        })?;
        let reply = admin
            .prompt_child(parent, child, text)
            .map_err(control_failure)?;
        Ok(Response::json(202, &reply))
    }

    /// `POST /api/sessions/{id}/subagents/{child}/interrupt`: write the cancel
    /// marker the runner polls. The relation comes from the catalog; the actor
    /// is always the operator, who may interrupt any descendant.
    pub(super) fn handle_subagent_interrupt(
        &self,
        request: &Request,
        parent: &str,
        child: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(parent) || !self.session_path(parent).is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        if !h_agent_subagent::is_child_id(child) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such child"));
        }
        let related =
            crate::control_route::is_descendant(&self.shared.options.data_dir, parent, child)
                .map_err(control_failure)?;
        if !related {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such child"));
        }
        h_agent_subagent::cancel_file::request(&self.shared.options.data_dir, child).map_err(
            |error| {
                ApiFailure::new(
                    500,
                    code::INTERNAL,
                    format!(
                        "the cancel marker could not be written: {}",
                        error.message()
                    ),
                )
            },
        )?;
        Ok(Response::json(
            200,
            &serde_json::json!({"child": child, "requested": true}),
        ))
    }

    /// The last verify and pull-request reports recorded by the CLI for one
    /// session. A read of two cache files: no command is started and no log is
    /// touched. A session with no recorded report answers with both fields
    /// absent, because "never ran it" is a fact about a session that exists.
    fn observed_models(&self) -> crate::model_route::ModelsReport {
        crate::model_route::observed(
            &self.shared.options.data_dir,
            &self.shared.options.providers.model,
        )
    }

    pub(super) fn handle_usage(&self, id: &str) -> ApiResult<Response> {
        match crate::usage_route::summarize(&self.shared.options.data_dir, id) {
            Ok(usage) => Ok(Response::json(200, &usage)),
            Err(crate::usage_route::SummaryError::NotFound) => {
                Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"))
            }
            Err(crate::usage_route::SummaryError::Unreadable(error)) => Err(ApiFailure::new(
                500,
                code::LOG_READ_FAILED,
                format!("the session log could not be read: {}", error.message()),
            )),
        }
    }

    pub(super) fn handle_pr_publish(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(id) || !self.session_path(id).is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let body: crate::control_route::PrPublishRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(
                    422,
                    code::UNPROCESSABLE,
                    "a publish needs a repo and a base branch; token may come from the request or the system credential",
                )
            })?;
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot publish a pull request",
            )
        })?;
        admin
            .publish_pr(id, &body)
            .map(|reply| Response::json(202, &reply))
            .map_err(control_failure)
    }

    pub(super) fn handle_delivery(&self, id: &str) -> ApiResult<Response> {
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        if !self.session_path(id).is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let report =
            crate::delivery_route::read(&self.shared.options.data_dir, id).map_err(|error| {
                ApiFailure::new(
                    500,
                    code::LOG_READ_FAILED,
                    format!("the delivery report could not be read: {}", error.0),
                )
            })?;
        Ok(Response::json(200, &report))
    }

    /// Every board under `<dataDir>/teams/`. A data dir without that directory
    /// answers `{"boards":[]}` and is left without one: creating it here would
    /// make a read look like a run.
    pub(super) fn team_boards(&self) -> ApiResult<teams::Boards> {
        teams::list(&self.shared.options.data_dir)
            .map_err(|error| ApiFailure::new(500, code::LOG_READ_FAILED, error.0))
    }

    fn capability_admin(
        &self,
    ) -> std::result::Result<&std::sync::Arc<dyn crate::control_route::Admin>, ApiFailure> {
        self.control_admin("read or change installed capabilities")
    }

    fn control_admin(
        &self,
        action: &str,
    ) -> std::result::Result<&std::sync::Arc<dyn crate::control_route::Admin>, ApiFailure> {
        self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                format!("this server has no CLI, so it cannot {action}"),
            )
        })
    }

    /// `GET /api/github/credential`: whether a token exists, never the token.
    pub(super) fn handle_github_credential(&self) -> ApiResult<Response> {
        let admin = self.control_admin("read the GitHub credential")?;
        let status = admin.github_credential().map_err(control_failure)?;
        Ok(Response::json(200, &status))
    }

    /// `POST /api/github/credential`: save one token in the system store.
    pub(super) fn handle_github_credential_save(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::GithubCredentialRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.token.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a credential needs a token",
            ));
        }
        let admin = self.control_admin("save the GitHub credential")?;
        let status = admin
            .set_github_credential(&body.token)
            .map_err(control_failure)?;
        Ok(Response::json(200, &status))
    }

    /// `DELETE /api/github/credential`: remove the one saved token.
    pub(super) fn handle_github_credential_remove(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.control_admin("remove the GitHub credential")?;
        let status = admin.remove_github_credential().map_err(control_failure)?;
        Ok(Response::json(200, &status))
    }

    pub(super) fn handle_skills(&self) -> ApiResult<Response> {
        let admin = self.capability_admin()?;
        let report = admin.skills().map_err(control_failure)?;
        Ok(Response::json(200, &report))
    }

    pub(super) fn handle_skill_detail(&self, name: &str) -> ApiResult<Response> {
        let admin = self.capability_admin()?;
        let detail = admin.skill_detail(name).map_err(control_failure)?;
        Ok(Response::json(200, &detail))
    }

    pub(super) fn handle_skill_roots(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::SkillRootsUpdateRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        let admin = self.capability_admin()?;
        let report = admin.set_skill_roots(&body).map_err(control_failure)?;
        Ok(Response::json(200, &report))
    }

    fn toggle_capability(
        &self,
        request: &Request,
        name: &str,
        enabled: bool,
        apply: impl FnOnce(
            &dyn crate::control_route::Admin,
            &str,
            bool,
        ) -> std::result::Result<
            crate::control_route::MutationReply,
            crate::control_route::Problem,
        >,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.capability_admin()?;
        let reply = apply(admin.as_ref(), name, enabled).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(super) fn handle_skill_toggle(
        &self,
        request: &Request,
        name: &str,
        enabled: bool,
    ) -> ApiResult<Response> {
        self.toggle_capability(request, name, enabled, |admin, name, enabled| {
            admin.set_skill_enabled(name, enabled)
        })
    }

    pub(super) fn handle_skill_update(&self, request: &Request, name: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::SkillUpdateRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.description.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a skill needs a non-empty description",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.update_skill(name, &body).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(super) fn handle_skill_install(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::SkillInstallRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(
                    422,
                    code::UNPROCESSABLE,
                    "an install needs a source directory",
                )
            })?;
        if body.from.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "an install needs a source directory",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.install_skill(&body).map_err(control_failure)?;
        Ok(Response::json(201, &reply))
    }

    pub(super) fn handle_skill_create(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::SkillCreateRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.name.trim().is_empty() || body.description.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a skill needs a name and a description",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.create_skill(&body).map_err(control_failure)?;
        Ok(Response::json(201, &reply))
    }

    pub(super) fn handle_skill_delete(&self, request: &Request, name: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.capability_admin()?;
        let reply = admin.delete_skill(name).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(super) fn handle_skill_open(&self, request: &Request, name: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::SkillOpenRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        let target = if body.target.trim().is_empty() {
            "file"
        } else {
            body.target.trim()
        };
        if target != "file" && target != "folder" {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a skill target is file or folder",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.open_skill(name, target).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(super) fn handle_mcp(&self) -> ApiResult<Response> {
        let admin = self.capability_admin()?;
        let report = admin.mcp().map_err(control_failure)?;
        Ok(Response::json(200, &report))
    }

    pub(super) fn handle_mcp_toggle(
        &self,
        request: &Request,
        name: &str,
        enabled: bool,
    ) -> ApiResult<Response> {
        self.toggle_capability(request, name, enabled, |admin, name, enabled| {
            admin.set_mcp_enabled(name, enabled)
        })
    }

    pub(super) fn handle_mcp_update(&self, request: &Request, name: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let mut body: crate::control_route::McpUpdateRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        body.name = name.to_string();
        if body.command.is_empty() && body.url.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a server needs a command or a url",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.update_mcp(&body).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(super) fn handle_mcp_install(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::McpInstallRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.name.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "an MCP server needs a name",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.install_mcp(&body).map_err(control_failure)?;
        Ok(Response::json(201, &reply))
    }

    pub(super) fn handle_mcp_remove(&self, request: &Request, name: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.capability_admin()?;
        let reply = admin.remove_mcp(name).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(super) fn handle_mcp_probe(&self, request: &Request, name: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.capability_admin()?;
        let reply = admin.probe_mcp(name).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(super) fn handle_mcp_oauth_status(&self, name: &str) -> ApiResult<Response> {
        let admin = self.capability_admin()?;
        let status = admin.mcp_oauth_status(name).map_err(control_failure)?;
        Ok(Response::json(200, &status))
    }

    pub(super) fn handle_mcp_oauth_login(
        &self,
        request: &Request,
        name: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.capability_admin()?;
        let reply = admin.start_mcp_oauth(name).map_err(control_failure)?;
        Ok(Response::json(202, &reply))
    }

    pub(super) fn handle_mcp_oauth_logout(
        &self,
        request: &Request,
        name: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let admin = self.capability_admin()?;
        let status = admin.logout_mcp_oauth(name).map_err(control_failure)?;
        Ok(Response::json(200, &status))
    }

    pub(super) fn handle_market(&self) -> ApiResult<Response> {
        let admin = self.capability_admin()?;
        let report = admin.market().map_err(control_failure)?;
        Ok(Response::json(200, &report))
    }

    pub(super) fn handle_market_search(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::MarketSearchRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.index.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a search needs an index URL",
            ));
        }
        if body.query.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a search needs a word to look for",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.market_search(&body).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(super) fn handle_market_install(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::MarketInstallRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.index.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "an install needs an index URL",
            ));
        }
        if body.name.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "an install needs a bundle name",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.market_install(&body).map_err(control_failure)?;
        Ok(Response::json(201, &reply))
    }

    pub(super) fn handle_market_remove(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::MarketInstallRequest =
            self.parse_json(request)?.ok_or_else(|| {
                ApiFailure::new(422, code::UNPROCESSABLE, "body must be a JSON object")
            })?;
        if body.name.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a remove needs a bundle name",
            ));
        }
        let admin = self.capability_admin()?;
        let reply = admin.market_remove(&body.name).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    /// `GET /api/teams/roster`: the CLI-owned roster, used to populate the
    /// dispatch form. The route is read-only, but a server without a CLI still
    /// answers 501 rather than exposing an empty roster that would look like
    /// "no teams are installed".
    pub(super) fn handle_team_roster(&self) -> ApiResult<Response> {
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot read the roster",
            )
        })?;
        let roster = admin.team_roster().map_err(control_failure)?;
        Ok(Response::json(200, &roster))
    }

    /// `GET /api/teams/{board}/log`: the background process log written by
    /// `Control::dispatch_team`. It is a bounded read; a missing log is 404,
    /// and a line-truncated answer says so instead of pretending it is whole.
    pub(super) fn handle_team_log(&self, board: &str) -> ApiResult<Response> {
        if !plain_name(board) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such board"));
        }
        let path = self
            .shared
            .options
            .data_dir
            .join("reports")
            .join("teams")
            .join(format!("{board}.log"));
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(ApiFailure::new(404, code::NOT_FOUND, "no such log"))
            }
            Err(error) => {
                return Err(ApiFailure::new(
                    500,
                    code::LOG_READ_FAILED,
                    format!("the team log could not be read: {error}"),
                ))
            }
        };
        const LIMIT: usize = 1 << 20;
        let truncated = bytes.len() > LIMIT;
        let slice = if truncated {
            &bytes[..LIMIT]
        } else {
            &bytes[..]
        };
        let log = String::from_utf8_lossy(slice).into_owned();
        Ok(Response::json(
            200,
            &crate::control_route::TeamLog {
                board: board.to_string(),
                log,
                truncated,
            },
        ))
    }

    /// `POST /api/teams`: start one roster team on a fresh board. The CLI owns
    /// the roster and the workers; this route only validates the name shape and
    /// hands the request over. A server without a CLI answers 501.
    pub(super) fn handle_team_dispatch(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: crate::control_route::TeamDispatchRequest = self
            .parse_json(request)?
            .ok_or_else(|| ApiFailure::new(422, code::UNPROCESSABLE, "a dispatch needs a team"))?;
        let team = body.team.trim();
        if !plain_name(team) {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a team slug is one path segment of lowercase letters, digits and hyphens",
            ));
        }
        if body.max_parallel == Some(0) {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "maxParallel must be at least 1",
            ));
        }
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot dispatch a team",
            )
        })?;
        let reply = admin
            .dispatch_team(&crate::control_route::TeamDispatchRequest {
                team: team.to_string(),
                max_parallel: body.max_parallel,
            })
            .map_err(control_failure)?;
        Ok(Response::json(202, &reply))
    }

    /// `POST /api/teams/{board}/retry`: run the same team into an existing
    /// board. Completed tasks are skipped by the CLI; the pending/failed rows
    /// are claimed again. This never edits a terminal task back to `pending`
    /// from the browser — the board's own transitions remain the only writer.
    pub(super) fn handle_team_retry(&self, request: &Request, board: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !plain_name(board) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such board"));
        }
        let body: crate::control_route::TeamDispatchRequest = self
            .parse_json(request)?
            .ok_or_else(|| ApiFailure::new(422, code::UNPROCESSABLE, "a retry needs a team"))?;
        let team = body.team.trim();
        if !plain_name(team) {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a team slug is one path segment of lowercase letters, digits and hyphens",
            ));
        }
        if body.max_parallel == Some(0) {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "maxParallel must be at least 1",
            ));
        }
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot retry a team",
            )
        })?;
        let reply = admin
            .retry_team(
                board,
                &crate::control_route::TeamDispatchRequest {
                    team: team.to_string(),
                    max_parallel: body.max_parallel,
                },
            )
            .map_err(control_failure)?;
        Ok(Response::json(202, &reply))
    }

    /// `POST /api/teams/{board}/stop`: stop a run this process started. A board
    /// that already finished, or one started by another process, is a conflict:
    /// guessing a pid from a directory name is how a stale board kills a
    /// stranger.
    pub(super) fn handle_team_stop(&self, request: &Request, board: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !plain_name(board) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such board"));
        }
        let admin = self.shared.options.control_admin.as_ref().ok_or_else(|| {
            ApiFailure::new(
                501,
                code::NOT_IMPLEMENTED,
                "this server has no process runner, so it cannot stop a team",
            )
        })?;
        let reply = admin.stop_team(board).map_err(control_failure)?;
        Ok(Response::json(200, &reply))
    }

    pub(super) fn handle_team_board(&self, name: &str) -> ApiResult<Response> {
        // The name is a single path segment or it is nothing. `teams::one`
        // refuses `..`, `.` and every separator before it builds a path, the
        // same order `Blobs::get` checks an attachment id in.
        let board = teams::one(&self.shared.options.data_dir, name)
            .map_err(|error| ApiFailure::new(500, code::LOG_READ_FAILED, error.0))?;
        match board {
            Some(board) => Ok(Response::json(200, &board)),
            // One answer for "unknown" and "not a plain name": the difference
            // would describe the layout of somebody else's disk.
            None => Err(ApiFailure::new(404, code::NOT_FOUND, "no such team board")),
        }
    }

    pub(super) fn handle_attachment(&self, id: &str, name: &str) -> ApiResult<Response> {
        let path = self.session_path(id);
        if !path.is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        // The name must appear in *this* session's log. Serving any blob that
        // exists would make every session's URL a key to every other session's
        // files, which is not a property anyone asked for. The log is folded
        // one record at a time; the whole file is never held as a string.
        let mut media_type = None;
        let mut found = false;
        visit_values(&path, |value| {
            if found {
                return Ok(());
            }
            let Some(refs) = value
                .get("payload")
                .and_then(|payload| payload.get("attachments"))
                .and_then(Value::as_array)
            else {
                return Ok(());
            };
            for reference in refs {
                if reference.get("id").and_then(Value::as_str) == Some(name) {
                    found = true;
                    media_type = reference
                        .get("mediaType")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    break;
                }
            }
            Ok(())
        })
        .map_err(|_| {
            ApiFailure::new(
                500,
                code::LOG_READ_FAILED,
                "the session log could not be read",
            )
        })?;
        if !found {
            // One answer for "not in this session" and "never existed": the
            // difference describes somebody else's data.
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such attachment"));
        }
        let blobs = Blobs::new(self.blob_dir());
        let bytes = blobs
            .get(name)
            .map_err(|_| ApiFailure::new(404, code::NOT_FOUND, "no such attachment"))?;
        let response = Response::new(200, bytes)
            .header(
                "Content-Type",
                media_type
                    .unwrap_or_else(|| "application/octet-stream".to_string())
                    .as_str(),
            )
            // These bytes were uploaded by the operator's own client; running
            // them as a document in the origin that holds the token would be a
            // hole.
            .header("X-Content-Type-Options", "nosniff")
            .header("Content-Disposition", "attachment")
            .header("Cache-Control", "private, max-age=31536000, immutable");
        Ok(response)
    }

    pub(super) fn handle_list(&self, request: &Request) -> ApiResult<Response> {
        let limit = parse_positive(
            request.query("limit"),
            50,
            200,
            "limit must be a positive integer",
        )?;
        let status_filter = request.query("status").unwrap_or("").trim();
        if !status_filter.is_empty()
            && !matches!(
                status_filter,
                status::IDLE
                    | status::RUNNING
                    | status::AWAITING_APPROVAL
                    | status::ENDED
                    | status::ABORTED
            )
        {
            return Err(ApiFailure::bad("unknown status filter")
                .with_details(json!({ "status": status_filter })));
        }
        let cursor = match request.query("cursor") {
            Some(raw) if !raw.is_empty() => {
                Some(decode_cursor(raw).ok_or_else(|| ApiFailure::bad("invalid cursor"))?)
            }
            _ => None,
        };

        let mut states = self.list_sessions().map_err(fold_failure)?;
        states.retain(|state| {
            if !status_filter.is_empty() && state.status() != status_filter {
                return false;
            }
            match &cursor {
                None => true,
                Some((updated, id)) => {
                    state.updated_at < *updated
                        || (state.updated_at == *updated && state.id.as_str() > id.as_str())
                }
            }
        });
        let has_more = states.len() > limit;
        states.truncate(limit);
        let summaries: Vec<SessionSummary> = states.iter().map(SessionState::summary).collect();
        let next_cursor = if has_more {
            states
                .last()
                .map(|state| encode_cursor(state.updated_at, &state.id))
        } else {
            None
        };
        Ok(Response::json(
            200,
            &SessionList {
                sessions: summaries,
                next_cursor,
            },
        ))
    }

    pub(super) fn handle_detail(&self, id: &str) -> ApiResult<Response> {
        let state = self.fold_session(id).map_err(fold_failure)?;
        Ok(Response::json(200, &state.detail()))
    }

    /// Fold older history into one summary record on demand.
    ///
    /// This is the `/compact` command's server half. It refuses while a turn is
    /// open (the planner would cut into the prompt the user is waiting on) and
    /// in a read-only session (a summary is a write). `compacted:false` is a
    /// real answer: the log was shorter than the compaction floor.
    pub(super) fn handle_compact(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        if !self.session_writes(id)? {
            return Err(ApiFailure::new(
                403,
                code::FORBIDDEN,
                "this session is read-only; compaction writes a summary",
            ));
        }
        let state = self.fold_session(id).map_err(fold_failure)?;
        if state.turns.turn_open || !state.approvals.pending.is_empty() {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "a turn is running; wait for it to finish before compacting",
            ));
        }
        let Some(factory) = self.shared.options.new_runner.as_ref() else {
            return Err(ApiFailure::new(
                503,
                "unavailable",
                "turn execution is not configured in this process",
            ));
        };
        let runner = factory(id);
        let compacted = runner.compact(id).map_err(|failure| {
            let message = failure.message();
            let status = if message.contains("not supported") {
                501
            } else {
                500
            };
            ApiFailure::new(status, code::INTERNAL, message)
        })?;
        Ok(Response::json(
            200,
            &json!({ "sessionId": id, "compacted": compacted }),
        ))
    }

    /// The session's own JSONL log, exactly as it sits on disk.
    ///
    /// This is the record the agent wrote, not a projection: the download is
    /// meant to be attached to a bug report or replayed elsewhere. It is served
    /// as an attachment so a browser saves it instead of rendering it.
    pub(super) fn handle_session_log(&self, id: &str) -> ApiResult<Response> {
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let path = self.session_path(id);
        let bytes = std::fs::read(&path).map_err(|_| {
            ApiFailure::new(404, code::NOT_FOUND, "this session has no readable log")
        })?;
        let filename = format!("{id}.jsonl");
        Ok(Response::new(200, bytes)
            .header("Content-Type", "application/x-ndjson; charset=utf-8")
            .header(
                "Content-Disposition",
                format!("attachment; filename=\"{filename}\""),
            ))
    }

    pub(super) fn handle_events(&self, request: &Request, id: &str) -> ApiResult<Response> {
        let state = self.fold_session(id).map_err(fold_failure)?;
        let after = match request.query("after") {
            None => 0,
            Some(value) => value
                .parse::<u64>()
                .map_err(|_| ApiFailure::bad("after must be a non-negative integer"))?,
        };
        let before = match request.query("before") {
            None => None,
            Some(value) => Some(
                value
                    .parse::<u64>()
                    .map_err(|_| ApiFailure::bad("before must be a non-negative integer"))?,
            ),
        };
        if before.is_some() && after > 0 {
            return Err(ApiFailure::bad("after and before cannot be combined"));
        }
        let limit = parse_positive(
            request.query("limit"),
            100,
            1000,
            "limit must be a positive integer",
        )?;
        let mut page = EventsPage {
            session_id: id.to_string(),
            from: 0,
            to: 0,
            last_seq: state.last_seq,
            events: Vec::new(),
            next_after: after,
        };
        if let Some(before) = before {
            // 向前读：取 before 之前最后 limit 条，按 seq 升序，让客户端能
            // prepend 到已有事件前面。`from > 1` 就是还有更早一页的判据。
            let records = read_raw_events_before(&state.path, before, limit)
                .map_err(|_| fold_failure(FoldError::Read))?;
            if records.is_empty() {
                page.next_after = state.last_seq;
                return Ok(Response::json(200, &page));
            }
            page.from = records.first().map(|record| record.0).unwrap_or(0);
            page.to = records.last().map(|record| record.0).unwrap_or(0);
            page.next_after = page.to;
            page.events = records.into_iter().map(|(_, value)| value).collect();
            return Ok(Response::json(200, &page));
        }
        if after >= state.last_seq {
            return Ok(Response::json(200, &page));
        }
        let records = read_raw_events(&state.path, after, limit)
            .map_err(|_| fold_failure(FoldError::Read))?;
        if records.is_empty() {
            page.next_after = state.last_seq;
            return Ok(Response::json(200, &page));
        }
        page.from = records.first().map(|record| record.0).unwrap_or(0);
        page.to = records.last().map(|record| record.0).unwrap_or(0);
        page.next_after = page.to;
        page.events = records.into_iter().map(|(_, value)| value).collect();
        Ok(Response::json(200, &page))
    }
}
