//! Shared diagnostic text shaping for route errors.

const MAX_DIAGNOSTIC: usize = 240;

/// One line of somebody else's error message, for a diagnostic rendered in a row.
pub(crate) fn short(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    if line.chars().count() > MAX_DIAGNOSTIC {
        let mut clipped: String = line.chars().take(MAX_DIAGNOSTIC).collect();
        clipped.push_str("...");
        clipped
    } else {
        line.to_string()
    }
}
