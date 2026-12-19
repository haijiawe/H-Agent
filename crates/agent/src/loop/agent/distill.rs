//! A title for the session and a outline for the turn, asked once, after it ended.
//!
//! This is the only place the loop spends tokens on something other than the
//! user's work, so the rules are strict and all of them are visible here:
//!
//! - **Off unless asked.** Nothing calls this unless a surface enabled it; the
//!   loop itself never schedules it.
//! - **One call, no tools, no retries.** A retry would double the bill for a
//!   label. A failure writes no event and says why; it never writes a title it
//!   did not get.
//! - **The answer is data, not prose.** The model is asked for one JSON object.
//!   A reply that is not that object is refused by shape (`DistillError::Shape`),
//!   not scraped for something title-shaped.
//! - **Both facts go in the log as their own rows** (`session/titled`,
//!   `turn/outline`), carrying the model and the usage the provider reported.
//!   Nothing is folded into history: a label is not something the model needs
//!   to read back on the next turn.
//!
//! The outline is deliberately not a projection of the events. A projection is
//! what `trace` already does; an outline is the model's own sentence about what
//! the turn amounted to, and the two are allowed to disagree — the log holds
//! both, and the reader can tell which is which by the event type.

use std::sync::Arc;

use h_agent_core::{Error, ErrorKind};
use h_agent_llm::{Delta, Message, Provider, Request, Stream, Usage};
use serde_json::{json, Map, Value};

use crate::cancel::Cancel;
use crate::err::is_cancelled;

use super::Agent;

/// How much of the question and of the answer the distiller reads.
///
/// A title comes from the first sentence of a request; an outline comes from
/// what was done, which is the answer. Four thousand characters each is enough
/// for both and keeps the call cheap on a turn that produced a long transcript.
pub const DISTILL_INPUT_CHARS: usize = 4_000;

/// The token ceiling for the call. One JSON object with a title and at most a
/// handful of bullets fits well inside it; a model that runs past this is
/// stopped and its partial answer is refused rather than half-parsed.
pub const DISTILL_MAX_TOKENS: i64 = 400;

/// The `purpose` written on the `llm/call` row this module appends before it
/// asks (events-v1 §4.0.28).
///
/// One call may produce both a title and an outline, so the value names the
/// job, not the row it ends up in: a reader filtering on `purpose` sees every
/// request made on the session's behalf rather than the user's.
pub const PURPOSE: &str = "turn-labels";

/// What the model is asked, verbatim, so a change here is a visible change.
const DISTILL_SYSTEM: &str = r#"You label one finished turn of a coding session. Answer with one JSON object and nothing else: no prose, no code fence, no explanation.

{"title": "...", "points": ["...", "..."]}

- "title" names the whole session in at most 60 characters, in the language the user wrote in. Name the task, not the tool.
- "points" is at most 3 short lines saying what this turn actually did, each stating a fact the transcript supports. Keep file paths, commands and numbers exactly as written.
- Do not invent anything. If the turn only asked a question, the points say what was answered.
- Do not describe yourself, the format, or the rules.
- "title" may be the empty string when a title already exists; "points" may be empty only when the turn did nothing."#;

/// Which parts of the answer the caller wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wanted {
    pub title: bool,
    pub outline: bool,
}

impl Wanted {
    pub fn both() -> Self {
        Self {
            title: true,
            outline: true,
        }
    }
}

/// When a model-generated title is refreshed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleRefresh {
    /// Only until a title exists (the original behaviour, and the default).
    Once,
    /// Re-title after every completed turn from all human prompts so far.
    EveryTurn,
}

/// What the call produced, before anything is written.
#[derive(Debug, Clone, Default)]
pub struct Distilled {
    /// `None` when the caller did not ask, or the model sent an empty string.
    pub title: Option<String>,
    pub points: Vec<String>,
    pub usage: Usage,
    pub usage_reported: bool,
}

/// A refusal that names the shape problem, so a caller can print one line that
/// tells an operator what to change rather than "titles failed".
#[derive(Debug)]
pub enum DistillError {
    /// The reply was not the JSON object that was asked for.
    Shape(String),
    /// The stream carried a tool call. There are no tools to call.
    ToolCall,
    /// The stream ended at the token ceiling, so the object is cut.
    Truncated,
    /// The provider or the transport failed.
    Provider(Error),
    /// The operator renamed the session, so a generated title must not replace it.
    Renamed,
    /// Manual regeneration was asked for before any human message existed.
    NothingToTitle,
}

