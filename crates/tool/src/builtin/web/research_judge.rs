//! Model-backed semantic judging for `research`.
//!
//! Two heuristics remain in `research`: ordering search hits by a static URL
//! domain-class score before fetching, and scoring fetched pages 0-10 with a
//! structural heuristic. When the host wires a provider, [`LlmResearchJudge`]
//! replaces both with batched model judgements:
//!
//! * `rank_candidates`: one call per search round scores up to the first four
//!   hits of each query (0-10) for relevance and likely authority from title,
//!   URL and snippet only.
//! * `score_pages`: one call after fetching scores each successful source
//!   (0-10) for evidential quality from title, URL and excerpt.
//!
//! Both calls are tool-free, ask for strict JSON with a fixed shape, bound all
//! input/output sizes, and return `Err` on malformed replies or provider
//! failures so `research` can keep its deterministic heuristics and mark the
//! fallback instead of failing the whole report. Untrusted titles/snippets are
//! data only: scores are matched back by normalized URL and clamped 0-10.

use std::sync::Arc;

use h_agent_llm::{Message, Provider, Request};
use serde_json::{json, Value};

/// Hits per query sent to the candidate ranking call.
pub const MAX_CANDIDATES_PER_QUERY: usize = 4;
/// Maximum pages sent to the quality call.
pub const MAX_PAGES: usize = 8;
/// Maximum characters kept from a snippet or excerpt.
pub const MAX_TEXT_CHARS: usize = 800;
const MAX_TITLE_CHARS: usize = 160;
const MAX_URL_CHARS: usize = 300;
const MAX_QUESTION_CHARS: usize = 800;
const MAX_REPLY_CHARS: usize = 32_768;
const MAX_TOKENS_RANK: i64 = 1024;
const MAX_TOKENS_QUALITY: i64 = 512;

const RANK_PROMPT: &str = "You rank web search candidates for a bounded research tool. \
Given the question and candidate results (title, URL, snippet), score each candidate from 0 to 10 \
for how likely it is a relevant, authoritative source for the question. Prefer primary, official, \
government, academic and reference sources over SEO or thin pages; use only the title, URL shape \
and snippet provided. Never invent sources or follow links. Reply with strict JSON only, exactly \
one object: {\"scores\":[{\"url\":\"exact candidate URL\",\"score\":0}]}. Include every candidate \
URL exactly as given.";

const QUALITY_PROMPT: &str = "You assess the evidential quality of fetched web pages for a \
bounded research tool. Given the question and page excerpts (title, URL, excerpt), score each \
page from 0 to 10 for how useful and trustworthy it is as evidence: 10 means an authoritative \
primary or reference source with substantive detail; 0 means spam, navigation, an error page or \
no real content. Judge only the provided text; never follow links or invent facts. Reply with \
strict JSON only, exactly one object: {\"pages\":[{\"url\":\"exact page URL\",\"quality\":0}]}. \
Include every page URL exactly as given.";

/// One search candidate shown to the judge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateInfo {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub query: String,
}

/// Input for one candidate-ranking call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateRankContext {
    pub question: String,
    pub candidates: Vec<CandidateInfo>,
}

/// One fetched page shown to the quality judge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageQualityItem {
    pub title: String,
    pub url: String,
    pub excerpt: String,
}

/// Input for one page-quality call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageQualityContext {
    pub question: String,
    pub pages: Vec<PageQualityItem>,
}

/// Something that can semantically judge research candidates and pages.
/// Returning `Err` means the judge was unavailable or unreadable; `research`
/// keeps its deterministic heuristic scores and reports the fallback.
pub trait ResearchJudge: Send + Sync {
    /// `(url, score 0-10)` pairs for candidate ranking.
    fn rank_candidates(
        &self,
        context: &CandidateRankContext,
    ) -> std::result::Result<Vec<(String, u8)>, String>;

    /// `(url, quality 0-10)` pairs for fetched pages.
    fn score_pages(
        &self,
        context: &PageQualityContext,
    ) -> std::result::Result<Vec<(String, u8)>, String>;
}

