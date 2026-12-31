//! HTML to text, without a parser dependency.
//!
//! The tool that fetches a page hands the model text, not markup: a 300 KB
//! article is 30 KB of prose and 270 KB of attributes, and the model pays for
//! both. This is not an HTML parser and does not pretend to be one — it removes
//! what cannot be prose (`script`, `style`, comments), turns block boundaries
//! into newlines, drops the remaining tags, and decodes the entities that
//! actually appear in text.

/// Elements whose entire content is not prose.
const DROPPED_ELEMENTS: [&str; 6] = ["script", "style", "noscript", "template", "svg", "iframe"];

/// Tags that start a new line when they open or close.
const BLOCK_TAGS: [&str; 22] = [
    "p",
    "div",
    "br",
    "li",
    "tr",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "section",
    "article",
    "header",
    "footer",
    "blockquote",
    "pre",
    "table",
    "ul",
    "ol",
    "nav",
    "form",
];

/// Convert a document to readable text.
pub fn to_text(html: &str) -> String {
    render_text(&drop_elements(html))
}

/// Optional roles whose elements are site chrome rather than article prose.
const BOILERPLATE_TAGS: [&str; 4] = ["nav", "footer", "aside", "form"];

/// Reduce an HTML page to its main prose, for research excerpts.
///
/// Semantic `<article>` blocks win; otherwise `<main>`; otherwise the document
/// without site chrome (`nav`, `footer`, `aside`, `form`). This is a heuristic
/// without a DOM dependency: it never invents text, it only chooses which
/// existing prose survives, and falls back to [`to_text`] on pages with no
/// recognized container. Inline tags and entities are rendered like [`to_text`].
pub fn article_text(html: &str) -> String {
    let cleaned = drop_elements(html);
    for tag in ["article", "main"] {
        let blocks = element_blocks(&cleaned, tag);
        let mut rendered = Vec::new();
        for block in blocks {
            let stripped_block = drop_named_elements(block, &BOILERPLATE_TAGS);
            let text = to_text(&stripped_block);
            if !text.trim().is_empty() {
                rendered.push(text);
            }
        }
        if !rendered.is_empty() {
            return rendered.join("\n\n");
        }
    }
    let stripped = drop_named_elements(&cleaned, &BOILERPLATE_TAGS);
    to_text(&stripped)
}

/// Estimate how useful a fetched page is as a source, from 0 to 10.
///
/// This is a page-level heuristic over the raw HTML and the extracted prose,
/// not a semantic judgement: prose length, paragraph and heading structure,
/// semantic containers, publication hints, and a penalty for link-farm pages
/// that are mostly anchors. `None` HTML (plain text, PDF) is scored only on
/// the text length.
pub fn page_quality(html: Option<&str>, text: &str) -> u8 {
    let chars = text.chars().count();
    let mut score: i32 = 0;
    if chars >= 1_500 {
        score += 3;
    } else if chars >= 600 {
        score += 2;
    } else if chars >= 200 {
        score += 1;
    } else if chars < 120 {
        score -= 2;
    }
    if let Some(html) = html {
        let lower = html.to_ascii_lowercase();
        let count = |needle: &str| lower.matches(needle).count();
        if count("<article") > 0 {
            score += 2;
        } else if count("<main") > 0 {
            score += 1;
        }
        if count("<h1") + count("<h2") > 0 {
            score += 1;
        }
        if count("<h3") > 0 {
            score += 1;
        }
        if count("<p") >= 3 {
            score += 1;
        }
        if lower.contains("<time") || lower.contains("published_time") {
            score += 1;
        }
        let anchors = count("<a ");
        let paragraphs = count("<p").max(1);
        if anchors > 40 && anchors > paragraphs * 8 {
            score -= 2;
        }
        if lower.contains("<nav") && chars < 300 {
            score -= 1;
        }
    } else if chars >= 1_500 {
        score += 1;
    }
    score.clamp(0, 10) as u8
}

/// Human-readable bucket for a [`page_quality`] score.
pub fn quality_label(score: u8) -> &'static str {
    match score {
        8..=10 => "high",
        5..=7 => "medium",
        _ => "low",
    }
}

