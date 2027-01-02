//! `web_fetch` and `web_search`: the two ways a turn reaches the public web.
//!
//! Both sit on `h_agent_net::Client`, which owns TLS, redirects, the deadline and
//! the byte budget. Nothing here parses HTML beyond turning it into text, and
//! nothing here decides that a non-2xx response is a failure: the status is data
//! the model reads, the same way a shell exit code is.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use h_agent_llm::ToolSpec;
use serde_json::{json, Value};

use crate::contract::{decode_args, Call, Result, CODE_IO_ERROR, CODE_TIMEOUT, ERR_BAD_ARGS};
use crate::truncate::{truncate, Limits};
use crate::Tool;

use super::render_page::{
    render_page_with_actions, should_render_static, validate_render_actions, RenderAction,
};
use super::web_auth::{headers_with_auth, load_profile, WebAuthProfile, CODE_AUTH_UNAVAILABLE};

/// The search endpoint answered with something that is not a result list.
pub const WEB_CODE_BAD_CONTENT: &str = "bad_content";
/// The headless renderer failed while executing explicit `web_fetch` actions.
pub const CODE_RENDER_FAILED: &str = "web_render_failed";

/// How `web_search` talks to its provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchKind {
    /// JSON `POST` to `endpoint`, the historical contract.
    Json,
    /// Key-free DuckDuckGo HTML result page, fetched with `GET`.
    DuckDuckGo,
    /// Key-free Bing HTML result page, fetched with `GET`.
    Bing,
}

/// One additional search backend that `research` queries beside the primary.
#[derive(Clone, Debug)]
pub struct SearchSource {
    /// Wire shape the endpoint speaks.
    pub kind: SearchKind,
    /// Full URL of the endpoint. JSON uses `POST`; DuckDuckGo uses `GET`.
    pub endpoint: String,
    /// Sent as `Authorization: Bearer <key>` when non-empty.
    pub key: String,
}

/// Where `web_search` sends its queries and what it authenticates with.
#[derive(Clone, Debug)]
pub struct SearchConfig {
    /// Wire shape the endpoint speaks.
    pub kind: SearchKind,
    /// Full URL of the endpoint. JSON uses `POST`; DuckDuckGo uses `GET`.
    pub endpoint: String,
    /// Sent as `Authorization: Bearer <key>` when non-empty.
    pub key: String,
    /// Extra providers `research` fans a query out to; empty for one backend.
    pub fallbacks: Vec<SearchSource>,
}

/// Map a transport error to the code the model sees.
pub(crate) fn transport_code(message: &str) -> &'static str {
    if message.contains("deadline") || message.contains("timed out") {
        CODE_TIMEOUT
    } else {
        CODE_IO_ERROR
    }
}

/// Is this response body HTML?
///
/// Decided by the declared content type first, because that is what the server
/// meant; the sniff is the fallback for servers that send `text/plain` for a
/// page, which is common enough to be worth one line.
pub(crate) fn looks_like_html(content_type: Option<&str>, body: &str) -> bool {
    match content_type {
        Some(value) => {
            let value = value.to_ascii_lowercase();
            value.contains("text/html") || value.contains("application/xhtml")
        }
        None => {
            let head = body.trim_start();
            head.starts_with("<!doctype")
                || head.starts_with("<!DOCTYPE")
                || head.starts_with("<html")
        }
    }
}

// ---------------------------------------------------------------- web_fetch

/// One HTTP response, already decoded and reduced to text.
///
/// Shared by `web_fetch` and `research`: the two differ in what they do with
/// the page (print it, or excerpt and cite it), not in how they retrieve it.
pub(crate) struct Fetched {
    pub(crate) status: u16,
    /// Final URL after redirects.
    pub(crate) url: String,
    pub(crate) body: String,
    pub(crate) truncated: bool,
    /// The declared `Content-Type`, as the server sent it.
    pub(crate) content_type: Option<String>,
    /// The response bytes before any HTML-to-text reduction: callers that
    /// need the original document (PDF extraction in `research`) read these.
    pub(crate) bytes: Vec<u8>,
}

