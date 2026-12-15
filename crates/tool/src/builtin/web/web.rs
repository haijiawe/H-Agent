//! `web_fetch` and `web_search`: the two ways a turn reaches the public web.
//!
//! Both sit on `agent_evolution_net::Client`, which owns TLS, redirects, the deadline and
//! the byte budget. Nothing here parses HTML beyond turning it into text, and
//! nothing here decides that a non-2xx response is a failure: the status is data
//! the model reads, the same way a shell exit code is.

use std::sync::Arc;

use agent_evolution_llm::ToolSpec;
use serde_json::{json, Value};

use crate::contract::{decode_args, Call, Result, CODE_IO_ERROR, CODE_TIMEOUT, ERR_BAD_ARGS};
use crate::truncate::{truncate, Limits};
use crate::Tool;

/// The search endpoint answered with something that is not a result list.
pub const WEB_CODE_BAD_CONTENT: &str = "bad_content";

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

/// Where `web_search` sends its queries and what it authenticates with.
#[derive(Clone, Debug)]
pub struct SearchConfig {
    /// Wire shape the endpoint speaks.
    pub kind: SearchKind,
    /// Full URL of the endpoint. JSON uses `POST`; DuckDuckGo uses `GET`.
    pub endpoint: String,
    /// Sent as `Authorization: Bearer <key>` when non-empty.
    pub key: String,
}

