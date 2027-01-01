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
/// The extraction is a dependency-free static Readability implementation over
/// a tolerant element tree:
///
/// 1. Script/style/template/comments are removed, then global site chrome
///    (`nav`, `footer`, `aside`, `form`) is stripped.
/// 2. Semantic `<article>` blocks win; otherwise `<main>`; outermost matching
///    elements are rendered in document order with negative class/id widgets
///    (share, related, comments, ads) removed from inside them.
/// 3. Without a semantic container, paragraph prose is scored and propagated
///    to parent and grandparent containers with Readability tag weights,
///    paragraph content score (commas + length) and class/id hints. The best
///    candidate plus qualifying siblings (same section split across sibling
///    blocks, matching class, or comparable score) becomes the article body;
///    negatively labelled containers lose to any non-negative candidate.
/// 4. If no block carries enough paragraph prose, the earlier structural
///    heuristic is tried, then the whole cleaned page is rendered as a last
///    resort for pages without recognizable article structure.
///
/// It never invents text, only chooses which existing prose survives. It does
/// not execute scripts, so script-built DOMs and Shadow DOM are out of scope.
pub fn article_text(html: &str) -> String {
    let cleaned = drop_elements(html);
    let stripped = drop_named_elements(&cleaned, &BOILERPLATE_TAGS);
    let nodes = parse_tree(&stripped);
    for tag in ["article", "main"] {
        let mut rendered = Vec::new();
        for id in outermost_elements(&nodes, tag) {
            let text = render_cleaned_subtree(&stripped, &nodes, id);
            if !text.trim().is_empty() {
                rendered.push(text);
            }
        }
        if !rendered.is_empty() {
            return rendered.join("\n\n");
        }
    }
    if let Some(blocks) = select_readability_blocks(&stripped, &nodes) {
        let mut rendered = Vec::new();
        for id in blocks {
            let text = render_cleaned_subtree(&stripped, &nodes, id);
            if !text.trim().is_empty() {
                rendered.push(text);
            }
        }
        if !rendered.is_empty() {
            return rendered.join("\n\n");
        }
    }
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
    drop_named_elements(&drop_comments(html), &DROPPED_ELEMENTS)
}

/// Remove `<!-- ... -->` comments so their text never reaches extraction.
fn drop_comments(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut index = 0usize;
    while index < html.len() {
        let Some(offset) = html[index..].find("<!--") else {
            out.push_str(&html[index..]);
            break;
        };
        let start = index + offset;
        out.push_str(&html[index..start]);
        let after = start + 4;
        match html[after..].find("-->") {
            Some(end) => index = after + end + 3,
            None => break,
        }
    }
    out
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

/// HTML elements that have no closing tag.
const VOID_TAGS: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// One element in the tolerant prose tree. Offsets point into the cleaned
/// string the tree was parsed from, so a candidate can be rendered without
/// allocating a copy of its whole subtree.
struct ElementNode<'a> {
    tag: String,
    /// Raw attributes after the tag name (used for class/id hints).
    attrs: &'a str,
    /// Parent node id; the root is its own parent.
    parent: usize,
    /// Offset of the opening `<`.
    open_start: usize,
    /// Offset just after the opening tag.
    inner_start: usize,
    /// Offset of the closing tag (or end of input for unclosed elements).
    inner_end: usize,
    /// Offset just after the closing tag (or end of input).
    close_end: usize,
    children: Vec<usize>,
}

