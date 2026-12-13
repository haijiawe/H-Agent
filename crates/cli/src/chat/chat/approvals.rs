//! The approval conversation and the tool-runner adapter.

use super::*;

// ---- approval recording ----------------------------------------------------
//
// The Rust agent writes the turn/step/tool events but no approval events, and
// the tool executor writes no events at all. This adapter supplies the missing
// half of the consent conversation: approval/request is durable before the
// question is shown, and approval/decision is written after the answer (or
// after the answer failed), mirroring Go's `recordingApprover`.

/// An approver that writes the approval conversation around an inner approver.
pub(crate) struct RecordingApprover {
    log: Arc<dyn EventLog>,
    session: String,
    inner: Arc<dyn Approver>,
    name: String,
    /// When true a successful answer is recorded by somebody else (the HTTP
    /// handler in `agent-evolution web`), so only the failure path is written here.
    inner_records_decision: bool,
    calls: CallLocator,
}

impl RecordingApprover {
    pub(crate) fn new(
        log: Arc<dyn EventLog>,
        session: String,
        inner: Arc<dyn Approver>,
        name: impl Into<String>,
        inner_records_decision: bool,
    ) -> Self {
        let calls = CallLocator::new(Arc::clone(&log));
        Self {
            log,
            session,
            inner,
            name: name.into(),
            inner_records_decision,
            calls,
        }
    }
}

/// `agent_evolution_core::new_id` is 16 random bytes (32 hex); the contract asks for a
/// fresh opaque id with exactly that shape.
pub(crate) fn approval_id() -> std::result::Result<String, String> {
    agent_evolution_core::new_id().map_err(|e| e.message().to_string())
}

/// Classify a failed ask. The three values are different audit facts and must
/// never collapse to the approver's name.
pub(super) fn decided_by_for_error(err: &str) -> &'static str {
    let lower = err.to_ascii_lowercase();
    if lower.contains("cancel") {
        "cancelled"
    } else if lower.contains("timeout")
        || lower.contains("deadline")
        || lower.contains("no decision in")
    {
        "timeout"
    } else {
        "error"
    }
}

pub(crate) fn step_event(
    session: &str,
    turn: u32,
    step: u32,
    typ: EventType,
    payload: Value,
) -> Event {
    let mut event = Event::new(session, typ, Some(payload));
    event.turn = turn;
    event.step = step;
    event
}

/// Locate the tool/call event that belongs to a call so the approval events
/// carry the same turn and step.
///
/// The approval for a call arrives just after its `tool/call` row, so the
/// locator starts at the file's tail and folds only what has been appended
/// since its last answer. It keeps a `callId -> (turn, step)` map so a batch of
/// approvals for calls in the same step does not read those rows again. If the
/// tail no longer contains the id (a resumed session, a truncation), it falls
/// back to one full scan; an unreadable log still means `(0, 0)`.
pub(crate) struct CallLocator {
    log: Arc<dyn EventLog>,
    state: Mutex<CallLocatorState>,
}

#[derive(Default)]
pub(super) struct CallLocatorState {
    offset: Option<u64>,
    calls: HashMap<String, (u32, u32)>,
}

impl CallLocator {
    pub(crate) fn new(log: Arc<dyn EventLog>) -> Self {
        let offset = log.tail_offset().ok().flatten();
        Self {
            log,
            state: Mutex::new(CallLocatorState {
                offset,
                calls: HashMap::new(),
            }),
        }
    }