impl DistillError {
    pub fn message(&self) -> String {
        match self {
            Self::Shape(why) => format!("the reply was not the object asked for: {why}"),
            Self::ToolCall => {
                "the stream carried a tool call, but this call offers no tools".into()
            }
            Self::Truncated => "the reply stopped at the token ceiling, so it is cut".into(),
            Self::Provider(e) => e.message().to_string(),
            Self::Renamed => {
                "the session was renamed by the user; the generated title was not applied".into()
            }
            Self::NothingToTitle => "there is no user message to title yet".into(),
        }
    }
}

/// One distiller per call site: the provider and model are fixed, the cancel
/// handle is shared with the turn so a Ctrl+C also stops this.
pub struct Distiller {
    provider: Option<Arc<dyn Provider>>,
    model: String,
    cancel: Cancel,
}

impl Distiller {
    pub fn new(provider: Option<Arc<dyn Provider>>, model: impl Into<String>) -> Self {
        Self {
            provider,
            model: model.into(),
            cancel: Cancel::default(),
        }
    }

    pub fn with_cancel(mut self, cancel: Cancel) -> Self {
        self.cancel = cancel;
        self
    }

    /// Ask once. Never retries: a second call for a label costs the same as the
    /// first and can disagree with it.
    pub fn ask(
        &self,
        question: &str,
        answer: &str,
        wanted: Wanted,
    ) -> std::result::Result<Distilled, DistillError> {
        if !wanted.title && !wanted.outline {
            return Ok(Distilled::default());
        }
        let provider = self.provider.as_ref().ok_or_else(|| {
            DistillError::Provider(Error::new(
                ErrorKind::Invalid,
                "h-agent: distiller has no provider",
            ))
        })?;
        if self.model.trim().is_empty() {
            return Err(DistillError::Provider(Error::new(
                ErrorKind::Invalid,
                "h-agent: distiller has no model",
            )));
        }
        let req = Request {
            model: self.model.clone(),
            messages: vec![
                Message::system(DISTILL_SYSTEM),
                Message::user(distill_request(question, answer, wanted)),
            ],
            tools: Vec::new(),
            temperature: Some(0.0),
            max_tokens: Some(DISTILL_MAX_TOKENS),
            ..Request::default()
        };
        req.validate().map_err(DistillError::Provider)?;
        let stream = provider.stream(&req).map_err(DistillError::Provider)?;
        let (text, usage, reported, stop) = drain(stream, &self.cancel);
        if stop.as_deref() == Some("length") || stop.as_deref() == Some("max_tokens") {
            return Err(DistillError::Truncated);
        }
        let mut out = match parse(&text) {
            Ok(out) => out,
            Err(why) => return Err(DistillError::Shape(why)),
        };
        out.usage = usage;
        out.usage_reported = reported;
        if !wanted.title {
            out.title = None;
        }
        if !wanted.outline {
            out.points.clear();
        }
        Ok(out)
    }
}

/// The user message: the question, the answer, and the two limits restated as
/// instructions rather than left to the schema.
fn distill_request(question: &str, answer: &str, wanted: Wanted) -> String {
    let question = clip(question.trim(), DISTILL_INPUT_CHARS);
    let answer = clip(answer.trim(), DISTILL_INPUT_CHARS);
    let mut parts = vec![
        format!("The user asked:\n{question}"),
        format!("The turn ended with:\n{answer}"),
    ];
    if !wanted.title {
        parts.push("A title already exists: answer with \"title\": \"\".".to_string());
    }
    if !wanted.outline {
        parts.push("An outline was not asked for: answer with \"points\": [].".to_string());
    }
    parts.join("\n\n")
}

fn clip(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let head: String = text.chars().take(max_chars).collect();
    format!("{head}…")
}