/// Build a tolerant element tree. Unmatched closing tags are ignored and
/// unclosed elements end at the closing tag of their nearest open ancestor,
/// which is enough for scoring real pages without a full HTML5 parser.
fn parse_tree(html: &str) -> Vec<ElementNode<'_>> {
    let mut nodes = vec![ElementNode {
        tag: "#root".to_string(),
        attrs: "",
        parent: 0,
        open_start: 0,
        inner_start: 0,
        inner_end: html.len(),
        close_end: html.len(),
        children: Vec::new(),
    }];
    let mut stack = vec![0usize];
    let bytes = html.as_bytes();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if bytes[cursor] != b'<' {
            cursor += 1;
            continue;
        }
        if html[cursor..].starts_with("<!--") {
            match html[cursor + 4..].find("-->") {
                Some(offset) => cursor += 4 + offset + 3,
                None => break,
            }
            continue;
        }
        if html[cursor..].starts_with("<!") || html[cursor..].starts_with("<?") {
            match html[cursor..].find('>') {
                Some(offset) => cursor += offset + 1,
                None => break,
            }
            continue;
        }
        let tag_start = cursor;
        let Some(end) = find_tag_end(html, cursor + 1) else {
            break;
        };
        let inside = &html[cursor + 1..end];
        cursor = end + 1;
        let trimmed = inside.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(closing) = trimmed.strip_prefix('/') {
            let name = tag_name(closing);
            if let Some(position) = stack
                .iter()
                .rposition(|&id| nodes[id].tag.eq_ignore_ascii_case(&name))
            {
                if position > 0 {
                    let ids: Vec<usize> = stack.drain(position..).collect();
                    for id in ids {
                        nodes[id].inner_end = tag_start;
                        nodes[id].close_end = cursor;
                    }
                }
            }
            continue;
        }
        let (name, attrs, self_closing) = parse_open_tag(trimmed);
        if name.is_empty() || name.starts_with('!') || name.starts_with('?') {
            continue;
        }
        let parent = *stack.last().unwrap_or(&0);
        let id = nodes.len();
        nodes.push(ElementNode {
            tag: name.clone(),
            attrs,
            parent,
            open_start: tag_start,
            inner_start: cursor,
            inner_end: html.len(),
            close_end: html.len(),
            children: Vec::new(),
        });
        nodes[parent].children.push(id);
        if self_closing || VOID_TAGS.contains(&name.as_str()) {
            nodes[id].inner_end = cursor;
            nodes[id].close_end = cursor;
        } else {
            stack.push(id);
        }
    }
    nodes
}

/// End offset of the `>` closing a tag, ignoring `>` inside quoted attributes.
fn find_tag_end(html: &str, from: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut quote: Option<u8> = None;
    let mut cursor = from;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        match quote {
            Some(mark) => {
                if byte == mark {
                    quote = None;
                }
            }
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'>' => return Some(cursor),
                _ => {}
            },
        }
        cursor += 1;
    }
    None
}

fn parse_open_tag(tag: &str) -> (String, &str, bool) {
    let tag = tag.trim();
    let split = tag.find(char::is_whitespace).unwrap_or(tag.len());
    let name = tag[..split].trim().to_ascii_lowercase();
    let mut rest = tag[split..].trim();
    let self_closing = rest.ends_with('/');
    if self_closing {
        rest = rest.trim_end_matches('/').trim_end();
    }
    (name, rest, self_closing)
}