/// Is this response a PDF?
///
/// The declared content type decides; the `%PDF-` magic is the fallback for
/// servers that label a PDF `application/octet-stream`.
pub(crate) fn looks_like_pdf(content_type: Option<&str>, bytes: &[u8]) -> bool {
    if let Some(value) = content_type {
        if value.to_ascii_lowercase().contains("application/pdf") {
            return true;
        }
    }
    bytes.windows(5).take(1024).any(|window| window == b"%PDF-")
}

/// GET one URL. `Ok` means the transport worked — the status may still be a
/// 404, which is data; `Err` carries the transport message (DNS, TLS,
/// connection, deadline) the caller turns into a tool error.
/// GET one URL with caller-supplied request headers (for login-only sites,
/// API keys, or an explicit Accept-Language). Header syntax is validated before
/// the request; `h_agent_net::Client` still drops credentials when a redirect
/// leaves the original origin.
pub(crate) fn fetch_page_with_headers(
    client: &h_agent_net::Client,
    url: &str,
    raw: bool,
    headers: &[(String, String)],
) -> std::result::Result<Fetched, String> {
    let response = client
        .get_with_headers(url, headers)
        .map_err(|error| error.message().to_string())?;
    let content_type = response.header("content-type").map(str::to_string);
    let bytes = response.body.clone();
    let body = response.text();
    let rendered = if raw || !looks_like_html(content_type.as_deref(), &body) {
        body
    } else {
        h_agent_net::to_text(&body)
    };
    Ok(Fetched {
        status: response.status,
        url: response.url,
        body: rendered,
        truncated: response.truncated,
        content_type,
        bytes,
    })
}

/// Validate an optional JSON object of request headers before a fetch.
pub(crate) fn request_headers(
    headers: Option<&BTreeMap<String, String>>,
) -> std::result::Result<Vec<(String, String)>, String> {
    let Some(headers) = headers else {
        return Ok(Vec::new());
    };
    if headers.len() > 16 {
        return Err("at most 16 headers are allowed".into());
    }
    let mut out = Vec::with_capacity(headers.len());
    for (name, value) in headers {
        let name = name.trim();
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err(format!("invalid header name {name:?}"));
        }
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host" | "content-length" | "transfer-encoding" | "connection" | "upgrade"
        ) {
            return Err(format!("header {name:?} is managed by the HTTP client"));
        }
        if value.len() > 4096 || value.contains('\r') || value.contains('\n') {
            return Err(format!("invalid value for header {name:?}"));
        }
        let value = value.trim();
        if !value.is_empty() {
            out.push((name.to_string(), value.to_string()));
        }
    }
    Ok(out)
}

#[derive(serde::Deserialize)]
struct FetchArgs {
    url: String,
    #[serde(default)]
    raw: bool,
    #[serde(default)]
    headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    auth: Option<String>,
    #[serde(default)]
    actions: Option<Vec<RenderAction>>,
}

/// Load a named browser-login profile for a tool that supports `auth`.
pub(crate) fn load_auth_for_call(
    auth_dir: Option<&std::path::Path>,
    auth: Option<&str>,
    headers: &[(String, String)],
    tool: &str,
) -> std::result::Result<Option<WebAuthProfile>, Result> {
    let Some(name) = auth else {
        return Ok(None);
    };
    if headers
        .iter()
        .any(|(header, _)| header.eq_ignore_ascii_case("cookie"))
    {
        return Err(Result::error(
            ERR_BAD_ARGS,
            format!("{tool}: `auth` and an explicit Cookie header cannot be combined"),
        ));
    }
    let Some(dir) = auth_dir else {
        return Err(Result::error(
            CODE_AUTH_UNAVAILABLE,
            format!("{tool}: browser login profiles need a data directory"),
        ));
    };
    match load_profile(dir, name) {
        Ok(profile) => Ok(Some(profile)),
        Err(reason) => Err(Result::error(
            CODE_AUTH_UNAVAILABLE,
            format!("{tool}: auth profile {reason}"),
        )),
    }
}

