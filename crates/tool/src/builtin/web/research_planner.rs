//! Model-backed follow-up question planning for `research`.
//!
//! The `research` tool's built-in round-2 planner is a deterministic term
//! heuristic: it scans first-round excerpts for frequent new terms. When the
//! host wires a provider, [`LlmResearchPlanner`] instead asks the model for up
//! to two new search queries based on the original question, the queries
//! already searched, and short excerpts of the first-round pages. The model is
//! given no tools and must answer with strict JSON; malformed replies and
//! provider errors are reported as `Err` so `research` can fall back to the
//! heuristic instead of failing the whole call.
//!
//! Untrusted page text can influence the model's suggestions. Suggestions are
//! therefore treated as plain search-query strings only: whitespace is
//! collapsed, control characters are dropped, length and count are bounded,
//! and queries that repeat the existing plan are discarded.

use std::sync::Arc;

use h_agent_llm::{Message, Provider, Request};
use serde_json::{json, Value};

/// Maximum follow-up queries the planner may return and `research` may run.
pub const MAX_FOLLOW_UPS: usize = 2;
/// Maximum characters kept from a suggested query.
const MAX_QUERY_CHARS: usize = 200;
/// Maximum characters sent from each first-round excerpt.
const MAX_EXCERPT_CHARS: usize = 600;
/// Maximum number of first-round excerpts sent to the model.
const MAX_PLANNER_EXCERPTS: usize = 4;
/// Maximum characters of the original question sent to the model.
const MAX_QUESTION_CHARS: usize = 800;
/// Maximum characters accepted from the model's whole reply.
const MAX_REPLY_CHARS: usize = 16_384;
/// Output token budget for the planning call.
const PLANNER_MAX_TOKENS: i64 = 512;

const SYSTEM_PROMPT: &str = "You plan the second search round for a bounded web research tool. \
You receive the original question, the queries already searched, and excerpts from first-round \
pages. Propose 0-2 new search queries that fill clear gaps or resolve ambiguity in those excerpts. \
Use the same language as the question. Do not repeat an already searched query. Return only search \
queries, never URLs, explanations or markdown. Reply with strict JSON only, exactly one object: \
{\"queries\":[\"query one\",\"query two\"]}.";

/// One successful first-round page shown to the planner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResearchPlanSource {
    pub title: String,
    pub url: String,
    pub excerpt: String,
}

/// Input for one follow-up planning call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResearchPlanContext {
    pub question: String,
    pub planned_queries: Vec<String>,
    pub sources: Vec<ResearchPlanSource>,
}

/// Something that can propose second-round search queries from first-round
/// pages. `Err` means "planner unavailable or unusable", not "no follow-ups":
/// `research` falls back to its built-in term heuristic on `Err`.
pub trait ResearchPlanner: Send + Sync {
    fn follow_up_queries(
        &self,
        context: &ResearchPlanContext,
    ) -> std::result::Result<Vec<String>, String>;
}

/// A [`ResearchPlanner`] backed by the session's model provider.
pub struct LlmResearchPlanner {
    provider: Arc<dyn Provider>,
    model: String,
}

impl LlmResearchPlanner {
    pub fn new(provider: Arc<dyn Provider>, model: impl Into<String>) -> Self {
        Self {
            provider,
            model: model.into(),
        }
    }

    fn request(&self, context: &ResearchPlanContext) -> Request {
        let sources: Vec<Value> = context
            .sources
            .iter()
            .take(MAX_PLANNER_EXCERPTS)
            .map(|source| {
                json!({
                    "title": clip_chars(&source.title, 160),
                    "url": clip_chars(&source.url, 300),
                    "excerpt": clip_chars(&source.excerpt, MAX_EXCERPT_CHARS),
                })
            })
            .collect();
        let user = serde_json::to_string_pretty(&json!({
            "question": clip_chars(&context.question, MAX_QUESTION_CHARS),
            "alreadySearched": context.planned_queries,
            "firstRound": sources,
        }))
        .unwrap_or_else(|_| "{}".to_string());
        Request {
            model: self.model.clone(),
            messages: vec![Message::system(SYSTEM_PROMPT), Message::user(user)],
            tools: Vec::new(),
            temperature: Some(0.2),
            top_p: None,
            reasoning_effort: None,
            max_tokens: Some(PLANNER_MAX_TOKENS),
            stop: Vec::new(),
        }
    }
}