/// Drain one stream, ignoring reasoning, refusing a tool call.
fn drain(mut stream: Box<dyn Stream>, cancel: &Cancel) -> (String, Usage, bool, Option<String>) {
    let mut text = String::new();
    let mut usage = Usage::default();
    let mut reported = false;
    let mut stop: Option<String> = None;
    loop {
        if cancel.is_cancelled() {
            break;
        }
        match stream.recv() {
            Ok(Some(Delta {
                text: fragment,
                usage: u,
                tool_call,
                stop_reason,
                ..
            })) => {
                if tool_call.is_some() {
                    // There are no tools on this request; treat it as a shape
                    // failure by stopping here and letting `parse` refuse.
                    text.clear();
                    break;
                }
                if let Some(u) = u {
                    usage.add(u);
                    reported = true;
                }
                text.push_str(&fragment);
                if stop_reason.is_some() {
                    stop = stop_reason;
                }
            }
            Ok(None) => break,
            Err(e) => {
                if !is_cancelled(&e) {
                    // A transport failure leaves whatever text arrived; the
                    // parse below refuses it rather than inventing the rest.
                    break;
                }
                break;
            }
        }
    }
    stream.close();
    (text, usage, reported, stop)
}

/// Read the one object that was asked for. A code fence is stripped because
/// models add one even when told not to; everything else is refused by name.
fn parse(text: &str) -> std::result::Result<Distilled, String> {
    let mut body = text.trim();
    if body.starts_with("```") {
        body = body.trim_start_matches("```json").trim_start_matches("```");
        body = body.trim_end_matches("```").trim();
    }
    let value: Value = serde_json::from_str(body)
        .map_err(|e| format!("not JSON ({e}); got {:?}", clip(body, 120)))?;
    let obj = value
        .as_object()
        .ok_or_else(|| format!("not a JSON object; got {:?}", clip(body, 120)))?;
    let title = match obj.get("title") {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(Value::String(_)) | None => None,
        Some(other) => return Err(format!("\"title\" must be a string, got {}", short(other))),
    };
    let mut points = Vec::new();
    match obj.get("points") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for item in items {
                match item {
                    Value::String(s) if !s.trim().is_empty() => {
                        points.push(s.trim().to_string());
                    }
                    Value::String(_) => {}
                    other => {
                        return Err(format!(
                            "every \"points\" entry must be a string, got {}",
                            short(other)
                        ))
                    }
                }
            }
        }
        Some(other) => {
            return Err(format!(
                "\"points\" must be an array of strings, got {}",
                short(other)
            ))
        }
    }
    if points.len() > 3 {
        points.truncate(3);
    }
    Ok(Distilled {
        title,
        points,
        usage: Usage::default(),
        usage_reported: false,
    })
}

fn short(value: &Value) -> String {
    match value {
        Value::String(_) => "a string".into(),
        Value::Number(_) => "a number".into(),
        Value::Bool(_) => "a boolean".into(),
        Value::Array(_) => "an array".into(),
        Value::Object(_) => "an object".into(),
        Value::Null => "null".into(),
    }
}

/// What one distill pass wrote. Reported to the caller so a surface can say
/// what happened without re-reading the log.
#[derive(Debug, Clone, Default)]
pub struct DistillReport {
    pub titled: Option<u64>,
    pub outlined: Option<u64>,
    pub title: Option<String>,
    pub points: usize,
    /// Revision assigned to a title attempt, or 0 when no title was attempted.
    pub revision: u64,
    /// Set when a newer title revision (or a rename) won before this one wrote.
    pub superseded: bool,
}

/// The seqs a title was written from: the turn's first request and the last
/// thing the turn answered with.
///
/// Empty members are dropped rather than written as zero. A turn that was
/// cancelled before it answered has a prompt and no answer, and a title over
/// the prompt alone is still a reading of something the log holds; claiming
/// seq 0 was involved would be a reading of nothing.
fn source_seqs(messages: &[h_agent_session::Message], turn: u32) -> Vec<u64> {
    let mut from = Vec::new();
    if let Some(first) = messages
        .iter()
        .find(|m| m.turn == turn && m.kind == h_agent_session::projection::MESSAGE_USER)
    {
        from.push(first.seq);
    }
    if let Some(last) = messages
        .iter()
        .rev()
        .find(|m| m.turn == turn && m.kind == h_agent_session::projection::MESSAGE_ASSISTANT)
    {
        from.push(last.seq);
    }
    from
}

/// Seqs a refreshed title read: every human prompt in the session plus the
/// latest assistant answer. Older revisions are kept in the log, so a reader
/// can compare one title with the prompts that existed when it was written.
fn source_seqs_all(messages: &[h_agent_session::Message]) -> Vec<u64> {
    let mut from: Vec<u64> = messages
        .iter()
        .filter(|m| m.kind == h_agent_session::projection::MESSAGE_USER)
        .map(|m| m.seq)
        .collect();
    if let Some(last) = messages
        .iter()
        .rev()
        .find(|m| m.kind == h_agent_session::projection::MESSAGE_ASSISTANT)
    {
        from.push(last.seq);
    }
    from
}