    pub(crate) fn locate(&self, call_id: &str) -> (u32, u32) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());

        // Advance before answering from the cache: a later step can reuse a
        // call id, and the latest `tool/call` row is the one that belongs to
        // the approval being asked now. With no new row this is one empty
        // tail read, not a replay.
        let tail = self.log.tail_offset().ok().flatten();
        if let (Some(offset), Some(tail)) = (state.offset, tail) {
            if tail < offset {
                // The log was truncated under us; the map describes rows that
                // no longer exist.
                state.calls.clear();
                state.offset = Some(0);
            } else if tail > offset {
                let mut found = None;
                let read = {
                    let calls = &mut state.calls;
                    self.log.read_after(offset, &mut |event| {
                        if event.typ == EventType::TOOL_CALL.as_str() {
                            if let Some(id) = event
                                .payload
                                .as_ref()
                                .and_then(|payload| payload.get("callId"))
                                .and_then(Value::as_str)
                            {
                                let at = (event.turn, event.step);
                                calls.insert(id.to_string(), at);
                                if id == call_id {
                                    found = Some(at);
                                }
                            }
                        }
                        Ok(())
                    })
                };
                if let Ok(Some(next)) = read {
                    state.offset = Some(next);
                }
                if let Some(found) = found {
                    return found;
                }
            }
        }

        if let Some(found) = state.calls.get(call_id) {
            return *found;
        }

        // The call predates the cursor or lives in a log without byte
        // positions. One full scan rebuilds the map; later calls in this turn
        // use the cache again. Keep the offset the scan itself ended at, not a
        // fresh tail: a concurrent append must stay visible to the next call.
        let mut found = (0, 0);
        let next = self.log.read_after(0, &mut |event| {
            if event.typ == EventType::TOOL_CALL.as_str() {
                if let Some(id) = event
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("callId"))
                    .and_then(Value::as_str)
                {
                    let at = (event.turn, event.step);
                    state.calls.insert(id.to_string(), at);
                    if id == call_id {
                        found = at;
                    }
                }
            }
            Ok(())
        });
        state.offset = next.ok().flatten();
        found
    }
}

impl Approver for RecordingApprover {
    fn approve(&self, req: ApprovalRequest) -> std::result::Result<bool, String> {
        let id = approval_id()?;
        let (turn, step) = self.calls.locate(&req.call.id);
        let args = if req.call.args.is_null() {
            json!({})
        } else {
            req.call.args.clone()
        };
        let request = step_event(
            &self.session,
            turn,
            step,
            EventType::APPROVAL_REQUEST,
            json!({
                "approvalId": id,
                "callId": req.call.id,
                "tool": req.call.name,
                "args": args,
                "target": agent_evolution_tool::call_target(&req.call),
                "reason": req.reason,
            }),
        );
        self.log
            .append(&request)
            .map_err(|e| e.message().to_string())?;

        let answer = self.inner.approve(req.clone());
        // A self-recording inner approver writes its own decision on a real
        // answer; only its failure path needs the wrapper's audit line.
        if self.inner_records_decision && answer.is_ok() {
            return answer;
        }

        let (decision, decided_by, note) = match &answer {
            Ok(yes) => (
                if *yes { "allow" } else { "deny" },
                self.name.as_str(),
                None,
            ),
            Err(err) => (
                "deny",
                decided_by_for_error(err),
                Some(format!("no answer: {err}")),
            ),
        };
        let mut payload = json!({
            "approvalId": id,
            "callId": req.call.id,
            "decision": decision,
            "decidedBy": decided_by,
        });
        if let Some(note) = note {
            payload["note"] = json!(note);
        }
        let decision_event = step_event(
            &self.session,
            turn,
            step,
            EventType::APPROVAL_DECISION,
            payload,
        );
        match self.log.append(&decision_event) {
            Ok(_) => answer,
            Err(_) if answer.is_err() => answer,
            Err(e) => Err(e.message().to_string()),
        }
    }

    fn records_own_decision(&self) -> bool {
        true
    }
}

/// Asks a question on stderr and reads one line from stdin.
///
/// The same shape as the browser asker: an approval/request with
/// kind=question is appended first, then the answer comes back as
/// approval/decision with the text in the note. A terminal answer is also
/// written durably, so a resumed session still shows what was asked and what
/// the person typed.
pub(crate) struct StdinAsker {
    log: Arc<dyn EventLog>,
    session: String,
    calls: CallLocator,
}

impl StdinAsker {
    pub(crate) fn new(log: Arc<dyn EventLog>, session: String) -> Self {
        let calls = CallLocator::new(Arc::clone(&log));
        Self {
            log,
            session,
            calls,
        }
    }

    pub(super) fn record(&self, turn: u32, step: u32, payload: Value) {
        let event = step_event(
            &self.session,
            turn,
            step,
            EventType::APPROVAL_DECISION,
            payload,
        );
        // A failed write must not pretend the answer was recorded. The
        // question has already been answered by the time this runs, so the
        // honest thing is to keep going and let the missing line be visible
        // in the log rather than turning a real answer into a tool error.
        let _ = self.log.append(&event);
    }
}

