//! Session projection helpers: fold the log, rebuild the snapshot, map rows.

use super::*;

impl SessionState {
    pub(super) fn status(&self) -> &'static str {
        session_status(
            self.ended,
            &self.end_reason,
            !self.pending.is_empty(),
            self.turn_open,
        )
    }

    pub(super) fn summary(&self) -> SessionSummary {
        SessionSummary {
            id: self.id.clone(),
            // A rename outranks the message that named the session: the log
            // says so (events-v1 §4.0.18), and the fold here is what the list
            // and the detail route both read.
            title: self
                .renamed_to
                .clone()
                .or_else(|| self.title.clone())
                .unwrap_or_default(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            status: self.status().to_string(),
            last_seq: self.last_seq,
            turns: self.turns,
            workspace: self.workspace.clone(),
            model: self.model.clone(),
            archived: self.archived,
        }
    }

    /// 快照用的冻结形状：不带 title/workbench/pendingApproval，理由见
    /// `haijiawe_protocol::StreamSession` 的注释。
    pub(super) fn stream_session(&self) -> StreamSession {
        StreamSession {
            id: self.id.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            status: self.status().to_string(),
            last_seq: self.last_seq,
            turns: self.turns,
            workspace: self.workspace.clone(),
            model: self.model.clone(),
        }
    }

    pub(super) fn detail(&self) -> SessionDetail {
        let pending = self
            .pending
            .values()
            .min_by_key(|item| item.seq)
            .map(|item| PendingApproval {
                approval_id: item.id.clone(),
                call_id: item.call_id.clone(),
                tool: item.tool.clone(),
                args: item.args.clone(),
                reason: item.reason.clone(),
                requested_at: item.ts,
                timeout_ms: (item.timeout_ms > 0).then_some(item.timeout_ms),
            });
        SessionDetail {
            summary: self.summary(),
            pending_approval: pending,
            workbench: self.workbench.clone(),
            approve: self.approve.clone(),
            sandbox: self.sandbox.clone(),
        }
    }

    pub(super) fn apply(&mut self, event: &Event) {
        if event.ts > 0 {
            if self.created_at == 0 || event.ts < self.created_at {
                self.created_at = event.ts;
            }
            if event.ts > self.updated_at {
                self.updated_at = event.ts;
            }
        }
        if event.seq > self.last_seq {
            self.last_seq = event.seq;
        }
        haijiawe_agent::inbox::apply(&mut self.inbox, event);
        let payload = event.payload.as_ref();
        match event.typ.as_str() {
            "session/start" => {
                let workspace = payload_str(payload, &["workspace", "cwd"]);
                if !workspace.is_empty() {
                    self.workspace = workspace;
                }
                let model = payload_str(payload, &["model"]);
                if !model.is_empty() {
                    self.model = model;
                }
                let workbench = payload_str(payload, &["workbench"]);
                if !workbench.is_empty() {
                    self.workbench = workbench;
                }
                let approve = payload_str(payload, &["approve"]);
                if !approve.is_empty() {
                    self.approve = approve;
                }
                let sandbox = payload_str(payload, &["sandbox"]);
                if !sandbox.is_empty() {
                    self.sandbox = sandbox;
                }
            }
            "agent/inbox" => {
                // A queued prompt/steer is idempotent like a direct message:
                // the extra member is ignored by the inbox fold, while a
                // replayed POST answers from the row already written instead of
                // enqueueing the same words twice.
                let key = payload_str(payload, &["idempotencyKey"]);
                if !key.is_empty() {
                    self.idem.entry(key).or_insert(event.seq);
                }
            }
            "workbench/switch" => {
                // The last row wins, and an empty slug is ignored rather than
                // erasing the pack in force: a row that names nothing cannot
                // say what the next turn should run (events-v1 §4.0.14).
                let workbench = payload_str(payload, &["workbench"]);
                if !workbench.is_empty() {
                    self.workbench = workbench;
                }
                // Recorded like a message's key, so a replayed switch answers
                // from the row it already wrote instead of appending a second.
                let key = payload_str(payload, &["idempotencyKey"]);
                if !key.is_empty() {
                    self.idem.entry(key).or_insert(event.seq);
                }
            }
            "session/approve" => {
                // The last row wins, and an empty value is ignored rather than
                // erasing the mode in force: a row that names nothing cannot
                // say how the next turn should be approved (events-v1 §4.0.22).
                let approve = payload_str(payload, &["approve"]);
                if !approve.is_empty() {
                    self.approve = approve;
                }
                let key = payload_str(payload, &["idempotencyKey"]);
                if !key.is_empty() {
                    self.idem.entry(key).or_insert(event.seq);
                }
            }
            "sandbox/mode" => {
                // Same rule as the approval row: the last row wins, and a row
                // naming nothing cannot change which containment is in force
                // (events-v1 §4.0.23).
                let sandbox = payload_str(payload, &["sandbox"]);
                if !sandbox.is_empty() {
                    self.sandbox = sandbox;
                }
                let key = payload_str(payload, &["idempotencyKey"]);
                if !key.is_empty() {
                    self.idem.entry(key).or_insert(event.seq);
                }
            }
            "session/archived" => {
                // A declaration, not a lifecycle event (events-v1 §4.0): it does
                // not set `ended`, and it does not remove the row from the list.
                self.archived = true;
            }
            "session/renamed" => {
                // A rename is a label, not a turn: it does not touch status,
                // turns or the pending approvals. The key is recorded like a
                // message's so a replayed rename answers from the row it
                // already wrote instead of appending a second one.
                let title = payload_str(payload, &["title"]);
                if !title.is_empty() {
                    // Last rename wins, and it never blanks a title that exists.
                    self.renamed_to = Some(title);
                }
                let key = payload_str(payload, &["idempotencyKey"]);
                if !key.is_empty() {
                    self.idem.entry(key).or_insert(event.seq);
                }
            }
            "session/end" => {
                self.ended = true;
                self.end_reason = payload_str(payload, &["reason"]);
                self.turn_open = false;
            }
            "command/run" => {
                // A surface command is idempotent like a message or a switch:
                // a replayed key answers from the row it already wrote instead
                // of recording the same command twice.
                let key = payload_str(payload, &["idempotencyKey"]);
                if !key.is_empty() {
                    self.idem.entry(key).or_insert(event.seq);
                }
            }
            "feedback/record" => {
                // A verdict is idempotent too: the same key answers from the
                // row it already wrote, and never appends a second verdict.
                let key = payload_str(payload, &["idempotencyKey"]);
                if !key.is_empty() {
                    self.idem.entry(key).or_insert(event.seq);
                }
            }
            "turn/start" => {
                let turn = if event.turn != 0 {
                    event.turn
                } else {
                    payload_number(payload, &["number"]).max(0) as u32
                };
                self.last_turn = Some(RetryTurn {
                    number: turn,
                    attempt: payload_number(payload, &["attempt"]).max(0) as u32,
                    open: true,
                    ..RetryTurn::default()
                });
                self.turn_open = true;
                self.running = event.turn;
                self.turn_steps = 0;
                self.turns += 1;
                self.max_turn = self.max_turn.max(event.turn);
                self.max_turn = self
                    .max_turn
                    .max(payload_number(payload, &["number"]).max(0) as u32);
            }
            "step/start" => {
                // Only the open turn counts: a late step row from an older turn
                // must not inflate the count the recovery writes.
                if event.turn != 0 && event.turn == self.running {
                    self.turn_steps = self.turn_steps.saturating_add(1);
                }
            }
            "turn/end" => {
                if let Some(last) = self.last_turn.as_mut() {
                    if event.turn == last.number || last.number == 0 {
                        last.open = false;
                        last.end_reason = payload_str(payload, &["reason"]);
                    }
                }
                if event.turn == self.running || self.running == 0 {
                    self.turn_open = false;
                    self.running = 0;
                    self.turn_steps = 0;
                }
                // An ended turn's approval has no listener left. Dropping it
                // keeps the session from reading awaiting_approval forever.
                if event.turn != 0 {
                    self.pending
                        .retain(|_, approval| approval.turn != event.turn);
                }
            }
            "user/message" => {
                // The turn's own prompt is its first user row. A steering row
                // carries the same type and must not replace it: retrying a
                // turn repeats what opened it, not the last correction.
                let steering = payload
                    .and_then(|value| value.get("steering"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if let Some(last) = self.last_turn.as_mut() {
                    if event.turn == last.number && !steering && last.text.is_empty() {
                        last.text = payload_str(payload, &["text"]);
                        last.attachments = payload
                            .and_then(|value| value.get("attachments"))
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        last.plan = payload
                            .and_then(|value| value.get("plan"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                    }
                }
                // 第一条用户消息命名这个会话；后来的消息不改标题，否则左栏
                // 会在每次 steer 之后换名字，读者刚认出的那条会话就丢了。
                if self.title.is_none() {
                    let folded = session_title(&payload_str(payload, &["text"]));
                    // 空白的首条消息不许把名字占掉：占掉之后真正的第一句话再也
                    // 补不上，这个会话会永远没有标题。
                    if !folded.is_empty() {
                        self.title = Some(folded);
                    }
                }
                let key = payload_str(payload, &["idempotencyKey"]);
                if !key.is_empty() {
                    self.idem.entry(key).or_insert(event.seq);
                }
            }
            "approval/request" => {
                let id = payload_str(payload, &["approvalId", "id", "approval_id"]);
                if id.is_empty() || self.answered.contains(&id) {
                    return;
                }
                let args = ["args", "arguments"].iter().find_map(|key| {
                    payload
                        .and_then(|value| value.get(*key))
                        .filter(|value| !value.is_null())
                        .cloned()
                });
                let timeout = payload_number(payload, &["timeoutMs"]);
                self.pending.insert(
                    id.clone(),
                    PendingState {
                        id,
                        call_id: payload_str(payload, &["callId", "call_id"]),
                        tool: payload_str(payload, &["tool", "title", "kind"]),
                        args,
                        reason: payload_string(payload, &["reason", "detail"]),
                        turn: event.turn,
                        seq: event.seq,
                        ts: event.ts,
                        timeout_ms: timeout,
                    },
                );
            }
            "approval/decision" => {
                let id = payload_str(payload, &["approvalId", "id", "approval_id"]);
                if !id.is_empty() {
                    self.answered.insert(id.clone());
                    self.pending.remove(&id);
                }
            }
            _ => {}
        }
    }
}

pub(super) fn parse_positive(
    raw: Option<&str>,
    default: usize,
    max: usize,
    message: &str,
) -> ApiResult<usize> {
    match raw {
        None => Ok(default),
        Some(value) => {
            let parsed = value
                .parse::<usize>()
                .map_err(|_| ApiFailure::bad(message))?;
            if parsed == 0 {
                return Err(ApiFailure::bad(message));
            }
            Ok(parsed.min(max))
        }
    }
}

pub(super) fn encode_cursor(updated_at: i64, id: &str) -> String {
    let raw = json!({ "u": updated_at, "i": id });
    base64_encode(raw.to_string().as_bytes(), true)
}

pub(super) fn decode_cursor(text: &str) -> Option<(i64, String)> {
    if text.is_empty() || text.len() > MAX_CURSOR {
        return None;
    }
    let bytes = base64_url_decode(text)?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let updated_at = value.get("u")?.as_i64()?;
    let id = value.get("i")?.as_str()?.to_string();
    if id.is_empty() {
        return None;
    }
    Some((updated_at, id))
}

pub(super) fn read_raw_events(path: &Path, after: u64, limit: usize) -> Result<Vec<(u64, Value)>> {
    let values = read_values_after(path, after, limit)?;
    let mut out = Vec::new();
    for value in values {
        let Some(seq) = value.get("seq").and_then(Value::as_u64) else {
            continue;
        };
        out.push((seq, value));
    }
    Ok(out)
}

pub(super) fn read_raw_events_before(
    path: &Path,
    before: u64,
    limit: usize,
) -> Result<Vec<(u64, Value)>> {
    let values = read_values_before(path, before, limit)?;
    let mut out = Vec::new();
    for value in values {
        let Some(seq) = value.get("seq").and_then(Value::as_u64) else {
            continue;
        };
        out.push((seq, value));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Mutations. Every one appends through its session's write lock; nothing about a
// session is stored in memory that a restart could not reconstruct from the log.
// ---------------------------------------------------------------------------

pub(super) enum CreateProblem {
    Bad(String, Option<Value>),
    Conflict(String),
    Internal(String),
}

pub(super) enum DecisionProblem {
    Answered,
    Missing,
    Lookup(FoldError),
    Write,
}

pub(super) fn validate_text(text: &str) -> ApiResult<()> {
    if text.trim().is_empty() {
        return Err(ApiFailure::bad("text is required"));
    }
    if text.len() > MAX_TEXT {
        return Err(ApiFailure::bad(format!("text exceeds {MAX_TEXT} bytes")));
    }
    Ok(())
}

/// 记忆存储的失败为什么是这几个状态码。
///
/// 只有两种「不是 500」：请求本身不成立（422，且存储已经保证一行都没写），和要忘记
/// 一个不存在的 id（404，同样一行都没写）。其余一律 500 —— 磁盘读不出来、文件被改坏、
/// 编不出 id，都不是调用方的错，也都**不能**被翻译成空列表，否则损坏的记忆看起来
/// 就像刚装好的记忆。
pub(super) fn memory_failure(problem: crate::memory_route::Problem) -> ApiFailure {
    use crate::memory_route::Problem;
    match problem {
        Problem::Invalid(message) => ApiFailure::new(422, code::UNPROCESSABLE, message),
        Problem::Unknown(id) => ApiFailure::new(
            404,
            code::NOT_FOUND,
            format!("no live memory has the id {id}"),
        ),
        Problem::Io(message) => ApiFailure::new(
            500,
            code::LOG_READ_FAILED,
            format!("the memory log could not be read: {message}"),
        ),
        Problem::Corrupt(message) => ApiFailure::new(
            500,
            code::LOG_READ_FAILED,
            format!("the memory log is not readable as memory: {message}"),
        ),
        Problem::Encode(message) => ApiFailure::new(
            500,
            code::INTERNAL,
            format!("the memory row could not be encoded: {message}"),
        ),
    }
}

pub(super) fn lock_slot(lock: &Mutex<()>) -> std::sync::MutexGuard<'_, ()> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn lock_writers(
    lock: &Mutex<HashMap<String, Arc<Store>>>,
) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Store>>> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn lock_states(
    lock: &Mutex<HashMap<String, CachedSession>>,
) -> std::sync::MutexGuard<'_, HashMap<String, CachedSession>> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn lock_session_locks(
    lock: &Mutex<HashMap<String, Arc<Mutex<()>>>>,
) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Mutex<()>>>> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn lock_state(lock: &Mutex<ServerState>) -> std::sync::MutexGuard<'_, ServerState> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) struct ServerDeltaSink {
    pub(super) state: Arc<Mutex<ServerState>>,
    pub(super) session: String,
}

impl DeltaSink for ServerDeltaSink {
    fn delta(&self, turn: u32, step: u32, text: &str) {
        let mut state = lock_state(&self.state);
        state
            .deltas
            .entry(self.session.clone())
            .or_default()
            .push_back((turn, step, text.to_string(), String::new()));
    }

    fn reasoning(&self, turn: u32, step: u32, text: &str) {
        let mut state = lock_state(&self.state);
        state
            .deltas
            .entry(self.session.clone())
            .or_default()
            .push_back((turn, step, String::new(), text.to_string()));
    }
}

pub(super) struct ServerSteeringSource {
    pub(super) state: Arc<Mutex<ServerState>>,
    pub(super) session: String,
}

impl SteeringSource for ServerSteeringSource {
    fn take_steering(&self) -> Vec<String> {
        let mut state = lock_state(&self.state);
        state
            .steering
            .remove(&self.session)
            .map(|queue| queue.into_iter().collect())
            .unwrap_or_default()
    }
}