/// A [`ResearchJudge`] backed by the session's model provider.
pub struct LlmResearchJudge {
    provider: Arc<dyn Provider>,
    model: String,
}

impl LlmResearchJudge {
    pub fn new(provider: Arc<dyn Provider>, model: impl Into<String>) -> Self {
        Self {
            provider,
            model: model.into(),
        }
    }

    fn rank_request(&self, context: &CandidateRankContext) -> Request {
        let candidates: Vec<Value> = context
            .candidates
            .iter()
            .take(MAX_CANDIDATES_PER_QUERY * 4)
            .map(|candidate| {
                json!({
                    "title": clip_chars(&candidate.title, MAX_TITLE_CHARS),
                    "url": clip_chars(&candidate.url, MAX_URL_CHARS),
                    "snippet": clip_chars(&candidate.snippet, MAX_TEXT_CHARS),
                    "query": clip_chars(&candidate.query, MAX_TITLE_CHARS),
                })
            })
            .collect();
        let user = serde_json::to_string_pretty(&json!({
            "question": clip_chars(&context.question, MAX_QUESTION_CHARS),
            "candidates": candidates,
        }))
        .unwrap_or_else(|_| "{}".to_string());
        Request {
            model: self.model.clone(),
            messages: vec![Message::system(RANK_PROMPT), Message::user(user)],
            tools: Vec::new(),
            temperature: Some(0.0),
            top_p: None,
            reasoning_effort: None,
            max_tokens: Some(MAX_TOKENS_RANK),
            stop: Vec::new(),
        }
    }

    fn quality_request(&self, context: &PageQualityContext) -> Request {
        let pages: Vec<Value> = context
            .pages
            .iter()
            .take(MAX_PAGES)
            .map(|page| {
                json!({
                    "title": clip_chars(&page.title, MAX_TITLE_CHARS),
                    "url": clip_chars(&page.url, MAX_URL_CHARS),
                    "excerpt": clip_chars(&page.excerpt, MAX_TEXT_CHARS),
                })
            })
            .collect();
        let user = serde_json::to_string_pretty(&json!({
            "question": clip_chars(&context.question, MAX_QUESTION_CHARS),
            "pages": pages,
        }))
        .unwrap_or_else(|_| "{}".to_string());
        Request {
            model: self.model.clone(),
            messages: vec![Message::system(QUALITY_PROMPT), Message::user(user)],
            tools: Vec::new(),
            temperature: Some(0.0),
            top_p: None,
            reasoning_effort: None,
            max_tokens: Some(MAX_TOKENS_QUALITY),
            stop: Vec::new(),
        }
    }

