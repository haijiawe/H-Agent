//! Session creation, turn intake, event appends, and the decision routes.

use super::*;

use h_agent_runtime::app as session_app;

type RunnerFactory = Arc<dyn Fn(&str) -> Arc<dyn TurnRunner> + Send + Sync>;

/// Turn an attachment list into the JSON array a `user/message` row records.
///
/// The projection writes exactly these references; `serde_json::to_value`
/// cannot fail for this struct, but a failed conversion must not invent an
/// attachment. An empty vector is the honest fallback.
fn attachment_values(attachments: Vec<AttachmentRef>) -> Vec<Value> {
    match serde_json::to_value(attachments) {
        Ok(Value::Array(items)) => items,
        _ => Vec::new(),
    }
}

/// A create request that passed every check, with process defaults applied.
///
/// Only `Server::approved` builds one, so holding an `Approved` means "no check
/// can still fail": the append that follows cannot discover a problem halfway
/// through and leave a half-created session behind.
struct Approved {
    workspace: String,
    /// The model exactly as the request wrote it. Empty means "request
    /// default", which is what the response reports.
    model: String,
    profile: String,
    workbench: String,
    approve: String,
}

impl Server {
    /// Mint a session without going through loopback HTTP. Useful for the CLI
    /// when it is already in the server process.
    pub fn create_session(&self, request: &CreateSessionRequest) -> Result<CreateSessionResponse> {
        self.validate_and_create(request)
            .map_err(|problem| match problem {
                CreateProblem::Bad(message, _) => Error::new(ErrorKind::Invalid, message),
                CreateProblem::Conflict(message) => Error::new(ErrorKind::Conflict, message),
                CreateProblem::Internal(message) => Error::new(ErrorKind::Io, message),
            })
    }

    /// Deliver one inbound message from outside HTTP (webhook, IM bridge).
    /// The same `accept_message` path the browser uses runs, including its
    /// status guards and idempotency map; the error keeps the status code the
    /// HTTP surface would have answered.
    pub fn deliver_message(
        &self,
        id: &str,
        body: &PostMessageRequest,
        key: &str,
    ) -> std::result::Result<PostMessageResponse, (u16, String)> {
        self.accept_message(id, body, key)
            .map_err(|failure| (failure.status, failure.message))
    }

    pub(super) fn validate_and_create(
        &self,
        request: &CreateSessionRequest,
    ) -> std::result::Result<CreateSessionResponse, CreateProblem> {
        let approved = self.approved(request)?;
        self.append_session_start(&approved)
    }

    /// Every check a create request must pass, in the order the answers are owed.
    ///
    /// The order is part of the contract, not an accident of how the function
    /// grew: a caller that fixes `workspace` must be told about `workspace`
    /// next, not about `profile`. Each check below is one question with one
    /// answer, and the sequence of calls *is* the documentation of which
    /// question wins — `mod tests` at the bottom of this file pins every
    /// adjacent pair, so a reordering fails a test instead of quietly changing
    /// which error a caller sees.
    ///
    /// A fork that adds a field adds one `check_*` and one line here; nothing
    /// else in this file needs to know about it.
    fn approved(
        &self,
        request: &CreateSessionRequest,
    ) -> std::result::Result<Approved, CreateProblem> {
        let workspace = self.check_workspace(request)?;
        let profile = self.check_profile(request)?;
        let workbench = self.check_workbench(request)?;
        self.check_no_running_session(&workspace)?;
        let approve = self.check_approve(request)?;
        Ok(Approved {
            workspace,
            model: request.model.clone().unwrap_or_default(),
            profile,
            workbench,
            approve,
        })
    }

    /// The workspace must be named, absolute, and either an existing directory
    /// or a path this process can create.
    fn check_workspace(
        &self,
        request: &CreateSessionRequest,
    ) -> std::result::Result<String, CreateProblem> {
        let workspace = request.workspace.trim();
        if workspace.is_empty() {
            return Err(CreateProblem::Bad("workspace is required".into(), None));
        }
        let path = PathBuf::from(workspace);
        if !path.is_absolute() {
            return Err(CreateProblem::Bad(
                "workspace must be an absolute path".into(),
                Some(json!({ "workspace": workspace })),
            ));
        }
        if let Ok(metadata) = fs::metadata(&path) {
            if !metadata.is_dir() {
                return Err(CreateProblem::Bad(
                    "workspace exists but is not a directory".into(),
                    Some(json!({ "workspace": workspace })),
                ));
            }
        } else if fs::create_dir_all(&path).is_err() {
            return Err(CreateProblem::Bad(
                "workspace could not be created".into(),
                Some(json!({ "workspace": workspace })),
            ));
        }
        Ok(workspace.to_string())
    }

    /// A named profile must be one this build knows; empty and `default` both
    /// mean "the ordinary one".
    fn check_profile(
        &self,
        request: &CreateSessionRequest,
    ) -> std::result::Result<String, CreateProblem> {
        let profile = request.profile.as_deref().unwrap_or("").trim();
        if !profile.is_empty() && profile != "default" {
            return Err(CreateProblem::Bad(
                "unknown profile".into(),
                Some(json!({ "profile": profile, "known": ["default"] })),
            ));
        }
        Ok(profile.to_string())
    }

    /// The pack this session starts in. A named slug must be one this process
    /// can run; an unnamed one takes the process default, and an empty default
    /// records nothing — the log then says "not recorded" rather than inventing
    /// a pack (events-v1 §4.0.14).
    fn check_workbench(
        &self,
        request: &CreateSessionRequest,
    ) -> std::result::Result<String, CreateProblem> {
        let workbench = request
            .workbench
            .as_deref()
            .map(str::trim)
            .filter(|slug| !slug.is_empty())
            .unwrap_or(self.shared.options.default_workbench.trim());
        if !workbench.is_empty()
            && !self
                .workbench_infos()
                .iter()
                .any(|pack| pack.slug == workbench)
        {
            let known: Vec<String> = self
                .workbench_infos()
                .iter()
                .map(|pack| pack.slug.clone())
                .collect();
            return Err(CreateProblem::Bad(
                "unknown workbench".into(),
                Some(json!({ "workbench": workbench, "known": known })),
            ));
        }
        Ok(workbench.to_string())
    }

    /// Two live sessions in one workspace would write the same files at once;
    /// the second one is refused with the id of the first.
    fn check_no_running_session(&self, workspace: &str) -> std::result::Result<(), CreateProblem> {
        for state in self.list_sessions().map_err(|_| {
            CreateProblem::Internal("the sessions directory could not be read".into())
        })? {
            let active = matches!(state.status(), status::RUNNING | status::AWAITING_APPROVAL);
            if active && same_path(&state.workspace, workspace) {
                return Err(CreateProblem::Conflict(state.id.clone()));
            }
        }
        Ok(())
    }

    /// The approval mode this session runs under. A named mode must be one this
    /// process offered at startup; an unnamed one takes the process default.
    /// Empty records nothing, which keeps pre-field logs readable.
    fn check_approve(
        &self,
        request: &CreateSessionRequest,
    ) -> std::result::Result<String, CreateProblem> {
        let approve = request
            .approve
            .as_deref()
            .map(str::trim)
            .filter(|mode| !mode.is_empty())
            .unwrap_or(self.shared.options.default_approve.trim());
        if !approve.is_empty()
            && !self
                .shared
                .options
                .approvals
                .iter()
                .any(|mode| mode == approve)
        {
            return Err(CreateProblem::Bad(
                "unknown approval mode".into(),
                Some(json!({
                    "approve": approve,
                    "known": self.shared.options.approvals,
                })),
            ));
        }
        Ok(approve.to_string())
    }

    /// Mint the id, write the one `session/start` row, and report it back.
    ///
    /// Nothing here decides whether the request was legal: every judgement lives
    /// in `approved`. This half only does what the event log allows one writer to
    /// do once.
    fn append_session_start(
        &self,
        approved: &Approved,
    ) -> std::result::Result<CreateSessionResponse, CreateProblem> {
        let id = new_session_id().map_err(|error| CreateProblem::Internal(error.to_string()))?;
        h_agent_core::SessionId::parse(&id)
            .map_err(|error| CreateProblem::Internal(error.to_string()))?;
        let mut payload = json!({
            "workspace": approved.workspace,
            "cwd": approved.workspace,
            "startedBy": "api",
        });
        if !approved.model.trim().is_empty() {
            payload["model"] = json!(approved.model);
        }
        if !approved.profile.is_empty() {
            payload["profile"] = json!(approved.profile);
        }
        if !approved.workbench.is_empty() {
            payload["workbench"] = json!(approved.workbench);
        }
        if !approved.approve.is_empty() {
            payload["approve"] = json!(approved.approve);
        }
        // The containment a new session starts in is the process default; a
        // later `sandbox/mode` row is what moves it (events-v1 §4.0.23).
        let sandbox = self.shared.options.capabilities.mode.trim();
        if !sandbox.is_empty() {
            payload["sandbox"] = json!(sandbox);
        }
        let event = Event::new(&id, EventType::SESSION_START, Some(payload));
        let log_path = self.session_path(&id);
        let _slot = self.session_lock(&id);
        let _guard = lock_slot(&_slot);
        let seq = session_app::append_event(&log_path, &event)
            .map_err(|error| CreateProblem::Internal(error.to_string()))?;
        let created = now_millis();
        Ok(CreateSessionResponse {
            session: SessionSummary {
                id,
                // 刚创建的会话还没有用户消息：标题缺席，而不是编一个。
                title: String::new(),
                created_at: created,
                updated_at: created,
                status: status::IDLE.to_string(),
                last_seq: seq,
                turns: 0,
                workspace: approved.workspace.clone(),
                model: approved.model.clone(),
                // 刚写下的日志里没有 session/archived。
                archived: false,
            },
            last_seq: seq,
        })
    }