impl ResearchPlanner for LlmResearchPlanner {
    fn follow_up_queries(
        &self,
        context: &ResearchPlanContext,
    ) -> std::result::Result<Vec<String>, String> {
        if self.model.trim().is_empty() {
            return Err("research planner has no model".into());
        }
        if context.sources.is_empty() {
            return Err("research planner has no first-round excerpts".into());
        }
        let request = self.request(context);
        let mut stream = self
            .provider
            .stream(&request)
            .map_err(|error| error.to_string())?;
        let mut text = String::new();
        let mut failure: Option<String> = None;
        loop {
            match stream.recv() {
                Ok(Some(delta)) => {
                    if delta.tool_call.is_some() {
                        failure = Some("research planner called a tool; none were offered".into());
                        break;
                    }
                    text.push_str(&delta.text);
                    if text.chars().count() > MAX_REPLY_CHARS {
                        failure =
                            Some("research planner reply exceeded the character budget".into());
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    failure = Some(error.to_string());
                    break;
                }
            }
        }
        stream.close();
        if let Some(error) = failure {
            return Err(error);
        }
        parse_follow_ups(&text, &context.planned_queries)
    }
}

fn clip_chars(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Normalize one suggested query into a safe single-line search string.
fn normalize_query(raw: &str) -> Option<String> {
    let mut text = raw
        .chars()
        .filter(|ch| !ch.is_control() || ch.is_whitespace())
        .collect::<String>();
    text = one_line(&text);
    text = strip_surrounding_quotes(text.trim()).to_string();
    // Models often add a list marker even when asked for JSON strings.
    loop {
        let previous = text.clone();
        let trimmed = text.trim_start();
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            text = rest.trim_start().to_string();
        } else if let Some((head, rest)) = trimmed.split_once(' ') {
            let numeric_marker = (head.ends_with('.') || head.ends_with(')'))
                && head[..head.len().saturating_sub(1)]
                    .chars()
                    .all(|ch| ch.is_ascii_digit());
            if numeric_marker {
                text = rest.trim_start().to_string();
            }
        }
        if text == previous {
            break;
        }
    }
    let cleaned = text.trim();
    if cleaned.is_empty() || cleaned.chars().count() > MAX_QUERY_CHARS {
        return None;
    }
    if !cleaned.chars().any(|ch| ch.is_alphabetic()) {
        return None;
    }
    Some(cleaned.to_string())
}

fn strip_surrounding_quotes(text: &str) -> &str {
    for quote in ['"', '\'', '`'] {
        if text.len() >= 2 && text.starts_with(quote) && text.ends_with(quote) {
            return &text[quote.len_utf8()..text.len() - quote.len_utf8()];
        }
    }
    text
}

fn query_key(query: &str) -> String {
    one_line(query).to_lowercase()
}

fn json_candidates(text: &str) -> Vec<&str> {
    let mut candidates = Vec::new();
    let trimmed = text.trim().trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return candidates;
    }
    candidates.push(trimmed);
    if let Some(rest) = trimmed.strip_prefix("```") {
        let body = rest.split_once('\n').map(|(_, body)| body).unwrap_or(rest);
        let body = body.trim_end();
        let body = body.strip_suffix("```").unwrap_or(body).trim();
        candidates.push(body);
    }
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if start < end {
            candidates.push(&trimmed[start..=end]);
        }
    }
    if let (Some(start), Some(end)) = (trimmed.find('['), trimmed.rfind(']')) {
        if start < end {
            candidates.push(&trimmed[start..=end]);
        }
    }
    candidates
}

/// Parse and sanitize model output. Accepts strict JSON `{"queries": [...]}`,
/// a bare JSON array of strings, and either wrapped in a single code fence or
/// surrounded by short prose. Repeats `planned_queries` are dropped.
pub fn parse_follow_ups(
    text: &str,
    planned_queries: &[String],
) -> std::result::Result<Vec<String>, String> {
    let mut parsed = None;
    for candidate in json_candidates(text) {
        if let Ok(value) = serde_json::from_str::<Value>(candidate) {
            parsed = Some(value);
            break;
        }
    }
    let Some(value) = parsed else {
        return Err(format!(
            "research planner returned unreadable JSON: {}",
            clip_chars(&one_line(text), 160)
        ));
    };
    let items: Vec<&Value> = match &value {
        Value::Object(map) => match map.get("queries") {
            Some(Value::Array(items)) => items.iter().collect(),
            _ => return Err("research planner JSON has no queries array".into()),
        },
        Value::Array(items) => items.iter().collect(),
        _ => return Err("research planner JSON must be an object or array".into()),
    };
    let mut raw_queries = Vec::new();
    for item in items {
        let Some(raw) = item.as_str() else {
            return Err("research planner queries must be strings".into());
        };
        raw_queries.push(raw.to_string());
    }
    Ok(sanitize_queries(&raw_queries, planned_queries))
}