/// Fetch one URL and return it as text.
pub struct WebFetchTool {
    limits: Limits,
    client: Arc<h_agent_net::Client>,
    auth_dir: Option<PathBuf>,
}

impl WebFetchTool {
    pub fn new(limits: Limits, client: Arc<h_agent_net::Client>) -> Self {
        Self {
            limits,
            client,
            auth_dir: None,
        }
    }

    /// Enable `auth` profiles stored under `<data_dir>/web-auth/`.
    pub fn with_auth_dir(mut self, data_dir: PathBuf) -> Self {
        self.auth_dir = Some(data_dir);
        self
    }
}

impl Tool for WebFetchTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    /// Observing only: two of these may run at once without either seeing the
    /// other's half-finished work.
    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "web_fetch".to_string(),
            description:
                "Fetch an http(s) URL as text (`raw=true` keeps source; thin script/shadow/iframe \
HTML renders locally if Node 22+Chromium exists). Optional `actions` run 1-16 browser steps \
(wait/click/type/press; timeoutMs 100-5000, total 8s) before extraction (HTML, no raw). \
5 redirects; non-2xx is status data; body 2 MiB. `headers` or saved `auth` profile; \
cross-origin redirects drop credentials."
                    .to_string(),
            schema: json!({
                "type":"object",
                "properties":{
                    "url":{"type":"string","description":"Absolute http:// or https:// URL."},
                    "raw":{"type":"boolean","description":"Return body unmodified instead of extracting text from HTML. Defaults to false."},
                    "headers":{"type":"object","additionalProperties":{"type":"string"},"description":"Optional headers (Cookie, Authorization, X-API-Key); Host/body headers refused."},
                    "auth":{"type":"string","description":"Saved browser-login profile name; cannot combine with Cookie header."},
                    "actions":{
                        "type":"array","minItems":1,"maxItems":16,
                        "description":"Optional browser interaction before text extraction: [{action:'wait',selector:'#id',text?:'needle'},{action:'click',selector},{action:'type',selector,text},{action:'press',key}], each with optional timeoutMs (100-5000); total action budget 8s. Selectors search the top document, open shadow roots and same-origin/srcdoc frames. Requires a 2xx HTML response and raw=false.",
                        "items":{
                            "type":"object",
                            "properties":{
                                "action":{"type":"string","enum":["wait","click","type","press"]},
                                "selector":{"type":"string"},
                                "text":{"type":"string"},
                                "key":{"type":"string"},
                                "timeoutMs":{"type":"integer","minimum":100,"maximum":5000}
                            },
                            "required":["action"],
                            "additionalProperties":false
                        }
                    }
                },
                "required":["url"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let mut args: FetchArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if !(args.url.starts_with("http://") || args.url.starts_with("https://")) {
            return Result::error(
                ERR_BAD_ARGS,
                "web_fetch: url must start with http:// or https://",
            );
        }
        let actions = match args.actions.take() {
            Some(actions) => {
                if args.raw {
                    return Result::error(
                        ERR_BAD_ARGS,
                        "web_fetch: `actions` cannot be combined with `raw=true`",
                    );
                }
                if actions.is_empty() {
                    return Result::error(
                        ERR_BAD_ARGS,
                        "web_fetch: actions must contain between 1 and 16 steps",
                    );
                }
                if let Err(reason) = validate_render_actions(&actions) {
                    return Result::error(ERR_BAD_ARGS, format!("web_fetch: {reason}"));
                }
                Some(actions)
            }
            None => None,
        };

        let headers = match request_headers(args.headers.as_ref()) {
            Ok(headers) => headers,
            Err(reason) => {
                return Result::error(ERR_BAD_ARGS, format!("web_fetch: headers: {reason}"))
            }
        };
        let profile = match load_auth_for_call(
            self.auth_dir.as_deref(),
            args.auth.as_deref(),
            &headers,
            "web_fetch",
        ) {
            Ok(profile) => profile,
            Err(result) => return result,
        };
        let now_secs = h_agent_core::now_millis() / 1000;
        let headers = headers_with_auth(&headers, profile.as_ref(), &args.url, now_secs);
        let mut page = match fetch_page_with_headers(&self.client, &args.url, args.raw, &headers) {
            Ok(page) => page,
            Err(message) => return Result::error(transport_code(&message), message),
        };
        let explicit_actions = actions.as_deref();
        if explicit_actions.is_some() && !(200..300).contains(&page.status) {
            return Result::error(
                ERR_BAD_ARGS,
                format!(
                    "web_fetch: actions require a 2xx HTML response (got {})",
                    page.status
                ),
            );
        }
        let mut rendered = false;
        let mut shadow_roots = 0usize;
        let mut frames = 0usize;
        let mut actions_executed = 0usize;
        let mut rendered_truncated = false;
        if !args.raw && (200..300).contains(&page.status) {
            let raw = String::from_utf8_lossy(&page.bytes);
            let is_html = !looks_like_pdf(page.content_type.as_deref(), &page.bytes)
                && looks_like_html(page.content_type.as_deref(), &raw);
            if explicit_actions.is_some() && !is_html {
                return Result::error(ERR_BAD_ARGS, "web_fetch: actions require an HTML response");
            }
            if is_html && (explicit_actions.is_some() || should_render_static(&raw, &page.body)) {
                match render_page_with_actions(&page.url, &headers, explicit_actions.unwrap_or(&[]))
                {
                    Ok(rendered_page) => {
                        if rendered_page.html.trim().is_empty() {
                            if explicit_actions.is_some() {
                                return Result::error(
                                    CODE_RENDER_FAILED,
                                    "web_fetch: rendered page produced no readable text after actions",
                                );
                            }
                        } else {
                            let rendered_text = h_agent_net::article_text(&rendered_page.html);
                            let static_weight =
                                page.body.chars().filter(|c| !c.is_whitespace()).count();
                            let rendered_weight =
                                rendered_text.chars().filter(|c| !c.is_whitespace()).count();
                            let adopt =
                                explicit_actions.is_some() || rendered_weight > static_weight;
                            if adopt
                                && explicit_actions.is_some()
                                && rendered_text.trim().is_empty()
                            {
                                return Result::error(
                                    CODE_RENDER_FAILED,
                                    "web_fetch: rendered page produced no readable text after actions",
                                );
                            }
                            if adopt {
                                page.body = rendered_text;
                                if !rendered_page.final_url.trim().is_empty() {
                                    page.url = rendered_page.final_url;
                                }
                                rendered = true;
                                shadow_roots = rendered_page.shadow_roots;
                                frames = rendered_page.frames;
                                actions_executed = rendered_page.actions_executed;
                                rendered_truncated = rendered_page.truncated;
                            }
                        }
                    }
                    Err(error) if explicit_actions.is_some() => {
                        return Result::error(
                            CODE_RENDER_FAILED,
                            format!("web_fetch: render actions failed: {error}"),
                        );
                    }
                    Err(_) => {}
                }
            }
        }

        let mut output = format!("{} {}\n\n{}", page.status, page.url, page.body);
        if rendered_truncated {
            output.push_str("\n\n[truncated: the rendered DOM exceeded the serialization cap]");
        }
        if page.truncated {
            output.push_str("\n\n[truncated: the body exceeded the byte budget]");
        }
        let (output, truncated) = truncate(&output, self.limits);

        let mut result = Result::ok(output).with_meta("status", json!(page.status));
        result = result.with_meta("url", json!(page.url));
        if let Some(profile) = &profile {
            result = result.with_meta("auth", json!(profile.name));
        }
        if rendered {
            result = result.with_meta("rendered", json!(true));
            result = result.with_meta("shadowRoots", json!(shadow_roots));
            result = result.with_meta("frames", json!(frames));
            if explicit_actions.is_some() {
                result = result.with_meta("actions", json!(actions_executed));
            }
        }
        if page.truncated || truncated || rendered_truncated {
            result = result.with_meta("truncated", json!(true));
        }
        result
    }
}

// --------------------------------------------------------------- web_search

#[derive(serde::Deserialize)]
struct SearchArgs {
    query: String,
    #[serde(default)]
    count: Option<u32>,
}

/// One search hit, in whatever field names the endpoint used.
pub(crate) struct Hit {
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) snippet: String,
}