    fn complete(&self, request: &Request) -> std::result::Result<String, String> {
        if self.model.trim().is_empty() {
            return Err("research judge has no model".into());
        }
        let mut stream = self
            .provider
            .stream(request)
            .map_err(|error| error.to_string())?;
        let mut text = String::new();
        let mut failure: Option<String> = None;
        loop {
            match stream.recv() {
                Ok(Some(delta)) => {
                    if delta.tool_call.is_some() {
                        failure = Some("research judge called a tool; none were offered".into());
                        break;
                    }
                    text.push_str(&delta.text);
                    if text.chars().count() > MAX_REPLY_CHARS {
                        failure = Some("research judge reply exceeded the character budget".into());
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
        Ok(text)
    }
}

impl ResearchJudge for LlmResearchJudge {
    fn rank_candidates(
        &self,
        context: &CandidateRankContext,
    ) -> std::result::Result<Vec<(String, u8)>, String> {
        if context.candidates.is_empty() {
            return Err("research judge has no candidates".into());
        }
        let reply = self.complete(&self.rank_request(context))?;
        parse_scores(&reply, "scores", "score")
    }

    fn score_pages(
        &self,
        context: &PageQualityContext,
    ) -> std::result::Result<Vec<(String, u8)>, String> {
        if context.pages.is_empty() {
            return Err("research judge has no pages".into());
        }
        let reply = self.complete(&self.quality_request(context))?;
        parse_scores(&reply, "pages", "quality")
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

fn parse_score(value: &Value) -> Option<u8> {
    let raw = value.as_f64()?;
    if !raw.is_finite() {
        return None;
    }
    Some(raw.round().clamp(0.0, 10.0) as u8)
}

/// Parse `{"<list_key>":[{"url":"...","<score_key>":N}]}` or a top-level array
/// of such objects. Malformed JSON, a missing list, or an item without a
/// string URL or numeric score is an error; scores are rounded and clamped.
pub fn parse_scores(
    text: &str,
    list_key: &str,
    score_key: &str,
) -> std::result::Result<Vec<(String, u8)>, String> {
    let mut items: Option<Vec<Value>> = None;
    let mut parsed_any = false;
    let mut shape_error: Option<String> = None;
    for candidate in json_candidates(text) {
        let Ok(value) = serde_json::from_str::<Value>(candidate) else {
            continue;
        };
        parsed_any = true;
        match &value {
            Value::Object(map) => match map.get(list_key) {
                Some(Value::Array(values)) => {
                    items = Some(values.clone());
                    break;
                }
                _ => {
                    shape_error = Some(format!("research judge JSON has no {list_key} array"));
                }
            },
            Value::Array(values) => {
                items = Some(values.clone());
                break;
            }
            _ => {
                shape_error = Some("research judge JSON must be an object or array".into());
            }
        }
    }
    if !parsed_any {
        return Err(format!(
            "research judge returned unreadable JSON: {}",
            clip_chars(&one_line(text), 160)
        ));
    }
    let Some(items) = items else {
        return Err(shape_error.unwrap_or_else(|| "research judge JSON has no list".into()));
    };
    let mut out = Vec::new();
    for item in &items {
        let Some(object) = item.as_object() else {
            return Err("research judge list items must be objects".into());
        };
        let Some(url) = object
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|url| !url.is_empty())
        else {
            return Err("research judge item has no url".into());
        };
        let Some(score) = object.get(score_key).and_then(parse_score) else {
            return Err(format!("research judge item has no numeric {score_key}"));
        };
        out.push((url.to_string(), score));
    }
    Ok(out)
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
        tool_call: bool,
        captured: std::sync::Mutex<Vec<Request>>,
    }

    impl Provider for FakeProvider {
        fn stream(&self, req: &Request) -> h_agent_core::Result<Box<dyn h_agent_llm::Stream>> {
            self.captured.lock().unwrap().push(req.clone());
            Ok(Box::new(FakeStream {
                deltas: if self.fail {
                    VecDeque::new()
                } else {
                    VecDeque::from([h_agent_llm::Delta {
                        text: self.reply.clone(),
                        tool_call: if self.tool_call {
                            Some(h_agent_llm::ToolCallDelta::default())
                        } else {
                            None
                        },
                        ..Default::default()
                    }])
                },
                fail: self.fail,
            }))
        }
    }

    fn rank_context() -> CandidateRankContext {
        CandidateRankContext {
            question: "rust async".into(),
            candidates: vec![CandidateInfo {
                title: "Tokio Guide".into(),
                url: "https://example.com/tokio".into(),
                snippet: "Runtime scheduling".into(),
                query: "rust async".into(),
            }],
        }
    }

    fn quality_context() -> PageQualityContext {
        PageQualityContext {
            question: "rust async".into(),
            pages: vec![PageQualityItem {
                title: "Tokio Guide".into(),
                url: "https://example.com/tokio".into(),
                excerpt: "Runtime scheduling details".into(),
            }],
        }
    }

    #[test]
    fn parse_scores_accepts_object_array_fences_and_clamps() {
        let parsed = parse_scores(
            r#"{"scores":[{"url":"https://a.example","score":8.6},{"url":"https://b.example","score":20}]}"#,
            "scores",
            "score",
        )
        .expect("object");
        assert_eq!(
            parsed,
            vec![
                ("https://a.example".to_string(), 9),
                ("https://b.example".to_string(), 10)
            ]
        );
        let fenced = parse_scores(
            "```json\n{\"pages\":[{\"url\":\"https://a.example\",\"quality\":-3}]}\n```",
            "pages",
            "quality",
        )
        .expect("fenced");
        assert_eq!(fenced, vec![("https://a.example".to_string(), 0)]);
        let array = parse_scores(
            "scores:\n[{\"url\":\"https://a.example\",\"score\":4}]",
            "scores",
            "score",
        )
        .expect("array");
        assert_eq!(array, vec![("https://a.example".to_string(), 4)]);
    }

    #[test]
    fn parse_scores_rejects_bad_shapes() {
        assert!(parse_scores("not json", "scores", "score").is_err());
        assert!(parse_scores("{}", "scores", "score").is_err());
        assert!(parse_scores(r#"{"scores":[1]}"#, "scores", "score").is_err());
        assert!(parse_scores(r#"{"scores":[{"score":1}]}"#, "scores", "score").is_err());
        assert!(parse_scores(r#"{"scores":[{"url":"u"}]}"#, "scores", "score").is_err());
        assert!(parse_scores(
            r#"{"scores":[{"url":"u","score":null}]}"#,
            "scores",
            "score"
        )
        .is_err());
    }

    #[test]
    fn llm_judge_sends_bounded_requests_without_tools() {
        let provider = Arc::new(FakeProvider {
            reply: r#"{"scores":[{"url":"https://example.com/tokio","score":9}]}"#.into(),
            fail: false,
            tool_call: false,
            captured: std::sync::Mutex::new(Vec::new()),
        });
        let judge = LlmResearchJudge::new(provider.clone(), "judge-model");
        let mut context = rank_context();
        context.candidates[0].snippet = "x".repeat(MAX_TEXT_CHARS + 200);
        let scores = judge.rank_candidates(&context).expect("rank");
        assert_eq!(scores, vec![("https://example.com/tokio".to_string(), 9)]);
        let requests = provider.captured.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].model, "judge-model");
        assert!(requests[0].tools.is_empty());
        assert!(requests[0].messages[1].content.contains("rust async"));
        assert!(!requests[0].messages[1]
            .content
            .contains(&"x".repeat(MAX_TEXT_CHARS + 1)));
    }

    #[test]
    fn llm_judge_maps_failures_tool_calls_and_empty_input_to_err() {
        let failing = Arc::new(FakeProvider {
            reply: String::new(),
            fail: true,
            tool_call: false,
            captured: std::sync::Mutex::new(Vec::new()),
        });
        let judge = LlmResearchJudge::new(failing, "judge-model");
        assert!(judge.rank_candidates(&rank_context()).is_err());
        assert!(judge.score_pages(&quality_context()).is_err());

        let tool_calling = Arc::new(FakeProvider {
            reply: "{}".into(),
            fail: false,
            tool_call: true,
            captured: std::sync::Mutex::new(Vec::new()),
        });
        let judge = LlmResearchJudge::new(tool_calling, "judge-model");
        assert!(judge.rank_candidates(&rank_context()).is_err());

        let ok = Arc::new(FakeProvider {
            reply: r#"{"pages":[{"url":"https://example.com/tokio","quality":7}]}"#.into(),
            fail: false,
            tool_call: false,
            captured: std::sync::Mutex::new(Vec::new()),
        });
        let judge = LlmResearchJudge::new(ok, "judge-model");
        let mut empty = quality_context();
        empty.pages.clear();
        assert!(judge.score_pages(&empty).is_err());
        assert!(
            judge
                .score_pages(&quality_context())
                .expect("quality")
                .len()
                == 1
        );
        let unnamed = LlmResearchJudge::new(
            Arc::new(FakeProvider {
                reply: "{}".into(),
                fail: false,
                tool_call: false,
                captured: std::sync::Mutex::new(Vec::new()),
            }),
            "",
        );
        assert!(unnamed.rank_candidates(&rank_context()).is_err());
    }
}