/// The prompt a refresh reads: every human prompt up to the budget, oldest
/// first, keeping the newest prompts when the session is long.
fn title_question(
    messages: &[h_agent_session::Message],
    current: &str,
    refresh: TitleRefresh,
) -> String {
    if refresh == TitleRefresh::Once {
        return current.to_string();
    }
    const PER_PROMPT_CHARS: usize = 500;
    let reserve = current.chars().take(PER_PROMPT_CHARS).count() + 8;
    let mut budget = DISTILL_INPUT_CHARS.saturating_sub(reserve + 48);
    let mut lines: Vec<String> = Vec::new();
    for message in messages
        .iter()
        .rev()
        .filter(|m| m.kind == h_agent_session::projection::MESSAGE_USER)
    {
        let text: String = message.text.trim().chars().take(PER_PROMPT_CHARS).collect();
        if text.is_empty() {
            continue;
        }
        let cost = text.chars().count() + 2;
        if cost > budget {
            break;
        }
        budget -= cost;
        if !lines.contains(&text) {
            lines.push(text);
        }
    }
    let current_clipped: String = current.trim().chars().take(PER_PROMPT_CHARS).collect();
    if !current_clipped.is_empty() && !lines.iter().any(|l| l == &current_clipped) {
        lines.insert(0, current_clipped);
    }
    lines.reverse();
    let mut question = String::from("User prompts in this session, oldest first:\n");
    for line in lines {
        question.push_str("- ");
        question.push_str(&line);
        question.push('\n');
    }
    question
}

/// `session/titled`'s payload: what was said, by whom, what it read, and which
/// generation of the title it is.
fn titled_payload(title: &str, meta: &Map<String, Value>, from: &[u64], revision: u64) -> Value {
    let mut payload = meta.clone();
    payload.insert("title".into(), Value::String(title.to_string()));
    if !from.is_empty() {
        payload.insert("from".into(), json!(from));
    }
    if revision > 0 {
        payload.insert("revision".into(), json!(revision));
    }
    Value::Object(payload)
}

impl Agent {
    /// Ask the model about the turn that just ended, and append what it said.
    ///
    /// The question and the answer are passed in because the caller already has
    /// them: the loop would otherwise have to re-project the log to recover the
    /// sentence it just streamed. A failure writes nothing and returns the
    /// refusal; it never fails a turn that already succeeded.
    pub fn distill(
        &self,
        turn: u32,
        question: &str,
        answer: &str,
        wanted: Wanted,
    ) -> std::result::Result<DistillReport, DistillError> {
        self.distill_with_title_refresh(turn, question, answer, wanted, TitleRefresh::Once)
    }

    /// Ask the model to title the session again, from all prompts in the log.
    ///
    /// Explicit user action: works when a model title already exists, but never
    /// overrides an operator rename.
    pub fn regenerate_title(
        &self,
        turn_hint: Option<u32>,
    ) -> std::result::Result<DistillReport, DistillError> {
        let snapshot = self.snapshot().map_err(DistillError::Provider)?;
        if !snapshot.renamed_to.trim().is_empty() {
            return Err(DistillError::Renamed);
        }
        let user = snapshot
            .messages
            .iter()
            .rev()
            .find(|m| {
                m.kind == h_agent_session::projection::MESSAGE_USER && !m.text.trim().is_empty()
            })
            .ok_or(DistillError::NothingToTitle)?;
        let answer = snapshot
            .messages
            .iter()
            .rev()
            .find(|m| m.kind == h_agent_session::projection::MESSAGE_ASSISTANT)
            .map(|m| m.text.clone())
            .unwrap_or_default();
        let turn = turn_hint
            .unwrap_or(user.turn)
            .max(snapshot.messages.iter().map(|m| m.turn).max().unwrap_or(0));
        self.distill_with_title_refresh(
            turn,
            &user.text,
            &answer,
            Wanted {
                title: true,
                outline: false,
            },
            TitleRefresh::EveryTurn,
        )
    }

