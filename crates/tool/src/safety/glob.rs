//! The one glob implementation behind `fs_glob` / `fs_grep` and policy rules.
//!
//! Two callers used to carry their own matcher and their own bracket-class
//! parser. They disagreed on escapes and on `!` negation, so a pattern accepted
//! by a policy rule could match differently in `fs_glob`. This module owns both
//! validation and matching; callers only choose whether a slash-free pattern
//! falls back to matching the basename (the file tools promise that, policy
//! rules match the whole workspace-relative path).

/// Validate every path segment of a glob pattern.
///
/// Empty segments and `**` are wildcards owned by the path matcher, not
/// character patterns, so they are skipped here.
pub(crate) fn validate_pattern(pattern: &str) -> std::result::Result<(), String> {
    for segment in pattern.split('/') {
        if segment.is_empty() || segment == "**" {
            continue;
        }
        validate_segment(segment)?;
    }
    Ok(())
}

/// Validate one segment's escapes and bracket classes.
pub(crate) fn validate_segment(pattern: &str) -> std::result::Result<(), String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' => {
                index += 1;
                if index >= chars.len() {
                    return Err("trailing backslash".into());
                }
                index += 1;
            }
            '[' => match parse_class(&chars, index, '\0') {
                Ok((_, next)) => index = next,
                Err(err) => return Err(err),
            },
            _ => index += 1,
        }
    }
    Ok(())
}

/// Match a glob pattern against a `/`-separated path.
///
/// `basename_fallback` preserves the file tools' historical promise: a pattern
/// with no `/` matches against the final path component, so `*.rs` finds a
/// nested file. Policy rules pass `false` and match the whole path.
pub(crate) fn path_matches(pattern: &str, relative: &str, basename_fallback: bool) -> bool {
    path_matches_with(pattern, relative, basename_fallback, false)
}

/// Like [`path_matches`], with an explicit case-sensitivity choice.
///
/// Policy rules on case-insensitive filesystems pass `case_insensitive = true`:
/// a deny rule for `secrets/**` must still match a directory on disk named
/// `Secrets/`, or the first-match rule walk would fall through to an allow.
pub(crate) fn path_matches_with(
    pattern: &str,
    relative: &str,
    basename_fallback: bool,
    case_insensitive: bool,
) -> bool {
    if pattern.is_empty() || relative.is_empty() {
        return false;
    }
    let pattern = if case_insensitive {
        pattern.to_lowercase()
    } else {
        pattern.to_string()
    };
    let relative = if case_insensitive {
        relative.to_lowercase()
    } else {
        relative.to_string()
    };
    if basename_fallback && !pattern.contains('/') {
        let base = relative.rsplit('/').next().unwrap_or(&relative);
        return match_segment(&pattern, base);
    }
    let pattern_parts: Vec<&str> = pattern.split('/').collect();
    let name_parts: Vec<&str> = relative.split('/').collect();
    match_segments(&pattern_parts, &name_parts)
}

/// Parse a `[...]` bracket class starting at `start`, optionally probing `ch`.
///
/// Supports `^` and `!` negation, backslash escapes, and `a-z` ranges. The
/// error strings are user-facing: policy validation wraps them with the
/// offending segment so a hand-edited rule says exactly what to fix.
fn parse_class(
    chars: &[char],
    start: usize,
    probe: char,
) -> std::result::Result<(bool, usize), String> {
    let mut index = start + 1;
    let mut negate = false;
    if matches!(chars.get(index), Some(&('^' | '!'))) {
        negate = true;
        index += 1;
    }
    let mut matched = false;
    let mut first = true;
    while index < chars.len() {
        if chars[index] == ']' && !first {
            return Ok((matched != negate, index + 1));
        }
        let mut low = chars[index];
        if low == '\\' {
            index += 1;
            if index >= chars.len() {
                return Err("trailing backslash in bracket class".into());
            }
            low = chars[index];
        }
        index += 1;
        if index + 1 < chars.len() && chars[index] == '-' && chars[index + 1] != ']' {
            index += 1;
            let mut high = chars[index];
            if high == '\\' {
                index += 1;
                if index >= chars.len() {
                    return Err("trailing backslash in bracket class".into());
                }
                high = chars[index];
            }
            index += 1;
            if low > high {
                return Err(format!("invalid range {low:?}-{high:?}"));
            }
            if low <= probe && probe <= high {
                matched = true;
            }
        } else if low == probe {
            matched = true;
        }
        first = false;
    }
    Err("unclosed bracket class".into())
}