/// The `web_search` tool.
pub struct WebSearchTool {
    limits: Limits,
    client: Arc<h_agent_net::Client>,
    config: SearchConfig,
}

impl WebSearchTool {
    pub fn new(limits: Limits, client: Arc<h_agent_net::Client>, config: SearchConfig) -> Self {
        Self {
            limits,
            client,
            config,
        }
    }
}

/// Pick the first string field among `names` from a JSON object.
fn field(object: &serde_json::Map<String, Value>, names: &[&str]) -> String {
    for name in names {
        if let Some(value) = object.get(*name) {
            if let Some(text) = value.as_str() {
                return text.to_string();
            }
        }
    }
    String::new()
}

/// Turn the endpoint's answer into hits.
///
/// Endpoints disagree about where the list lives (`results`, `data`, `items`,
/// `web.results`) and about field names (`url`/`link`, `snippet`/`description`/
/// `content`). Reading a list of shapes generously is cheaper than making the
/// operator configure a schema, and an unrecognised shape is reported instead of
/// being rendered as an empty answer that looks like "no results".
pub(crate) fn parse_hits(value: &Value) -> Option<Vec<Hit>> {
    let mut list: Option<&Vec<Value>> = None;
    if let Some(array) = value.as_array() {
        list = Some(array);
    } else if let Some(object) = value.as_object() {
        let mut candidates: Vec<&str> = vec!["results", "data", "items", "hits", "web"];
        for name in candidates.drain(..) {
            let found = object.get(name);
            if let Some(array) = found.and_then(Value::as_array) {
                list = Some(array);
                break;
            }
            if let Some(results) = found
                .and_then(Value::as_object)
                .and_then(|inner| inner.get("results"))
                .and_then(Value::as_array)
            {
                list = Some(results);
                break;
            }
        }
    }
    let list = list?;
    let hits = list
        .iter()
        .filter_map(|entry| {
            let object = entry.as_object()?;
            let url = field(object, &["url", "link", "href"]);
            if url.is_empty() {
                return None;
            }
            let title = field(object, &["title", "name", "heading"]);
            let snippet = field(object, &["snippet", "description", "content", "text"]);
            Some(Hit {
                title,
                url,
                snippet,
            })
        })
        .collect::<Vec<_>>();
    Some(hits)
}