    pub(super) fn handle_create(&self, request: &Request) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: CreateSessionRequest =
            self.parse_json(request)?.unwrap_or(CreateSessionRequest {
                workspace: String::new(),
                model: None,
                profile: None,
                workbench: None,
                approve: None,
            });
        self.validate_and_create(&body)
            .map_err(|problem| match problem {
                CreateProblem::Bad(message, details) => {
                    ApiFailure::bad(message).with_details(details.unwrap_or(Value::Null))
                }
                CreateProblem::Conflict(id) => ApiFailure::new(
                    409,
                    code::CONFLICT,
                    "a session for this workspace is already running",
                )
                .with_details(json!({ "sessionId": id })),
                CreateProblem::Internal(message) => ApiFailure::new(500, code::INTERNAL, message),
            })
            .map(|created| Response::json(201, &created))
    }

    pub(super) fn handle_fork(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: ForkSessionRequest = self
            .parse_json(request)?
            .unwrap_or(ForkSessionRequest { at_seq: 0 });
        let parent = self.fold_session(id).map_err(fold_failure)?;
        // `new_session_id`, not `new_id`: a session id carries the `s_` prefix, and a
        // fork is a session like any other. Using the generic id minted a 32-hex
        // child that every other route still accepted (the id grammar allows it),
        // so nothing failed — but the child then looked unlike every other session
        // in the list, and the CLI's own fork mints `s_`-prefixed ids, so the two
        // implementations disagreed about what a session id looks like.
        let target_id = new_session_id().map_err(fork_failure)?;
        let target_path = self.session_path(&target_id);
        let result = session_app::fork_session(&parent.path, &target_path, &target_id, body.at_seq)
            .map_err(fork_failure)?;
        let child = self
            .fold_session(&result.session_id)
            .map_err(fold_failure)?;
        Ok(Response::json(
            201,
            &CreateSessionResponse {
                session: child.summary(),
                last_seq: child.last_seq,
            },
        ))
    }

    pub(super) fn handle_post_message(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let key = request
            .header(IDEMPOTENCY_KEY_HEADER)
            .unwrap_or("")
            .trim()
            .to_string();
        if key.is_empty() {
            return Err(ApiFailure::new(
                428,
                code::PRECONDITION_FAILED,
                "the Idempotency-Key header is required",
            ));
        }
        if key.len() > MAX_KEY {
            return Err(ApiFailure::bad("the idempotency key is too long"));
        }
        let body: PostMessageRequest = self.parse_json(request)?.unwrap_or(PostMessageRequest {
            text: String::new(),
            attachments: None,
            plan: false,
            mode: None,
        });
        if let Some(mode) = body.mode.as_deref() {
            if !matches!(mode, "prompt" | "queue" | "steer") {
                return Err(ApiFailure::bad(format!(
                    "unknown message mode {mode:?}; expected prompt, queue or steer"
                )));
            }
        }
        validate_text(&body.text)?;
        if let Some(attachments) = &body.attachments {
            if attachments.len() > MAX_ATTACHMENTS {
                return Err(ApiFailure::bad("at most 10 attachments are allowed"));
            }
            for attachment in attachments {
                if !matches!(
                    attachment.kind.as_str(),
                    attachment_kind::FILE
                        | attachment_kind::IMAGE
                        | attachment_kind::AUDIO
                        | attachment_kind::VIDEO
                        | attachment_kind::DIFF
                ) {
                    return Err(ApiFailure::bad("unknown attachment kind")
                        .with_details(json!({ "kind": attachment.kind })));
                }
                if attachment.data.as_deref().map(str::len).unwrap_or(0) > MAX_ATTACHMENT_DATA {
                    return Err(ApiFailure::new(
                        422,
                        code::UNPROCESSABLE,
                        "an attachment is too large",
                    )
                    .with_details(json!({ "kind": attachment.kind })));
                }
            }
        }

        let result = self.accept_message(id, &body, &key)?;
        // A replayed idempotency key changed nothing, so the wire contract
        // reports 200; a newly accepted turn is 202.
        let status = if result.deduplicated { 200 } else { 202 };
        Ok(Response::json(status, &result))
    }

    /// Decode and store every attachment body, returning what the event records.
    ///
    /// The declared `kind` decides what a body may be: an `image`, `audio`,
    /// `video` or `diff` is bytes in the request, a `file` names a path in the
    /// workspace and carries no bytes. A shape that is neither is refused
    /// before anything is written, so a rejected request leaves the data
    /// directory exactly as it was.
    pub(super) fn prepare_attachments(
        &self,
        body: &PostMessageRequest,
    ) -> ApiResult<Vec<AttachmentRef>> {
        let Some(attachments) = &body.attachments else {
            return Ok(Vec::new());
        };
        let blobs = Blobs::new(self.blob_dir());
        let mut refs = Vec::with_capacity(attachments.len());
        let mut total = 0usize;
        for attachment in attachments {
            let bytes = match attachment.kind.as_str() {
                attachment_kind::IMAGE
                | attachment_kind::AUDIO
                | attachment_kind::VIDEO
                | attachment_kind::DIFF => {
                    let Some(encoded) = attachment.data.as_deref() else {
                        return Err(ApiFailure::bad(format!(
                            "a {} attachment must carry `data`",
                            attachment.kind
                        )));
                    };
                    let decoded = base64_decode(encoded).ok_or_else(|| {
                        ApiFailure::bad("an attachment's `data` is not valid base64")
                            .with_details(json!({ "kind": attachment.kind }))
                    })?;
                    total = total.saturating_add(decoded.len());
                    if total > MAX_ATTACHMENTS_TOTAL {
                        return Err(ApiFailure::new(
                            422,
                            code::UNPROCESSABLE,
                            "the attachments are too large together",
                        ));
                    }
                    decoded
                }
                _ => Vec::new(),
            };
            let name = if bytes.is_empty() && attachment.data.is_none() {
                None
            } else {
                Some(blobs.put(&bytes).map_err(internal)?)
            };
            refs.push(AttachmentRef {
                kind: attachment.kind.clone(),
                id: name,
                media_type: attachment.media_type.clone(),
                name: attachment.name.clone(),
                bytes: bytes.len() as u64,
                path: attachment.path.clone(),
            });
        }
        Ok(refs)
    }

    pub(super) fn blob_dir(&self) -> PathBuf {
        self.shared.options.data_dir.join(BLOB_DIR)
    }

    pub(super) fn accept_message(
        &self,
        id: &str,
        body: &PostMessageRequest,
        key: &str,
    ) -> ApiResult<PostMessageResponse> {
        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        if let Some(seq) = state.idem.get(key) {
            return Ok(PostMessageResponse {
                seq: *seq,
                accepted: true,
                deduplicated: true,
            });
        }
        match state.status() {
            status::ENDED | status::ABORTED => {
                return Err(
                    ApiFailure::new(409, code::CONFLICT, "the session has ended")
                        .with_details(json!({ "status": state.status() })),
                );
            }
            status::AWAITING_APPROVAL => {
                return Err(ApiFailure::new(
                    409,
                    code::CONFLICT,
                    "the session is waiting for an approval",
                )
                .with_details(json!({ "status": state.status() })));
            }
            _ => {}
        }
        let mode = body
            .mode
            .as_deref()
            .map(str::trim)
            .filter(|mode| !mode.is_empty());
        if let Some(mode) = mode {
            let factory = self.runner_factory()?;
            let has_attachments = body
                .attachments
                .as_ref()
                .is_some_and(|attachments| !attachments.is_empty());
            if mode == "steer" && has_attachments {
                return Err(ApiFailure::new(
                    422,
                    code::UNPROCESSABLE,
                    "steering messages cannot carry attachments",
                ));
            }
            let target = match mode {
                "prompt" | "queue" => h_agent_agent::inbox::Target::NextTurn,
                "steer" => h_agent_agent::inbox::Target::NextStep,
                _ => {
                    return Err(ApiFailure::bad(format!(
                        "unknown message mode {mode:?}; expected prompt, queue or steer"
                    )));
                }
            };
            if matches!(mode, "queue" | "steer") && state.status() != status::RUNNING {
                let message = if mode == "queue" {
                    "no turn is running to queue behind"
                } else {
                    "no turn is running to steer"
                };
                return Err(ApiFailure::new(409, code::CONFLICT, message)
                    .with_details(json!({ "status": state.status() })));
            }
            let mut msg = h_agent_agent::inbox::Msg::new(&body.text).map_err(internal)?;
            msg.source = Some("web".to_string());
            if target == h_agent_agent::inbox::Target::NextTurn {
                msg.plan = Some(body.plan);
                let attachments = self.prepare_attachments(body)?;
                msg.attachments = attachment_values(attachments);
            }
            let mut event = h_agent_agent::inbox::enqueue(id, target, &state.inbox, &msg);
            if let Some(payload) = event
                .payload
                .as_mut()
                .and_then(|value| value.as_object_mut())
            {
                payload.insert("idempotencyKey".to_string(), json!(key));
            }
            let seq = self.append_locked(id, &event).map_err(|error| {
                ApiFailure::new(
                    500,
                    code::INTERNAL,
                    format!("could not append the queued message: {error}"),
                )
            })?;
            drop(_guard);
            drop(_slot);
            // Arm the resident host/watcher. For a running turn the current
            // driver also drains the queue when it finishes; for an idle prompt
            // the watcher claims the durable row as a normal resident turn.
            factory(id).wake_inbox(id).map_err(|error| {
                ApiFailure::new(
                    500,
                    code::INTERNAL,
                    format!("queued message was recorded but the runner did not wake: {error}"),
                )
            })?;
            return Ok(PostMessageResponse {
                seq,
                accepted: true,
                deduplicated: false,
            });
        }

        let factory = self.turn_factory(id)?;
        // Bodies are stored before the turn is recorded: a log line naming a body
        // that was never written would be a promise the data directory cannot keep.
        // Nothing has been appended yet, so a failure here leaves no torn turn.
        let attachments = self.prepare_attachments(body)?;
        self.begin_turn(
            id,
            &state,
            &body.text,
            attachment_values(attachments),
            key,
            body.plan,
            0,
            0,
            &factory,
        )
    }

    /// The configured runner factory, without spending turn budget. Durable
    /// inbox writes (`queue`/`steer`/`prompt`) are not a new HTTP-opened turn,
    /// so they must not charge the rate limiter.
    fn runner_factory(&self) -> ApiResult<RunnerFactory> {
        match self.shared.options.new_runner.as_ref() {
            Some(factory) => Ok(Arc::clone(factory)),
            None => Err(ApiFailure::new(
                503,
                "unavailable",
                "turn execution is not configured in this process",
            )),
        }
    }

    /// Preflight shared by every request that opens a turn: there must be a
    /// runner, and this session must still have budget left.
    ///
    /// Both are checked before anything is appended, so a refused request leaves
    /// the log untouched. Retrying checks them before closing a crashed turn as
    /// well: a `429` after that close would have mutated the log for a request
    /// that did no work.
    fn turn_factory(&self, id: &str) -> ApiResult<RunnerFactory> {
        let factory = self.runner_factory()?;

        // Charged here, not at the top of the handler: a request that is refused for
        // its state (`409`) or for a missing runner (`503`) did no work, and making it
        // spend the caller's budget would turn "stop retrying this broken request" into
        // "wait a minute before you may even see the error again". Everything below
        // this point writes events, so the budget is spent exactly once per turn.
        let limit = self.shared.limiter.limit();
        if let Some(wait) = self.shared.limiter.attempt(id, Instant::now()) {
            let secs = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
            return Err(ApiFailure::new(
                429,
                code::RATE_LIMITED,
                format!("too many turns for this session; retry in {}s", secs.max(1)),
            )
            .retry_after(wait)
            .with_details(json!({
                "sessionId": id,
                "limit": limit.max,
                "windowSeconds": limit.window.as_secs(),
                "retryAfterSeconds": secs.max(1),
            })));
        }
        Ok(factory)
    }

    /// Append one turn and hand it to the runner. The caller holds the session
    /// lock and has already done the shared preflight.
    #[allow(clippy::too_many_arguments)]
    fn begin_turn(
        &self,
        id: &str,
        state: &SessionState,
        text: &str,
        attachments: Vec<Value>,
        key: &str,
        plan: bool,
        attempt: u32,
        retry_of: u32,
        factory: &RunnerFactory,
    ) -> ApiResult<PostMessageResponse> {
        let turn = state.turns.max_turn().max(state.turns.turn_count()) + 1;
        let turn_start = session_app::turn_start_event(id, turn, attempt, retry_of);
        let _ = self.append_locked(id, &turn_start);
        // Attachment bodies stay in the blob store; the log records only the
        // references. `plan` rides the row so a retry stays read-only.
        let prompt = session_app::user_message_event(id, turn, text, key, attachments, plan, false);
        let seq = match self.append_locked(id, &prompt) {
            Ok(seq) => seq,
            Err(error) => {
                let failure = session_app::turn_end_event(id, turn, "error", 0);
                let _ = self.append_locked(id, &failure);
                return Err(ApiFailure::new(
                    500,
                    code::INTERNAL,
                    format!("could not append the user/message event: {error}"),
                ));
            }
        };

        let runner = factory(id);
        let cancel = CancelToken::default();
        let sid = id.to_string();
        {
            let mut shared = lock_state(&self.shared.state);
            let cancel_runner = runner.clone();
            let cancel_context = cancel.clone();
            shared.runs.register(sid.clone(), turn, move || {
                let _ = cancel_runner.cancel();
                cancel_context.cancel();
            });
            shared.steering.remove(&sid);
            shared.deltas.remove(&sid);
        }
        let worker = self.clone();
        let text = text.to_string();
        thread::spawn(move || {
            let context = TurnContext {
                cancel: cancel.clone(),
                delta: Some(Arc::new(ServerDeltaSink {
                    state: Arc::clone(&worker.shared.state),
                    session: sid.clone(),
                })),
                steering: Some(Arc::new(ServerSteeringSource {
                    state: Arc::clone(&worker.shared.state),
                    session: sid.clone(),
                })),
                plan,
            };
            if let Err(error) = runner.run_turn(&context, &sid, &text) {
                worker.close_failed_turn(&sid, turn, error.message());
            }
            let mut shared = lock_state(&worker.shared.state);
            if shared
                .runs
                .remove_if(&sid, |registered| *registered == turn)
                .is_some()
            {
                shared.steering.remove(&sid);
            }
        });
        Ok(PostMessageResponse {
            seq,
            accepted: true,
            deduplicated: false,
        })
    }

    /// Deliver a message to another ordinary web session on behalf of the
    /// `session_send_message` tool. A busy target receives it as a durable
    /// next-step steer; an idle target opens a new turn. Self-targets, archived
    /// or ended sessions, and subagent-owned child logs are refused so the tool
    /// cannot bypass the subagent control plane or resurrect a closed thread.
    /// Returns `(seq, steered)`.
    pub fn send_message_between(
        &self,
        from_id: &str,
        target_id: &str,
        text: &str,
    ) -> std::result::Result<(u64, bool), String> {
        let target = target_id.trim();
        let text = text.trim();
        if target.is_empty() {
            return Err("session_id is required".to_string());
        }
        if text.is_empty() {
            return Err("message must not be empty".to_string());
        }
        if target == from_id.trim() {
            return Err("cannot send a message to the current session".to_string());
        }
        if !valid_session_id(target) {
            return Err(format!("invalid session id {target:?}"));
        }
        let path = self.session_path(target);
        if !path.is_file() {
            return Err(format!("no such session: {target}"));
        }
        if session_log_is_subagent(&path) {
            return Err(
                "target session belongs to a subagent; use the subagent messaging tools instead"
                    .to_string(),
            );
        }
        let state = self
            .fold_session(target)
            .map_err(|error| error.to_string())?;
        if state.archived {
            return Err("target session is archived".to_string());
        }
        if matches!(state.status(), status::ENDED | status::ABORTED) {
            return Err("target session has ended".to_string());
        }
        let steered = state.status() == status::RUNNING;
        static SEND_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let serial = SEND_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let key = format!(
            "session-send-{}-{}-{}",
            from_id.trim(),
            h_agent_core::now_millis(),
            serial
        );
        let body = PostMessageRequest {
            text: text.to_string(),
            attachments: None,
            plan: false,
            mode: if steered {
                Some("steer".to_string())
            } else {
                None
            },
        };
        let response = self
            .accept_message(target, &body, &key)
            .map_err(|failure| failure.message)?;
        Ok((response.seq, steered))
    }

    /// Open a continuation turn after the host restarted and closed an
    /// interrupted turn. This is the same path as a browser prompt, without an
    /// HTTP request: it records `turn/start` + `user/message`, then starts the
    /// runner on a worker thread. The caller is responsible for the policy
    /// decision (crash-loop guard, opt-out) before calling this.
    pub fn auto_resume_turn(&self, id: &str, text: &str) -> std::result::Result<(), String> {
        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(|error| error.to_string())?;
        match state.status() {
            status::RUNNING | status::AWAITING_APPROVAL => {
                return Err("the session is already busy".to_string());
            }
            status::ENDED | status::ABORTED => {
                return Err("the session has ended".to_string());
            }
            _ => {}
        }
        let factory = self.turn_factory(id).map_err(|failure| failure.message)?;
        let turn = state.turns.max_turn().max(state.turns.turn_count()) + 1;
        let key = format!("auto-resume-{turn}");
        self.begin_turn(id, &state, text, Vec::new(), &key, false, 1, 0, &factory)
            .map(|_| ())
            .map_err(|failure| failure.message)
    }

    /// `POST /api/sessions/{id}/retry`: open a new attempt of the last turn
    /// after it ended in `error` or `cancelled`.
    ///
    /// The prompt and attachment references come from the log, not from the
    /// request: a retry must repeat what actually ran, and a caller cannot be
    /// allowed to silently substitute a different question. The failed turn is
    /// never rewritten; the retry gets its own number and records which attempt
    /// it is and which turn it repeats.
    pub(super) fn handle_retry_turn(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !request.body.iter().all(|byte| byte.is_ascii_whitespace()) {
            return Err(ApiFailure::bad("retry takes no request body"));
        }
        let key = request
            .header(IDEMPOTENCY_KEY_HEADER)
            .unwrap_or("")
            .trim()
            .to_string();
        if key.is_empty() {
            return Err(ApiFailure::new(
                428,
                code::PRECONDITION_FAILED,
                "the Idempotency-Key header is required",
            ));
        }
        if key.len() > MAX_KEY {
            return Err(ApiFailure::bad("the idempotency key is too long"));
        }
        let result = self.accept_retry(id, &key)?;
        let status = if result.deduplicated { 200 } else { 202 };
        Ok(Response::json(status, &result))
    }

    fn accept_retry(&self, id: &str, key: &str) -> ApiResult<PostMessageResponse> {
        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        if let Some(seq) = state.idem.get(key) {
            return Ok(PostMessageResponse {
                seq: *seq,
                accepted: true,
                deduplicated: true,
            });
        }
        match state.status() {
            status::ENDED | status::ABORTED => {
                return Err(
                    ApiFailure::new(409, code::CONFLICT, "the session has ended")
                        .with_details(json!({ "status": state.status() })),
                );
            }
            status::AWAITING_APPROVAL => {
                return Err(ApiFailure::new(
                    409,
                    code::CONFLICT,
                    "the session is waiting for an approval",
                )
                .with_details(json!({ "status": state.status() })));
            }
            _ => {}
        }
        let Some(last) = state.turns.last_turn() else {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "this session has no turn to retry",
            ));
        };
        if last.number == 0 || last.text.trim().is_empty() {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "the last turn has no user message to repeat",
            )
            .with_details(json!({ "turn": last.number })));
        }
        if last.open && lock_state(&self.shared.state).runs.contains(id) {
            return Err(
                ApiFailure::new(409, code::CONFLICT, "the last turn is still running")
                    .with_details(json!({ "turn": last.number })),
            );
        }
        if !last.open
            && !matches!(
                last.end_reason.as_str(),
                "error" | "cancelled" | "interrupted"
            )
        {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "the last turn did not fail; retrying it would repeat completed work",
            )
            .with_details(json!({ "turn": last.number, "reason": last.end_reason })));
        }

        let factory = self.turn_factory(id)?;
        if last.open {
            // A crashed host left the turn without an ending row. Close it the
            // way `--resume` does, but say `interrupted`: nobody cancelled this
            // turn, the process hosting it disappeared.
            let end = session_app::turn_end_event(
                id,
                last.number,
                h_agent_agent::TURN_INTERRUPTED,
                state.turns.turn_steps,
            );
            self.append_locked(id, &end).map_err(|error| {
                ApiFailure::new(
                    500,
                    code::INTERNAL,
                    format!("could not close the interrupted turn: {error}"),
                )
            })?;
        }
        let attempt = if last.attempt > 1 {
            last.attempt.saturating_add(1)
        } else {
            2
        };
        self.begin_turn(
            id,
            &state,
            &last.text,
            last.attachments,
            key,
            last.plan,
            attempt,
            last.number,
            &factory,
        )
    }

    /// A runner that returns an error may have failed before the agent could
    /// close its turn. `POST /messages` has already written `turn/start` and
    /// `user/message`, so leaving the log alone would keep the session
    /// `running` forever and reject every later message. Close it once, with
    /// the contract's `reason="error"` and the step count the fold observed.
    ///
    /// Called only from the worker after `run_turn` returned `Err`; if the
    /// agent already closed the turn (or a cancel did), the fold says it is
    /// closed and this writes nothing.
    fn close_failed_turn(&self, id: &str, expected_turn: u32, message: &str) {
        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = match self.fold_session(id) {
            Ok(state) => state,
            Err(_) => return,
        };
        // A late error from an older worker must not close a newer turn that
        // started after the old one had already written its ending row.
        if !state.turns.turn_open || state.turns.running != expected_turn {
            return;
        }
        let turn = expected_turn;
        let error = session_app::error_event(id, turn, message, false);
        let _ = self.append_locked(id, &error);
        let end = session_app::turn_end_event(id, turn, "error", state.turns.turn_steps);
        let _ = self.append_locked(id, &end);
    }

    pub(super) fn handle_cancel(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        if !state.turns.turn_open {
            return Err(ApiFailure::new(409, code::CONFLICT, "no turn is running"));
        }
        let seq = state.last_seq;
        let shared = lock_state(&self.shared.state);
        shared.runs.cancel(id);
        Ok(Response::json(
            202,
            &CancelResponse {
                cancelled: true,
                seq,
            },
        ))
    }

    pub(super) fn handle_steer(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let key = request
            .header(IDEMPOTENCY_KEY_HEADER)
            .unwrap_or("")
            .trim()
            .to_string();
        if key.is_empty() {
            return Err(ApiFailure::new(
                428,
                code::PRECONDITION_FAILED,
                "the Idempotency-Key header is required",
            ));
        }
        let body: SteerRequest = self.parse_json(request)?.unwrap_or(SteerRequest {
            text: String::new(),
        });
        if body.text.trim().is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "text is required",
            ));
        }
        if body.text.len() > MAX_TEXT {
            return Err(ApiFailure::bad(format!("text exceeds {MAX_TEXT} bytes")));
        }

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        if let Some(seq) = state.idem.get(&key) {
            return Ok(Response::json(
                200,
                &SteerResponse {
                    seq: *seq,
                    accepted: true,
                    deduplicated: true,
                },
            ));
        }
        if !state.turns.turn_open {
            return Err(ApiFailure::new(409, code::CONFLICT, "no turn is running"));
        }
        let event = session_app::user_message_event(
            id,
            state.turns.running,
            &body.text,
            &key,
            Vec::new(),
            false,
            true,
        );
        let seq = self.append_locked(id, &event).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("could not append steering text: {error}"),
            )
        })?;
        {
            let mut shared = lock_state(&self.shared.state);
            shared
                .steering
                .entry(id.to_string())
                .or_default()
                .push_back(body.text.clone());
        }
        Ok(Response::json(
            202,
            &SteerResponse {
                seq,
                accepted: true,
                deduplicated: false,
            },
        ))
    }

    /// Change which capability pack a session runs.
    ///
    /// The row is appended before the reply (events-v1 §4.0.14): a 201 without
    /// a row would be lost by a restart between the click and the response.
    /// Refused while a turn is open, because that turn already holds the old
    /// registry and the old prompt; the new pack takes effect on the next turn,
    /// when the runner folds the slug again and rebuilds its host.
    pub(super) fn handle_switch_workbench(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let key = request
            .header(IDEMPOTENCY_KEY_HEADER)
            .unwrap_or("")
            .trim()
            .to_string();
        if key.is_empty() {
            return Err(ApiFailure::new(
                428,
                code::PRECONDITION_FAILED,
                "the Idempotency-Key header is required",
            ));
        }
        if key.len() > MAX_KEY {
            return Err(ApiFailure::bad("the idempotency key is too long"));
        }
        let body: h_agent_protocol::SwitchWorkbenchRequest =
            self.parse_json(request)?
                .unwrap_or(h_agent_protocol::SwitchWorkbenchRequest {
                    workbench: String::new(),
                });
        let slug = body.workbench.trim();
        if slug.is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "workbench is required",
            ));
        }
        let known = self.workbench_infos();
        if !known.iter().any(|pack| pack.slug == slug) {
            let names: Vec<String> = known.iter().map(|pack| pack.slug.clone()).collect();
            return Err(ApiFailure::bad("unknown workbench")
                .with_details(json!({ "workbench": slug, "known": names })));
        }

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        let from = if state.workbench.is_empty() {
            None
        } else {
            Some(state.workbench.clone())
        };
        if let Some(seq) = state.idem.get(&key) {
            // A replay changed nothing: the same body, 200, no second row. The body
            // is read back from the row that key wrote rather than recomputed from
            // the state now, because a replay after a later switch must still
            // answer with the transition it recorded — otherwise one key returns
            // two different bodies and the caller cannot trust either.
            let seq = *seq;
            let unreadable = || {
                ApiFailure::new(
                    500,
                    code::INTERNAL,
                    "could not read back the recorded workbench switch",
                )
            };
            let row = read_raw_events(&state.path, seq.saturating_sub(1), 1)
                .map_err(|_| unreadable())?
                .into_iter()
                .find(|(row_seq, _)| *row_seq == seq)
                .map(|(_, row)| row)
                .ok_or_else(unreadable)?;
            let payload = row.get("payload").cloned().unwrap_or(Value::Null);
            let recorded = payload
                .get("workbench")
                .and_then(Value::as_str)
                .unwrap_or(slug);
            let from = payload
                .get("from")
                .and_then(Value::as_str)
                .map(str::to_string);
            return Ok(Response::json(
                200,
                &h_agent_protocol::SwitchWorkbenchResponse {
                    session_id: id.to_string(),
                    workbench: recorded.to_string(),
                    from,
                    seq,
                },
            ));
        }
        if state.ended {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "the session has ended",
            ));
        }
        if state.turns.turn_open {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "a turn is running; it keeps the tools and the prompt it started with",
            )
            .with_details(json!({ "workbench": slug, "turn": state.turns.running })));
        }
        let event = Event::new(
            id,
            EventType::WORKBENCH_SWITCH,
            Some(json!({
                "workbench": slug,
                "from": from.clone(),
                "idempotencyKey": key,
            })),
        );
        let seq = self.append_locked(id, &event).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("could not append the workbench switch: {error}"),
            )
        })?;
        Ok(Response::json(
            201,
            &h_agent_protocol::SwitchWorkbenchResponse {
                session_id: id.to_string(),
                workbench: slug.to_string(),
                from,
                seq,
            },
        ))
    }

    /// Change the approval mode this session runs under.
    ///
    /// The row is appended before the reply (events-v1 §4.0.20): a 201 without a
    /// row would be lost by a restart between the click and the response. Only a
    /// mode this process exposed at startup is accepted — the same list
    /// `POST /create` offers — so a log can never widen a session past the
    /// launch cap. The running turn keeps the approver it started with; the
    /// runner folds the new value before the next turn and rebuilds its host
    /// then, which is the same moment a pack switch takes effect.
    pub(super) fn handle_set_approve(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let key = request
            .header(IDEMPOTENCY_KEY_HEADER)
            .unwrap_or("")
            .trim()
            .to_string();
        if key.is_empty() {
            return Err(ApiFailure::new(
                428,
                code::PRECONDITION_FAILED,
                "the Idempotency-Key header is required",
            ));
        }
        if key.len() > MAX_KEY {
            return Err(ApiFailure::bad("the idempotency key is too long"));
        }
        let body: h_agent_protocol::SetApproveRequest =
            self.parse_json(request)?
                .unwrap_or(h_agent_protocol::SetApproveRequest {
                    approve: String::new(),
                });
        let mode = body.approve.trim();
        if mode.is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "approve is required",
            ));
        }
        let allowed: Vec<&str> = self
            .shared
            .options
            .approvals
            .iter()
            .map(String::as_str)
            .collect();
        if !allowed.contains(&mode) {
            return Err(
                ApiFailure::bad("unknown approval mode").with_details(json!({
                    "approve": mode,
                    "allowed": allowed,
                    "reason": "a session may only run under a mode this process was started with",
                })),
            );
        }

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        let from = if state.approve.is_empty() {
            None
        } else {
            Some(state.approve.clone())
        };
        if let Some(seq) = state.idem.get(&key) {
            // A replay changed nothing: same body, 200, no second row. Read the
            // recorded row back rather than recomputing, so one key cannot
            // answer with two different transitions.
            let seq = *seq;
            let unreadable = || {
                ApiFailure::new(
                    500,
                    code::INTERNAL,
                    "could not read back the recorded approval change",
                )
            };
            let row = read_raw_events(&state.path, seq.saturating_sub(1), 1)
                .map_err(|_| unreadable())?
                .into_iter()
                .find(|(row_seq, _)| *row_seq == seq)
                .map(|(_, row)| row)
                .ok_or_else(unreadable)?;
            let payload = row.get("payload").cloned().unwrap_or(Value::Null);
            let recorded = payload
                .get("approve")
                .and_then(Value::as_str)
                .unwrap_or(mode);
            let from = payload
                .get("from")
                .and_then(Value::as_str)
                .map(str::to_string);
            return Ok(Response::json(
                200,
                &h_agent_protocol::SetApproveResponse {
                    session_id: id.to_string(),
                    approve: recorded.to_string(),
                    from,
                    seq,
                },
            ));
        }
        if state.ended {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "the session has ended",
            ));
        }
        let event = Event::new(
            id,
            EventType::SESSION_APPROVE,
            Some(json!({
                "approve": mode,
                "from": from.clone(),
                "idempotencyKey": key,
            })),
        );
        let seq = self.append_locked(id, &event).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("could not append the approval change: {error}"),
            )
        })?;
        Ok(Response::json(
            201,
            &h_agent_protocol::SetApproveResponse {
                session_id: id.to_string(),
                approve: mode.to_string(),
                from,
                seq,
            },
        ))
    }

    /// Switch this session to one named permission preset.
    ///
    /// A preset is a bundle (events-v1 §4.0.23): switching writes `sandbox/mode`
    /// when the sandbox changes and `session/approve` when the approval mode
    /// changes, both before the reply. Widening the sandbox requires
    /// `confirm: true` — the wire form of the risk gate the UI showed — so a
    /// stray request cannot quietly grant full access. A selection that changes
    /// neither knob appends nothing and answers 200: "already there" is a fact.
    pub(super) fn handle_set_permission(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let key = request
            .header(IDEMPOTENCY_KEY_HEADER)
            .unwrap_or("")
            .trim()
            .to_string();
        if key.is_empty() {
            return Err(ApiFailure::new(
                428,
                code::PRECONDITION_FAILED,
                "the Idempotency-Key header is required",
            ));
        }
        if key.len() > MAX_KEY {
            return Err(ApiFailure::bad("the idempotency key is too long"));
        }
        let body: h_agent_protocol::SetPermissionRequest =
            self.parse_json(request)?
                .unwrap_or(h_agent_protocol::SetPermissionRequest {
                    preset: String::new(),
                    confirm: false,
                });
        let requested = body.preset.trim();
        if requested.is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "preset is required",
            ));
        }
        let Some((preset, target_sandbox, target_approve)) = super::permissions::resolve(requested)
        else {
            return Err(
                ApiFailure::bad("unknown permission preset").with_details(json!({
                    "preset": requested,
                    "known": super::permissions::VALUES,
                })),
            );
        };

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        if let Some(seq) = state.idem.get(&key) {
            // A replay changed nothing. Read back the rows this key wrote, so
            // one key cannot answer with two different bundles.
            let seq = *seq;
            let rows = read_raw_events(&state.path, seq.saturating_sub(1), 8).map_err(|_| {
                ApiFailure::new(
                    500,
                    code::INTERNAL,
                    "could not read back the recorded permission change",
                )
            })?;
            let mut recorded_sandbox: Option<(String, u64)> = None;
            let mut recorded_approve: Option<(String, u64)> = None;
            let mut recorded_preset = preset.clone();
            for (row_seq, row) in rows {
                let payload = row.get("payload").cloned().unwrap_or(Value::Null);
                if payload.get("idempotencyKey").and_then(Value::as_str) != Some(key.as_str()) {
                    continue;
                }
                match row.get("type").and_then(Value::as_str) {
                    Some("sandbox/mode") => {
                        if let Some(value) = payload.get("sandbox").and_then(Value::as_str) {
                            recorded_sandbox = Some((value.to_string(), row_seq));
                        }
                        if let Some(value) = payload.get("preset").and_then(Value::as_str) {
                            recorded_preset = value.to_string();
                        }
                    }
                    Some("session/approve") => {
                        if let Some(value) = payload.get("approve").and_then(Value::as_str) {
                            recorded_approve = Some((value.to_string(), row_seq));
                        }
                    }
                    _ => {}
                }
            }
            if recorded_sandbox.is_none() && recorded_approve.is_none() {
                // The key belonged to another write: answering with this
                // preset would claim a change this row never recorded.
                return Err(ApiFailure::new(
                    500,
                    code::INTERNAL,
                    "the idempotency key belongs to a different write",
                ));
            }
            return Ok(Response::json(
                200,
                &h_agent_protocol::SetPermissionResponse {
                    session_id: id.to_string(),
                    preset: recorded_preset,
                    sandbox: recorded_sandbox
                        .as_ref()
                        .map(|(value, _)| value.clone())
                        .unwrap_or(target_sandbox),
                    approve: recorded_approve
                        .as_ref()
                        .map(|(value, _)| value.clone())
                        .unwrap_or(target_approve),
                    seqs: h_agent_protocol::PermissionChangeSeqs {
                        sandbox: recorded_sandbox.map(|(_, seq)| seq),
                        approve: recorded_approve.map(|(_, seq)| seq),
                    },
                },
            ));
        }
        if state.ended {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "the session has ended",
            ));
        }

        let current_sandbox = if state.sandbox.is_empty() {
            self.shared.options.capabilities.mode.clone()
        } else {
            state.sandbox.clone()
        };
        let current_approve = if state.approve.is_empty() {
            self.shared.options.default_approve.clone()
        } else {
            state.approve.clone()
        };
        let sandbox_changed = target_sandbox != current_sandbox;
        let approve_changed = target_approve != current_approve;
        if !sandbox_changed && !approve_changed {
            return Ok(Response::json(
                200,
                &h_agent_protocol::SetPermissionResponse {
                    session_id: id.to_string(),
                    preset,
                    sandbox: target_sandbox,
                    approve: target_approve,
                    seqs: h_agent_protocol::PermissionChangeSeqs {
                        sandbox: None,
                        approve: None,
                    },
                },
            ));
        }
        // DSH only gates Full access (and Auto). Moving between read-only and
        // workspace-write is a narrowing or an ordinary widening, not a
        // no-sandbox escalation, so it needs no second confirmation.
        let widening = target_sandbox == "full-access";
        if widening && !body.confirm {
            return Err(ApiFailure::new(
                400,
                code::BAD_REQUEST,
                "widening the sandbox requires an explicit confirmation",
            )
            .with_details(json!({
                "preset": preset,
                "sandbox": target_sandbox,
                "confirm": false,
            })));
        }

        let mut seqs = h_agent_protocol::PermissionChangeSeqs {
            sandbox: None,
            approve: None,
        };
        if sandbox_changed {
            let event = Event::new(
                id,
                EventType::SANDBOX_MODE,
                Some(json!({
                    "sandbox": target_sandbox,
                    "from": current_sandbox,
                    "preset": preset,
                    "confirm": body.confirm,
                    "idempotencyKey": key,
                })),
            );
            seqs.sandbox = Some(self.append_locked(id, &event).map_err(|error| {
                ApiFailure::new(
                    500,
                    code::INTERNAL,
                    format!("could not append the sandbox change: {error}"),
                )
            })?);
        }
        if approve_changed {
            let event = Event::new(
                id,
                EventType::SESSION_APPROVE,
                Some(json!({
                    "approve": target_approve,
                    "from": current_approve,
                    "idempotencyKey": key,
                })),
            );
            seqs.approve = Some(self.append_locked(id, &event).map_err(|error| {
                ApiFailure::new(
                    500,
                    code::INTERNAL,
                    format!("could not append the approval change: {error}"),
                )
            })?);
        }
        Ok(Response::json(
            201,
            &h_agent_protocol::SetPermissionResponse {
                session_id: id.to_string(),
                preset,
                sandbox: target_sandbox,
                approve: target_approve,
                seqs,
            },
        ))
    }

    /// Record that the operator archived the session.
    ///
    /// This is the only HTTP writer of `session/archived`, and it is idempotent:
    /// a session already archived answers 200 with the row that says so rather
    /// than appending a second, because a reader would then have to decide which
    /// of two wins. Archiving is a declaration that no new work starts here
    /// (events-v1 §4.0), not a lifecycle event — the session stays readable,
    /// stays in the list, and a running turn keeps its approval and its cancel
    /// token. Stopping a turn is `cancel`, a different verb with its own record.
    pub(super) fn handle_archive(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: h_agent_protocol::ArchiveSessionRequest =
            self.parse_json(request)?
                .unwrap_or(h_agent_protocol::ArchiveSessionRequest {
                    reason: String::new(),
                });
        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        if state.archived {
            return Ok(Response::json(
                200,
                &h_agent_protocol::ArchiveSessionResponse {
                    session_id: id.to_string(),
                    archived: true,
                    seq: state.last_seq,
                },
            ));
        }
        let event = session_app::archive_event(id, &body.reason);
        let seq = self.append_locked(id, &event).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("could not append the archive record: {error}"),
            )
        })?;
        Ok(Response::json(
            201,
            &h_agent_protocol::ArchiveSessionResponse {
                session_id: id.to_string(),
                archived: true,
                seq,
            },
        ))
    }

    /// Remove a session's log from disk.
    ///
    /// This is the only destructive route, and it is deliberately narrow:
    ///
    ///   **It removes the log and nothing else.** Attachment bodies live in
    ///   `<dataDir>/blobs/<random name>` and are not owned by a session — the
    ///   blob directory's own contract says it does not know which session a
    ///   body belongs to, and names are random rather than content hashes, so two
    ///   sessions can hold the same body under different names. Deleting a
    ///   session's blobs would need a reference count this tree does not keep, and
    ///   guessing would delete bytes another session still points at.
    ///
    ///   **It does not cascade to child sessions.** The only parent link is the
    ///   `parent` member of a child's `session/start`; a child is a session of
    ///   its own with its own log, and removing a parent would silently destroy
    ///   work nobody asked to remove.
    ///
    ///   **A missing log is `404`, not a silent success.** A delete that answers
    ///   `204` for an id that never existed teaches a client its typos worked.
    ///
    /// There is no index to purge here: this crate does not link `h-agent-store`,
    /// and `GET /api/sessions` folds the logs it finds on disk. A caller that
    /// keeps its own index (`h-agent index`) must rebuild it; that is the index
    /// owner's job, not this route's.
    pub(super) fn handle_delete(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let path = self.session_path(id);
        if !path.is_file() {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session log"));
        }
        // Drop the cached handle before unlinking: a live append handle on
        // Windows can keep the byte range from being removed, and a handle
        // left behind would write into a path that no longer exists.
        lock_writers(&self.shared.writers).remove(id);
        lock_states(&self.shared.states).remove(id);
        fs::remove_file(&path).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("could not remove the session log: {error}"),
            )
        })?;
        // Anything this process was holding for that session goes with it: a
        // queued delta or a pending steering line refers to a log that is gone.
        {
            let mut shared = lock_state(&self.shared.state);
            shared.deltas.remove(id);
            shared.steering.remove(id);
        }
        Ok(Response::json(
            200,
            &h_agent_protocol::DeleteSessionResponse {
                session_id: id.to_string(),
                deleted: true,
            },
        ))
    }

    /// Record that the operator renamed the session.
    ///
    /// The title a session shows is folded from the log (api.md §3.4: the first
    /// non-empty `user/message`, clipped). A rename cannot edit that row, so it
    /// appends one `session/renamed` and the fold prefers the last one. The row is
    /// appended before the reply, and a replay with the same key answers from the
    /// row it already wrote rather than recomputing a title the log no longer
    /// agrees with.
    pub(super) fn handle_rename(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let key = request
            .header(IDEMPOTENCY_KEY_HEADER)
            .unwrap_or("")
            .trim()
            .to_string();
        if key.is_empty() {
            return Err(ApiFailure::new(
                428,
                code::PRECONDITION_FAILED,
                "the Idempotency-Key header is required",
            ));
        }
        if key.len() > MAX_KEY {
            return Err(ApiFailure::bad("the idempotency key is too long"));
        }
        let body: h_agent_protocol::RenameSessionRequest =
            self.parse_json(request)?
                .unwrap_or(h_agent_protocol::RenameSessionRequest {
                    title: String::new(),
                });
        let title = session_title(body.title.trim());
        if title.is_empty() {
            // A blank title cannot name anything. Refusing it at the door keeps
            // the log free of rows a reader would have to ignore, and keeps the
            // previous name in force.
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "title is required",
            ));
        }

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        if let Some(seq) = state.idem.get(&key) {
            let seq = *seq;
            let unreadable = || {
                ApiFailure::new(
                    500,
                    code::INTERNAL,
                    "could not read back the recorded rename",
                )
            };
            let row = read_raw_events(&state.path, seq.saturating_sub(1), 1)
                .map_err(|_| unreadable())?
                .into_iter()
                .find(|(row_seq, _)| *row_seq == seq)
                .map(|(_, row)| row)
                .ok_or_else(unreadable)?;
            let recorded = row
                .get("payload")
                .and_then(|payload| payload.get("title"))
                .and_then(Value::as_str)
                .unwrap_or(&title)
                .to_string();
            return Ok(Response::json(
                200,
                &h_agent_protocol::RenameSessionResponse {
                    session_id: id.to_string(),
                    title: recorded,
                    seq,
                },
            ));
        }
        // A rename is a label, not a turn: it is allowed while a turn runs and
        // after the session ended, because neither is what it describes.
        let event = session_app::rename_event(id, &title, Some(&key));
        let seq = self.append_locked(id, &event).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("could not append the rename: {error}"),
            )
        })?;
        Ok(Response::json(
            201,
            &h_agent_protocol::RenameSessionResponse {
                session_id: id.to_string(),
                title,
                seq,
            },
        ))
    }

    /// Record a slash command the surface accepted.
    ///
    /// The command is a fact about the surface, not a message, so it takes its
    /// own narrow route instead of borrowing `/messages`. Only the two commands
    /// this build knows are accepted: a route that stored arbitrary text under
    /// `command/run` would turn the log into a place for a client to write
    /// whatever it liked. The row is appended before the reply, and a replay
    /// with the same key answers from the row it already wrote.
    pub(super) fn handle_command(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let key = request
            .header(IDEMPOTENCY_KEY_HEADER)
            .unwrap_or("")
            .trim()
            .to_string();
        if key.is_empty() {
            return Err(ApiFailure::new(
                428,
                code::PRECONDITION_FAILED,
                "the Idempotency-Key header is required",
            ));
        }
        if key.len() > MAX_KEY {
            return Err(ApiFailure::bad("the idempotency key is too long"));
        }
        let body: CommandRequest = self.parse_json(request)?.unwrap_or(CommandRequest {
            command: String::new(),
        });
        let typed = body.command.trim();
        if typed.is_empty() {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "command is required",
            ));
        }
        if typed.len() > MAX_COMMAND {
            return Err(ApiFailure::bad(format!(
                "command exceeds {MAX_COMMAND} bytes"
            )));
        }
        let (name, command) = match typed.to_ascii_lowercase().as_str() {
            "/plan" => ("plan", "/plan"),
            "/help" => ("help", "/help"),
            _ => {
                return Err(ApiFailure::new(422, code::UNPROCESSABLE, "unknown command")
                    .with_details(json!({
                        "command": typed,
                        "known": ["/plan", "/help"]
                    })))
            }
        };

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        if let Some(seq) = state.idem.get(&key) {
            // The key space is per session, and a message or a switch may have
            // used it first. Reusing it for a different verb is refused rather
            // than answered with a body that names the wrong act.
            let seq = *seq;
            let unreadable = || {
                ApiFailure::new(
                    500,
                    code::INTERNAL,
                    "could not read back the recorded command",
                )
            };
            let row = read_raw_events(&state.path, seq.saturating_sub(1), 1)
                .map_err(|_| unreadable())?
                .into_iter()
                .find(|(row_seq, _)| *row_seq == seq)
                .map(|(_, row)| row)
                .ok_or_else(unreadable)?;
            if row.get("type").and_then(Value::as_str) != Some("command/run") {
                return Err(ApiFailure::new(
                    409,
                    code::CONFLICT,
                    "this idempotency key already names another act",
                )
                .with_details(json!({ "seq": seq })));
            }
            let payload = row.get("payload").cloned().unwrap_or(Value::Null);
            let recorded = payload
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or(command);
            let recorded_name = payload.get("name").and_then(Value::as_str).unwrap_or(name);
            return Ok(Response::json(
                200,
                &h_agent_protocol::CommandResponse {
                    session_id: id.to_string(),
                    command: recorded.to_string(),
                    name: recorded_name.to_string(),
                    seq,
                },
            ));
        }
        if state.ended {
            return Err(ApiFailure::new(
                409,
                code::CONFLICT,
                "the session has ended",
            ));
        }
        let event = Event::new(
            id,
            EventType::COMMAND_RUN,
            Some(json!({
                "command": command,
                "name": name,
                "outcome": "handled",
                "idempotencyKey": key,
            })),
        );
        let seq = self.append_locked(id, &event).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("could not append the command: {error}"),
            )
        })?;
        Ok(Response::json(
            201,
            &h_agent_protocol::CommandResponse {
                session_id: id.to_string(),
                command: command.to_string(),
                name: name.to_string(),
                seq,
            },
        ))
    }

    /// `POST /api/sessions/{id}/feedback`: record an operator's like/dislike of
    /// one assistant message.
    ///
    /// This is a log row, not a model turn: no runner is started, no workspace
    /// write happens, and a read-only session may still say the answer was bad.
    pub(super) fn handle_feedback(&self, request: &Request, id: &str) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let key = request
            .header(IDEMPOTENCY_KEY_HEADER)
            .unwrap_or("")
            .trim()
            .to_string();
        if key.is_empty() {
            return Err(ApiFailure::new(
                428,
                code::PRECONDITION_FAILED,
                "the Idempotency-Key header is required",
            ));
        }
        if key.len() > MAX_KEY {
            return Err(ApiFailure::bad("the idempotency key is too long"));
        }
        let body: FeedbackRequest = self.parse_json(request)?.ok_or_else(|| {
            ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "a feedback request needs a targetSeq and rating",
            )
        })?;
        if body.target_seq == 0 {
            return Err(ApiFailure::bad("targetSeq must name an assistant message"));
        }
        let rating = body.rating.trim().to_ascii_lowercase();
        if rating != "like" && rating != "dislike" {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "rating must be `like` or `dislike`",
            )
            .with_details(json!({ "rating": body.rating })));
        }
        if let Some(note) = body.note.as_deref() {
            if note.len() > MAX_COMMAND {
                return Err(ApiFailure::bad(format!("note exceeds {MAX_COMMAND} bytes")));
            }
        }

        let _slot = self.session_lock(id);
        let _guard = lock_slot(&_slot);
        let state = self.fold_session(id).map_err(fold_failure)?;
        if let Some(seq) = state.idem.get(&key) {
            // A retried like must not write a second row. The first answer is
            // read back from the log, and a key reused for another verb is
            // refused instead of being answered with an unrelated seq.
            let seq = *seq;
            let row = read_raw_events(&state.path, seq.saturating_sub(1), 1)
                .map_err(|_| ApiFailure::new(500, code::INTERNAL, "could not read back feedback"))?
                .into_iter()
                .find(|(row_seq, _)| *row_seq == seq)
                .map(|(_, row)| row)
                .ok_or_else(|| {
                    ApiFailure::new(500, code::INTERNAL, "could not read back feedback")
                })?;
            if row.get("type").and_then(Value::as_str) != Some("feedback/record") {
                return Err(ApiFailure::new(
                    409,
                    code::CONFLICT,
                    "this idempotency key already names another act",
                )
                .with_details(json!({ "seq": seq })));
            }
            let payload = row.get("payload").cloned().unwrap_or(Value::Null);
            return Ok(Response::json(
                200,
                &h_agent_protocol::FeedbackResponse {
                    session_id: id.to_string(),
                    target_seq: payload
                        .get("targetSeq")
                        .and_then(Value::as_u64)
                        .unwrap_or(body.target_seq),
                    rating: payload
                        .get("rating")
                        .and_then(Value::as_str)
                        .unwrap_or(&rating)
                        .to_string(),
                    seq,
                },
            ));
        }

        // Feedback must point at a message that exists. Reading one line at the
        // target seq is enough: a like on a missing message is a broken client,
        // not a note about the answer.
        let target = read_raw_events(&state.path, body.target_seq.saturating_sub(1), 1)
            .map_err(|_| ApiFailure::new(500, code::INTERNAL, "could not read the target message"))?
            .into_iter()
            .find(|(row_seq, _)| *row_seq == body.target_seq)
            .map(|(_, row)| row)
            .ok_or_else(|| {
                ApiFailure::new(404, code::NOT_FOUND, "no message at that seq").with_details(
                    json!({
                        "targetSeq": body.target_seq
                    }),
                )
            })?;
        if target.get("type").and_then(Value::as_str) != Some("assistant/message") {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                "feedback may only target an assistant message",
            )
            .with_details(json!({ "targetSeq": body.target_seq })));
        }

        let event = Event::new(
            id,
            EventType::FEEDBACK,
            Some(json!({
                "targetSeq": body.target_seq,
                "rating": rating,
                "note": body.note,
                "idempotencyKey": key,
            })),
        );
        let seq = self.append_locked(id, &event).map_err(|error| {
            ApiFailure::new(
                500,
                code::INTERNAL,
                format!("could not append the feedback: {error}"),
            )
        })?;
        Ok(Response::json(
            201,
            &h_agent_protocol::FeedbackResponse {
                session_id: id.to_string(),
                target_seq: body.target_seq,
                rating,
                seq,
            },
        ))
    }

    /// Record a fresh model-generated title from all human prompts so far.
    ///
    /// A model call, so it is not idempotent-keyed: each explicit click asks
    /// once. Renamed sessions and sessions with no user message are conflicts,
    /// not server errors; the old title stays in force.
    pub(super) fn handle_regenerate_title(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let factory = self.runner_factory()?;
        let (title, seq) = factory(id).regenerate_title(id).map_err(|error| {
            let message = error.message().to_string();
            if message.contains("renamed by the user") || message.contains("no user message") {
                ApiFailure::new(409, code::CONFLICT, message)
            } else {
                ApiFailure::new(
                    502,
                    code::INTERNAL,
                    format!("title generation failed: {message}"),
                )
            }
        })?;
        Ok(Response::json(
            200,
            &h_agent_protocol::RegenerateTitleResponse {
                session_id: id.to_string(),
                title,
                seq,
            },
        ))
    }

    pub(super) fn handle_approval(
        &self,
        request: &Request,
        id: &str,
        approval_id: &str,
    ) -> ApiResult<Response> {
        self.prepare_post(request)?;
        let body: ApprovalDecisionRequest =
            self.parse_json(request)?
                .unwrap_or(ApprovalDecisionRequest {
                    decision: String::new(),
                    note: None,
                });
        let decision = body.decision.trim().to_ascii_lowercase();
        if decision == "hold" {
            self.hold_approval(id, approval_id)
                .map_err(|kind| decision_problem(approval_id, kind))?;
            return Ok(Response::json(
                200,
                &json!({ "approvalId": approval_id, "held": true }),
            ));
        }
        if decision != decision::ALLOW && decision != decision::DENY {
            return Err(ApiFailure::bad("decision must be allow, deny or hold")
                .with_details(json!({ "decision": body.decision })));
        }
        if body.note.as_deref().map(str::len).unwrap_or(0) > MAX_NOTE {
            return Err(ApiFailure::bad(format!("note exceeds {MAX_NOTE} bytes")));
        }
        let seq = self
            .decide_approval(id, approval_id, &decision, "user", body.note.as_deref())
            .map_err(|kind| decision_problem(approval_id, kind))?;
        Ok(Response::json(
            200,
            &ApprovalDecisionResponse {
                approval_id: approval_id.to_string(),
                decision,
                seq,
            },
        ))
    }

    /// `decision: "hold"` on the approval route: stop the host deadline for a
    /// card the person is interacting with, without writing an approval event.
    /// The request stays pending; a later allow/deny still answers it.
    pub(super) fn hold_approval(
        &self,
        session_id: &str,
        approval_id: &str,
    ) -> std::result::Result<(), DecisionProblem> {
        let _slot = self.session_lock(session_id);
        let _guard = lock_slot(&_slot);
        let state = self
            .fold_session(session_id)
            .map_err(DecisionProblem::Lookup)?;
        if state.approvals.answered.contains(approval_id) {
            return Err(DecisionProblem::Answered);
        }
        if !state.approvals.pending.contains_key(approval_id) {
            return Err(DecisionProblem::Missing);
        }
        let mut timers = self
            .shared
            .approval_timers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let flag = timers
            .entry((session_id.to_string(), approval_id.to_string()))
            .or_insert_with(|| Arc::new(AtomicBool::new(false)));
        flag.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// A hold that arrives before the timer was armed leaves a raised flag in
    /// the map, so the arm sees it and never starts a sleeping thread.
    pub(super) fn arm_approval_timeout(
        &self,
        session_id: &str,
        approval_id: &str,
        timeout_ms: i64,
    ) {
        if timeout_ms <= 0 {
            return;
        }
        let key = (session_id.to_string(), approval_id.to_string());
        let flag = {
            let mut timers = self
                .shared
                .approval_timers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = timers.get(&key) {
                if existing.load(Ordering::SeqCst) {
                    return;
                }
                Arc::clone(existing)
            } else {
                let flag = Arc::new(AtomicBool::new(false));
                timers.insert(key, Arc::clone(&flag));
                flag
            }
        };
        let worker = self.clone();
        let session = session_id.to_string();
        let approval = approval_id.to_string();
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
            loop {
                if flag.load(Ordering::SeqCst) {
                    return;
                }
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                thread::sleep((deadline - now).min(Duration::from_millis(100)));
            }
            // The hold flag and the decision are checked and written under the
            // same session lock: a hold that lands first wins, a decision that
            // lands first makes the hold answer 409.
            let _slot = worker.session_lock(&session);
            let _guard = lock_slot(&_slot);
            if flag.load(Ordering::SeqCst) {
                return;
            }
            let _ =
                worker.decide_approval_locked(&session, &approval, decision::DENY, "timeout", None);
            worker.finish_approval_timer(&session, &approval, &flag);
        });
    }

    fn finish_approval_timer(&self, session_id: &str, approval_id: &str, flag: &Arc<AtomicBool>) {
        let mut timers = self
            .shared
            .approval_timers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let key = (session_id.to_string(), approval_id.to_string());
        if timers
            .get(&key)
            .is_some_and(|current| Arc::ptr_eq(current, flag))
        {
            timers.remove(&key);
        }
    }

    /// A human decision makes the pending deadline irrelevant; waking the
    /// timer early lets its thread exit instead of sleeping until the deadline.
    pub(super) fn cancel_approval_timer(&self, session_id: &str, approval_id: &str) {
        let mut timers = self
            .shared
            .approval_timers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(flag) = timers.remove(&(session_id.to_string(), approval_id.to_string())) {
            flag.store(true, Ordering::SeqCst);
        }
    }

    pub(super) fn decide_approval(
        &self,
        session_id: &str,
        approval_id: &str,
        decision: &str,
        decided_by: &str,
        note: Option<&str>,
    ) -> std::result::Result<u64, DecisionProblem> {
        let (seq, wake) = {
            let _slot = self.session_lock(session_id);
            let _guard = lock_slot(&_slot);
            self.decide_approval_locked(session_id, approval_id, decision, decided_by, note)?
        };
        self.cancel_approval_timer(session_id, approval_id);
        if wake {
            // The question outlived its turn: its answer is new user input,
            // not a rewrite of a finished tool result. Wake the resident host
            // so the durable inbox row is claimed and run.
            if let Ok(factory) = self.runner_factory() {
                let _ = factory(session_id).wake_inbox(session_id);
            }
        }
        Ok(seq)
    }

    /// Caller holds the session lock. Split out so the timer can check its hold
    /// flag and append the deny in one critical section. Returns the decision
    /// seq and whether a late answer was queued as a next-turn user message.
    fn decide_approval_locked(
        &self,
        session_id: &str,
        approval_id: &str,
        decision: &str,
        decided_by: &str,
        note: Option<&str>,
    ) -> std::result::Result<(u64, bool), DecisionProblem> {
        let state = self
            .fold_session(session_id)
            .map_err(DecisionProblem::Lookup)?;
        if state.approvals.answered.contains(approval_id) {
            return Err(DecisionProblem::Answered);
        }
        let Some(pending) = state.approvals.pending.get(approval_id) else {
            return Err(DecisionProblem::Missing);
        };
        let mut payload = json!({
            "approvalId": approval_id,
            "id": approval_id,
            "approval_id": approval_id,
            "callId": pending.call_id,
            "call_id": pending.call_id,
            "decision": decision,
            "decidedBy": decided_by,
        });
        if let Some(note) = note.filter(|note| !note.is_empty()) {
            payload["note"] = json!(note);
        }
        let event = session_app::approval_decision_event(session_id, pending.turn, 0, payload);
        let seq = self
            .append_locked(session_id, &event)
            .map_err(|_| DecisionProblem::Write)?;
        // A timed question whose tool call already returned (the foreground
        // wait elapsed) is answered by delivering the text as a fresh user
        // message. While the call is still blocked in the foreground, the
        // waiting tool picks the decision up itself and must not also receive
        // a duplicate message.
        let delivered = note.map(str::trim).unwrap_or("").to_string();
        let already_returned = read_raw_events(&state.path, pending.seq, 4096)
            .map(|rows| {
                rows.iter().any(|(_, row)| {
                    row.get("type").and_then(Value::as_str) == Some("tool/result")
                        && row
                            .get("payload")
                            .and_then(|payload| {
                                payload.get("callId").or_else(|| payload.get("call_id"))
                            })
                            .and_then(Value::as_str)
                            == Some(pending.call_id.as_str())
                })
            })
            .unwrap_or(false);
        let deliver_later = pending.timed && decision == decision::ALLOW && already_returned;
        let mut queued = false;
        if deliver_later && !delivered.is_empty() {
            let text = format!("Answer to your earlier question: {delivered}");
            if let Ok(mut msg) = h_agent_agent::inbox::Msg::new(&text) {
                msg.source = Some("question-reply".to_string());
                let event = h_agent_agent::inbox::enqueue(
                    session_id,
                    h_agent_agent::inbox::Target::NextTurn,
                    &state.inbox,
                    &msg,
                );
                queued = self.append_locked(session_id, &event).is_ok();
            }
        }
        Ok((seq, queued))
    }
}

