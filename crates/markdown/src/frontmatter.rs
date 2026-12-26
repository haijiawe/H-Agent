//! Quote-aware helpers for the YAML subset these loaders accept.
//!
//! This is not a YAML parser: it knows how to split a `[a, b]` flow list
//! without splitting on a comma inside quotes, and how to peel one layer of
//! matching quotes. Each loader keeps its own policy for what shapes it allows.

/// Split a flow-list body on commas that are outside single or double quotes.
///
/// A backslash escapes the next character inside double quotes, matching the
/// subset of YAML that the loaders document.
pub fn split_flow(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            ',' if !in_single && !in_double => {
                parts.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// Remove one matching layer of ASCII quotes; no escapes are interpreted.
pub fn unquote(value: &str) -> String {
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        let first = bytes[0];
        let last = bytes[value.len() - 1];
        if (first == b'\'' && last == b'\'') || (first == b'"' && last == b'"') {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_flow_keeps_commas_inside_quotes() {
        assert_eq!(split_flow("a, b"), vec!["a", " b"]);
        assert_eq!(split_flow("\"a,b\", 'c,d'"), vec!["\"a,b\"", " 'c,d'"]);
        assert_eq!(split_flow(""), vec![""]);
    }

    #[test]
    fn split_flow_honours_double_quote_escapes() {
        assert_eq!(split_flow(r#""a\",b", c"#), vec![r#""a\",b""#, " c"]);
    }

    #[test]
    fn unquote_removes_one_layer_only() {
        assert_eq!(unquote("'a'"), "a");
        assert_eq!(unquote("\"a\""), "a");
        assert_eq!(unquote("'a\""), "'a\"");
        assert_eq!(unquote("a"), "a");
        assert_eq!(unquote("'"), "'");
    }
}
