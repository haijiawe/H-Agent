//! Small lexical helpers shared by the hand-written YAML and Cargo.toml readers.
//!
//! Both formats treat `#` as a comment only when it starts at a token boundary
//! outside quotes, so the same scanner serves `architecture.yaml` and manifests.

/// Strip a trailing `# comment`, ignoring `#` inside single or double quotes.
pub(crate) fn strip_comment(text: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut previous_whitespace = true;
    for (index, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            previous_whitespace = ch.is_whitespace();
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single && !in_double && previous_whitespace => {
                return &text[..index];
            }
            _ => {}
        }
        previous_whitespace = ch.is_whitespace();
    }
    text
}

/// Trim and peel one layer of matching quotes from a scalar or list item.
pub(crate) fn unquote(text: &str) -> String {
    h_agent_markdown::frontmatter::unquote(text.trim())
}