/// Map a transport error to the code the model sees.
fn transport_code(message: &str) -> &'static str {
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
fn looks_like_html(content_type: Option<&str>, body: &str) -> bool {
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

#[derive(serde::Deserialize)]
struct FetchArgs {
    url: String,
    #[serde(default)]
    raw: bool,
}

/// Fetch one URL and return it as text.
pub struct WebFetchTool {
    limits: Limits,
    client: Arc<agent_evolution_net::Client>,
}

impl WebFetchTool {
    pub fn new(limits: Limits, client: Arc<agent_evolution_net::Client>) -> Self {
        Self { limits, client }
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
            description: "Fetch one URL over HTTP(S) and return its body as text.\n\n\
When to use: read a page or an API response you already have the address of. When you \
need to *find* an address, use web_search first: guessing a URL wastes a round trip.\n\n\
HTML is reduced to text (tags removed, script and style bodies dropped, entities \
decoded, blank lines collapsed). Anything else is returned as bytes decoded as UTF-8. \
Pass raw=true to keep the HTML source.\n\n\
Redirects are followed, up to five. A non-2xx status is not an error: the status line \
is the first line of the output and the call succeeds, so read it. Only a transport \
failure — DNS, TLS, connection, deadline — is an error.\n\n\
The body is capped (2 MiB by default) and the output is capped by the limits, so a \
huge page is truncated with the reason stated rather than silently cut."
                .to_string(),
            schema: json!({
                "type":"object",
                "properties":{
                    "url":{"type":"string","description":"Absolute http:// or https:// URL."},
                    "raw":{"type":"boolean","description":"Return the body unmodified instead of extracting text from HTML. Defaults to false."}
                },
                "required":["url"],
                "additionalProperties":false
            }),
        }
    }

    fn call(&self, call: Call) -> Result {
        let args: FetchArgs = match decode_args(&call) {
            Ok(args) => args,
            Err(result) => return result,
        };
        if !(args.url.starts_with("http://") || args.url.starts_with("https://")) {
            return Result::error(
                ERR_BAD_ARGS,
                "web_fetch: url must start with http:// or https://",
            );
        }

        let response = match self.client.get(&args.url) {
            Ok(response) => response,
            Err(error) => return Result::error(transport_code(error.message()), error.message()),
        };

        let body = response.text();
        let content_type = response.header("content-type");
        let rendered = if args.raw || !looks_like_html(content_type, &body) {
            body
        } else {
            agent_evolution_net::to_text(&body)
        };

        let mut output = format!("{} {}\n\n{}", response.status, response.url, rendered);
        if response.truncated {
            output.push_str("\n\n[truncated: the body exceeded the byte budget]");
        }
        let (output, truncated) = truncate(&output, self.limits);

        let mut result = Result::ok(output).with_meta("status", json!(response.status));
        result = result.with_meta("url", json!(response.url));
        if response.truncated || truncated {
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
struct Hit {
    title: String,
    url: String,
    snippet: String,
}

/// The `web_search` tool.
pub struct WebSearchTool {
    limits: Limits,
    client: Arc<agent_evolution_net::Client>,
    config: SearchConfig,
}

impl WebSearchTool {
    pub fn new(
        limits: Limits,
        client: Arc<agent_evolution_net::Client>,
        config: SearchConfig,
    ) -> Self {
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
fn parse_hits(value: &Value) -> Option<Vec<Hit>> {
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

        match self.config.kind {
            SearchKind::Json => self.search_json(&args.query, count),
            SearchKind::DuckDuckGo => self.search_duckduckgo(&args.query, count),
            SearchKind::Bing => self.search_bing(&args.query, count),
        }
    }
}

impl WebSearchTool {
    fn search_json(&self, query: &str, count: u32) -> Result {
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
            Err(error) => return Result::error(transport_code(error.message()), error.message()),
        };

        if !response.is_success() {
            return Result::error(
                agent_evolution_net::status_slug(response.status),
                response.error_summary(),
            )
            .with_meta("status", json!(response.status));
        }

        let text = response.text();
        let value: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(error) => {
                return Result::error(
                    WEB_CODE_BAD_CONTENT,
                    format!("web_search: the endpoint did not return JSON ({error})"),
                )
                .with_meta("status", json!(response.status));
            }
        };

        let hits = match parse_hits(&value) {
            Some(hits) => hits,
            None => {
                let head: String = text.chars().take(400).collect();
                return Result::error(
                    WEB_CODE_BAD_CONTENT,
                    format!(
                        "web_search: no result list in the answer; first 400 characters:\n{head}"
                    ),
                )
                .with_meta("status", json!(response.status));
            }
        };
        render_hits(hits, self.limits)
    }

    fn search_duckduckgo(&self, query: &str, count: u32) -> Result {
        let endpoint = if self.config.endpoint.is_empty() {
            "https://html.duckduckgo.com/html/"
        } else {
            self.config.endpoint.as_str()
        };
        let separator = if endpoint.contains('?') { '&' } else { '?' };
        let url = format!("{endpoint}{separator}q={}", percent_encode(query));
        let headers = vec![
            (
                "User-Agent".to_string(),
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                 (KHTML, like Gecko) Chrome/124.0 Safari/537.36"
                    .to_string(),
            ),
            ("Accept".to_string(), "text/html".to_string()),
        ];
        let response = match self.client.get_with_headers(&url, &headers) {
            Ok(response) => response,
            Err(error) => return Result::error(transport_code(error.message()), error.message()),
        };
        if !response.is_success() {
            return Result::error(
                agent_evolution_net::status_slug(response.status),
                response.error_summary(),
            )
            .with_meta("status", json!(response.status));
        }
        let text = response.text();
        let mut hits = duckduckgo_hits(&text);
        if hits.is_empty() {
            let lower = text.to_ascii_lowercase();
            if lower.contains("no results") || lower.contains("no results found") {
                return Result::ok("no results").with_meta("count", json!(0));
            }
            let head: String = text.chars().take(400).collect();
            return Result::error(
                WEB_CODE_BAD_CONTENT,
                format!(
                    "web_search: DuckDuckGo returned no result links (likely a bot check); \
                     first 400 characters:\n{head}"
                ),
            )
            .with_meta("status", json!(response.status));
        }
        if count > 0 {
            hits.truncate(count as usize);
        }
        render_hits(hits, self.limits)
    }

    fn search_bing(&self, query: &str, count: u32) -> Result {
        let endpoint = if self.config.endpoint.is_empty() {
            "https://www.bing.com/search"
        } else {
            self.config.endpoint.as_str()
        };
        let separator = if endpoint.contains('?') { '&' } else { '?' };
        let url = format!("{endpoint}{separator}q={}", percent_encode(query));
        let headers = vec![
            (
                "User-Agent".to_string(),
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                 (KHTML, like Gecko) Chrome/124.0 Safari/537.36"
                    .to_string(),
            ),
            ("Accept".to_string(), "text/html".to_string()),
            ("Accept-Language".to_string(), "en-US,en;q=0.9".to_string()),
        ];
        let response = match self.client.get_with_headers(&url, &headers) {
            Ok(response) => response,
            Err(error) => return Result::error(transport_code(error.message()), error.message()),
        };
        if !response.is_success() {
            return Result::error(
                agent_evolution_net::status_slug(response.status),
                response.error_summary(),
            )
            .with_meta("status", json!(response.status));
        }
        let text = response.text();
        let mut hits = bing_hits(&text);
        if hits.is_empty() {
            let lower = text.to_ascii_lowercase();
            if lower.contains("no results") || lower.contains("there are no results") {
                return Result::ok("no results").with_meta("count", json!(0));
            }
            let head: String = text.chars().take(400).collect();
            return Result::error(
                WEB_CODE_BAD_CONTENT,
                format!(
                    "web_search: Bing returned no result links (likely a bot check); \
                     first 400 characters:\n{head}"
                ),
            )
            .with_meta("status", json!(response.status));
        }
        if count > 0 {
            hits.truncate(count as usize);
        }
        render_hits(hits, self.limits)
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

/// Percent-encode a query for a URL. UTF-8 bytes, RFC 3986 unreserved set.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*byte as char)
            }
            b' ' => out.push_str("%20"),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Decode `%XX` sequences and `+` as a space. Invalid UTF-8 is replaced.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = &text[index + 1..index + 3];
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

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
                    return Some(agent_evolution_net::to_text(
                        &tag[value_start..value_start + end],
                    ));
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
        let decoded = percent_decode(encoded);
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
                        title: agent_evolution_net::to_text(inner).trim().to_string(),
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
                    last.snippet = agent_evolution_net::to_text(inner).trim().to_string();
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
    let title = agent_evolution_net::to_text(&block[tag_end..tag_end + close])
        .trim()
        .to_string();
    let snippet = block[tag_end + close..]
        .find("<p")
        .and_then(|start| {
            let start = tag_end + close + start;
            let open_end = start + block[start..].find('>')? + 1;
            let end = open_end + block[open_end..].find("</p>")?;
            Some(
                agent_evolution_net::to_text(&block[open_end..end])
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
            let decoded = percent_decode(encoded);
            if let Some(encoded_url) = decoded.strip_prefix("a1") {
                if let Some(url) = base64url_decode(encoded_url)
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

fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => u32::from(byte - b'A'),
            b'a'..=b'z' => u32::from(byte - b'a') + 26,
            b'0'..=b'9' => u32::from(byte - b'0') + 52,
            b'-' => 62,
            b'_' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}