impl agent_evolution_tool::Asker for StdinAsker {
    fn ask(
        &self,
        request: agent_evolution_tool::AskRequest,
    ) -> std::result::Result<String, String> {
        let id = approval_id()?;
        let (turn, step) = self.calls.locate(&request.call.id);
        let args = if request.call.args.is_null() {
            json!({})
        } else {
            request.call.args.clone()
        };
        let event = step_event(
            &self.session,
            turn,
            step,
            EventType::APPROVAL_REQUEST,
            json!({
                "approvalId": id,
                "callId": request.call.id,
                "tool": request.call.name,
                "args": args,
                "reason": request.question,
                "kind": "question",
            }),
        );
        self.log
            .append(&event)
            .map_err(|e| e.message().to_string())?;

        {
            let mut stderr = std::io::stderr().lock();
            let _ = write!(
                stderr,
                "agent-evolution chat: the agent asks: {}\nanswer (empty line skips): ",
                request.question
            );
        }
        let mut line = String::new();
        let read = std::io::stdin().read_line(&mut line);
        let answer = line.trim_end().to_string();
        let (word, note) = match (&read, answer.is_empty()) {
            (Ok(0), _) => ("deny", "no input: stdin closed".to_string()),
            (Err(e), _) => ("deny", format!("no input: {e}")),
            (Ok(_), true) => ("deny", "the question was skipped".to_string()),
            (Ok(_), false) => ("allow", answer.clone()),
        };
        self.record(
            turn,
            step,
            json!({
                "approvalId": id,
                "callId": request.call.id,
                "decision": word,
                "decidedBy": "user",
                "note": note,
            }),
        );
        if word == "allow" {
            return Ok(answer);
        }
        Err(note)
    }
}

/// Unattended consent: answer yes without a human. Used by --approve=always.
pub(crate) struct AlwaysApprover;

impl Approver for AlwaysApprover {
    fn approve(&self, _request: ApprovalRequest) -> std::result::Result<bool, String> {
        Ok(true)
    }
}

/// Ask on stderr and read one line from stdin. Used by --approve=prompt.
pub(super) struct PromptApprover {
    /// Each entry is `tool\0target`. A session consent is deliberately narrower
    /// than "allow every call": the next edit to a different file asks again.
    allowed: Mutex<HashSet<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ApprovalAnswer {
    Once,
    Session,
    Deny,
}

pub(super) fn parse_approval_answer(raw: &str) -> ApprovalAnswer {
    match raw.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => ApprovalAnswer::Once,
        "a" | "allow" | "session" => ApprovalAnswer::Session,
        _ => ApprovalAnswer::Deny,
    }
}

impl PromptApprover {
    pub(crate) fn new() -> Self {
        Self {
            allowed: Mutex::new(HashSet::new()),
        }
    }

    pub(super) fn key(request: &ApprovalRequest) -> String {
        format!(
            "{}\u{0}{}",
            request.call.name,
            agent_evolution_tool::call_target(&request.call)
        )
    }

    pub(super) fn remembered(&self, key: &str) -> bool {
        self.allowed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(key)
    }

    pub(super) fn remember(&self, key: &str) {
        self.allowed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_string());
    }
}

pub(super) fn denial_substitute(request: &ApprovalRequest, target: &str) -> String {
    if request.reason.contains("outside the workspace") {
        format!(
            "use a workspace-relative path under {} instead of {target}, or rerun with --approve=always if this one call must cross the boundary",
            request.call.workspace
        )
    } else {
        format!(
            "the call to {} on {target} was not run; narrow the target, fix the argument, or rerun with --approve=always",
            request.call.name
        )
    }
}

impl Approver for PromptApprover {
    fn approve(&self, request: ApprovalRequest) -> std::result::Result<bool, String> {
        let target = agent_evolution_tool::call_target(&request.call);
        let key = Self::key(&request);
        let mut stderr = std::io::stderr().lock();
        if self.remembered(&key) {
            let _ = writeln!(
                stderr,
                "agent-evolution chat: approval: allow (session) {} {}",
                request.call.name, target
            );
            return Ok(true);
        }
        let _ = writeln!(stderr, "agent-evolution chat: approval needed");
        let _ = writeln!(stderr, "  tool: {}", request.call.name);
        let _ = writeln!(stderr, "  target: {target}");
        let _ = writeln!(stderr, "  workspace: {}", request.call.workspace);
        let _ = writeln!(
            stderr,
            "  reason: {}",
            if request.reason.is_empty() {
                "-"
            } else {
                request.reason.as_str()
            }
        );
        let _ = write!(
            stderr,
            "  answer [y] once, [a] this target for the session, [N] deny: "
        );
        let _ = stderr.flush();
        let mut line = String::new();
        let n = std::io::stdin()
            .read_line(&mut line)
            .map_err(|e| format!("cancelled: read stdin: {e}"))?;
        if n == 0 {
            return Err("cancelled: stdin closed".to_string());
        }
        let answer = parse_approval_answer(&line);
        if answer == ApprovalAnswer::Session {
            self.remember(&key);
        }
        let _ = writeln!(
            stderr,
            "agent-evolution chat: approval: {}",
            match answer {
                ApprovalAnswer::Once => "allow",
                ApprovalAnswer::Session => "allow (session)",
                ApprovalAnswer::Deny => "deny",
            }
        );
        if answer == ApprovalAnswer::Deny {
            let _ = writeln!(
                stderr,
                "agent-evolution chat: denied: {}",
                denial_substitute(&request, &target)
            );
            return Ok(false);
        }
        Ok(true)
    }
}