fn decision_problem(approval_id: &str, kind: DecisionProblem) -> ApiFailure {
    match kind {
        DecisionProblem::Answered => ApiFailure::new(
            409,
            code::CONFLICT,
            "this approval has already been answered",
        )
        .with_details(json!({ "approvalId": approval_id })),
        DecisionProblem::Missing => {
            ApiFailure::new(404, code::NOT_FOUND, "no such pending approval")
                .with_details(json!({ "approvalId": approval_id }))
        }
        DecisionProblem::Lookup(error) => fold_failure(error),
        DecisionProblem::Write => ApiFailure::new(
            500,
            code::INTERNAL,
            "could not record the approval decision",
        ),
    }
}

/// True when the log's `session/start` says a subagent owns this session
/// (`startedBy: "subagent"` or a non-empty `parent`). Only the head is read.
fn session_log_is_subagent(path: &std::path::Path) -> bool {
    use std::io::{BufRead, BufReader};
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let reader = BufReader::new(file);
    for line in reader.lines().take(8).map_while(std::result::Result::ok) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if value.get("type").and_then(serde_json::Value::as_str) != Some("session/start") {
            continue;
        }
        let payload = value.get("payload");
        let started_by = payload
            .and_then(|payload| payload.get("startedBy"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let parent = payload
            .and_then(|payload| payload.get("parent"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim();
        return started_by == "subagent" || !parent.is_empty();
    }
    false
}

#[cfg(test)]
mod tests {
    //! The order of the create checks, pinned.
    //!
    //! These are unit tests, not HTTP tests, because the thing under test is the
    //! sequence of questions — and a route test would answer them through a
    //! layer that could reorder them again. Each assertion names the error a
    //! caller sees when several fields are wrong at once, which is exactly the
    //! case where an accidental reorder stays invisible otherwise.

    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(label: &str) -> Scratch {
        let path = std::env::temp_dir().join(format!(
            "agent-writes-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch dir");
        Scratch(path)
    }

    /// A server that offers exactly one approval mode, so "unknown approval
    /// mode" is a reachable answer rather than a vacuous one.
    fn server(scratch: &Scratch) -> Server {
        Server::new(Options {
            data_dir: scratch.0.clone(),
            approvals: vec!["web".to_string()],
            default_approve: "web".to_string(),
            ..Options::default()
        })
        .expect("build the server")
    }

    fn request(
        workspace: &str,
        profile: Option<&str>,
        workbench: Option<&str>,
        approve: Option<&str>,
    ) -> CreateSessionRequest {
        CreateSessionRequest {
            workspace: workspace.to_string(),
            model: None,
            profile: profile.map(str::to_string),
            workbench: workbench.map(str::to_string),
            approve: approve.map(str::to_string),
        }
    }

    /// The first thing the server says about this request, as text.
    fn first_answer(server: &Server, request: &CreateSessionRequest) -> String {
        match server.validate_and_create(request) {
            Ok(_) => "created".to_string(),
            Err(CreateProblem::Bad(message, _)) => message,
            Err(CreateProblem::Conflict(id)) => format!("conflict with {id}"),
            Err(CreateProblem::Internal(message)) => format!("internal: {message}"),
        }
    }

    #[test]
    fn each_check_answers_before_the_check_that_follows_it() {
        let scratch = scratch("order");
        let server = server(&scratch);
        let workspace = scratch.0.join("workspace");
        let workspace = workspace.to_string_lossy().into_owned();

        // Everything is wrong at once: the workspace question is the one owed.
        assert_eq!(
            first_answer(
                &server,
                &request("", Some("nope"), Some("nope"), Some("nope"))
            ),
            "workspace is required"
        );
        assert_eq!(
            first_answer(
                &server,
                &request("relative/path", Some("nope"), Some("nope"), Some("nope"))
            ),
            "workspace must be an absolute path"
        );

        // A path that exists and is a file is still the workspace's answer, not
        // the profile's.
        let file = scratch.0.join("a-file");
        fs::write(&file, b"not a directory").expect("write the file");
        let file = file.to_string_lossy().into_owned();
        assert_eq!(
            first_answer(
                &server,
                &request(&file, Some("nope"), Some("nope"), Some("nope"))
            ),
            "workspace exists but is not a directory"
        );

        assert_eq!(
            first_answer(
                &server,
                &request(&workspace, Some("nope"), Some("nope"), Some("nope"))
            ),
            "unknown profile"
        );
        assert_eq!(
            first_answer(
                &server,
                &request(&workspace, None, Some("nope"), Some("nope"))
            ),
            "unknown workbench"
        );
        assert_eq!(
            first_answer(&server, &request(&workspace, None, None, Some("nope"))),
            "unknown approval mode"
        );
        // Nothing wrong: it creates, which is the only answer that proves the
        // sequence above was not short-circuiting on something else.
        assert_eq!(
            first_answer(&server, &request(&workspace, None, None, None)),
            "created"
        );
    }

    #[test]
    fn a_live_session_outranks_a_bad_approval_mode() {
        let scratch = scratch("conflict");
        let server = server(&scratch);
        let workspace = scratch.0.join("busy");
        fs::create_dir_all(&workspace).expect("create the workspace");
        let workspace = workspace.to_string_lossy().into_owned();

        // Written straight into the log on purpose: the fold reads rows, not a
        // cache, so a session that says "a turn is open" is live for the check.
        let id = "s_01jya7c9q3r5t7v9w1x3y5z7ab";
        let log_dir = scratch.0.join("sessions");
        fs::create_dir_all(&log_dir).expect("create the sessions dir");
        let log_path = log_dir.join(format!("{id}.jsonl"));
        let store =
            Store::open(log_path, h_agent_session::store::configured()).expect("open the log");
        store
            .append(&Event::new(
                id,
                EventType::SESSION_START,
                Some(json!({ "workspace": workspace })),
            ))
            .expect("append session/start");
        store
            .append(&Event::new(
                id,
                EventType::TURN_START,
                Some(json!({ "number": 1 })),
            ))
            .expect("append turn/start");
        let _ = store.close();

        // Both the workspace (live session) and the approval mode are wrong;
        // the conflict is what the caller hears, because the scan runs first.
        assert_eq!(
            first_answer(&server, &request(&workspace, None, None, Some("nope"))),
            format!("conflict with {id}")
        );
    }

    #[test]
    fn a_late_error_from_an_old_worker_does_not_close_a_newer_turn() {
        let scratch = scratch("late-error");
        let server = server(&scratch);
        let id = "s_01jya7c9q3r5t7v9w1x3y5z7ac";
        let log_dir = scratch.0.join("sessions");
        fs::create_dir_all(&log_dir).expect("create the sessions dir");
        let store = Store::open(
            log_dir.join(format!("{id}.jsonl")),
            h_agent_session::store::configured(),
        )
        .expect("open the log");
        let mut events = [
            Event::new(
                id,
                EventType::SESSION_START,
                Some(json!({ "workspace": scratch.0.to_string_lossy() })),
            ),
            Event::new(id, EventType::TURN_START, Some(json!({ "number": 1 }))),
            Event::new(
                id,
                EventType::TURN_END,
                Some(json!({ "number": 1, "reason": "cancelled" })),
            ),
            Event::new(id, EventType::TURN_START, Some(json!({ "number": 2 }))),
        ];
        events[1].turn = 1;
        events[2].turn = 1;
        events[3].turn = 2;
        for event in events {
            store.append(&event).expect("append test event");
        }
        let _ = store.close();

        server.close_failed_turn(id, 1, "old runner failed after turn 1 ended");
        let state = server.fold_session(id).expect("fold the session");
        assert!(state.turns.turn_open, "turn 2 must stay open");
        assert_eq!(state.turns.running, 2);
    }

    fn approval_request_event(id: &str, approval_id: &str, timeout_ms: i64) -> Event {
        Event::new(
            id,
            EventType::APPROVAL_REQUEST,
            Some(json!({
                "approvalId": approval_id,
                "callId": "call-1",
                "tool": "shell",
                "args": { "cmd": "echo hi" },
                "reason": "test approval",
                "timeoutMs": timeout_ms,
            })),
        )
    }

    fn approval_decisions(scratch: &Scratch, id: &str) -> Vec<Value> {
        let path = scratch.0.join("sessions").join(format!("{id}.jsonl"));
        let store = Store::open(path, h_agent_session::store::configured()).expect("open the log");
        let mut decisions = Vec::new();
        store
            .read_after(0, |event| {
                if event.typ == EventType::APPROVAL_DECISION.as_str() {
                    if let Some(payload) = &event.payload {
                        decisions.push(payload.clone());
                    }
                }
                Ok(())
            })
            .expect("read the log");
        decisions
    }

    #[test]
    fn a_timed_request_is_denied_by_the_host_when_nobody_answers() {
        let scratch = scratch("timeout");
        let server = server(&scratch);
        let workspace = scratch.0.join("ws");
        fs::create_dir_all(&workspace).expect("create workspace");
        let created = server
            .create_session(&request(
                &workspace.to_string_lossy(),
                None,
                None,
                Some("web"),
            ))
            .expect("create session");
        let id = created.session.id;
        <Server as EventWriter>::append(
            &server,
            &id,
            &approval_request_event(&id, "apr-timeout", 120),
        )
        .expect("append approval request");

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let decisions = approval_decisions(&scratch, &id);
            if let Some(payload) = decisions.first() {
                assert_eq!(payload["decision"], json!("deny"));
                assert_eq!(payload["decidedBy"], json!("timeout"));
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the host timer never wrote a timeout decision"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_hold_cancels_the_host_timer_without_answering() {
        let scratch = scratch("hold");
        let server = server(&scratch);
        let workspace = scratch.0.join("ws");
        fs::create_dir_all(&workspace).expect("create workspace");
        let created = server
            .create_session(&request(
                &workspace.to_string_lossy(),
                None,
                None,
                Some("web"),
            ))
            .expect("create session");
        let id = created.session.id;
        <Server as EventWriter>::append(&server, &id, &approval_request_event(&id, "apr-hold", 80))
            .expect("append approval request");
        server
            .hold_approval(&id, "apr-hold")
            .expect("hold the pending request");
        // A second hold is harmless: the request is still pending.
        server
            .hold_approval(&id, "apr-hold")
            .expect("holding twice stays pending");

        thread::sleep(Duration::from_millis(220));
        assert!(
            approval_decisions(&scratch, &id).is_empty(),
            "a held request must outlive its original deadline"
        );
        let state = server.fold_session(&id).expect("fold the session");
        assert!(
            state.approvals.pending.contains_key("apr-hold"),
            "the request is still open"
        );

        // Once the person actually answers, the hold no longer matters and the
        // normal decision is recorded after the original deadline.
        server
            .decide_approval(&id, "apr-hold", decision::ALLOW, "user", None)
            .expect("answer the held request");
        let decisions = approval_decisions(&scratch, &id);
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0]["decision"], json!("allow"));
        assert_eq!(decisions[0]["decidedBy"], json!("user"));
    }

    #[test]
    fn hold_rejects_an_unknown_or_answered_request() {
        let scratch = scratch("hold-errors");
        let server = server(&scratch);
        let workspace = scratch.0.join("ws");
        fs::create_dir_all(&workspace).expect("create workspace");
        let created = server
            .create_session(&request(
                &workspace.to_string_lossy(),
                None,
                None,
                Some("web"),
            ))
            .expect("create session");
        let id = created.session.id;
        assert!(matches!(
            server.hold_approval(&id, "apr-missing"),
            Err(DecisionProblem::Missing)
        ));
        <Server as EventWriter>::append(
            &server,
            &id,
            &approval_request_event(&id, "apr-answered", 0),
        )
        .expect("append approval request");
        server
            .decide_approval(&id, "apr-answered", decision::DENY, "user", None)
            .expect("answer the request");
        assert!(matches!(
            server.hold_approval(&id, "apr-answered"),
            Err(DecisionProblem::Answered)
        ));
    }

    #[test]
    fn session_send_message_refuses_self_missing_and_subagent_targets() {
        let scratch = scratch("send-message");
        let server = server(&scratch);
        let workspace = scratch.0.join("ws");
        fs::create_dir_all(&workspace).expect("create workspace");
        let created = server
            .create_session(&request(
                &workspace.to_string_lossy(),
                None,
                None,
                Some("web"),
            ))
            .expect("create session");
        let id = created.session.id;
        let self_error = server
            .send_message_between(&id, &id, "hello")
            .expect_err("self-target must be refused");
        assert!(self_error.contains("current session"), "{self_error}");
        let missing = server
            .send_message_between(&id, "s_missing", "hello")
            .expect_err("missing target must be refused");
        assert!(missing.contains("no such session"), "{missing}");
        let empty = server
            .send_message_between(&id, "s_other", "   ")
            .expect_err("empty text must be refused");
        assert!(empty.contains("must not be empty"), "{empty}");
        let bad_id = server
            .send_message_between(&id, "../escape", "hello")
            .expect_err("invalid id must be refused");
        assert!(bad_id.contains("invalid session id"), "{bad_id}");

        // A subagent child log (session/start with startedBy/parent) is not a
        // valid ordinary-session target even though its log lives beside ours.
        let sessions = scratch.0.join("sessions");
        fs::create_dir_all(&sessions).expect("create sessions dir");
        fs::write(
            sessions.join("s_child.jsonl"),
            r#"{"v":2,"seq":1,"id":"e1","ts":1,"session":"s_child","type":"session/start","payload":{"workspace":".","model":"m","startedBy":"subagent","parent":"s_parent"}}
"#,
        )
        .expect("write child log");
        let child = server
            .send_message_between(&id, "s_child", "hello")
            .expect_err("subagent target must be refused");
        assert!(child.contains("subagent"), "{child}");
    }
}