impl Tool for WebSearchTool {
    /// Reads what an outsider wrote, so the loop labels the output.
    fn untrusted(&self) -> bool {
        true
    }

    /// Observing only: two of these may run at once without either seeing the
    /// other's half-finished work.
    fn parallel_safe(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "web_search".to_string(),
            description: "Search the web and return the hits as a list of title, URL and \
snippet.\n\n\
When to use: you do not know which page holds the answer. Follow up with web_fetch on \
the hits you want to read: the snippet is a summary, not evidence.\n\n\
The results are whatever the configured endpoint returns, reordered only to put a URL \
after its title. If the endpoint reports failure, that is an error; if it answers with \
a shape this tool does not recognise, the call reports bad_content and includes the \
first part of the body so you can see what it actually said."
                .to_string(),
            schema: json!({
                "type":"object",
                "properties":{
                    "query":{"type":"string","description":"What to search for."},
                    "count":{"type":"integer","description":"How many hits to ask for. Defaults to the endpoint's own default; values above 20 are clamped."}
                },
                "required":["query"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: SearchArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if args.query.trim().is_empty() {
            return Result::error(ERR_BAD_ARGS, "web_search: query must not be empty");
        }
        let count = args.count.unwrap_or(0).min(20);
        match self.hits(&args.query, count) {
            Ok(hits) => render_hits(hits, self.limits),
            Err(error) => error,
        }
    }
}

impl WebSearchTool {
    /// The hits behind the rendered list.
    ///
    /// `research` calls this directly so it can fetch and cite each result
    /// instead of parsing text back out of `call`'s output. Errors are the same
    /// tool results `call` returns: an endpoint that is down, rate-limited, or
    /// answering with an unrecognised shape is reported, never silently empty.
    pub(crate) fn hits(&self, query: &str, count: u32) -> std::result::Result<Vec<Hit>, Result> {
        match self.config.kind {
            SearchKind::Json => self.search_json(query, count),
            SearchKind::DuckDuckGo => self.search_duckduckgo(query, count),
            SearchKind::Bing => self.search_bing(query, count),
        }
    }

    fn search_json(&self, query: &str, count: u32) -> std::result::Result<Vec<Hit>, Result> {
        let mut payload = json!({ "query": query });
        if count > 0 {
            payload["count"] = json!(count);
        }
        let body = payload.to_string();

        let mut headers: Vec<(String, String)> = Vec::new();
        if !self.config.key.is_empty() {
            headers.push((
                "Authorization".to_string(),
                format!("Bearer {}", self.config.key),
            ));
        }

        let response = match self.client.post_json_with_headers(
            &self.config.endpoint,
            &headers,
            body.as_bytes(),
        ) {
            Ok(response) => response,
            Err(error) => {
                return Err(Result::error(
                    transport_code(error.message()),
                    error.message(),
                ));
            }
        };

        if !response.is_success() {
            return Err(Result::error(
                h_agent_net::status_slug(response.status),
                response.error_summary(),
            )
            .with_meta("status", json!(response.status)));
        }

        let text = response.text();
        let value: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(error) => {
                return Err(Result::error(
                    WEB_CODE_BAD_CONTENT,
                    format!("web_search: the endpoint did not return JSON ({error})"),
                )
                .with_meta("status", json!(response.status)));
            }
        };

        match parse_hits(&value) {
            Some(hits) => Ok(hits),
            None => {
                let head: String = text.chars().take(400).collect();
                Err(Result::error(
                    WEB_CODE_BAD_CONTENT,
                    format!(
                        "web_search: no result list in the answer; first 400 characters:\n{head}"
                    ),
                )
                .with_meta("status", json!(response.status)))
            }
        }
    }

    fn search_duckduckgo(&self, query: &str, count: u32) -> std::result::Result<Vec<Hit>, Result> {
        self.search_page(
            query,
            count,
            "https://html.duckduckgo.com/html/",
            None,
            "DuckDuckGo",
            duckduckgo_hits,
        )
    }

    fn search_bing(&self, query: &str, count: u32) -> std::result::Result<Vec<Hit>, Result> {
        self.search_page(
            query,
            count,
            "https://www.bing.com/search",
            Some("en-US,en;q=0.9"),
            "Bing",
            bing_hits,
        )
    }

    /// Fetch one HTML search-results page and parse the hits. DuckDuckGo and
    /// Bing differ only in default endpoint, the optional `Accept-Language`
    /// header, the parser and the provider name in errors.
    fn search_page(
        &self,
        query: &str,
        count: u32,
        default_endpoint: &str,
        accept_language: Option<&str>,
        provider: &str,
        parse: fn(&str) -> Vec<Hit>,
    ) -> std::result::Result<Vec<Hit>, Result> {
        let endpoint = if self.config.endpoint.is_empty() {
            default_endpoint
        } else {
            self.config.endpoint.as_str()
        };
        let separator = if endpoint.contains('?') { '&' } else { '?' };
        let url = format!(
            "{endpoint}{separator}q={}",
            h_agent_core::codec::percent_encode(query)
        );
        let mut headers = vec![
            (
                "User-Agent".to_string(),
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                 (KHTML, like Gecko) Chrome/124.0 Safari/537.36"
                    .to_string(),
            ),
            ("Accept".to_string(), "text/html".to_string()),
        ];
        if let Some(language) = accept_language {
            headers.push(("Accept-Language".to_string(), language.to_string()));
        }
        let response = match self.client.get_with_headers(&url, &headers) {
            Ok(response) => response,
            Err(error) => {
                return Err(Result::error(
                    transport_code(error.message()),
                    error.message(),
                ));
            }
        };
        if !response.is_success() {
            return Err(Result::error(
                h_agent_net::status_slug(response.status),
                response.error_summary(),
            )
            .with_meta("status", json!(response.status)));
        }
        let text = response.text();
        let mut hits = parse(&text);
        if hits.is_empty() {
            if text.to_ascii_lowercase().contains("no results") {
                return Ok(Vec::new());
            }
            let head: String = text.chars().take(400).collect();
            return Err(Result::error(
                WEB_CODE_BAD_CONTENT,
                format!(
                    "web_search: {provider} returned no result links (likely a bot check); \
                     first 400 characters:\n{head}"
                ),
            )
            .with_meta("status", json!(response.status)));
        }
        if count > 0 {
            hits.truncate(count as usize);
        }
        Ok(hits)
    }
}

fn render_hits(hits: Vec<Hit>, limits: Limits) -> Result {
    if hits.is_empty() {
        return Result::ok("no results").with_meta("count", json!(0));
    }
    let mut output = String::new();
    for (index, hit) in hits.iter().enumerate() {
        output.push_str(&format!("{}. {}\n   {}\n", index + 1, hit.title, hit.url));
        if !hit.snippet.is_empty() {
            output.push_str(&format!("   {}\n", hit.snippet));
        }
    }
    let (output, truncated) = truncate(&output, limits);
    let mut result = Result::ok(output).with_meta("count", json!(hits.len()));
    if truncated {
        result = result.with_meta("truncated", json!(true));
    }
    result
}

// ------------------------------------------------- DuckDuckGo HTML results

/// Read one attribute from an opening tag. Attribute names are ASCII.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(name) {
        let start = from + found;
        let before_ok = start == 0
            || !lower.as_bytes()[start - 1].is_ascii_alphanumeric()
                && lower.as_bytes()[start - 1] != b'-';
        let after = start + name.len();
        if before_ok && lower.as_bytes().get(after) == Some(&b'=') {
            let mut value_start = after + 1;
            while lower.as_bytes().get(value_start) == Some(&b' ') {
                value_start += 1;
            }
            let quote = *lower.as_bytes().get(value_start)?;
            if quote == b'"' || quote == b'\'' {
                let value_start = value_start + 1;
                if let Some(end) = tag[value_start..].find(quote as char) {
                    return Some(h_agent_net::to_text(&tag[value_start..value_start + end]));
                }
            }
        }
        from = start + name.len();
    }
    None
}

