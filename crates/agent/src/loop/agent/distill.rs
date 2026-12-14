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

use agent_evolution_core::{Error, ErrorKind};
use agent_evolution_llm::{Delta, Message, Provider, Request, Stream, Usage};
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
                "agent: distiller has no provider",
            ))
        })?;
        if self.model.trim().is_empty() {
            return Err(DistillError::Provider(Error::new(
                ErrorKind::Invalid,
                "agent: distiller has no model",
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
        let mut report = DistillReport::default();
        if turn == 0 || (!wanted.title && !wanted.outline) {
            return Ok(report);
        }
        // A rename is an operator's decision. Asking for a title over it would
        // spend tokens to produce a row that the fold then ignores.
        let snapshot = self.snapshot().map_err(DistillError::Provider)?;
        let need_title = wanted.title
            && snapshot.titled.trim().is_empty()
            && snapshot.renamed_to.trim().is_empty();
        let wanted = Wanted {
            title: need_title,
            outline: wanted.outline,
        };
        if !wanted.title && !wanted.outline {
            return Ok(report);
        }

        let distiller =
            Distiller::new(Some(Arc::clone(&self.opt.provider)), self.opt.model.clone())
                .with_cancel(self.opt.cancel.clone());
        let distilled = distiller.ask(question, answer, wanted)?;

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
            let mut payload = meta.clone();
            payload.insert("title".into(), Value::String(title.clone()));
            let seq = self
                .emit(
                    turn,
                    0,
                    (
                        agent_evolution_core::EventType::SESSION_TITLED,
                        Value::Object(payload),
                    ),
                )
                .map_err(DistillError::Provider)?;
            report.titled = Some(seq);
            report.title = Some(title.clone());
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
                        agent_evolution_core::EventType::TURN_OUTLINE,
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
}
