//! `research`: a bounded multi-round research pass over the public web.
//!
//! One call does what a turn would otherwise spell out step by step: take the
//! question (or the search plan the model wrote), search each query, fetch the
//! most distinct results, reduce each page to text, then optionally derive up
//! to two follow-up queries from the first-round excerpts and fetch the
//! remaining sources. It returns a Markdown dossier whose every source carries
//! its URL, title and fetch time. It is deliberately not an autonomous agent:
//! it does not follow links or log in; it prefers government, education and
//! reference-documentation domains as a transparent heuristic, not a PageRank
//! quality score. Each HTML
//! source does list a few same-site links it found, for a `web_fetch` follow-up
//! the model chooses explicitly. A source it cannot open is listed as failed
//! with the reason; it never writes around a missing source. A fetched PDF is
//! read through the same text-layer reader `read_pdf` uses: a scanned PDF has
//! no text to excerpt and is listed as failed rather than summarized.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use h_agent_llm::ToolSpec;
use serde_json::json;

use crate::builtin::pdf::extract_text as extract_pdf_text;
use crate::contract::{decode_args, Call, Result, ERR_BAD_ARGS};
use crate::truncate::{truncate, Limits};
use crate::Tool;

use super::render_page::{render_page, should_render_static};
use super::research_judge::{
    CandidateInfo, CandidateRankContext, PageQualityContext, PageQualityItem, ResearchJudge,
    MAX_CANDIDATES_PER_QUERY, MAX_PAGES,
};
use super::research_planner::{
    sanitize_queries, ResearchPlanContext, ResearchPlanSource, ResearchPlanner, MAX_FOLLOW_UPS,
};
use super::web::{
    fetch_page_with_headers, load_auth_for_call, looks_like_html, looks_like_pdf, request_headers,
    Hit, SearchConfig, WebSearchTool,
};
use super::web_auth::{headers_with_auth, WebAuthProfile};

/// Sources fetched when the model does not say how many.
const DEFAULT_MAX_SOURCES: u32 = 4;
/// Upper bound: more pages than this is a report the caller cannot read in one
/// step, and every fetched page is budget spent whether it is cited or not.
const MAX_SOURCES: u32 = 8;
/// One query, or the whole question, is a plan; more than this many searches
/// stops being a plan and starts being a crawl.
const MAX_PLAN_QUERIES: usize = 4;
/// Search rounds per call. The second round is derived from first-round pages.
const MAX_ROUNDS: u32 = 2;
/// Words ignored when picking terms from first-round excerpts.
const STOP_TERMS: &[&str] = &[
    "about", "after", "again", "against", "also", "among", "another", "because", "before", "being",
    "between", "both", "could", "does", "doing", "done", "down", "during", "each", "from",
    "further", "have", "having", "here", "into", "just", "like", "more", "most", "much", "must",
    "next", "only", "other", "over", "same", "should", "some", "such", "than", "that", "their",
    "them", "then", "there", "these", "they", "this", "those", "through", "under", "until", "very",
    "what", "when", "where", "which", "while", "will", "with", "within", "without", "would",
    "your", "been", "were", "using", "used", "make", "made", "https", "http", "html", "www",
];
/// Hits asked of the search tool per query: enough to survive URL duplicates.
const HITS_PER_QUERY: u32 = 8;
/// Characters kept from each page. The model can call `web_fetch` on a cited
/// URL when it needs more of one page.
const EXCERPT_CHARS: usize = 1_200;
/// Characters of the excerpt used to recognise the same text served under a
/// second URL.
const FINGERPRINT_CHARS: usize = 400;
/// Same-site links listed per HTML source. They are never fetched here; the
/// list exists so the model can choose one `web_fetch` follow-up.
const MAX_SITE_LINKS: usize = 5;
/// Characters kept from a link's anchor text.
const LINK_TEXT_CHARS: usize = 80;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResearchArgs {
    query: String,
    #[serde(default)]
    queries: Option<Vec<String>>,
    #[serde(default)]
    max_sources: Option<u32>,
    #[serde(default)]
    rounds: Option<u32>,
    #[serde(default)]
    headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    auth: Option<String>,
}

/// The `research` tool.
pub struct ResearchTool {
    limits: Limits,
    client: Arc<h_agent_net::Client>,
    config: SearchConfig,
    auth_dir: Option<PathBuf>,
    planner: Option<Arc<dyn ResearchPlanner>>,
    judge: Option<Arc<dyn ResearchJudge>>,
}

impl ResearchTool {
    pub fn new(limits: Limits, client: Arc<h_agent_net::Client>, config: SearchConfig) -> Self {
        Self {
            limits,
            client,
            config,
            auth_dir: None,
            planner: None,
            judge: None,
        }
    }

    /// Enable `auth` profiles stored under `<data_dir>/web-auth/`.
    pub fn with_auth_dir(mut self, data_dir: PathBuf) -> Self {
        self.auth_dir = Some(data_dir);
        self
    }

    /// Use a model-backed planner for second-round follow-up queries. Without
    /// one, `research` uses its deterministic term heuristic.
    pub fn with_planner(mut self, planner: Arc<dyn ResearchPlanner>) -> Self {
        self.planner = Some(planner);
        self
    }

    /// Use a model-backed semantic judge for hit ordering and page quality.
    /// Without one, `research` uses its deterministic heuristics.
    pub fn with_judge(mut self, judge: Arc<dyn ResearchJudge>) -> Self {
        self.judge = Some(judge);
        self
    }
}

struct Candidate {
    title: String,
    url: String,
    query: String,
    /// Search snippet, when a backend returned one; used only by the semantic
    /// judge to score candidates before fetching.
    snippet: String,
    /// Search backends that returned this URL, labelled in provider order.
    engines: Vec<String>,
}

/// A same-site link announced by an HTML source.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SiteLink {
    /// Absolute http(s) URL with any `#fragment` removed.
    url: String,
    /// Anchor text, whitespace collapsed; may be empty for an image link.
    text: String,
}

enum Outcome {
    Ok {
        status: u16,
        excerpt: String,
        clipped: bool,
        /// Index of the earlier source this page repeats, when two URLs served
        /// the same text.
        duplicate_of: Option<usize>,
        /// Page count when the source was a PDF read from its text layer.
        pdf_pages: Option<usize>,
        /// Same-site links found on the page, listed but not fetched.
        links: Vec<SiteLink>,
        /// Page-level quality heuristic from 0 to 10.
        quality: u8,
        /// True when the excerpt came from a headless-browser rendered DOM
        /// instead of the static HTML response.
        rendered: bool,
        /// Open shadow roots flattened into the rendered HTML.
        shadow_roots: usize,
        /// Same-origin/accessible iframes flattened into the rendered HTML.
        frames: usize,
    },
    Failed(String),
}

struct Source {
    title: String,
    url: String,
    fetched_at: i64,
    query: String,
    engines: Vec<String>,
    outcome: Outcome,
}