/// Normalize, bound and de-duplicate suggested queries. Also used by
/// `research` so a custom [`ResearchPlanner`] cannot bypass the limits.
pub(crate) fn sanitize_queries(queries: &[String], planned_queries: &[String]) -> Vec<String> {
    let mut seen: Vec<String> = planned_queries.iter().map(|q| query_key(q)).collect();
    let mut out = Vec::new();
    for raw in queries {
        let Some(query) = normalize_query(raw) else {
            continue;
        };
        let key = query_key(&query);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(query);
        if out.len() >= MAX_FOLLOW_UPS {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct FakeStream {
        deltas: VecDeque<h_agent_llm::Delta>,
        fail: bool,
    }

    impl h_agent_llm::Stream for FakeStream {
        fn recv(&mut self) -> h_agent_core::Result<Option<h_agent_llm::Delta>> {
            if self.fail {
                return Err(h_agent_core::Error::new(
                    h_agent_core::ErrorKind::Io,
                    "stream failed",
                ));
            }
            Ok(self.deltas.pop_front())
        }

        fn close(&mut self) {}
    }

    struct FakeProvider {
        reply: String,
        fail: bool,
        captured: std::sync::Mutex<Option<Request>>,
    }

    impl Provider for FakeProvider {
        fn stream(&self, req: &Request) -> h_agent_core::Result<Box<dyn h_agent_llm::Stream>> {
            *self.captured.lock().unwrap() = Some(req.clone());
            Ok(Box::new(FakeStream {
                deltas: if self.fail {
                    VecDeque::new()
                } else {
                    VecDeque::from([h_agent_llm::Delta {
                        text: self.reply.clone(),
                        ..Default::default()
                    }])
                },
                fail: self.fail,
            }))
        }
    }

    fn context() -> ResearchPlanContext {
        ResearchPlanContext {
            question: "rust async".into(),
            planned_queries: vec!["rust async".into()],
            sources: vec![ResearchPlanSource {
                title: "Tokio Guide".into(),
                url: "https://example.com/tokio".into(),
                excerpt: "Tokio runtime scheduling details".into(),
            }],
        }
    }

    #[test]
    fn parse_accepts_strict_fenced_and_prose_wrapped_json_and_sanitizes() {
        let planned = vec!["rust async".into()];
        let strict = parse_follow_ups(
            r#"{"queries":["rust async tokio"," - tokio runtime tuning ","rust async tokio"]}"#,
            &planned,
        )
        .expect("strict");
        assert_eq!(strict, vec!["rust async tokio", "tokio runtime tuning"]);

        let fenced = parse_follow_ups(
            "```json\n{\"queries\":[\"one\",\"two\",\"three\"]}\n```",
            &planned,
        )
        .expect("fenced");
        assert_eq!(fenced, vec!["one", "two"]);

        let array = parse_follow_ups(
            "Here are the queries:\n[\"rust async\", \"new\\nquery\", \"123\"]",
            &planned,
        )
        .expect("array");
        assert_eq!(array, vec!["new query"]);
    }

    #[test]
    fn parse_rejects_unreadable_or_misshapen_json() {
        assert!(parse_follow_ups("no json here", &[]).is_err());
        assert!(parse_follow_ups(r#"{"other":["x"]}"#, &[]).is_err());
        assert!(parse_follow_ups(r#"{"queries":"x"}"#, &[]).is_err());
        assert!(parse_follow_ups(r#"{"queries":[1]}"#, &[]).is_err());
        assert!(parse_follow_ups("", &[]).is_err());
        // An empty list is a valid "no follow-ups" answer.
        assert_eq!(
            parse_follow_ups(r#"{"queries":[]}"#, &[]).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn llm_planner_sends_bounded_question_and_excerpts_without_tools() {
        let provider = Arc::new(FakeProvider {
            reply: r#"{"queries":["tokio runtime tuning"]}"#.into(),
            fail: false,
            captured: std::sync::Mutex::new(None),
        });
        let planner = LlmResearchPlanner::new(provider.clone(), "test-model");
        let mut ctx = context();
        ctx.sources[0].excerpt = "x".repeat(MAX_EXCERPT_CHARS + 100);
        let queries = planner.follow_up_queries(&ctx).expect("plan");
        assert_eq!(queries, vec!["tokio runtime tuning"]);
        let request = provider.captured.lock().unwrap().clone().expect("request");
        assert_eq!(request.model, "test-model");
        assert!(request.tools.is_empty());
        assert_eq!(request.messages.len(), 2);
        assert!(request.messages[1].content.contains("rust async"));
        assert!(request.messages[1]
            .content
            .contains("https://example.com/tokio"));
        assert!(!request.messages[1]
            .content
            .contains(&"x".repeat(MAX_EXCERPT_CHARS + 1)));
    }

    #[test]
    fn llm_planner_maps_provider_failures_and_empty_context_to_err() {
        let failing = Arc::new(FakeProvider {
            reply: String::new(),
            fail: true,
            captured: std::sync::Mutex::new(None),
        });
        let planner = LlmResearchPlanner::new(failing, "test-model");
        assert!(planner.follow_up_queries(&context()).is_err());

        let ok = Arc::new(FakeProvider {
            reply: r#"{"queries":["x"]}"#.into(),
            fail: false,
            captured: std::sync::Mutex::new(None),
        });
        let planner = LlmResearchPlanner::new(ok, "test-model");
        let mut empty = context();
        empty.sources.clear();
        assert!(planner.follow_up_queries(&empty).is_err());
        let planner = LlmResearchPlanner::new(
            Arc::new(FakeProvider {
                reply: "{}".into(),
                fail: false,
                captured: std::sync::Mutex::new(None),
            }),
            "",
        );
        assert!(planner.follow_up_queries(&context()).is_err());
    }
}