fn match_segments(pattern: &[&str], name: &[&str]) -> bool {
    if pattern.is_empty() {
        return name.is_empty();
    }
    if pattern[0] == "**" {
        return (0..=name.len()).any(|index| match_segments(&pattern[1..], &name[index..]));
    }
    if name.is_empty() {
        return false;
    }
    match_segment(pattern[0], name[0]) && match_segments(&pattern[1..], &name[1..])
}

fn match_segment(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    match_chars(&pattern, &name)
}

fn match_chars(pattern: &[char], name: &[char]) -> bool {
    if pattern.is_empty() {
        return name.is_empty();
    }
    match pattern[0] {
        '*' => (0..=name.len()).any(|index| match_chars(&pattern[1..], &name[index..])),
        '?' => !name.is_empty() && match_chars(&pattern[1..], &name[1..]),
        '[' => {
            if name.is_empty() {
                return false;
            }
            match parse_class(pattern, 0, name[0]) {
                Ok((matched, next)) => matched && match_chars(&pattern[next..], &name[1..]),
                Err(_) => false,
            }
        }
        '\\' => {
            pattern.len() >= 2
                && !name.is_empty()
                && pattern[1] == name[0]
                && match_chars(&pattern[2..], &name[1..])
        }
        literal => !name.is_empty() && literal == name[0] && match_chars(&pattern[1..], &name[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slash_free_pattern_matches_the_basename_when_asked() {
        assert!(path_matches("*.rs", "src/main.rs", true));
        assert!(!path_matches("lib/*.rs", "src/main.rs", true));
        assert!(path_matches("src/*.rs", "src/main.rs", true));
        assert!(!path_matches("*.rs", "src/main.rs", false));
    }

    #[test]
    fn recursive_segments_cross_directories() {
        assert!(path_matches("internal/**", "internal/a/b.go", false));
        assert!(path_matches("**/*.rs", "src/tool/glob.rs", true));
        assert!(!path_matches("**/*.rs", "src/tool/glob.md", true));
    }

    #[test]
    fn classes_support_ranges_negation_and_escapes() {
        assert!(path_matches("file[0-9].txt", "file7.txt", false));
        assert!(!path_matches("file[!0-9].txt", "file7.txt", false));
        assert!(path_matches("file[!0-9].txt", "filex.txt", false));
        assert!(path_matches("a[b-c]d", "abd", false));
        assert!(path_matches(r"a[\-z]b", "a-b", false));
    }

    #[test]
    fn case_insensitive_matching_folds_pattern_and_path() {
        assert!(path_matches_with(
            "secrets/**",
            "Secrets/key.txt",
            false,
            true
        ));
        assert!(path_matches_with("**/*.RS", "src/Main.rs", false, true));
        assert!(path_matches_with(
            "File[!A-Z].TXT",
            "file7.txt",
            false,
            true
        ));
        assert!(!path_matches_with(
            "secrets/**",
            "Secrets/key.txt",
            false,
            false
        ));
    }

    #[test]
    fn validation_reports_the_broken_segment() {
        assert!(validate_pattern("src/**/*.rs").is_ok());
        assert_eq!(validate_segment("a\\").unwrap_err(), "trailing backslash");
        assert_eq!(
            validate_segment("[abc").unwrap_err(),
            "unclosed bracket class"
        );
        assert_eq!(
            validate_segment("[z-a]").unwrap_err(),
            "invalid range 'z'-'a'"
        );
        assert!(validate_segment("[!a-c]").is_ok());
    }
}