impl Tool for ResearchTool {
    /// Reads what outsiders wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    /// Observing only: nothing here writes, and two research passes do not
    /// share state beyond the HTTP client.
    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "research".to_string(),
            description: "Research a question: plan up to 4 queries, search, fetch top distinct sources, \
and return a Markdown report with URL, title, fetch time, excerpt and 0-10 quality score per source. \
`queries` sets the plan; otherwise query splits on `;`, newlines or `|`. Duplicate URLs/text \
collapse; a model semantic judge ranks hits and scores page quality when wired, else domain/class \
and structural heuristics; fallbacks merge by URL with engines. \
PDFs use their text layer; HTML keeps article/main prose and lists 5 same-site links for web_fetch. \
Thin script/iframe/shadow-DOM HTML shells are re-rendered in the local headless browser when \
available (open shadow roots and same-origin frames are included; closed shadow roots and \
cross-origin frames stay opaque); without a browser it keeps static extraction. \
Default 2 rounds (round 2 model-plans up to 2 follow-ups when wired, else term heuristic); \
`rounds:1` skips it. `headers` \
(Cookie/Authorization/API-key) or `auth` (saved browser-login profile, page fetches only, never \
search) supply credentials; cross-origin redirects drop them. Unopened sources are listed failed."
                .to_string(),
            schema: json!({
                "type":"object",
                "properties":{
                    "query":{"type":"string","description":"The research question."},
                    "queries":{
                        "type":"array",
                        "items":{"type":"string"},
                        "description":"Optional plan: up to 4 distinct queries; default splits query on ';', newlines or '|'."
                    },
                    "maxSources":{"type":"integer","description":"Distinct results to fetch and excerpt (default 4, 1-8)."},
                    "rounds":{"type":"integer","description":"Search rounds: 1 or 2 (default 2)."},
                    "headers":{"type":"object","additionalProperties":{"type":"string"},"description":"Optional headers (Cookie, Authorization, X-API-Key); Host/body headers refused."},
                    "auth":{"type":"string","description":"Saved browser-login profile; page fetches only; cannot combine with Cookie header."}
                },
                "required":["query"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: ResearchArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        let query = args.query.trim();
        if query.is_empty() {
            return Result::error(ERR_BAD_ARGS, "research: query must not be empty");
        }
        let plan = plan_queries(query, args.queries.as_deref());
        if plan.is_empty() {
            return Result::error(ERR_BAD_ARGS, "research: the query plan is empty");
        }
        let max_sources = args
            .max_sources
            .unwrap_or(DEFAULT_MAX_SOURCES)
            .clamp(1, MAX_SOURCES) as usize;
        let rounds = args.rounds.unwrap_or(MAX_ROUNDS).clamp(1, MAX_ROUNDS);
        let headers = match request_headers(args.headers.as_ref()) {
            Ok(headers) => headers,
            Err(reason) => {
                return Result::error(ERR_BAD_ARGS, format!("research: headers: {reason}"))
            }
        };
        let profile = match load_auth_for_call(
            self.auth_dir.as_deref(),
            args.auth.as_deref(),
            &headers,
            "research",
        ) {
            Ok(profile) => profile,
            Err(result) => return result,
        };
        self.run(
            query,
            &plan,
            max_sources,
            rounds,
            &headers,
            profile.as_ref(),
        )
    }
}

impl ResearchTool {
    /// Primary backend followed by configured fallbacks, with stable labels
    /// (`json`, `bing`, `duckduckgo`; a repeated kind gains `#2`, `#3`…).
    fn search_tools(&self) -> Vec<(String, WebSearchTool)> {
        let mut tools: Vec<(String, WebSearchTool)> = Vec::new();
        let mut push = |kind: super::web::SearchKind, endpoint: String, key: String| {
            let base = engine_label(kind);
            let used = tools
                .iter()
                .filter(|(label, _)| {
                    label.as_str() == base || label.starts_with(&format!("{base}#"))
                })
                .count();
            let label = if used == 0 {
                base.to_string()
            } else {
                format!("{base}#{}", used + 1)
            };
            let config = SearchConfig {
                kind,
                endpoint,
                key,
                fallbacks: Vec::new(),
            };
            tools.push((
                label,
                WebSearchTool::new(self.limits, Arc::clone(&self.client), config),
            ));
        };
        push(
            self.config.kind,
            self.config.endpoint.clone(),
            self.config.key.clone(),
        );
        for source in &self.config.fallbacks {
            push(source.kind, source.endpoint.clone(), source.key.clone());
        }
        tools
    }

    fn run(
        &self,
        query: &str,
        plan: &[String],
        max_sources: usize,
        rounds: u32,
        headers: &[(String, String)],
        auth: Option<&WebAuthProfile>,
    ) -> Result {
        let searchers = self.search_tools();
        let mut per_query: Vec<Vec<Candidate>> = Vec::with_capacity(plan.len());
        let mut search_failures: Vec<(String, String)> = Vec::new();
        let mut first_error: Option<Result> = None;
        let mut searched = 0usize;
        for planned in plan {
            let (candidates, ok, error) = search_one(&searchers, planned, &mut search_failures);
            if ok {
                searched += 1;
            }
            if first_error.is_none() {
                first_error = error;
            }
            per_query.push(candidates);
        }
        // Only when every search failed on every backend is the call itself an
        // error: one dead query out of three still leaves a report worth
        // returning.
        if searched == 0 {
            if let Some(error) = first_error {
                return error;
            }
        }

        let judge_present = self.judge.is_some();
        let mut ranking_llm = false;
        let mut quality_llm = false;
        let mut judge_fallback = false;
        if let Some(judge) = &self.judge {
            match judge_rank_lists(judge.as_ref(), query, &mut per_query) {
                Ok(true) => ranking_llm = true,
                Ok(false) => {}
                Err(_) => judge_fallback = true,
            }
        }

        let mut follow_ups: Vec<String> = Vec::new();
        let mut follow_up_source: Option<&'static str> = None;
        let mut planner_fallback = false;
        let mut sources = if rounds <= 1 || max_sources == 1 {
            let picked = pick(&per_query, max_sources);
            self.fetch_all(&picked, headers, auth)
        } else {
            // Reserve half of the source budget for round 2 so the follow-up
            // queries have somewhere to put what they find.
            let first_quota = max_sources.div_ceil(2);
            let picked = pick(&per_query, first_quota);
            let fetched_keys: Vec<String> = picked
                .iter()
                .map(|candidate| url_key(&candidate.url))
                .collect();
            let mut sources = self.fetch_all(&picked, headers, auth);
            let remaining = max_sources.saturating_sub(sources.len());
            if remaining > 0 {
                let excerpts: Vec<ResearchPlanSource> = sources
                    .iter()
                    .filter_map(|source| match &source.outcome {
                        Outcome::Ok {
                            excerpt,
                            duplicate_of: None,
                            ..
                        } => Some(ResearchPlanSource {
                            title: source.title.clone(),
                            url: source.url.clone(),
                            excerpt: excerpt.clone(),
                        }),
                        _ => None,
                    })
                    .take(4)
                    .collect();
                follow_ups = match &self.planner {
                    Some(planner) if !excerpts.is_empty() => {
                        let context = ResearchPlanContext {
                            question: query.to_string(),
                            planned_queries: plan.to_vec(),
                            sources: excerpts,
                        };
                        match planner.follow_up_queries(&context) {
                            Ok(queries) => {
                                follow_up_source = Some("llm");
                                sanitize_queries(&queries, plan)
                            }
                            Err(_) => {
                                follow_up_source = Some("heuristic");
                                planner_fallback = true;
                                follow_up_queries(plan, &sources)
                            }
                        }
                    }
                    _ => follow_up_queries(plan, &sources),
                };
            }
            if !follow_ups.is_empty() && remaining > 0 {
                let mut second_query: Vec<Vec<Candidate>> = Vec::with_capacity(follow_ups.len());
                for planned in &follow_ups {
                    let (candidates, _, _) = search_one(&searchers, planned, &mut search_failures);
                    second_query.push(candidates);
                }
                if let Some(judge) = &self.judge {
                    match judge_rank_lists(judge.as_ref(), query, &mut second_query) {
                        Ok(true) => ranking_llm = true,
                        Ok(false) => {}
                        Err(_) => judge_fallback = true,
                    }
                }
                let picked_second = pick_excluding(&second_query, remaining, &fetched_keys);
                sources.extend(self.fetch_all(&picked_second, headers, auth));
            }
            sources
        };
        if let Some(judge) = &self.judge {
            match apply_quality_judge(judge.as_ref(), query, &mut sources) {
                Ok(true) => quality_llm = true,
                Ok(false) => {}
                Err(_) => judge_fallback = true,
            }
        }
        let rendered_count = sources
            .iter()
            .filter(|source| matches!(source.outcome, Outcome::Ok { rendered: true, .. }))
            .count();
        let mut result = render(
            query,
            plan,
            &follow_ups,
            &sources,
            &search_failures,
            self.limits,
            ReportFlags {
                llm_follow_ups: follow_up_source == Some("llm"),
                planner_fallback,
                ranking_llm,
                quality_llm,
                judge_fallback,
            },
        );
        if rendered_count > 0 {
            result = result.with_meta("renderedSources", json!(rendered_count));
        }
        if let Some(profile) = auth {
            result = result.with_meta("auth", json!(profile.name));
        }
        if let Some(source) = follow_up_source {
            result = result.with_meta("followUpSource", json!(source));
        }
        if planner_fallback {
            result = result.with_meta("plannerFallback", json!(true));
        }
        if judge_present {
            result = result.with_meta(
                "rankingSource",
                json!(if ranking_llm { "llm" } else { "heuristic" }),
            );
            result = result.with_meta(
                "qualitySource",
                json!(if quality_llm { "llm" } else { "heuristic" }),
            );
            if judge_fallback {
                result = result.with_meta("judgeFallback", json!(true));
            }
        }
        result
    }

    fn fetch_all(
        &self,
        candidates: &[&Candidate],
        headers: &[(String, String)],
        auth: Option<&WebAuthProfile>,
    ) -> Vec<Source> {
        let mut sources: Vec<Source> = Vec::with_capacity(candidates.len());
        let mut final_keys: Vec<(String, usize)> = Vec::new();
        let mut fingerprints: Vec<(String, usize)> = Vec::new();
        let now_secs = h_agent_core::now_millis() / 1000;
        for candidate in candidates {
            let request_headers = headers_with_auth(headers, auth, &candidate.url, now_secs);
            match fetch_page_with_headers(&self.client, &candidate.url, false, &request_headers) {
                Ok(page) if (200..300).contains(&page.status) => {
                    let mut final_url = if page.url.trim().is_empty() {
                        candidate.url.clone()
                    } else {
                        page.url.trim().to_string()
                    };
                    let content =
                        match page_content(page.content_type.as_deref(), &page.bytes, &page.body) {
                            Ok(content) => content,
                            Err(reason) => {
                                sources.push(failed(candidate, reason));
                                continue;
                            }
                        };
                    let (mut text, mut clipped, pdf_title, pdf_pages) = content;
                    // Same-site links come from the raw HTML bytes, because
                    // `page.body` has already been reduced to text; PDFs and
                    // plain-text bodies have no anchors to offer.
                    let mut raw = String::from_utf8_lossy(&page.bytes).into_owned();
                    let is_html = !looks_like_pdf(page.content_type.as_deref(), &page.bytes)
                        && looks_like_html(page.content_type.as_deref(), &raw);
                    let mut title_hint = pdf_title;
                    let mut rendered = false;
                    let mut shadow_roots = 0usize;
                    let mut frames = 0usize;
                    if is_html && should_render_static(&raw, &text) {
                        if let Ok(rendered_page) = render_page(&final_url, &request_headers) {
                            if !rendered_page.html.trim().is_empty() {
                                let rendered_text = h_agent_net::article_text(&rendered_page.html);
                                let static_weight =
                                    text.chars().filter(|c| !c.is_whitespace()).count();
                                let rendered_weight =
                                    rendered_text.chars().filter(|c| !c.is_whitespace()).count();
                                if rendered_weight > static_weight {
                                    let (next_text, next_clipped) =
                                        excerpt(&rendered_text, EXCERPT_CHARS);
                                    text = next_text;
                                    clipped = next_clipped || rendered_page.truncated;
                                    raw = rendered_page.html;
                                    rendered = true;
                                    shadow_roots = rendered_page.shadow_roots;
                                    frames = rendered_page.frames;
                                    if title_hint
                                        .as_deref()
                                        .is_none_or(|title| title.trim().is_empty())
                                        && !rendered_page.title.trim().is_empty()
                                    {
                                        title_hint = Some(rendered_page.title);
                                    }
                                    if !rendered_page.final_url.trim().is_empty() {
                                        final_url = rendered_page.final_url;
                                    }
                                }
                            }
                        }
                    }
                    let quality =
                        h_agent_net::page_quality(if is_html { Some(&raw) } else { None }, &text);
                    let links = if is_html {
                        in_site_links(&raw, &final_url, MAX_SITE_LINKS)
                    } else {
                        Vec::new()
                    };
                    let final_key = url_key(&final_url);
                    let fingerprint = fingerprint_of(&text);
                    let duplicate = final_keys
                        .iter()
                        .find(|entry| entry.0 == final_key)
                        .map(|entry| entry.1)
                        .or_else(|| {
                            if fingerprint.is_empty() {
                                None
                            } else {
                                fingerprints
                                    .iter()
                                    .find(|entry| entry.0 == fingerprint)
                                    .map(|entry| entry.1)
                            }
                        });
                    let index = sources.len();
                    if duplicate.is_none() {
                        final_keys.push((final_key, index));
                        if !fingerprint.is_empty() {
                            fingerprints.push((fingerprint, index));
                        }
                    }
                    let title = if candidate.title.trim().is_empty() {
                        display_title(title_hint.as_deref().unwrap_or(""), &final_url)
                    } else {
                        display_title(&candidate.title, &final_url)
                    };
                    sources.push(Source {
                        title,
                        url: final_url,
                        fetched_at: h_agent_core::now_millis(),
                        query: candidate.query.clone(),
                        engines: candidate.engines.clone(),
                        outcome: Outcome::Ok {
                            status: page.status,
                            excerpt: text,
                            clipped,
                            duplicate_of: duplicate,
                            pdf_pages,
                            links,
                            quality,
                            rendered,
                            shadow_roots,
                            frames,
                        },
                    });
                }
                Ok(page) => sources.push(failed(candidate, format!("HTTP {}", page.status))),
                Err(message) => sources.push(failed(candidate, message)),
            }
        }
        sources
    }
}

fn engine_label(kind: super::web::SearchKind) -> &'static str {
    match kind {
        super::web::SearchKind::Json => "json",
        super::web::SearchKind::DuckDuckGo => "duckduckgo",
        super::web::SearchKind::Bing => "bing",
    }
}

/// Query every backend once for one planned query, merging hits by normalized
/// URL. A failure on one backend is recorded and does not discard the hits the
/// others returned; the query counts as searched when at least one succeeded.
fn search_one(
    searchers: &[(String, WebSearchTool)],
    planned: &str,
    failures: &mut Vec<(String, String)>,
) -> (Vec<Candidate>, bool, Option<Result>) {
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut any_ok = false;
    let mut first_error: Option<Result> = None;
    for (label, searcher) in searchers {
        match searcher.hits(planned, HITS_PER_QUERY) {
            Ok(hits) => {
                any_ok = true;
                merge_hits(planned, label, hits, &mut candidates);
            }
            Err(error) => {
                failures.push((format!("{planned} [{label}]"), error.output.clone()));
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    rank_candidates(&mut candidates);
    (candidates, any_ok, first_error)
}

/// Hosts whose documentation is treated as reference material below the
/// government/education tier. Subdomains are included.
const REFERENCE_DOC_HOSTS: [&str; 5] = [
    "developer.mozilla.org",
    "docs.python.org",
    "doc.rust-lang.org",
    "learn.microsoft.com",
    "docs.github.com",
];

/// A small static URL preference used to order hits before picking sources.
/// Tiers: 3 for government/education/military/intergovernmental domains,
/// 2 for Wikipedia and reference documentation, 0 otherwise; HTTPS adds 1.
/// It is a transparent domain-class heuristic, not a per-page quality score.
fn authority_score(url: &str) -> u8 {
    let lower = url.trim().to_ascii_lowercase();
    let (rest, https) = if let Some(rest) = lower.strip_prefix("https://") {
        (rest, true)
    } else if let Some(rest) = lower.strip_prefix("http://") {
        (rest, false)
    } else {
        return 0;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(authority);
    let host = if let Some(inner) = authority.strip_prefix('[') {
        inner.split_once(']').map(|(host, _)| host).unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    let host = host.trim_end_matches('.');
    let labels: Vec<&str> = host.split('.').filter(|label| !label.is_empty()).collect();
    let last = labels.last().copied().unwrap_or("");
    let second_level_gov = labels.len() >= 2
        && matches!(labels[labels.len() - 2], "gov" | "edu" | "ac" | "mil")
        && last.len() == 2
        && last.bytes().all(|byte| byte.is_ascii_alphabetic());
    let tier = if matches!(last, "gov" | "edu" | "mil" | "int") || second_level_gov {
        3
    } else if host == "wikipedia.org"
        || host.ends_with(".wikipedia.org")
        || REFERENCE_DOC_HOSTS
            .iter()
            .any(|known| host == *known || host.ends_with(&format!(".{known}")))
    {
        2
    } else {
        0
    };
    tier * 10 + u8::from(https)
}

/// Order candidates by `authority_score`, highest first; ties keep the order
/// the search backends and result pages returned.
fn rank_candidates(candidates: &mut [Candidate]) {
    candidates.sort_by_key(|candidate| std::cmp::Reverse(authority_score(&candidate.url)));
}

/// Ask the semantic judge to score the top hits of each query and re-order
/// each list stably: scored candidates first (highest score first), then the
/// unjudged remainder in its previous heuristic order. `Ok(false)` means there
/// were no candidates to judge.
fn judge_rank_lists(
    judge: &dyn ResearchJudge,
    question: &str,
    lists: &mut [Vec<Candidate>],
) -> std::result::Result<bool, String> {
    let mut candidates = Vec::new();
    for list in lists.iter() {
        for candidate in list.iter().take(MAX_CANDIDATES_PER_QUERY) {
            candidates.push(CandidateInfo {
                title: candidate.title.clone(),
                url: candidate.url.clone(),
                snippet: candidate.snippet.clone(),
                query: candidate.query.clone(),
            });
        }
    }
    if candidates.is_empty() {
        return Ok(false);
    }
    let context = CandidateRankContext {
        question: question.to_string(),
        candidates,
    };
    let scores = judge.rank_candidates(&context)?;
    if scores.is_empty() {
        return Err("research judge returned no candidate scores".into());
    }
    let mut matched = 0usize;
    for list in lists.iter_mut() {
        let mut keys: Vec<(String, i16)> = Vec::new();
        for (url, score) in &scores {
            let key = url_key(url);
            if list
                .iter()
                .take(MAX_CANDIDATES_PER_QUERY)
                .any(|candidate| url_key(&candidate.url) == key)
                && !keys.iter().any(|(known, _)| *known == key)
            {
                keys.push((key, *score as i16));
                matched += 1;
            }
        }
        if keys.is_empty() {
            continue;
        }
        list.sort_by(|left, right| {
            let score = |candidate: &Candidate| -> i16 {
                let key = url_key(&candidate.url);
                keys.iter()
                    .find(|(known, _)| *known == key)
                    .map(|(_, score)| *score)
                    .unwrap_or(-1)
            };
            score(right).cmp(&score(left))
        });
    }
    if matched == 0 {
        return Err("research judge scores matched no candidates".into());
    }
    Ok(true)
}

/// Ask the semantic judge for one batched quality score per successful source.
/// Every judged page must receive a score; partial replies fall back instead of
/// mixing model and heuristic labels inside one report.
fn apply_quality_judge(
    judge: &dyn ResearchJudge,
    question: &str,
    sources: &mut [Source],
) -> std::result::Result<bool, String> {
    let targets: Vec<(usize, PageQualityItem)> = sources
        .iter()
        .enumerate()
        .filter_map(|(index, source)| match &source.outcome {
            Outcome::Ok {
                excerpt,
                duplicate_of: None,
                ..
            } if !excerpt.is_empty() => Some((
                index,
                PageQualityItem {
                    title: source.title.clone(),
                    url: source.url.clone(),
                    excerpt: excerpt.clone(),
                },
            )),
            _ => None,
        })
        .take(MAX_PAGES)
        .collect();
    if targets.is_empty() {
        return Ok(false);
    }
    let context = PageQualityContext {
        question: question.to_string(),
        pages: targets.iter().map(|(_, page)| page.clone()).collect(),
    };
    let scores = judge.score_pages(&context)?;
    if scores.is_empty() {
        return Err("research judge returned no page scores".into());
    }
    let mut matched = 0usize;
    for (index, page) in &targets {
        let key = url_key(&page.url);
        if let Some((_, score)) = scores.iter().find(|(url, _)| url_key(url) == key) {
            if let Outcome::Ok { quality, .. } = &mut sources[*index].outcome {
                *quality = *score;
            }
            matched += 1;
        }
    }
    if matched == 0 {
        return Err("research judge scores matched no pages".into());
    }
    if matched < targets.len() {
        return Err(format!(
            "research judge scored {matched} of {} pages",
            targets.len()
        ));
    }
    Ok(true)
}

fn merge_hits(planned: &str, label: &str, hits: Vec<Hit>, candidates: &mut Vec<Candidate>) {
    for Hit {
        title,
        url,
        snippet,
    } in hits
    {
        let url = url.trim().to_string();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        let snippet = excerpt(&snippet, 300).0;
        let key = url_key(&url);
        if let Some(existing) = candidates
            .iter_mut()
            .find(|candidate| url_key(&candidate.url) == key)
        {
            if !existing.engines.iter().any(|engine| engine == label) {
                existing.engines.push(label.to_string());
            }
            if existing.snippet.is_empty() && !snippet.is_empty() {
                existing.snippet = snippet;
            }
            continue;
        }
        candidates.push(Candidate {
            title,
            url,
            query: planned.to_string(),
            snippet,
            engines: vec![label.to_string()],
        });
    }
}

fn failed(candidate: &Candidate, reason: String) -> Source {
    Source {
        title: display_title(&candidate.title, &candidate.url),
        url: candidate.url.clone(),
        fetched_at: h_agent_core::now_millis(),
        query: candidate.query.clone(),
        engines: candidate.engines.clone(),
        outcome: Outcome::Failed(reason),
    }
}

/// What one fetched response contributes to the report: the excerpt, whether
/// it was cut, and — for a PDF — its metadata title and page count.
type PageContent = (String, bool, Option<String>, Option<usize>);

/// Reduce a fetched response to the text the report will show.
///
/// A PDF is read through the same text-layer reader `read_pdf` uses; its
/// `Err` is the reason the source is listed as failed (encrypted, malformed,
/// or a scan with no text layer). An HTML body is reduced to its main prose
/// (`article`/`main`, otherwise without site chrome) from the raw bytes;
/// anything else is the body as fetched.
fn page_content(
    content_type: Option<&str>,
    bytes: &[u8],
    body: &str,
) -> std::result::Result<PageContent, String> {
    if !looks_like_pdf(content_type, bytes) {
        let raw = String::from_utf8_lossy(bytes);
        let rendered = if looks_like_html(content_type, &raw) {
            h_agent_net::article_text(&raw)
        } else {
            body.to_string()
        };
        let (text, clipped) = excerpt(&rendered, EXCERPT_CHARS);
        return Ok((text, clipped, None, None));
    }
    let document = extract_pdf_text(bytes, EXCERPT_CHARS)?;
    let (text, clipped) = excerpt(&document.text, EXCERPT_CHARS);
    let clipped = clipped || document.truncated;
    let title = document
        .title
        .map(|title| title.trim().to_string())
        .filter(|title| !title.is_empty());
    Ok((text, clipped, title, Some(document.pages)))
}

/// Pull at most `max` same-site links out of raw HTML.
///
/// Relative links resolve against `base_url`; the page itself, other hosts,
/// non-HTTP schemes (`mailto:`, `javascript:`, `data:`, `tel:`), fragments and
/// repeats are dropped. Nothing is fetched: the report lists these so a
/// follow-up `web_fetch` can open the page the model actually wants.
fn in_site_links(html: &str, base_url: &str, max: usize) -> Vec<SiteLink> {
    let Some(site) = site_host(base_url) else {
        return Vec::new();
    };
    let mut seen: Vec<String> = vec![link_key(base_url)];
    let mut links: Vec<SiteLink> = Vec::new();
    let mut rest = html;
    while links.len() < max {
        let Some(open) = find_ci(rest, "<a") else {
            break;
        };
        let after_name = &rest[open + 2..];
        let boundary = after_name
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_whitespace() || ch == '>');
        if !boundary {
            rest = after_name;
            continue;
        }
        let Some(tag_end) = after_name.find('>') else {
            break;
        };
        let tag = &after_name[..tag_end];
        let inner = &after_name[tag_end + 1..];
        let (text, after) = match find_ci(inner, "</a>") {
            Some(close) => (&inner[..close], &inner[close + 4..]),
            None => {
                let stop = inner.find('<').unwrap_or(inner.len());
                (&inner[..stop], &inner[stop..])
            }
        };
        rest = after;
        let Some(href) = attribute_value(tag, "href") else {
            continue;
        };
        let Some(url) = resolve_link(base_url, &href) else {
            continue;
        };
        if site_host(&url).as_deref() != Some(site.as_str()) {
            continue;
        }
        let key = link_key(&url);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let bounded: String = text.chars().take(LINK_TEXT_CHARS * 4).collect();
        let label = excerpt(&decode_entities(&strip_tags(&bounded)), LINK_TEXT_CHARS).0;
        links.push(SiteLink { url, text: label });
    }
    links
}

/// The host a URL belongs to, lowercased, port ignored, a leading `www.`
/// removed so `www.example.com` and `example.com` count as one site.
fn site_host(url: &str) -> Option<String> {
    let (_, rest) = url.trim().split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        let close = host_port.find(']')?;
        &host_port[..=close]
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    Some(
        host.strip_prefix("www.")
            .unwrap_or(host.as_str())
            .to_string(),
    )
}

/// A key that treats `www.` and scheme case as the same site link, for
/// de-duplicating the links listed under one source.
fn link_key(url: &str) -> String {
    let Some((scheme, rest)) = url.trim().split_once("://") else {
        return url_key(url);
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = rest[..end]
        .rsplit('@')
        .next()
        .unwrap_or(&rest[..end])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    format!(
        "{}://{}{}",
        scheme.to_ascii_lowercase(),
        host,
        rest[end..].trim_end_matches('/')
    )
}

/// Resolve an anchor's `href` against the page URL.
///
/// Returns `None` for empty, fragment-only and non-HTTP links, or anything
/// that does not resolve to an absolute http(s) URL. The fragment is dropped:
/// it names a place inside the page, not the page.
fn resolve_link(base_url: &str, href: &str) -> Option<String> {
    let href = decode_entities(href.trim());
    if href.is_empty() || href.starts_with('#') {
        return None;
    }
    let lower = href.to_ascii_lowercase();
    let absolute = lower.starts_with("http://") || lower.starts_with("https://");
    if !absolute {
        let first_delim = href.find(['/', '?', '#']).unwrap_or(href.len());
        if href[..first_delim].contains(':') {
            return None;
        }
    }
    let (scheme, rest) = base_url.trim().split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let base_path = &rest[authority_end..];
    let joined = if absolute {
        href
    } else if let Some(stripped) = href.strip_prefix("//") {
        format!("{scheme}://{stripped}")
    } else if href.starts_with('/') {
        format!("{scheme}://{authority}{href}")
    } else if href.starts_with('?') {
        let path = base_path.split(['?', '#']).next().unwrap_or("");
        let path = if path.is_empty() { "/" } else { path };
        format!("{scheme}://{authority}{path}{href}")
    } else {
        let dir = match base_path.rfind('/') {
            Some(pos) => &base_path[..pos],
            None => "",
        };
        format!("{scheme}://{authority}{dir}/{href}")
    };
    let without_fragment = joined.split('#').next().unwrap_or(&joined).to_string();
    let check = without_fragment.to_ascii_lowercase();
    if check.starts_with("http://") || check.starts_with("https://") {
        Some(without_fragment)
    } else {
        None
    }
}

/// Read one attribute's value from the inside of an opening tag.
fn attribute_value(tag: &str, name: &str) -> Option<String> {
    let mut rest = tag;
    loop {
        let at = find_ci(rest, name)?;
        let before = rest[..at].chars().next_back();
        let after = &rest[at + name.len()..];
        if before.is_some_and(|ch| !ch.is_ascii_whitespace()) {
            rest = after;
            continue;
        }
        let trimmed = after.trim_start();
        let Some(value) = trimmed.strip_prefix('=') else {
            // A bare attribute named `href` has no value; keep scanning.
            rest = after;
            continue;
        };
        let value = value.trim_start();
        let quote = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => quote,
            Some(_) => {
                let end = value
                    .find(|ch: char| ch.is_ascii_whitespace())
                    .unwrap_or(value.len());
                return (end > 0).then(|| value[..end].to_string());
            }
            None => return None,
        };
        let quoted = &value[quote.len_utf8()..];
        let end = quoted.find(quote)?;
        return Some(quoted[..end].to_string());
    }
}

/// Byte offset of `needle` in `haystack`, ignoring ASCII case.
fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let wanted = needle.as_bytes();
    if wanted.is_empty() {
        return Some(0);
    }
    let last_start = bytes.len().saturating_sub(wanted.len());
    (0..=last_start).find(|index| {
        bytes.len() >= index + wanted.len()
            && haystack.is_char_boundary(*index)
            && bytes[*index..*index + wanted.len()].eq_ignore_ascii_case(wanted)
    })
}

/// Drop `<...>` spans from a short HTML fragment.
fn strip_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut inside = false;
    for ch in text.chars() {
        match ch {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(ch),
            _ => {}
        }
    }
    out
}

/// Decode the handful of entities that show up inside `href` values and anchor
/// text; a full HTML entity table is not needed for link labels.
fn decode_entities(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&#38;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

fn display_title(title: &str, url: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        url.to_string()
    } else {
        title.to_string()
    }
}

/// Turn the request into the search plan printed at the top of the report.
///
/// An explicit plan from the model wins (trimmed, deduped, capped). Without
/// one the question is split on `;`, full-width `；`, newlines or `|`, so
/// "alpha; beta" is two searches rather than one literal string no index
/// matches.
fn plan_queries(query: &str, explicit: Option<&[String]>) -> Vec<String> {
    let mut plan: Vec<String> = Vec::new();
    if let Some(list) = explicit {
        for candidate in list {
            push_query(&mut plan, candidate);
        }
    }
    if plan.is_empty() {
        for part in query.split([';', '；', '\n', '\r', '|']) {
            push_query(&mut plan, part);
        }
    }
    if plan.is_empty() {
        let trimmed = query.trim();
        if !trimmed.is_empty() {
            plan.push(trimmed.to_string());
        }
    }
    plan
}

fn push_query(plan: &mut Vec<String>, candidate: &str) {
    let trimmed = candidate.trim();
    if trimmed.is_empty() || plan.len() >= MAX_PLAN_QUERIES {
        return;
    }
    if plan.iter().any(|q| q.eq_ignore_ascii_case(trimmed)) {
        return;
    }
    plan.push(trimmed.to_string());
}

/// A stable key for "the same page": scheme and host are case-insensitive, the
/// fragment names a position inside the page rather than the page, and a
/// trailing slash does not make a different document.
fn url_key(url: &str) -> String {
    let trimmed = url.trim();
    let without_fragment = trimmed.split('#').next().unwrap_or(trimmed);
    let mut key = String::with_capacity(without_fragment.len());
    let mut rest = without_fragment;
    if let Some((scheme, tail)) = without_fragment.split_once("://") {
        key.push_str(&scheme.to_ascii_lowercase());
        key.push_str("://");
        let split = tail.find('/').unwrap_or(tail.len());
        key.push_str(&tail[..split].to_ascii_lowercase());
        rest = &tail[split..];
    }
    key.push_str(rest.trim_end_matches('/'));
    key
}

/// Pick up to `max_sources` candidates, round-robin across the plan's queries
/// so one sub-question's first hit cannot crowd out the others.
fn pick(per_query: &[Vec<Candidate>], max_sources: usize) -> Vec<&Candidate> {
    pick_excluding(per_query, max_sources, &[])
}

/// Like `pick`, but never returns a candidate whose URL key is in `excluded`.
fn pick_excluding<'a>(
    per_query: &'a [Vec<Candidate>],
    max_sources: usize,
    excluded: &[String],
) -> Vec<&'a Candidate> {
    let mut picked: Vec<&Candidate> = Vec::new();
    let mut taken: Vec<String> = excluded.to_vec();
    let mut depth = 0usize;
    loop {
        let mut progressed = false;
        for list in per_query {
            let Some(candidate) = list.get(depth) else {
                continue;
            };
            progressed = true;
            if picked.len() >= max_sources {
                continue;
            }
            let key = url_key(&candidate.url);
            if taken.contains(&key) {
                continue;
            }
            taken.push(key);
            picked.push(candidate);
        }
        if !progressed || picked.len() >= max_sources {
            break;
        }
        depth += 1;
    }
    picked
}

/// Build the second-round queries from terms that first-round pages mention
/// but the query plan has not searched yet. Terms are ranked by how many
/// distinct pages use them, capped at `MAX_FOLLOW_UPS`.
fn follow_up_queries(plan: &[String], sources: &[Source]) -> Vec<String> {
    let base = plan.first().map(String::as_str).unwrap_or_default();
    let mut known: Vec<String> = plan.iter().map(|query| query.to_lowercase()).collect();
    let mut counts: Vec<(String, usize)> = Vec::new();
    for source in sources {
        let Outcome::Ok {
            excerpt,
            duplicate_of: None,
            ..
        } = &source.outcome
        else {
            continue;
        };
        let mut local: Vec<String> = Vec::new();
        for term in extract_terms(&source.title)
            .into_iter()
            .chain(extract_terms(excerpt))
        {
            if known.iter().any(|query| query.contains(&term)) || local.contains(&term) {
                continue;
            }
            local.push(term);
        }
        for term in local {
            if let Some(entry) = counts.iter_mut().find(|entry| entry.0 == term) {
                entry.1 += 1;
            } else {
                counts.push((term, 1));
            }
        }
    }
    counts.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    let mut follow_ups = Vec::new();
    for (term, _) in counts {
        let candidate = if base.is_empty() {
            term.clone()
        } else {
            format!("{base} {term}")
        };
        let lower = candidate.to_lowercase();
        if known.contains(&lower) {
            continue;
        }
        known.push(lower);
        follow_ups.push(candidate);
        if follow_ups.len() >= MAX_FOLLOW_UPS {
            break;
        }
    }
    follow_ups
}

/// Candidate follow-up terms in one piece of text: ASCII words of at least
/// four characters and short CJK runs. Everything is lowercased.
fn extract_terms(text: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut word = String::new();
    let mut cjk = String::new();
    let flush_word = |word: &mut String, terms: &mut Vec<String>| {
        if word.len() >= 4
            && !word.chars().all(|ch| ch.is_ascii_digit())
            && !STOP_TERMS.contains(&word.as_str())
            && !terms.contains(word)
        {
            terms.push(word.clone());
        }
        word.clear();
    };
    let flush_cjk = |cjk: &mut String, terms: &mut Vec<String>| {
        let count = cjk.chars().count();
        if (2..=12).contains(&count) && !terms.contains(cjk) {
            terms.push(cjk.clone());
        }
        cjk.clear();
    };
    for ch in text.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || ((ch == '+' || ch == '#') && !word.is_empty()) {
            word.push(ch);
            flush_cjk(&mut cjk, &mut terms);
            continue;
        }
        flush_word(&mut word, &mut terms);
        if ('\u{4e00}'..='\u{9fff}').contains(&ch) || ('\u{3400}'..='\u{4dbf}').contains(&ch) {
            cjk.push(ch);
        } else {
            flush_cjk(&mut cjk, &mut terms);
        }
    }
    flush_word(&mut word, &mut terms);
    flush_cjk(&mut cjk, &mut terms);
    terms
}