    /// Like [`Agent::distill`], with an explicit title-refresh policy. The
    /// outline still belongs to the turn that just ended.
    pub fn distill_with_title_refresh(
        &self,
        turn: u32,
        question: &str,
        answer: &str,
        wanted: Wanted,
        refresh: TitleRefresh,
    ) -> std::result::Result<DistillReport, DistillError> {
        let mut report = DistillReport::default();
        if turn == 0 || (!wanted.title && !wanted.outline) {
            return Ok(report);
        }
        // A rename is an operator's decision. Asking for a title over it would
        // spend tokens to produce a row that the fold then ignores.
        let snapshot = self.snapshot().map_err(DistillError::Provider)?;
        let can_title = wanted.title && snapshot.renamed_to.trim().is_empty();
        let need_title = match refresh {
            TitleRefresh::Once => can_title && snapshot.titled.trim().is_empty(),
            TitleRefresh::EveryTurn => can_title,
        };
        let wanted = Wanted {
            title: need_title,
            outline: wanted.outline,
        };
        if !wanted.title && !wanted.outline {
            return Ok(report);
        }

        // Claim a revision before the request goes out. Two concurrent passes
        // get different numbers, and the higher one is the only one allowed to
        // land after both return.
        let revision = if need_title {
            let base = snapshot.titled_revision;
            let mut current = self.title_request.load(std::sync::atomic::Ordering::SeqCst);
            loop {
                let next = current.max(base) + 1;
                match self.title_request.compare_exchange_weak(
                    current,
                    next,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                ) {
                    Ok(_) => break next,
                    Err(actual) => current = actual,
                }
            }
        } else {
            0
        };
        report.revision = revision;

        let distiller =
            Distiller::new(Some(Arc::clone(&self.opt.provider)), self.opt.model.clone())
                .with_cancel(self.opt.cancel.clone());
        // The request is a fact and it is written before it is sent, exactly
        // like every other request this log holds. Without it a session that
        // spent tokens on a label would show the label and no reason for it,
        // and `purpose` is what tells a reader this row is not the user's turn.
        let mut asked = Map::new();
        asked.insert("model".into(), Value::String(self.opt.model.clone()));
        asked.insert("messages".into(), json!(2));
        asked.insert("tools".into(), json!(Vec::<String>::new()));
        asked.insert("maxTokens".into(), json!(DISTILL_MAX_TOKENS));
        asked.insert("purpose".into(), json!(PURPOSE));
        self.emit(
            turn,
            0,
            (h_agent_core::EventType::LLM_CALL, Value::Object(asked)),
        )
        .map_err(DistillError::Provider)?;

        let title_source = title_question(&snapshot.messages, question, refresh);
        let distilled = distiller.ask(&title_source, answer, wanted)?;

        // Which rows the title is a reading of. A title is a sentence about a
        // conversation, and the conversation is the prompt plus what the turn
        // answered; recording the seqs is what lets a later reader check the
        // guess against its input instead of trusting it.
        let from = match refresh {
            TitleRefresh::Once => source_seqs(&snapshot.messages, turn),
            TitleRefresh::EveryTurn => source_seqs_all(&snapshot.messages),
        };

        let mut meta = Map::new();
        if !self.opt.model.is_empty() {
            meta.insert("model".into(), Value::String(self.opt.model.clone()));
        }
        if distilled.usage_reported {
            meta.insert(
                "usage".into(),
                crate::payload::usage_payload(&distilled.usage),
            );
        }
        if let Some(title) = &distilled.title {
            // Serialise the final "still mine to write?" check with the append.
            let _guard = self
                .title_write
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let current = self.snapshot().map_err(DistillError::Provider)?;
            if !current.renamed_to.trim().is_empty() || revision <= current.titled_revision {
                report.superseded = true;
            } else {
                let payload = titled_payload(title, &meta, &from, revision);
                let seq = self
                    .emit(turn, 0, (h_agent_core::EventType::SESSION_TITLED, payload))
                    .map_err(DistillError::Provider)?;
                report.titled = Some(seq);
                report.title = Some(title.clone());
            }
        }
        if !distilled.points.is_empty() {
            let mut payload = meta;
            payload.insert("turn".into(), json!(turn));
            payload.insert("points".into(), json!(distilled.points));
            let seq = self
                .emit(
                    turn,
                    0,
                    (
                        h_agent_core::EventType::TURN_OUTLINE,
                        Value::Object(payload),
                    ),
                )
                .map_err(DistillError::Provider)?;
            report.outlined = Some(seq);
            report.points = distilled.points.len();
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fenced_object_is_read_and_extra_members_are_ignored() {
        let got = parse("```json\n{\"title\": \"fix the gate\", \"points\": [\"ran check.ps1\"], \"x\": 1}\n```")
            .expect("parsed");
        assert_eq!(got.title.as_deref(), Some("fix the gate"));
        assert_eq!(got.points, vec!["ran check.ps1".to_string()]);
    }

    #[test]
    fn prose_is_refused_by_shape_not_scraped() {
        let why = parse("The title is: fix the gate").unwrap_err();
        assert!(why.contains("not JSON"), "{why}");
    }

    #[test]
    fn a_title_that_is_not_a_string_is_named() {
        let why = parse("{\"title\": 7}").unwrap_err();
        assert!(why.contains("\"title\" must be a string"), "{why}");
    }

    #[test]
    fn points_are_capped_at_three() {
        let got = parse("{\"points\": [\"a\", \"b\", \"c\", \"d\"]}").expect("parsed");
        assert_eq!(got.points.len(), 3);
        assert!(got.title.is_none(), "an absent title is not an empty one");
    }

    #[test]
    fn the_request_says_when_a_part_was_not_asked_for() {
        let only_outline = distill_request(
            "q",
            "a",
            Wanted {
                title: false,
                outline: true,
            },
        );
        assert!(only_outline.contains("\"title\": \"\""));
        let only_title = distill_request(
            "q",
            "a",
            Wanted {
                title: true,
                outline: false,
            },
        );
        assert!(only_title.contains("\"points\": []"));
    }

    fn message(value: Value) -> h_agent_session::Message {
        serde_json::from_value(value).expect("message")
    }

    #[test]
    fn the_title_names_the_seqs_it_read() {
        let messages = vec![
            message(json!({"kind": "user", "turn": 2, "seq": 3, "ts": 0})),
            message(json!({"kind": "assistant", "turn": 2, "seq": 4, "ts": 0})),
            message(json!({"kind": "user", "turn": 2, "seq": 5, "ts": 0})),
            message(json!({"kind": "assistant", "turn": 2, "seq": 6, "ts": 0})),
        ];
        // The first request and the last answer, not the first of each.
        assert_eq!(source_seqs(&messages, 2), vec![3, 6]);
        assert_eq!(source_seqs(&messages, 9), Vec::<u64>::new());

        // A turn that never answered is a reading of its prompt alone.
        let prompt_only = vec![message(
            json!({"kind": "user", "turn": 3, "seq": 7, "ts": 0}),
        )];
        assert_eq!(source_seqs(&prompt_only, 3), vec![7]);
    }

    #[test]
    fn a_title_without_sources_does_not_claim_seq_zero() {
        let payload = titled_payload("gate is green", &Map::new(), &[], 0);
        assert_eq!(payload["title"], json!("gate is green"));
        assert!(payload.get("from").is_none(), "{payload}");
        assert!(payload.get("revision").is_none(), "{payload}");

        let mut meta = Map::new();
        meta.insert("model".into(), json!("m"));
        let payload = titled_payload("gate is green", &meta, &[2, 9], 4);
        assert_eq!(payload["from"], json!([2, 9]));
        assert_eq!(payload["model"], json!("m"));
        assert_eq!(payload["revision"], json!(4));
    }

    #[test]
    fn a_refresh_reads_all_human_prompts_oldest_first() {
        let messages = vec![
            message(json!({"kind": "user", "turn": 1, "seq": 1, "ts": 0, "text": "first ask"})),
            message(json!({"kind": "assistant", "turn": 1, "seq": 2, "ts": 0, "text": "ok"})),
            message(json!({"kind": "user", "turn": 2, "seq": 3, "ts": 0, "text": "second ask"})),
        ];
        let question = title_question(&messages, "second ask", TitleRefresh::EveryTurn);
        let first = question.find("first ask").expect("first prompt");
        let second = question.find("second ask").expect("second prompt");
        assert!(first < second, "{question}");
        assert_eq!(
            title_question(&messages, "only this", TitleRefresh::Once),
            "only this"
        );
        assert_eq!(source_seqs_all(&messages), vec![1, 3, 2]);
    }
}