fn render_text(without_dropped: &str) -> String {
    let mut text = String::with_capacity(without_dropped.len());
    let mut chars = without_dropped.chars().peekable();
    let mut in_tag = false;
    let mut tag = String::new();

    while let Some(ch) = chars.next() {
        match ch {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' if in_tag => {
                in_tag = false;
                let name = tag_name(&tag);
                if BLOCK_TAGS.contains(&name.as_str()) {
                    text.push('\n');
                }
                if name == "td" || name == "th" {
                    text.push(' ');
                }
                // A `<a href>` is prose; the URL is not, unless the caller asks.
                if !tag.starts_with('/') && name == "li" {
                    text.push_str("- ");
                }
            }
            _ if in_tag => tag.push(ch),
            '&' => {
                // The decoder returns the literal `&` itself when it could not
                // read an entity, so there is nothing extra to push here.
                let (decoded, _consumed) = decode_entity(&mut chars);
                text.push_str(&decoded);
            }
            _ => text.push(ch),
        }
    }

    collapse(&text)
}

/// Remove the content of elements that never hold prose.
fn drop_elements(html: &str) -> String {
    drop_named_elements(html, &DROPPED_ELEMENTS)
}

/// Remove every element named in `names`, including its body.
fn drop_named_elements(html: &str, names: &[&str]) -> String {
    let mut out = String::with_capacity(html.len());
    let lower = html.to_ascii_lowercase();
    let mut index = 0usize;
    while index < html.len() {
        // Find the next opening tag of a dropped element.
        let next = names
            .iter()
            .filter_map(|name| {
                let needle = format!("<{name}");
                lower[index..]
                    .find(&needle)
                    .map(|offset| (index + offset, *name))
            })
            .min_by_key(|(position, _)| *position);
        let Some((start, name)) = next else {
            out.push_str(&html[index..]);
            break;
        };
        out.push_str(&html[index..start]);
        let close = format!("</{name}");
        match lower[start..].find(&close) {
            Some(offset) => {
                let after = start + offset;
                match lower[after..].find('>') {
                    Some(end) => index = after + end + 1,
                    None => break,
                }
            }
            None => break,
        }
    }
    out
}

/// Complete top-level `<tag>...</tag>` blocks in order. Nested blocks of the
/// same name stay inside their outer block, so they are not counted twice.
fn element_blocks<'a>(html: &'a str, tag: &str) -> Vec<&'a str> {
    let lower = html.to_ascii_lowercase();
    let open_prefix = format!("<{tag}");
    let close_prefix = format!("</{tag}");
    let mut blocks = Vec::new();
    let mut cursor = 0usize;
    let mut depth = 0usize;
    let mut block_start = 0usize;

    while cursor < lower.len() {
        let next_open = next_tag(&lower, &open_prefix, cursor);
        let next_close = next_tag(&lower, &close_prefix, cursor);
        let open_first = match (next_open, next_close) {
            (Some(open), Some(close)) => open < close,
            (Some(_), None) => true,
            _ => false,
        };
        if open_first {
            let position = next_open.unwrap_or(cursor);
            if depth == 0 {
                block_start = position;
            }
            depth += 1;
            cursor = position + open_prefix.len();
        } else if let Some(position) = next_close {
            cursor = position + close_prefix.len();
            if depth > 0 {
                depth -= 1;
                if depth == 0 {
                    if let Some(offset) = lower[cursor..].find('>') {
                        let end = cursor + offset + 1;
                        blocks.push(&html[block_start..end]);
                        cursor = end;
                    }
                }
            }
        } else {
            break;
        }
    }
    blocks
}

/// Position of the next `<prefix` whose name ends at a tag boundary.
fn next_tag(lower: &str, prefix: &str, from: usize) -> Option<usize> {
    let bytes = lower.as_bytes();
    let mut cursor = from;
    while cursor < lower.len() {
        let offset = lower[cursor..].find(prefix)?;
        let position = cursor + offset;
        let after = position + prefix.len();
        let boundary = bytes
            .get(after)
            .is_some_and(|byte| byte.is_ascii_whitespace() || *byte == b'>' || *byte == b'/');
        if boundary {
            return Some(position);
        }
        cursor = position + 1;
    }
    None
}

