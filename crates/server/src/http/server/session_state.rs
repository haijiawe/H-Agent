//! Protocol mapping for the shared session projection.
//!
//! Folding lives in `h_agent_runtime::session::SessionProjection`; this file only
//! maps that read model onto HTTP wire types.

use super::*;

pub(super) trait SessionProtocolView {
    fn summary(&self) -> SessionSummary;
    fn stream_session(&self) -> StreamSession;
    fn detail(&self) -> SessionDetail;
}

impl SessionProtocolView for SessionState {
    fn summary(&self) -> SessionSummary {
        SessionSummary {
            id: self.id.clone(),
            // A rename outranks the message that named the session: the log
            // says so (events-v1 §4.0.18), and the fold here is what the list
            // and the detail route both read.
            title: self.display_title(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            status: self.status().to_string(),
            last_seq: self.last_seq,
            turns: self.turns.turn_count(),
            workspace: self.workspace.clone(),
            model: self.model.clone(),
            archived: self.archived,
        }
    }

    /// 快照用的冻结形状：不带 title/workbench/pendingApproval，理由见
    /// `h_agent_protocol::StreamSession` 的注释。
    fn stream_session(&self) -> StreamSession {
        StreamSession {
            id: self.id.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            status: self.status().to_string(),
            last_seq: self.last_seq,
            turns: self.turns.turn_count(),
            workspace: self.workspace.clone(),
            model: self.model.clone(),
        }
    }

    fn detail(&self) -> SessionDetail {
        let pending = self
            .approvals
            .pending
            .values()
            .filter(|item| !item.timed)
            .min_by_key(|item| item.seq)
            .map(pending_view);
        let mut pending_questions: Vec<&h_agent_session::Approval> = self
            .approvals
            .pending
            .values()
            .filter(|item| item.timed)
            .collect();
        pending_questions.sort_by_key(|item| item.seq);
        let pending_questions = pending_questions.into_iter().map(pending_view).collect();
        SessionDetail {
            summary: self.summary(),
            pending_approval: pending,
            pending_questions,
            workbench: self.workbench.clone(),
            approve: self.approve.clone(),
            sandbox: self.sandbox.clone(),
        }
    }
}

pub(super) fn pending_view(item: &h_agent_session::Approval) -> PendingApproval {
    PendingApproval {
        approval_id: item.id.clone(),
        call_id: item.call_id.clone(),
        tool: item.tool.clone(),
        args: item.args.clone(),
        reason: item.reason.clone(),
        requested_at: item.ts,
        timeout_ms: (item.timeout_ms > 0).then_some(item.timeout_ms),
        kind: (!item.kind.is_empty()).then(|| item.kind.clone()),
        timed: item.timed,
        wait_ms: (item.wait_ms > 0).then_some(item.wait_ms),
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

/// Server-side event filter for `GET /api/sessions/{id}/events`.
///
/// `kind` is an exact `type` match; `query` is a case-insensitive substring
/// match over the verbatim serialized event (which includes seq, type and
/// payload), mirroring what the inspector used to do in the browser.
pub(super) struct EventFilter {
    pub(super) kind: Option<String>,
    pub(super) query: Option<String>,
}

impl EventFilter {
    fn matches(&self, value: &Value) -> bool {
        if let Some(kind) = self.kind.as_deref() {
            let event_type = value.get("type").and_then(Value::as_str).unwrap_or("");
            if event_type != kind {
                return false;
            }
        }
        if let Some(query) = self.query.as_deref() {
            let needle = query.to_lowercase();
            if !needle.is_empty() {
                let matched = value
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|event_type| event_type.to_lowercase().contains(&needle))
                    || value
                        .get("seq")
                        .and_then(Value::as_u64)
                        .is_some_and(|seq| seq.to_string().contains(&needle))
                    || value.to_string().to_lowercase().contains(&needle);
                if !matched {
                    return false;
                }
            }
        }
        true
    }
}

/// One filtered window plus the distinct event types across the whole log.
///
/// The log is scanned once either way (`visit_values` must see every record so
/// an unknown version cannot hide behind a filtered page), so collecting the
/// type list here costs no extra file pass.
pub(super) fn read_event_window(
    path: &Path,
    after: Option<u64>,
    before: Option<u64>,
    limit: usize,
    filter: &EventFilter,
) -> Result<(Vec<(u64, Value)>, Vec<String>)> {
    let mut types = std::collections::BTreeSet::new();
    if let Some(before) = before {
        let mut out: std::collections::VecDeque<(u64, Value)> =
            std::collections::VecDeque::with_capacity(limit.min(1024));
        visit_values(path, |value| {
            if let Some(kind) = value.get("type").and_then(Value::as_str) {
                types.insert(kind.to_string());
            }
            let Some(seq) = value.get("seq").and_then(Value::as_u64) else {
                return Ok(());
            };
            if limit == 0 || seq >= before || !filter.matches(&value) {
                return Ok(());
            }
            if out.len() == limit {
                out.pop_front();
            }
            out.push_back((seq, value));
            Ok(())
        })?;
        return Ok((out.into(), types.into_iter().collect()));
    }
    let after = after.unwrap_or(0);
    let mut out = Vec::new();
    visit_values(path, |value| {
        if let Some(kind) = value.get("type").and_then(Value::as_str) {
            types.insert(kind.to_string());
        }
        if out.len() >= limit {
            return Ok(());
        }
        let Some(seq) = value.get("seq").and_then(Value::as_u64) else {
            return Ok(());
        };
        if seq > after && filter.matches(&value) {
            out.push((seq, value));
        }
        Ok(())
    })?;
    Ok((out, types.into_iter().collect()))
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


// ---------------------------------------------------------------------------
// Mutations. Every one appends through its session's write lock; nothing about a
// session is stored in memory that a restart could not reconstruct from the log.
// ---------------------------------------------------------------------------

pub(super) enum CreateProblem {
    Bad(String, Option<Value>),
    Conflict(String),
    Internal(String),
}

#[derive(Debug)]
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

impl ServerDeltaSink {
    fn push(&self, turn: u32, step: u32, text: &str, reasoning: bool) {
        let mut state = lock_state(&self.state);
        let (content, thought) = if reasoning {
            (String::new(), text.to_string())
        } else {
            (text.to_string(), String::new())
        };
        state
            .deltas
            .entry(self.session.clone())
            .or_default()
            .push_back((turn, step, content, thought));
    }
}

impl DeltaSink for ServerDeltaSink {
    fn delta(&self, turn: u32, step: u32, text: &str) {
        self.push(turn, step, text, false);
    }

    fn reasoning(&self, turn: u32, step: u32, text: &str) {
        self.push(turn, step, text, true);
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