/// Adapter from the frozen tool executor to the agent's ToolRunner boundary.
pub(crate) struct ToolRunnerAdapter {
    pub(crate) executor: Executor,
    /// `Some(only)` enables automatic `verify` after a successful file edit.
    pub(crate) auto_verify: Option<String>,
}

pub(super) fn is_edit_tool(name: &str) -> bool {
    matches!(name, "fs_write" | "fs_edit" | "fs_apply_patch")
}

impl agent_evolution_agent::ToolRunner for ToolRunnerAdapter {
    fn specs(&self) -> Vec<agent_evolution_llm::ToolSpec> {
        self.executor.specs()
    }

    fn parallel_safe(&self, name: &str) -> bool {
        self.executor.parallel_safe(name)
    }

    fn run(&self, call: agent_evolution_llm::ToolCall) -> Result<AgentToolResult> {
        let tool_name = call.name.clone();
        let call_id = call.id.clone();
        let call = ToolCall::from_tool_call(&call, self.executor.workspace());
        let mut result = self.executor.run(call);
        if let Some(only) = &self.auto_verify {
            if !result.is_error && is_edit_tool(&tool_name) {
                let verify = self.executor.run(ToolCall::new(
                    format!("{call_id}#verify"),
                    "verify",
                    json!({"only": only}),
                    self.executor.workspace(),
                ));
                if verify.meta.get("present").and_then(Value::as_bool) == Some(false) {
                    result.meta.insert(
                        "autoVerify".into(),
                        json!({"ran": false, "reason": "no environment manifest"}),
                    );
                } else {
                    if !verify.output.trim().is_empty() {
                        result.output.push_str("\n\n[auto verify]\n");
                        result.output.push_str(&verify.output);
                        if !result.output.ends_with('\n') {
                            result.output.push('\n');
                        }
                    }
                    result.meta.insert(
                        "autoVerify".into(),
                        json!({
                            "ran": true,
                            "isError": verify.is_error,
                            "code": verify.code,
                        }),
                    );
                }
            }
        }
        Ok(AgentToolResult {
            output: result.output,
            is_error: result.is_error,
            code: result.code,
            truncated: result.truncated,
            meta: if result.meta.is_empty() {
                None
            } else {
                Some(Value::Object(result.meta))
            },
            parts: result.parts,
        })
    }

    fn execute_batch(
        &self,
        calls: &[agent_evolution_llm::ToolCall],
        max_parallel: usize,
    ) -> Vec<Result<AgentToolResult>> {
        // An edit may trigger auto-verify after it, and a batch group is
        // read-only by construction. Keep the single/edit path on `run` so
        // auto-verify cannot be skipped by a mis-grouped call.
        if calls.len() <= 1 || calls.iter().any(|call| is_edit_tool(&call.name)) {
            return calls
                .iter()
                .cloned()
                .map(|call| self.execute(call))
                .collect();
        }
        let inputs = calls
            .iter()
            .map(|call| ToolCall::from_tool_call(call, self.executor.workspace()))
            .collect();
        self.executor
            .run_batch(inputs, max_parallel)
            .into_iter()
            .map(|result| {
                Ok(AgentToolResult {
                    output: result.output,
                    is_error: result.is_error,
                    code: result.code,
                    truncated: result.truncated,
                    meta: if result.meta.is_empty() {
                        None
                    } else {
                        Some(Value::Object(result.meta))
                    },
                    parts: result.parts,
                })
            })
            .collect()
    }
}