/// The local name of a tag, lowercased: `a href="x"` → `a`, `/p` → `p`.
fn tag_name(tag: &str) -> String {
    let trimmed = tag.trim_start_matches('/').trim_start();
    trimmed
        .split(|c: char| c.is_whitespace() || c == '/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Decode one entity. Returns the replacement and how many input chars were
/// consumed (0 when the `&` was literal).
fn decode_entity(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> (String, usize) {
    let mut name = String::new();
    let mut consumed: usize = 0;
    // Entities are short; stop early rather than scanning the document.
    while consumed < 10 {
        let Some(&ch) = chars.peek() else { break };
        if ch == ';' {
            chars.next();
            consumed += 1;
            break;
        }
        if !ch.is_ascii_alphanumeric() && ch != '#' {
            break;
        }
        name.push(ch);
        chars.next();
        consumed += 1;
    }
    if consumed == 0 || !name.ends_with(|c: char| c.is_ascii_alphanumeric()) && !name.is_empty() {
        return ("&".to_string() + &name, consumed.saturating_sub(1));
    }
    let decoded = match name.as_str() {
        "amp" => Some("&"),
        "lt" => Some("<"),
        "gt" => Some(">"),
        "quot" => Some("\""),
        "apos" => Some("'"),
        "nbsp" => Some(" "),
        "mdash" => Some("—"),
        "ndash" => Some("–"),
        "hellip" => Some("…"),
        "copy" => Some("©"),
        "reg" => Some("®"),
        "trade" => Some("™"),
        "lsquo" => Some("'"),
        "rsquo" => Some("'"),
        "ldquo" => Some("\""),
        "rdquo" => Some("\""),
        "middot" => Some("·"),
        "laquo" => Some("«"),
        "raquo" => Some("»"),
        "deg" => Some("°"),
        "euro" => Some("€"),
        "pound" => Some("£"),
        "yen" => Some("¥"),
        "times" => Some("×"),
        "larr" => Some("←"),
        "rarr" => Some("→"),
        _ => numeric_entity(&name),
    };
    match decoded {
        Some(text) => (text.to_string(), consumed),
        None => ("&".to_string() + &name, consumed),
    }
}

/// `#233` / `#xE9` style entities.
fn numeric_entity(name: &str) -> Option<&'static str> {
    let digits = name.strip_prefix('#')?;
    let code = match digits.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => digits.parse::<u32>().ok()?,
    };
    // Only the handful that appear in prose; everything else is dropped rather
    // than guessed, because a wrong character changes meaning.
    Some(match code {
        0x00A0 => " ",
        0x2013 => "–",
        0x2014 => "—",
        0x2018 | 0x2019 => "'",
        0x201C | 0x201D => "\"",
        0x2026 => "…",
        _ => return None,
    })
}

/// Collapse runs of blank space: spaces and tabs become one space, three or more
/// newlines become two, and every line is trimmed at the end.
fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    let mut newlines = 0usize;
    for ch in text.chars() {
        match ch {
            '\r' => {}
            '\n' => {
                space = false;
                newlines += 1;
                if newlines <= 2 {
                    out.push('\n');
                }
            }
            ' ' | '\t' | '\u{000C}' => {
                if newlines > 0 {
                    continue;
                }
                if !space && !out.ends_with('\n') && !out.is_empty() {
                    out.push(' ');
                    space = true;
                }
            }
            other => {
                space = false;
                newlines = 0;
                out.push(other);
            }
        }
    }
    // Trim each line's trailing spaces.
    out.lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_markup_and_keeps_prose() {
        let html = "<html><head><title>T</title><style>p{color:red}</style></head><body><h1>Hello</h1><p>World &amp; friends.</p></body></html>";
        let text = to_text(html);
        assert!(text.contains("Hello"));
        assert!(text.contains("World & friends."));
        assert!(!text.contains("color:red"));
        assert!(!text.contains('<'));
    }

    #[test]
    fn drops_script_bodies_that_contain_markup() {
        let html =
            "<p>before</p><script>if (a < b) { document.write('<p>no</p>') }</script><p>after</p>";
        let text = to_text(html);
        assert_eq!(text, "before\n\nafter");
    }

    #[test]
    fn turns_list_items_into_bullets_and_cells_into_spaces() {
        let html = "<ul><li>one</li><li>two</li></ul><table><tr><td>a</td><td>b</td></tr></table>";
        let text = to_text(html);
        assert!(text.contains("- one"));
        assert!(text.contains("- two"));
        assert!(text.contains("a b"));
    }

    #[test]
    fn decodes_the_entities_that_appear_in_prose() {
        assert_eq!(
            to_text("<p>a&nbsp;b &lt;c&gt; &#8212; d&hellip;</p>"),
            "a b <c> — d…"
        );
    }

    #[test]
    fn a_literal_ampersand_survives() {
        assert_eq!(to_text("<p>AT&T and R&D</p>"), "AT&T and R&D");
        assert_eq!(to_text("<p>100% & 50%</p>"), "100% & 50%");
    }

    #[test]
    fn collapses_blank_runs() {
        let text = to_text("<div>a</div>\n\n\n\n<div>b</div>");
        assert_eq!(text, "a\n\nb");
    }

    #[test]
    fn empty_input_is_empty_output() {
        assert_eq!(to_text(""), "");
        assert_eq!(to_text("<p></p>"), "");
    }

    #[test]
    fn article_text_prefers_article_over_site_chrome() {
        let html = "<html><body><nav>Home Pricing</nav><article><h1>Title</h1><p>Real prose.</p><nav>Share</nav></article><aside>Related links</aside><footer>Copyright</footer></body></html>";
        let text = article_text(html);
        assert!(text.contains("Title"));
        assert!(text.contains("Real prose."));
        assert!(!text.contains("Home Pricing"));
        assert!(!text.contains("Share"));
        assert!(!text.contains("Related links"));
        assert!(!text.contains("Copyright"));
    }

    #[test]
    fn article_text_uses_main_without_article() {
        let html = "<header>Site</header><main><p>Main body.</p></main><aside>Ads</aside>";
        let text = article_text(html);
        assert_eq!(text, "Main body.");
    }

    #[test]
    fn article_text_strips_boilerplate_without_semantic_containers() {
        let html = "<div><nav>Menu</nav><div><p>Keep this.</p></div><form>Search</form><footer>Foot</footer><aside>Side</aside></div>";
        assert_eq!(article_text(html), "Keep this.");
    }

    #[test]
    fn article_text_does_not_double_count_nested_articles() {
        let html = "<article><p>Outer</p><article><p>Inner</p></article></article><article><p>Second</p></article>";
        let text = article_text(html);
        assert_eq!(text.matches("Inner").count(), 1);
        assert!(text.contains("Outer"));
        assert!(text.contains("Second"));
    }

    #[test]
    fn article_text_falls_back_when_container_is_empty() {
        let html = "<article></article><main><p>Fallback body.</p></main>";
        assert_eq!(article_text(html), "Fallback body.");
    }

    #[test]
    fn page_quality_rewards_structure_and_penalizes_link_farms() {
        let body = "Substantive prose about a topic. ".repeat(40);
        let good = format!(
            "<article><h1>Title</h1><p>{body}</p><p>{body}</p><p>{body}</p><time>2026-01-01</time></article>"
        );
        let good_score = page_quality(Some(&good), &article_text(&good));
        assert!(good_score >= 8, "good score: {good_score}");
        assert_eq!(quality_label(good_score), "high");

        let links = (0..60)
            .map(|index| format!("<a href=\"/{index}\">link {index}</a>"))
            .collect::<String>();
        let farm = format!("<nav>{links}</nav><p>short</p>");
        let farm_score = page_quality(Some(&farm), "short");
        assert!(farm_score <= 2, "farm score: {farm_score}");
        assert_eq!(quality_label(farm_score), "low");

        assert!(page_quality(None, &body.repeat(4)) >= 4);
        assert_eq!(page_quality(None, "tiny"), 0);
    }
}