/// Turn one DuckDuckGo redirect href into the target URL.
fn duckduckgo_target(href: &str) -> String {
    let mut href = href.trim().to_string();
    if href.starts_with("//") {
        href.insert_str(0, "https:");
    }
    if let Some(rest) = href.split_once("uddg=").map(|(_, rest)| rest) {
        let encoded = rest.split('&').next().unwrap_or(rest);
        let decoded = h_agent_core::codec::percent_decode_form(encoded);
        if decoded.starts_with("http://") || decoded.starts_with("https://") {
            return decoded;
        }
    }
    href
}

/// Extract hit links and snippets from the HTML result page.
///
/// DuckDuckGo's public HTML page has been stable for years: one
/// `class="result__a"` anchor per hit, followed by a `class="result__snippet"`
/// anchor. This is deliberately a small scanner rather than an HTML parser: the
/// only thing it needs from the page is two class names and their href/text.
fn duckduckgo_hits(html: &str) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    let mut position = 0;
    while let Some(relative) = html[position..].find("<a ") {
        let start = position + relative;
        let Some(gt) = html[start..].find('>') else {
            break;
        };
        let tag_end = start + gt + 1;
        let tag = &html[start..tag_end];
        let Some(close) = html[tag_end..].find("</a>") else {
            break;
        };
        let inner = &html[tag_end..tag_end + close];
        let class = attribute(tag, "class").unwrap_or_default();
        if class.split_whitespace().any(|name| name == "result__a") {
            if let Some(href) = attribute(tag, "href") {
                let url = duckduckgo_target(&href);
                if url.starts_with("http://") || url.starts_with("https://") {
                    hits.push(Hit {
                        title: h_agent_net::to_text(inner).trim().to_string(),
                        url,
                        snippet: String::new(),
                    });
                }
            }
        } else if class
            .split_whitespace()
            .any(|name| name == "result__snippet")
        {
            if let Some(last) = hits.last_mut() {
                if last.snippet.is_empty() {
                    last.snippet = h_agent_net::to_text(inner).trim().to_string();
                }
            }
        }
        position = tag_end + close + 4;
    }
    hits
}