/// Outermost elements named `tag`, in document order. A nested match stays
/// inside its matched ancestor and is not returned a second time.
fn outermost_elements(nodes: &[ElementNode<'_>], tag: &str) -> Vec<usize> {
    fn walk(nodes: &[ElementNode<'_>], id: usize, tag: &str, out: &mut Vec<usize>) {
        for &child in &nodes[id].children {
            if nodes[child].tag.eq_ignore_ascii_case(tag) {
                out.push(child);
            } else {
                walk(nodes, child, tag, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(nodes, 0, tag, &mut out);
    out
}

#[derive(Clone, Copy, Default)]
struct ElementStats {
    text_chars: usize,
    para_chars: usize,
    link_chars: usize,
    commas: usize,
    paragraphs: usize,
}

fn is_paragraph_tag(tag: &str) -> bool {
    matches!(tag, "p" | "pre" | "blockquote")
}

fn element_stats(
    html: &str,
    nodes: &[ElementNode<'_>],
    id: usize,
    memo: &mut Vec<Option<ElementStats>>,
) -> ElementStats {
    if let Some(stats) = memo[id] {
        return stats;
    }
    let node = &nodes[id];
    let mut direct = String::new();
    let mut cursor = node.inner_start;
    for &child in &node.children {
        let child_node = &nodes[child];
        if child_node.open_start >= cursor && child_node.open_start <= node.inner_end {
            direct.push_str(&html[cursor..child_node.open_start]);
            cursor = child_node.close_end.min(node.inner_end).max(cursor);
        }
    }
    if cursor < node.inner_end {
        direct.push_str(&html[cursor..node.inner_end]);
    }
    let rendered = render_text(&direct);
    let own_text = rendered.chars().count();
    let mut stats = ElementStats {
        text_chars: own_text,
        commas: rendered
            .chars()
            .filter(|ch| matches!(ch, ',' | '，'))
            .count(),
        para_chars: 0,
        link_chars: 0,
        paragraphs: 0,
    };
    for &child in &node.children {
        let child_stats = element_stats(html, nodes, child, memo);
        stats.text_chars += child_stats.text_chars;
        stats.commas += child_stats.commas;
        stats.para_chars += child_stats.para_chars;
        stats.link_chars += child_stats.link_chars;
        stats.paragraphs += child_stats.paragraphs;
    }
    if node.tag == "a" {
        stats.link_chars = stats.text_chars;
    }
    if is_paragraph_tag(&node.tag) {
        stats.para_chars = stats.text_chars;
        stats.paragraphs += 1;
    }
    memo[id] = Some(stats);
    stats
}

fn is_candidate_tag(tag: &str) -> bool {
    matches!(
        tag,
        "article" | "main" | "div" | "section" | "td" | "th" | "blockquote" | "pre" | "body"
    )
}

/// Elements removed from inside an extracted article even when they sit in a
/// semantic `<article>` block.
const CONTENT_DROP_TAGS: [&str; 13] = [
    "script", "style", "noscript", "template", "svg", "iframe", "nav", "footer", "aside", "form",
    "button", "select", "textarea",
];

/// Extract only `class` and `id` attribute values so an unrelated attribute
/// such as `href="/article/content"` cannot influence scoring.
fn class_id_text(attrs: &str) -> String {
    let bytes = attrs.as_bytes();
    let mut out = String::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        while cursor < bytes.len() && (bytes[cursor].is_ascii_whitespace() || bytes[cursor] == b'/')
        {
            cursor += 1;
        }
        let name_start = cursor;
        while cursor < bytes.len()
            && (bytes[cursor].is_ascii_alphanumeric()
                || matches!(bytes[cursor], b'-' | b'_' | b':'))
        {
            cursor += 1;
        }
        if cursor == name_start {
            cursor = (cursor + 1).min(bytes.len());
            continue;
        }
        let name = &attrs[name_start..cursor];
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] != b'=' {
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        let value_start;
        let value_end;
        if cursor < bytes.len() && matches!(bytes[cursor], b'"' | b'\'') {
            let quote = bytes[cursor];
            cursor += 1;
            value_start = cursor;
            while cursor < bytes.len() && bytes[cursor] != quote {
                cursor += 1;
            }
            value_end = cursor;
            if cursor < bytes.len() {
                cursor += 1;
            }
        } else {
            value_start = cursor;
            while cursor < bytes.len() && !bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            value_end = cursor;
        }
        if name.eq_ignore_ascii_case("class") || name.eq_ignore_ascii_case("id") {
            out.push(' ');
            out.push_str(&attrs[value_start..value_end]);
        }
    }
    out
}

/// Readability-style class/id hints: prose containers get a small bonus, while
/// comments, navigation, sidebars, ads and share widgets are pushed down.
fn class_weight(attrs: &str) -> f64 {
    const POSITIVE: [&str; 12] = [
        "article", "content", "entry", "hentry", "main", "page", "post", "prose", "story",
        "markdown", "body", "text",
    ];
    const NEGATIVE: [&str; 26] = [
        "comment",
        "footer",
        "sidebar",
        "nav",
        "menu",
        "advert",
        "promo",
        "share",
        "social",
        "related",
        "recommend",
        "breadcrumb",
        "popup",
        "modal",
        "banner",
        "cookie",
        "sponsor",
        "skyscraper",
        "disqus",
        "shoutbox",
        "supplemental",
        "pagination",
        "pager",
        "gdpr",
        "rss",
        "extra",
    ];
    let lower = class_id_text(attrs).to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    let matches = |words: &[&str]| -> usize {
        tokens
            .iter()
            .filter(|token| {
                words.iter().any(|word| {
                    **token == *word || (token.len() > word.len() && token.starts_with(word))
                })
            })
            .count()
    };
    let positive = matches(&POSITIVE).min(2) as f64;
    let negative = matches(&NEGATIVE).min(2) as f64;
    positive * 25.0 - negative * 150.0
}

fn is_better_candidate(
    candidate: (usize, f64, usize),
    current: Option<(usize, f64, usize)>,
) -> bool {
    match current {
        None => true,
        Some((_, best_score, best_chars)) => {
            candidate.1 > best_score + 0.001
                || ((candidate.1 - best_score).abs() <= 0.001 && candidate.2 < best_chars)
        }
    }
}

fn candidate_base_score(node: &ElementNode<'_>) -> f64 {
    let tag_score = match node.tag.as_str() {
        "article" | "main" => 10.0,
        "div" | "section" => 5.0,
        "pre" | "td" | "th" | "blockquote" => 3.0,
        "address" | "ol" | "ul" | "dl" | "dd" | "dt" | "li" | "form" => -3.0,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => -5.0,
        _ => 0.0,
    };
    tag_score + class_weight(node.attrs)
}

fn should_drop_in_content(node: &ElementNode<'_>) -> bool {
    CONTENT_DROP_TAGS.contains(&node.tag.as_str()) || class_weight(node.attrs) < -50.0
}

/// Render a subtree with negative class/id widgets removed, then reduce the
/// filtered markup to text.
fn render_cleaned_subtree(html: &str, nodes: &[ElementNode<'_>], id: usize) -> String {
    let mut filtered = String::new();
    append_cleaned_children(html, nodes, id, &mut filtered);
    to_text(&filtered)
}

fn append_cleaned_children(html: &str, nodes: &[ElementNode<'_>], id: usize, out: &mut String) {
    let root = &nodes[id];
    let end = root.inner_end.min(html.len());
    let mut cursor = root.inner_start.min(end);
    for &child in &root.children {
        let child_node = &nodes[child];
        if child_node.open_start < cursor || child_node.open_start > end {
            continue;
        }
        out.push_str(&html[cursor..child_node.open_start]);
        let child_end = child_node.close_end.min(end).max(cursor);
        cursor = child_end;
        if should_drop_in_content(child_node) {
            continue;
        }
        if child_node.children.is_empty() {
            out.push_str(&html[child_node.open_start..child_end]);
        } else {
            let inner_start = child_node.inner_start.min(end).max(child_node.open_start);
            out.push_str(&html[child_node.open_start..inner_start]);
            append_cleaned_children(html, nodes, child, out);
            let close_start = child_node.inner_end.min(end).max(inner_start);
            let close_end = child_node.close_end.min(end).max(close_start);
            out.push_str(&html[close_start..close_end]);
        }
    }
    if cursor < end {
        out.push_str(&html[cursor..end]);
    }
}

/// Pick the article body plus qualifying sibling blocks using classic
/// Readability paragraph propagation. Falls back to the structural heuristic
/// for pages whose prose is not wrapped in paragraph tags.
fn select_readability_blocks(html: &str, nodes: &[ElementNode<'_>]) -> Option<Vec<usize>> {
    let mut memo = vec![None; nodes.len()];
    let mut scores: Vec<Option<f64>> = vec![None; nodes.len()];
    for id in 1..nodes.len() {
        if is_candidate_tag(&nodes[id].tag) {
            scores[id] = Some(candidate_base_score(&nodes[id]));
        }
    }
    for id in 1..nodes.len() {
        if !matches!(nodes[id].tag.as_str(), "p" | "pre" | "blockquote") {
            continue;
        }
        let stats = element_stats(html, nodes, id, &mut memo);
        if stats.text_chars < 25 {
            continue;
        }
        let density = if stats.text_chars > 0 {
            stats.link_chars as f64 / stats.text_chars as f64
        } else {
            0.0
        };
        if density > 0.5 {
            continue;
        }
        let content_score = 1.0 + stats.commas as f64 + (stats.text_chars as f64 / 100.0).min(3.0);
        let parent = nodes[id].parent;
        if parent == 0 {
            continue;
        }
        if is_candidate_tag(&nodes[parent].tag) {
            *scores[parent].get_or_insert(0.0) += content_score;
        }
        let grandparent = nodes[parent].parent;
        if grandparent != 0 && is_candidate_tag(&nodes[grandparent].tag) {
            *scores[grandparent].get_or_insert(0.0) += content_score * 0.5;
        }
    }
    let mut best_positive: Option<(usize, f64, usize)> = None;
    let mut best_any: Option<(usize, f64, usize)> = None;
    for id in 1..nodes.len() {
        let Some(mut score) = scores[id] else {
            continue;
        };
        let node = &nodes[id];
        let stats = element_stats(html, nodes, id, &mut memo);
        if stats.para_chars < 60 {
            continue;
        }
        let text = stats.text_chars as f64;
        let density = if text > 0.0 {
            stats.link_chars as f64 / text
        } else {
            0.0
        };
        if density > 0.5 {
            score *= 0.2;
        } else if density > 0.25 {
            score -= 25.0;
        }
        let candidate = (id, score, stats.text_chars);
        if is_better_candidate(candidate, best_any) {
            best_any = Some(candidate);
        }
        if class_weight(node.attrs) >= 0.0 && is_better_candidate(candidate, best_positive) {
            best_positive = Some(candidate);
        }
    }
    if let Some((primary, _, _)) = best_positive.or(best_any) {
        let blocks = aggregate_siblings(html, nodes, &scores, &mut memo, primary);
        return Some(blocks);
    }
    select_main_block_heuristic(html, nodes).map(|id| vec![id])
}

/// Include sibling blocks around the top candidate: same class name, a score
/// at least 20% of the best candidate, or an uncounted positive-class block.
fn aggregate_siblings(
    html: &str,
    nodes: &[ElementNode<'_>],
    scores: &[Option<f64>],
    memo: &mut Vec<Option<ElementStats>>,
    primary: usize,
) -> Vec<usize> {
    let parent = nodes[primary].parent;
    if parent == 0 {
        return vec![primary];
    }
    let primary_class = class_id_text(nodes[primary].attrs).trim().to_string();
    let threshold = (scores[primary].unwrap_or(0.0).max(0.0) * 0.2).max(10.0);
    let mut blocks = Vec::new();
    for &sibling in &nodes[parent].children {
        if sibling == primary {
            blocks.push(sibling);
            continue;
        }
        let node = &nodes[sibling];
        if should_drop_in_content(node) || class_weight(node.attrs) < 0.0 {
            continue;
        }
        let stats = element_stats(html, nodes, sibling, memo);
        if stats.text_chars < 80 {
            continue;
        }
        let score = scores[sibling].unwrap_or(0.0);
        let same_class = !primary_class.is_empty()
            && class_id_text(node.attrs)
                .trim()
                .eq_ignore_ascii_case(&primary_class);
        if score >= threshold
            || same_class
            || (stats.para_chars >= 60 && class_weight(node.attrs) > 0.0)
        {
            blocks.push(sibling);
        }
    }
    if blocks.is_empty() {
        vec![primary]
    } else {
        blocks
    }
}

/// Earlier structural heuristic kept as a fallback when no paragraph-scored
/// container exists (for example prose in bare text blocks).
fn select_main_block_heuristic(html: &str, nodes: &[ElementNode<'_>]) -> Option<usize> {
    let mut memo = vec![None; nodes.len()];
    let mut best: Option<(usize, f64, usize)> = None;
    for id in 1..nodes.len() {
        let node = &nodes[id];
        if !is_candidate_tag(&node.tag) {
            continue;
        }
        let stats = element_stats(html, nodes, id, &mut memo);
        if stats.para_chars < 60 {
            continue;
        }
        let text = stats.text_chars as f64;
        let link_density = if text > 0.0 {
            stats.link_chars as f64 / text
        } else {
            0.0
        };
        let non_paragraph = stats
            .text_chars
            .saturating_sub(stats.para_chars + stats.link_chars) as f64;
        let mut score = stats.para_chars as f64
            + stats.commas as f64 * 20.0
            + stats.paragraphs as f64 * 15.0
            + class_weight(node.attrs)
            - stats.link_chars as f64 * 0.9
            - non_paragraph * 0.15;
        if link_density > 0.5 {
            score -= 100.0;
        } else if link_density > 0.25 {
            score -= 30.0;
        }
        let replace = match best {
            None => true,
            Some((_, best_score, best_chars)) => {
                score > best_score + 0.001
                    || ((score - best_score).abs() <= 0.001 && stats.text_chars < best_chars)
            }
        };
        if replace {
            best = Some((id, score, stats.text_chars));
        }
    }
    best.map(|(id, _, _)| id)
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
    fn article_text_scores_the_prose_block_over_sidebar_and_comments() {
        let paragraph = "The quick brown fox jumps over the lazy dog, again and again, until the paragraph reads like real article prose rather than navigation.";
        let link_items = (0..30)
            .map(|index| format!("<a href=\"/tag/{index}\">Tag link number {index}</a>"))
            .collect::<String>();
        let comment = "A short reader response that should stay out of the extracted article.";
        let html = format!(
            "<html><body><div id=\"page\">\
             <div class=\"sidebar\">{link_items}</div>\
             <div class=\"post-content\"><h1>Deep dive</h1>\
             <p>{paragraph}</p><p>{paragraph}</p><p>{paragraph}</p></div>\
             <div class=\"comments\"><p>{comment}</p><p>{comment}</p><p>{comment}</p></div>\
             <div class=\"footer-links\">{link_items}</div>\
             </div></body></html>"
        );
        let text = article_text(&html);
        assert!(text.contains("Deep dive"));
        assert!(text.contains(paragraph));
        assert!(!text.contains("Tag link"));
        assert!(!text.contains("reader response"));
    }

    #[test]
    fn article_text_picks_the_inner_prose_block_inside_a_link_heavy_wrapper() {
        let paragraph = "Readable prose sits in its own nested block, separated from the header links and footer menus, with enough commas, clauses, and detail to score as the main content.";
        let links = (0..25)
            .map(|index| {
                format!("<div><a href=\"/m/{index}\">Menu entry {index} and more words</a></div>")
            })
            .collect::<String>();
        let html = format!(
            "<div class=\"layout\"><div class=\"menus\">{links}</div><div class=\"story\"><div><p>{paragraph}</p></div><div><p>{paragraph}</p></div></div></div>"
        );
        let text = article_text(&html);
        assert!(text.contains(paragraph));
        assert!(!text.contains("Menu entry"));
    }

    #[test]
    fn article_text_handles_unclosed_markup_without_losing_prose() {
        let paragraph = "An unclosed paragraph still contains enough prose, commas, and sentences to be recognized as the main article body on a malformed page.";
        let html =
            format!("<html><body><div class=\"entry\"><p>{paragraph}<p>{paragraph}</body></html>");
        let text = article_text(&html);
        assert!(text.contains(paragraph));
    }

    #[test]
    fn class_weight_reads_only_class_and_id_attributes() {
        assert_eq!(class_weight("href=\"/article/main/content\""), 0.0);
        assert_eq!(class_weight("data-tag=\"sidebar\""), 0.0);
        assert!(class_weight("class=\"post-content\"") > 0.0);
        let mixed = class_weight("id=\"comments\" class=\"article\"");
        assert!(mixed < 0.0, "{mixed}");
        let values = class_id_text("class=\"post-content\" id='main' href=\"/x\"");
        assert!(values.contains("post-content"), "{values}");
        assert!(values.contains("main"), "{values}");
        assert!(!values.contains("/x"), "{values}");
    }

    #[test]
    fn readability_joins_article_siblings_and_drops_inline_widgets() {
        let first = "The first paragraph explains the main subject with enough commas, clauses, and concrete detail to look like real editorial prose rather than navigation or boilerplate.";
        let second = "The second paragraph continues the same report from a sibling container, carrying additional context, names, and numbers that belong in the extracted article.";
        let html = format!(
            "<html><body><div id=\"page\">\
             <div class=\"share-tools\">Share on social</div>\
             <div class=\"post-content\"><h1>Deep Dive</h1><p>{first}</p>\
             <div class=\"related-posts\">Related link spam</div></div>\
             <div class=\"post-content\"><p>{second}</p></div>\
             <div class=\"sidebar\">Sidebar junk</div>\
             </div></body></html>"
        );
        let text = article_text(&html);
        assert!(text.contains("Deep Dive"), "{text}");
        assert!(text.contains(first), "{text}");
        assert!(text.contains(second), "{text}");
        assert!(!text.contains("Share on social"), "{text}");
        assert!(!text.contains("Related link spam"), "{text}");
        assert!(!text.contains("Sidebar junk"), "{text}");
    }

    #[test]
    fn readability_prefers_positive_candidate_even_when_comments_have_more_text() {
        let comment = "A visitor comment repeats the same complaint over and over, with commas, clauses, and enough length to accumulate paragraph score.";
        let entry = "The short editorial entry still contains a real, comma-heavy paragraph with concrete facts and should win over a negatively labelled comment block.";
        let comments = format!("<div class=\"comments\"><p>{comment}</p><p>{comment}</p><p>{comment}</p><p>{comment}</p></div>");
        let html = format!(
            "<html><body><div class=\"entry\"><p>{entry}</p></div>{comments}</body></html>"
        );
        let text = article_text(&html);
        assert!(text.contains(entry), "{text}");
        assert!(!text.contains(comment), "{text}");
    }

    #[test]
    fn readability_ignores_comments_scripts_and_dropped_inside_article_widgets() {
        let prose = "Static HTML prose with commas, clauses, and enough specific wording remains after comments and scripts are discarded during extraction.";
        let html = format!(
            "<html><body><!-- fake comment prose that must never appear -->\
             <article><h1>Title</h1><p>{prose}</p>\
             <div class=\"share-widget\">Share buttons</div>\
             <script>document.write('script built text')</script>\
             <form>Subscribe form</form></article></body></html>"
        );
        let text = article_text(&html);
        assert!(text.contains("Title"), "{text}");
        assert!(text.contains(prose), "{text}");
        assert!(!text.contains("fake comment prose"), "{text}");
        assert!(!text.contains("Share buttons"), "{text}");
        assert!(!text.contains("script built text"), "{text}");
        assert!(!text.contains("Subscribe form"), "{text}");
    }

    #[test]
    fn readability_does_not_boost_containers_from_unrelated_href_keywords() {
        let prose = "Readable prose sits inside the story container with commas, clauses, and enough detail to be selected as the article body.";
        let html = format!(
            "<div class=\"layout\"><a href=\"/article/main/content\">Link label</a>\
             <div class=\"story\"><p>{prose}</p></div></div>"
        );
        let text = article_text(&html);
        assert!(text.contains(prose), "{text}");
        assert!(!text.contains("Link label"), "{text}");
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