/// Reduce a page to its first `max_chars` characters with every whitespace run
/// collapsed to one space. Returns whether anything was left out.
fn excerpt(text: &str, max_chars: usize) -> (String, bool) {
    let mut out = String::new();
    let mut count = 0usize;
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            if count >= max_chars {
                return (out, true);
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= max_chars {
            return (out, true);
        }
        out.push(ch);
        count += 1;
    }
    (out, false)
}

/// The part of an excerpt that identifies its text: case-folded so mirrors
/// that only change capitalisation still collide.
fn fingerprint_of(excerpt: &str) -> String {
    excerpt
        .chars()
        .take(FINGERPRINT_CHARS)
        .collect::<String>()
        .to_lowercase()
}

/// Format Unix milliseconds as `YYYY-MM-DDTHH:MM:SSZ`.
///
/// Days-to-civil is Howard Hinnant's algorithm: exact for the proleptic
/// Gregorian calendar, no dependency, and no locale to disagree about.
fn iso8601_utc(millis: i64) -> String {
    let seconds = millis.div_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let secs = seconds.rem_euclid(86_400);
    let hour = secs / 3600;
    let minute = (secs % 3600) / 60;
    let second = secs % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[derive(Clone, Copy, Default)]
struct ReportFlags {
    llm_follow_ups: bool,
    planner_fallback: bool,
    ranking_llm: bool,
    quality_llm: bool,
    judge_fallback: bool,
}

fn render(
    query: &str,
    plan: &[String],
    follow_ups: &[String],
    sources: &[Source],
    search_failures: &[(String, String)],
    limits: Limits,
    flags: ReportFlags,
) -> Result {
    let mut output = String::new();
    output.push_str(&format!("# Research report: {query}\n\n"));
    output.push_str("## Query plan\n");
    for (index, planned) in plan.iter().enumerate() {
        output.push_str(&format!("{}. {planned}\n", index + 1));
    }
    output.push('\n');
    if !follow_ups.is_empty() {
        output.push_str("## Follow-up round\n");
        if flags.llm_follow_ups {
            output.push_str("Queries chosen by the model from the first-round excerpts:\n");
        } else {
            output.push_str("Queries derived from first-round excerpts:\n");
        }
        for planned in follow_ups {
            output.push_str(&format!("- {planned}\n"));
        }
        output.push('\n');
    }

    // Citation numbers are 1-based and only ever name a source with content:
    // a failed page or a duplicate is never something to cite as evidence.
    let mut numbers: Vec<Option<usize>> = vec![None; sources.len()];
    let mut next = 0usize;
    for (index, source) in sources.iter().enumerate() {
        if let Outcome::Ok {
            duplicate_of: None, ..
        } = &source.outcome
        {
            next += 1;
            numbers[index] = Some(next);
        }
    }

    output.push_str("## Sources\n");
    let mut cited = 0usize;
    for (index, source) in sources.iter().enumerate() {
        let Outcome::Ok {
            status,
            excerpt,
            clipped,
            duplicate_of: None,
            pdf_pages,
            links,
            quality,
            rendered,
            shadow_roots,
            frames,
        } = &source.outcome
        else {
            continue;
        };
        let Some(number) = numbers[index] else {
            continue;
        };
        cited += 1;
        output.push_str(&format!("\n### [{number}] {}\n", source.title));
        output.push_str(&format!("- URL: {}\n", source.url));
        output.push_str(&format!(
            "- Fetched: {} (unix ms {})\n",
            iso8601_utc(source.fetched_at),
            source.fetched_at
        ));
        output.push_str(&format!("- Status: ok (HTTP {status})\n"));
        if *rendered {
            output.push_str(&format!(
                "- Rendered: local headless browser (open shadow roots: {shadow_roots}, same-origin frames: {frames})\n"
            ));
        }
        output.push_str(&format!(
            "- Quality: {quality}/10 ({}; {})\n",
            h_agent_net::quality_label(*quality),
            if flags.quality_llm {
                "model semantic"
            } else {
                "page-level heuristic"
            }
        ));
        if let Some(pages) = pdf_pages {
            output.push_str(&format!(
                "- Format: PDF ({pages} page{})\n",
                if *pages == 1 { "" } else { "s" }
            ));
        }
        output.push_str(&format!("- Found via: {}\n", source.query));
        if !source.engines.is_empty() {
            output.push_str(&format!(
                "- Search engines: {}\n",
                source.engines.join(", ")
            ));
        }
        if !links.is_empty() {
            output.push_str("- More on this site (listed, not fetched):\n");
            for link in links {
                if link.text.is_empty() {
                    output.push_str(&format!("  - {}\n", link.url));
                } else {
                    output.push_str(&format!("  - {} — {}\n", link.text, link.url));
                }
            }
        }
        output.push_str("- Excerpt:\n");
        if excerpt.is_empty() {
            output.push_str("(no text was extracted)\n");
        } else {
            output.push_str(excerpt);
            if *clipped {
                output.push_str(&format!(
                    "\n[excerpt clipped at {EXCERPT_CHARS} characters]"
                ));
            }
            output.push('\n');
        }
    }
    if cited == 0 {
        output.push_str("(none: no search result could be fetched)\n");
    }

    let failed: Vec<&Source> = sources
        .iter()
        .filter(|source| matches!(source.outcome, Outcome::Failed(_)))
        .collect();
    if !failed.is_empty() {
        output.push_str("\n## Failed sources\n");
        for source in &failed {
            if let Outcome::Failed(reason) = &source.outcome {
                output.push_str(&format!(
                    "- {} — {} (found via \"{}\")\n",
                    source.url,
                    reason.replace(['\n', '\r'], " "),
                    source.query
                ));
            }
        }
    }

    let duplicates: Vec<(usize, &Source)> = sources
        .iter()
        .filter_map(|source| match &source.outcome {
            Outcome::Ok {
                duplicate_of: Some(first),
                ..
            } => Some((*first, source)),
            _ => None,
        })
        .collect();
    if !duplicates.is_empty() {
        output.push_str("\n## Duplicates\n");
        for (first, source) in &duplicates {
            let label = numbers
                .get(*first)
                .copied()
                .flatten()
                .map(|number| format!("[{number}]"))
                .unwrap_or_else(|| "an earlier source".to_string());
            output.push_str(&format!(
                "- {} — same text as {label} (found via \"{}\")\n",
                source.url, source.query
            ));
        }
    }

    if !search_failures.is_empty() {
        output.push_str("\n## Search failures\n");
        for (planned, message) in search_failures {
            output.push_str(&format!(
                "- \"{planned}\": {}\n",
                message.replace(['\n', '\r'], " ")
            ));
        }
    }

    let ok_count = sources
        .iter()
        .filter(|source| {
            matches!(
                source.outcome,
                Outcome::Ok {
                    duplicate_of: None,
                    ..
                }
            )
        })
        .count();
    let failed_count = sources
        .iter()
        .filter(|source| matches!(source.outcome, Outcome::Failed(_)))
        .count();
    output.push_str("\n## Notes\n");
    output.push_str(
        "- Cite claims with the source URL or [n]. A failed source has no excerpt on purpose: \
do not state its content as fact.\n",
    );
    output.push_str(
        "- Pages were fetched once, without logging in; account-only pages need browser_session.\n",
    );
    if sources.iter().any(|source| {
        matches!(
            source.outcome,
            Outcome::Ok {
                pdf_pages: Some(_),
                ..
            }
        )
    }) {
        output.push_str(
            "- PDF sources were read from their text layer; a scanned PDF has no extractable \
text and is listed as failed.\n",
        );
    }
    let link_count: usize = sources
        .iter()
        .filter_map(|source| match &source.outcome {
            Outcome::Ok { links, .. } => Some(links.len()),
            Outcome::Failed(_) => None,
        })
        .sum();
    if link_count > 0 {
        output.push_str(
            "- Same-site links were listed, not fetched: open one with web_fetch when it \
looks relevant.\n",
        );
    }
    if flags.planner_fallback {
        output.push_str(
            "- Model follow-up planning failed; follow-up queries fell back to the built-in \
term heuristic.\n",
        );
    }
    if flags.ranking_llm {
        output.push_str(
            "- Search hits were ordered by model-assessed relevance and authority (domain-class \
heuristic breaks ties).\n",
        );
    }
    if flags.judge_fallback {
        output.push_str(
            "- Model semantic judging failed; affected ranking or quality fell back to the \
built-in heuristic.\n",
        );
    }
    let rendered_count = sources
        .iter()
        .filter(|source| matches!(source.outcome, Outcome::Ok { rendered: true, .. }))
        .count();
    if rendered_count > 0 {
        output.push_str(
            "- Thin script/iframe/shadow-DOM HTML shells were rendered in the local headless \
browser before extraction; open shadow roots and same-origin frames are included, while closed \
shadow roots and cross-origin frames remain opaque.\n",
        );
    }

    let (output, truncated) = truncate(&output, limits);
    let mut result = Result::ok(output).with_meta("count", json!(ok_count));
    result = result.with_meta("failed", json!(failed_count));
    result = result.with_meta("rounds", json!(if follow_ups.is_empty() { 1 } else { 2 }));
    if link_count > 0 {
        result = result.with_meta("links", json!(link_count));
    }
    if truncated {
        result = result.with_meta("truncated", json!(true));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn a_plan_splits_the_question_and_drops_duplicates() {
        let plan = plan_queries("alpha; beta\nALPHA | gamma；delta; epsilon", None);
        assert_eq!(plan, texts(&["alpha", "beta", "gamma", "delta"]));
        let explicit = plan_queries("ignored", Some(&texts(&[" one ", "", "one", "two"])));
        assert_eq!(explicit, texts(&["one", "two"]));
        assert_eq!(plan_queries("  ", None), Vec::<String>::new());
    }

    #[test]
    fn a_url_key_ignores_case_fragments_and_trailing_slashes() {
        assert_eq!(
            url_key("HTTPS://Example.COM/Docs/#intro"),
            url_key("https://example.com/Docs")
        );
        assert_eq!(
            url_key("https://example.com/a?x=1/"),
            url_key("https://example.com/a?x=1")
        );
        assert_ne!(
            url_key("https://example.com/a"),
            url_key("https://example.com/b")
        );
    }

    #[test]
    fn the_excerpt_collapses_whitespace_and_says_when_it_clipped() {
        let (text, clipped) = excerpt("  one\n\n two\tthree  ", 20);
        assert_eq!(text, "one two three");
        assert!(!clipped);
        let (text, clipped) = excerpt("abcdef ghij", 8);
        assert_eq!(text, "abcdef g");
        assert!(clipped);
        let (text, clipped) = excerpt("abcdef", 6);
        assert_eq!(text, "abcdef");
        assert!(!clipped);
    }

    #[test]
    fn iso8601_formats_known_instants() {
        assert_eq!(iso8601_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601_utc(1_798_329_600_000), "2026-12-27T00:00:00Z");
    }

    #[test]
    fn merging_hits_keeps_every_engine_that_returned_a_url() {
        let mut candidates = Vec::new();
        merge_hits(
            "q",
            "json",
            vec![Hit {
                title: "A".into(),
                url: "https://a.example/x".into(),
                snippet: String::new(),
            }],
            &mut candidates,
        );
        merge_hits(
            "q",
            "bing",
            vec![
                Hit {
                    title: "A again".into(),
                    url: "https://a.example/x#part".into(),
                    snippet: String::new(),
                },
                Hit {
                    title: "B".into(),
                    url: "https://b.example/y".into(),
                    snippet: String::new(),
                },
            ],
            &mut candidates,
        );
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].title, "A");
        assert_eq!(candidates[0].engines, ["json", "bing"]);
        assert_eq!(candidates[1].engines, ["bing"]);
    }

    #[test]
    fn authority_scores_prefer_governments_education_and_reference_docs() {
        assert_eq!(authority_score("https://www.sec.gov/rules/final"), 31);
        assert_eq!(authority_score("https://www.gov.uk/guidance"), 31);
        assert_eq!(authority_score("https://mit.edu/research"), 31);
        assert_eq!(authority_score("https://en.wikipedia.org/wiki/Rust"), 21);
        assert_eq!(
            authority_score("https://user:pass@Docs.Python.org:443/library/"),
            21
        );
        assert_eq!(authority_score("https://learn.microsoft.com/windows/"), 21);
        assert_eq!(authority_score("https://example.com/post"), 1);
        assert_eq!(authority_score("http://example.com/post"), 0);
        // IP literals, local hosts, IPv6 and non-HTTP schemes carry no tier.
        assert_eq!(authority_score("http://127.0.0.1:8080/a"), 0);
        assert_eq!(authority_score("https://localhost/a"), 1);
        assert_eq!(authority_score("http://[::1]:8080/a"), 0);
        assert_eq!(authority_score("ftp://example.gov/a"), 0);
    }

    #[test]
    fn ranking_candidates_is_stable_inside_a_tier() {
        let candidate = |title: &str, url: &str| Candidate {
            title: title.into(),
            url: url.into(),
            query: "q".into(),
            snippet: String::new(),
            engines: vec!["json".into()],
        };
        let mut candidates = vec![
            candidate("blog", "https://example.com/one"),
            candidate("plain", "http://example.com/two"),
            candidate("gov", "https://www.nih.gov/three"),
            candidate("docs", "https://doc.rust-lang.org/four"),
            candidate("blog2", "https://example.com/five"),
        ];
        rank_candidates(&mut candidates);
        let titles: Vec<&str> = candidates
            .iter()
            .map(|candidate| candidate.title.as_str())
            .collect();
        assert_eq!(titles, ["gov", "docs", "blog", "blog2", "plain"]);
    }

    #[test]
    fn picking_takes_one_source_from_each_query_before_a_second_from_any() {
        let per_query = vec![
            vec![
                Candidate {
                    title: "a".into(),
                    url: "https://a.example".into(),
                    query: "q1".into(),
                    snippet: String::new(),
                    engines: vec!["json".into()],
                },
                Candidate {
                    title: "a2".into(),
                    url: "https://a.example/2".into(),
                    query: "q1".into(),
                    snippet: String::new(),
                    engines: vec!["json".into()],
                },
            ],
            vec![Candidate {
                title: "b".into(),
                url: "https://b.example".into(),
                query: "q2".into(),
                snippet: String::new(),
                engines: vec!["json".into()],
            }],
        ];
        let picked: Vec<&str> = pick(&per_query, 2)
            .iter()
            .map(|candidate| candidate.title.as_str())
            .collect();
        assert_eq!(picked, ["a", "b"]);
        let all: Vec<&str> = pick(&per_query, 8)
            .iter()
            .map(|candidate| candidate.title.as_str())
            .collect();
        assert_eq!(all, ["a", "b", "a2"]);
    }

    fn ok_source(title: &str, url: &str, body: &str, duplicate_of: Option<usize>) -> Source {
        Source {
            title: title.to_string(),
            url: url.to_string(),
            fetched_at: 0,
            query: "q".to_string(),
            engines: vec!["json".to_string()],
            outcome: Outcome::Ok {
                status: 200,
                excerpt: body.to_string(),
                clipped: false,
                duplicate_of,
                pdf_pages: None,
                links: Vec::new(),
                quality: 5,
                rendered: false,
                shadow_roots: 0,
                frames: 0,
            },
        }
    }

    fn failed_source(url: &str, reason: &str) -> Source {
        Source {
            title: url.to_string(),
            url: url.to_string(),
            fetched_at: 0,
            query: "q".to_string(),
            engines: vec!["json".to_string()],
            outcome: Outcome::Failed(reason.to_string()),
        }
    }

    #[test]
    fn the_report_numbers_only_sources_with_content() {
        let sources = vec![
            ok_source("A", "https://a.example", "alpha body", None),
            failed_source("https://missing.example", "HTTP 404"),
            ok_source("A copy", "https://mirror.example", "alpha body", Some(0)),
            ok_source("B", "https://b.example", "beta body", None),
        ];
        let plan = texts(&["q"]);
        let result = render(
            "q",
            &plan,
            &[],
            &sources,
            &[],
            Limits::default(),
            ReportFlags::default(),
        );
        assert!(!result.is_error, "{}", result.output);
        let out = result.output;
        assert!(out.contains("### [1] A"), "{out}");
        assert!(out.contains("### [2] B"), "{out}");
        assert!(!out.contains("### [3]"), "{out}");
        assert!(out.contains("- URL: https://a.example"), "{out}");
        assert!(out.contains("- Fetched: 1970-01-01T00:00:00Z"), "{out}");
        assert!(out.contains("- Status: ok (HTTP 200)"), "{out}");
        assert!(
            out.contains("## Failed sources\n- https://missing.example — HTTP 404"),
            "{out}"
        );
        assert!(
            out.contains("- https://mirror.example — same text as [1]"),
            "{out}"
        );
        // The failed page's body never appears, and it is not numbered.
        assert!(!out.contains("[3]"), "{out}");
        assert_eq!(result.meta.get("count"), Some(&json!(2)));
        assert_eq!(result.meta.get("failed"), Some(&json!(1)));
    }

    #[test]
    fn the_report_lists_search_failures_without_hiding_them() {
        let result = render(
            "q",
            &texts(&["q"]),
            &[],
            &[],
            &[("q".to_string(), "web_search: endpoint down".to_string())],
            Limits::default(),
            ReportFlags::default(),
        );
        assert!(!result.is_error, "{}", result.output);
        assert!(
            result
                .output
                .contains("(none: no search result could be fetched)"),
            "{}",
            result.output
        );
        assert!(
            result
                .output
                .contains("## Search failures\n- \"q\": web_search: endpoint down"),
            "{}",
            result.output
        );
        assert_eq!(result.meta.get("count"), Some(&json!(0)));
    }

    #[test]
    fn a_constructed_hit_keeps_its_url() {
        let value = json!({ "results": [{ "title": "T", "url": "https://x.example" }] });
        let hits = super::super::web::parse_hits(&value).unwrap_or_default();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits.first().map(|hit| hit.url.as_str()),
            Some("https://x.example")
        );
    }

    const SIMPLE_PDF: &str = "%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >> endobj\n\
4 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> endobj\n\
5 0 obj << >> stream\n\
BT /F1 12 Tf 72 720 Td (Hello PDF) Tj ET\n\
endstream endobj\n\
9 0 obj << /Title <FEFF4F60597D> >> endobj\n\
trailer << /Root 1 0 R /Info 9 0 R >>\n\
%%EOF\n";

    #[test]
    fn an_html_source_uses_main_prose_without_site_chrome() {
        let html = "<html><body><nav>Home Pricing</nav><article><h1>AI news</h1><p>Body sentence.</p></article><aside>Related</aside><footer>Copyright</footer></body></html>";
        let (text, clipped, _, _) = page_content(
            Some("text/html"),
            html.as_bytes(),
            "Home Pricing AI news Body sentence. Related Copyright",
        )
        .expect("HTML is reduced to article text");
        assert!(text.contains("AI news"), "{text}");
        assert!(text.contains("Body sentence."), "{text}");
        assert!(!text.contains("Home Pricing"), "{text}");
        assert!(!text.contains("Related"), "{text}");
        assert!(!text.contains("Copyright"), "{text}");
        assert!(!clipped);
    }

    #[test]
    fn a_pdf_source_is_read_from_its_text_layer() {
        let (text, clipped, title, pages) = page_content(
            Some("application/pdf"),
            SIMPLE_PDF.as_bytes(),
            &String::from_utf8_lossy(SIMPLE_PDF.as_bytes()),
        )
        .expect("a text-layer PDF extracts");
        assert_eq!(text, "Hello PDF");
        assert!(!clipped);
        assert_eq!(title.as_deref(), Some("你好"));
        assert_eq!(pages, Some(1));
        // Servers that label a PDF as octet-stream still get the same reader
        // through the `%PDF-` magic.
        let (text, _, _, pages) = page_content(
            Some("application/octet-stream"),
            SIMPLE_PDF.as_bytes(),
            "garbled",
        )
        .expect("magic sniff");
        assert_eq!(text, "Hello PDF");
        assert_eq!(pages, Some(1));
    }

    #[test]
    fn a_scanned_or_encrypted_pdf_is_a_reason_not_an_excerpt() {
        let scanned = SIMPLE_PDF.replace("(Hello PDF) Tj", "");
        let reason = page_content(Some("application/pdf"), scanned.as_bytes(), "")
            .expect_err("a PDF without a text layer is refused");
        assert!(reason.contains("no extractable text"), "{reason}");
        let encrypted = SIMPLE_PDF.replace(
            "trailer << /Root 1 0 R /Info 9 0 R >>",
            "trailer << /Root 1 0 R /Info 9 0 R /Encrypt 9 0 R >>",
        );
        let reason = page_content(Some("application/pdf"), encrypted.as_bytes(), "")
            .expect_err("an encrypted PDF is refused");
        assert!(reason.contains("encrypted"), "{reason}");
    }

    #[test]
    fn the_report_marks_a_pdf_source_with_its_page_count() {
        let mut source = ok_source("Paper", "https://p.example/paper.pdf", "pdf body", None);
        if let Outcome::Ok { pdf_pages, .. } = &mut source.outcome {
            *pdf_pages = Some(2);
        }
        let result = render(
            "q",
            &texts(&["q"]),
            &[],
            &[source],
            &[],
            Limits::default(),
            ReportFlags::default(),
        );
        let out = result.output;
        assert!(out.contains("- Format: PDF (2 pages)"), "{out}");
        assert!(out.contains("scanned PDF has no extractable text"), "{out}");
    }

    #[test]
    fn in_site_links_resolve_dedupe_and_drop_outsiders() {
        let html = r##"<nav>
            <A HREF='/docs/guide#install'>Install  &amp; <b>run</b></a>
            <a href="https://www.example.com/docs/guide">Install again</a>
            <a href="https://other.example/x">Offsite</a>
            <a href="mailto:hi@example.com">Mail</a>
            <a href="javascript:void(0)">Script</a>
            <a href="#top">Top</a>
            <a href=/docs/page>Self</a>
            <a href="">Empty</a>
            <a href="/">Home</a>
            <a href="next.html">Next</a>
            <a href="/three">Three</a>
            <a href="/four">Four</a>
            <a href="/five">Five</a>
        </nav>"##;
        let links = in_site_links(html, "https://example.com/docs/page", MAX_SITE_LINKS);
        assert_eq!(
            links,
            vec![
                SiteLink {
                    url: "https://example.com/docs/guide".into(),
                    text: "Install & run".into(),
                },
                SiteLink {
                    url: "https://example.com/".into(),
                    text: "Home".into(),
                },
                SiteLink {
                    url: "https://example.com/docs/next.html".into(),
                    text: "Next".into(),
                },
                SiteLink {
                    url: "https://example.com/three".into(),
                    text: "Three".into(),
                },
                SiteLink {
                    url: "https://example.com/four".into(),
                    text: "Four".into(),
                },
            ]
        );
        // A page with no anchors at all, and one that only links to itself.
        assert!(in_site_links("<p>plain</p>", "https://example.com/a", 5).is_empty());
        assert!(in_site_links(r#"<a href="/a/">self</a>"#, "https://example.com/a", 5).is_empty());
        // A non-http base yields nothing rather than a mangled URL.
        assert!(in_site_links(r#"<a href="/b">b</a>"#, "file:///tmp/a.html", 5).is_empty());
    }

    #[test]
    fn resolve_link_handles_each_relative_shape() {
        let base = "https://example.com/docs/page?x=1";
        assert_eq!(
            resolve_link(base, "guide.html").as_deref(),
            Some("https://example.com/docs/guide.html")
        );
        assert_eq!(
            resolve_link(base, "?y=2").as_deref(),
            Some("https://example.com/docs/page?y=2")
        );
        assert_eq!(
            resolve_link(base, "//cdn.example.com/z#f").as_deref(),
            Some("https://cdn.example.com/z")
        );
        assert_eq!(
            resolve_link(base, "https://example.com/a&amp;b").as_deref(),
            Some("https://example.com/a&b")
        );
        assert_eq!(
            resolve_link("https://example.com", "top").as_deref(),
            Some("https://example.com/top")
        );
        assert_eq!(resolve_link(base, "ftp://example.com/a"), None);
        assert_eq!(resolve_link(base, "mailto:x@example.com"), None);
    }

    #[test]
    fn the_report_lists_same_site_links_under_their_source() {
        let mut source = ok_source("Hub", "https://example.com/hub", "hub body", None);
        if let Outcome::Ok { links, .. } = &mut source.outcome {
            *links = vec![
                SiteLink {
                    url: "https://example.com/deep".into(),
                    text: "Deep Page".into(),
                },
                SiteLink {
                    url: "https://example.com/icon".into(),
                    text: String::new(),
                },
            ];
        }
        let result = render(
            "q",
            &texts(&["q"]),
            &[],
            &[source],
            &[],
            Limits::default(),
            ReportFlags::default(),
        );
        let out = result.output;
        assert!(
            out.contains(
                "- More on this site (listed, not fetched):\n  - Deep Page — https://example.com/deep\n  - https://example.com/icon\n"
            ),
            "{out}"
        );
        assert!(
            out.contains("Same-site links were listed, not fetched"),
            "{out}"
        );
        assert_eq!(result.meta.get("links"), Some(&json!(2)));
    }

    #[test]
    fn follow_up_queries_rank_terms_from_first_round_pages() {
        let sources = vec![
            ok_source(
                "Tokio Runtime Guide",
                "https://a.example",
                "Tokio executor scheduling and Tokio runtime tuning",
                None,
            ),
            ok_source(
                "Async Rust Notes",
                "https://b.example",
                "Tokio runtime examples and executor pools",
                None,
            ),
            failed_source("https://missing.example", "HTTP 404"),
        ];
        let plan = texts(&["rust async"]);
        let follow_ups = follow_up_queries(&plan, &sources);
        assert_eq!(follow_ups.len(), 2, "{follow_ups:?}");
        assert!(follow_ups
            .iter()
            .all(|query| query.starts_with("rust async ")));
        let first = follow_ups.first().map(String::as_str).unwrap_or_default();
        assert!(first.ends_with("tokio"), "{follow_ups:?}");
    }

    #[test]
    fn follow_up_queries_do_not_repeat_searched_terms() {
        let sources = vec![ok_source(
            "Tokio",
            "https://a.example",
            "tokio tokio tokio tokio",
            None,
        )];
        let plan = texts(&["rust async tokio"]);
        assert!(follow_up_queries(&plan, &sources).is_empty());
        let failed = vec![failed_source("https://missing.example", "HTTP 404")];
        assert!(follow_up_queries(&plan, &failed).is_empty());
    }

    #[test]
    fn follow_up_queries_handle_chinese_terms_and_title_fallbacks() {
        let sources = vec![ok_source("向量数据库选型", "https://a.example", "", None)];
        let plan = texts(&["数据库 对比"]);
        let follow_ups = follow_up_queries(&plan, &sources);
        assert_eq!(follow_ups, vec!["数据库 对比 向量数据库选型".to_string()]);
    }

    #[test]
    fn extract_terms_skips_stop_words_numbers_and_long_runs() {
        let terms = extract_terms(
            "The 2026 guide, and https://example.com with 超长中文句子超过十二个字会被忽略",
        );
        assert!(terms.contains(&"guide".to_string()), "{terms:?}");
        assert!(!terms.contains(&"2026".to_string()), "{terms:?}");
        assert!(!terms.contains(&"the".to_string()), "{terms:?}");
        assert!(!terms.contains(&"with".to_string()), "{terms:?}");
        assert!(
            !terms.iter().any(|term| term.chars().count() > 12),
            "{terms:?}"
        );
    }

    #[test]
    fn the_report_lists_the_follow_up_round_when_present() {
        let sources = vec![ok_source("A", "https://a.example", "alpha body", None)];
        let follow_ups = texts(&["q tokio"]);
        let result = render(
            "q",
            &texts(&["q"]),
            &follow_ups,
            &sources,
            &[],
            Limits::default(),
            ReportFlags::default(),
        );
        let out = result.output;
        assert!(
            out.contains(
                "## Follow-up round\nQueries derived from first-round excerpts:\n- q tokio\n"
            ),
            "{out}"
        );
        assert_eq!(result.meta.get("rounds"), Some(&json!(2)));
    }

    #[test]
    fn the_report_marks_model_planned_follow_ups_and_planner_fallback() {
        let sources = vec![ok_source("A", "https://a.example", "alpha body", None)];
        let result = render(
            "q",
            &texts(&["q"]),
            &texts(&["q model"]),
            &sources,
            &[],
            Limits::default(),
            ReportFlags {
                llm_follow_ups: true,
                ..Default::default()
            },
        );
        assert!(
            result.output.contains(
                "## Follow-up round\nQueries chosen by the model from the first-round excerpts:\n- q model\n"
            ),
            "{}",
            result.output
        );
        let fallback = render(
            "q",
            &texts(&["q"]),
            &texts(&["q term"]),
            &sources,
            &[],
            Limits::default(),
            ReportFlags {
                planner_fallback: true,
                ..Default::default()
            },
        );
        assert!(
            fallback.output.contains(
                "- Model follow-up planning failed; follow-up queries fell back to the built-in term heuristic.\n"
            ),
            "{}",
            fallback.output
        );
        assert_eq!(fallback.meta.get("rounds"), Some(&json!(2)));
    }

    #[test]
    fn the_report_marks_semantic_quality_and_ranking() {
        let sources = vec![ok_source("A", "https://a.example", "alpha body", None)];
        let result = render(
            "q",
            &texts(&["q"]),
            &[],
            &sources,
            &[],
            Limits::default(),
            ReportFlags {
                ranking_llm: true,
                quality_llm: true,
                judge_fallback: true,
                ..Default::default()
            },
        );
        let out = result.output;
        assert!(out.contains("- Quality: 5/10 ("), "{out}");
        assert!(out.contains("model semantic"), "{out}");
        assert!(
            out.contains("- Search hits were ordered by model-assessed relevance and authority"),
            "{out}"
        );
        assert!(
            out.contains("- Model semantic judging failed; affected ranking or quality fell back"),
            "{out}"
        );
        assert!(!out.contains("page-level heuristic"), "{out}");
    }
}