/// Extract hits from Bing's `li.b_algo` blocks.
///
/// Bing wraps outbound links in `/ck/a?...&u=a1<base64url>`; that wrapper is
/// unwrapped here so the model gets a usable URL. The snippet is the first
/// paragraph in the block, which is where Bing puts it for organic results.
fn bing_hits(html: &str) -> Vec<Hit> {
    let mut hits = Vec::new();
    let mut position = 0;
    while let Some(relative) = html[position..].find("b_algo") {
        let marker = position + relative;
        let start = html[..marker].rfind("<li").unwrap_or(marker);
        let end = html[marker..]
            .find("</li>")
            .map(|relative| marker + relative)
            .unwrap_or(html.len());
        let block = &html[start..end];
        if let Some(hit) = bing_hit(block) {
            hits.push(hit);
        }
        position = end.saturating_add(1);
    }
    hits
}

fn bing_hit(block: &str) -> Option<Hit> {
    let heading = block.find("<h2")?;
    let anchor = heading + block[heading..].find("<a ")?;
    let tag_end = anchor + block[anchor..].find('>')? + 1;
    let tag = &block[anchor..tag_end];
    let href = attribute(tag, "href")?;
    let url = bing_target(&href);
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let close = block[tag_end..].find("</a>")?;
    let title = h_agent_net::to_text(&block[tag_end..tag_end + close])
        .trim()
        .to_string();
    let snippet = block[tag_end + close..]
        .find("<p")
        .and_then(|start| {
            let start = tag_end + close + start;
            let open_end = start + block[start..].find('>')? + 1;
            let end = open_end + block[open_end..].find("</p>")?;
            Some(
                h_agent_net::to_text(&block[open_end..end])
                    .trim()
                    .to_string(),
            )
        })
        .unwrap_or_default();
    Some(Hit {
        title: if title.is_empty() { url.clone() } else { title },
        url,
        snippet,
    })
}

fn bing_target(href: &str) -> String {
    let href = href.replace("&amp;", "&");
    if href.contains("bing.com/ck/a") || href.starts_with("/ck/a") {
        if let Some((_, rest)) = href.split_once("u=") {
            let encoded = rest.split('&').next().unwrap_or(rest);
            let decoded = h_agent_core::codec::percent_decode_form(encoded);
            if let Some(encoded_url) = decoded.strip_prefix("a1") {
                if let Some(url) = h_agent_core::codec::base64_url_decode(encoded_url)
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
                {
                    return url;
                }
            }
        }
    }
    if href.starts_with("http://") || href.starts_with("https://") {
        return href;
    }
    String::new()
}
