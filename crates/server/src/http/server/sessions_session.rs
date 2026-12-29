//! Session-scoped routes split from sessions.rs (D-01): goals, inbox, workspace files, subagents.

use super::*;

impl Server {
    /// One session's goal, folded from its own log.
    ///
    /// Read-only in the strict sense: `goal_route::read` opens the file for
    /// reading and creates nothing, which matters because
    /// `h_agent_session::Store::open` would create the file it cannot find and a
    /// GET must not manufacture a session. A goal that was never set is
    /// `{"goal":null}` -- a fact, not a 404; only a missing log is a 404.
    pub(in crate::server) fn handle_goal(&self, id: &str) -> ApiResult<Response> {
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let reply = crate::goal_route::read(&self.session_path(id)).map_err(goal_failure)?;
        Ok(Response::json(200, &reply))
    }

    /// Where one session's last turn stopped, read from its own log.
    ///
    /// Read-only in the strict sense like the goal route: `recovery_route::read`
    /// opens the file for reading and never creates one. The answer says what a
    /// crash may have left behind: an open step, a dispatched tool call without
    /// a result, and which of those must not be re-run without checking first.
    pub(in crate::server) fn handle_recovery(&self, id: &str) -> ApiResult<Response> {
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let reply =
            crate::recovery_route::read(&self.session_path(id)).map_err(recovery_failure)?;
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
    pub(in crate::server) fn handle_goal_start(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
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
    pub(in crate::server) fn handle_goal_end(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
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
    pub(in crate::server) fn handle_inbox(&self, id: &str) -> ApiResult<Response> {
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
    pub(in crate::server) fn prepare_inbox_post<T: serde::de::DeserializeOwned>(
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
    pub(in crate::server) fn append_inbox_rows(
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

    pub(in crate::server) fn inbox_message_id(raw: &str, missing: &str) -> ApiResult<String> {
        let message_id = raw.trim();
        if message_id.is_empty() {
            return Err(ApiFailure::new(422, code::UNPROCESSABLE, missing));
        }
        Ok(message_id.to_string())
    }

    pub(in crate::server) fn handle_inbox_cancel(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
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

    /// Move one still-pending message.
    ///
    /// Without `toQueue` this reorders inside the message's own queue with one
    /// splice row. With `toQueue` naming the other queue it removes the message
    /// from its current queue and inserts the same `Msg` into the destination at
    /// `toIndex`, which is an insertion point (`0..=destination length`, so the
    /// end and an empty destination are valid). Both rows are appended under the
    /// same session lock as cancel, so a concurrent claim cannot make the
    /// splice address the wrong snapshot.
    pub(in crate::server) fn handle_inbox_move(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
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
        if let Some(destination) = body.to_queue.map(crate::inbox_route::MoveQueue::target) {
            if destination != target {
                let len = state.inbox.queue(destination).len();
                if body.to_index > len {
                    return Err(ApiFailure::new(
                        422,
                        code::UNPROCESSABLE,
                        format!("toIndex must be at most {len} when moving to the other queue"),
                    ));
                }
                let Some(events) = h_agent_agent::inbox::move_to_queue(
                    id,
                    &state.inbox,
                    &message_id,
                    destination,
                    body.to_index,
                ) else {
                    return Err(ApiFailure::new(
                        404,
                        code::NOT_FOUND,
                        "no such pending message",
                    ));
                };
                let seq = self.append_inbox_rows(id, &events, "move")?;
                drop(_guard);
                drop(_slot);
                return Ok(Response::json(
                    200,
                    &crate::inbox_route::MoveReply {
                        id: message_id.to_string(),
                        to_index: body.to_index,
                        seq,
                    },
                ));
            }
        }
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
    pub(in crate::server) fn handle_inbox_edit(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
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
    pub(in crate::server) fn handle_inbox_steer(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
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
    pub(in crate::server) fn handle_inbox_pause(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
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
    pub(in crate::server) fn handle_todos(&self, id: &str) -> ApiResult<Response> {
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
    pub(in crate::server) fn handle_activity(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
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
    pub(in crate::server) fn session_workspace(&self, id: &str) -> ApiResult<String> {
        if !valid_session_id(id) {
            return Err(ApiFailure::new(404, code::NOT_FOUND, "no such session"));
        }
        let workspace = crate::workspace_route::workspace_of(&self.session_path(id))
            .map_err(workspace_failure)?;
        Ok(workspace)
    }

    /// The sandbox mode this session actually runs under.
    ///
    /// A session without a recorded `sandbox/mode` event inherits the process
    /// default (`capabilities.mode`), just like [`session_writes`] and the
    /// permission catalog do. Callers that gate a capability on the mode must
    /// read this rather than the raw folded field, otherwise every fresh
    /// session looks like the empty mode. An empty result means neither the
    /// session nor the host names a mode, which callers must treat as unknown
    /// and refuse rather than assume permissive.
    pub(in crate::server) fn session_sandbox_mode(&self, state: &SessionState) -> String {
        let recorded = state.sandbox.trim();
        if !recorded.is_empty() {
            recorded.to_string()
        } else {
            self.shared.options.capabilities.mode.trim().to_string()
        }
    }

    /// Whether this session may change bytes on disk.
    ///
    /// The process flag is only the default for a session with nothing recorded.
    /// Once a permission preset has moved the sandbox, that folded value wins:
    /// a `read-only` session must not have an editor or a worktree action write
    /// on its behalf. An unknown mode fails closed rather than guessing.
    pub(in crate::server) fn session_writes(&self, id: &str) -> ApiResult<bool> {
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
    pub(in crate::server) fn maintenance_admin(
        &self,
    ) -> ApiResult<&crate::maintenance_route::AdminHandle> {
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
    pub(in crate::server) fn handle_worktrees(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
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
    pub(in crate::server) fn handle_checkpoints(&self, id: &str) -> ApiResult<Response> {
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
    pub(in crate::server) fn handle_checkpoint_restore(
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
    pub(in crate::server) fn handle_checkpoint_discard(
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
    pub(in crate::server) fn checkpoint_target(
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
    pub(in crate::server) fn handle_workspace_files(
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
    pub(in crate::server) fn handle_workspace_file(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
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
    pub(in crate::server) fn handle_workspace_write(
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
    pub(in crate::server) fn handle_workspace_revert(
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
    pub(in crate::server) fn handle_workspace_diff(
        &self,
        request: &Request,
        id: &str,
    ) -> ApiResult<Response> {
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
    pub(in crate::server) fn handle_workspace_search(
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
    pub(in crate::server) fn handle_subagents(&self, id: &str) -> ApiResult<Response> {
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
    pub(in crate::server) fn handle_subagent_spawn(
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
        self.start_child_process(
            parent,
            prompt,
            parsed.label.trim().to_string(),
            mode,
            tools,
            brief,
        )
    }

    /// Reserve a sibling name and child id, start the CLI process and record
    /// the parent's catalog row. Shared by `POST …/subagents` and
    /// `POST …/subagents/{child}/retry` so both obey the same ordering: spawn
    /// first, catalog after, and a launch failure still leaves a true row.
    fn start_child_process(
        &self,
        parent: &str,
        prompt: String,
        label: String,
        mode: h_agent_subagent::Mode,
        tools: String,
        brief: String,
    ) -> ApiResult<Response> {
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
        let request = crate::control_route::SubagentSpawnRequest {
            prompt,
            label: label.clone(),
            mode: mode.as_str().to_string(),
            tools,
            brief,
        };
        let reply = admin
            .spawn_subagent(parent, &child, &name, &request)
            .map_err(control_failure)?;
        let mut entry =
            h_agent_subagent::CatalogEntry::new(child.clone(), mode).with_name(name.clone());
        if !label.is_empty() {
            entry = entry.with_label(label);
        }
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

    /// `POST /api/sessions/{id}/subagents/{child}/retry`: start a fresh child
    /// with the same first prompt, label, mode and tool allow-list as a settled
    /// child. The old log is only read; the new child gets its own id, name and
    /// catalog row. A still-running child is a 409 instead of a duplicate run.
    pub(in crate::server) fn handle_subagent_retry(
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
        let data_dir = &self.shared.options.data_dir;
        let entry = crate::control_route::child_entry(data_dir, parent, child)
            .map_err(control_failure)?
            .ok_or_else(|| ApiFailure::new(404, code::NOT_FOUND, "no such child"))?;
        let source = crate::subagent_route::retry_source(data_dir, child, entry.label.as_deref())
            .map_err(|problem| match problem {
            crate::subagent_route::RetryProblem::NotFound => {
                ApiFailure::new(404, code::NOT_FOUND, "no such child")
            }
            crate::subagent_route::RetryProblem::Active => ApiFailure::new(
                409,
                code::CONFLICT,
                "this child is still running; interrupt it before retrying",
            ),
            crate::subagent_route::RetryProblem::NoPrompt => ApiFailure::new(
                409,
                code::CONFLICT,
                "this child has no user prompt in its log to retry",
            ),
            crate::subagent_route::RetryProblem::Read(message) => ApiFailure::new(
                500,
                code::LOG_READ_FAILED,
                format!("the child log could not be read for retry: {message}"),
            ),
        })?;
        if let Err(message) = h_agent_subagent::tools::allow_list(&source.tools, data_dir) {
            return Err(ApiFailure::new(
                422,
                code::UNPROCESSABLE,
                format!("the original child tools cannot be replayed: {message}"),
            ));
        }
        self.start_child_process(
            parent,
            source.prompt,
            source.label.unwrap_or_default(),
            entry.mode,
            source.tools,
            String::new(),
        )
    }

    /// `POST /api/sessions/{id}/subagents/{child}/prompt`: append one turn to
    /// an existing continuable child. The parent relation and the child mode
    /// come from the parent's own catalog rows, not from the caller. The CLI
    /// starts a second process; this route answers 202 once that process exists,
    /// because the model's answer belongs to the child log, not to HTTP.
    pub(in crate::server) fn handle_subagent_prompt(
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
    pub(in crate::server) fn handle_subagent_interrupt(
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
    pub(in crate::server) fn observed_models(&self) -> crate::model_route::ModelsReport {
        crate::model_route::observed(
            &self.shared.options.data_dir,
            &self.shared.options.providers.model,
        )
    }
}
