//! Minimal search-query language translated to IMAP `UID SEARCH` criteria.
//!
//! Terms are whitespace-separated and implicitly ANDed. Bare words and quoted
//! phrases become `TEXT` searches; `field:value` terms map to IMAP keys
//! (`from`, `to`, `subject`, `body`, `text`, `since`, `before`, `larger`,
//! `smaller`) and bare flags (`seen`, `unseen`, `flagged`, `unflagged`) map to
//! their IMAP keys. A leading `-` negates a term with `NOT`.

const MAX_QUERY_CHARS: usize = 512;
const MAX_TERMS: usize = 16;

struct QueryToken {
    text: String,
    quoted: bool,
}

pub(super) fn build_search_criteria(raw: Option<&str>) -> Result<String, String> {
    let Some(raw) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok("ALL".to_string());
    };
    if raw.chars().count() > MAX_QUERY_CHARS {
        return Err(format!("search query exceeds {MAX_QUERY_CHARS} characters"));
    }
    if raw.chars().any(|ch| matches!(ch, '\r' | '\n' | '\0')) {
        return Err("search query contains a control character".into());
    }
    let tokens = split_tokens(raw)?;
    if tokens.is_empty() {
        return Ok("ALL".to_string());
    }
    if tokens.len() > MAX_TERMS {
        return Err(format!("search query has more than {MAX_TERMS} terms"));
    }
    let mut criteria = Vec::with_capacity(tokens.len());
    for token in &tokens {
        criteria.push(term_criteria(token)?);
    }
    Ok(criteria.join(" "))
}

fn split_tokens(raw: &str) -> Result<Vec<QueryToken>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut chars = raw.chars();
    let mut in_quotes = false;
    let mut token_started = false;
    let mut token_quoted = false;
    while let Some(ch) = chars.next() {
        if in_quotes {
            match ch {
                '"' => in_quotes = false,
                '\\' => {
                    let Some(next) = chars.next() else {
                        return Err("search query ends with a dangling escape".into());
                    };
                    current.push(next);
                }
                _ => current.push(ch),
            }
            continue;
        }
        match ch {
            '"' => {
                token_quoted = !token_started;
                in_quotes = true;
                token_started = true;
            }
            c if c.is_whitespace() => {
                if token_started {
                    if current.is_empty() {
                        return Err("search query has an empty term".into());
                    }
                    tokens.push(QueryToken {
                        text: std::mem::take(&mut current),
                        quoted: token_quoted,
                    });
                    token_started = false;
                    token_quoted = false;
                }
            }
            _ => {
                if token_quoted {
                    token_quoted = false;
                }
                current.push(ch);
                token_started = true;
            }
        }
    }
    if in_quotes {
        return Err("search query has an unterminated quote".into());
    }
    if token_started {
        if current.is_empty() {
            return Err("search query has an empty term".into());
        }
        tokens.push(QueryToken {
            text: current,
            quoted: token_quoted,
        });
    }
    Ok(tokens)
}

fn term_criteria(token: &QueryToken) -> Result<String, String> {
    let (negated, body) = match token.text.strip_prefix('-') {
        Some("") => {
            return Err("search query has a lone '-' negation".into());
        }
        Some(rest) => (true, rest),
        None => (false, token.text.as_str()),
    };
    let criterion = if token.quoted {
        format!("TEXT {}", quote_search(body)?)
    } else if let Some(key) = known_field(body) {
        field_criteria(
            key,
            body.split_once(':').map(|(_, value)| value).unwrap_or(""),
        )?
    } else if let Some(word) = flag_key(body) {
        word.to_string()
    } else if let Some((key, _)) = split_field(body) {
        return Err(format!(
            "unknown search field {key:?}; use from, to, subject, body, text, since, before, larger, smaller, seen, unseen, flagged or unflagged"
        ));
    } else {
        format!("TEXT {}", quote_search(body)?)
    };
    if negated {
        Ok(format!("NOT {criterion}"))
    } else {
        Ok(criterion)
    }
}

fn split_field(body: &str) -> Option<(&str, &str)> {
    let (key, value) = body.split_once(':')?;
    if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return None;
    }
    Some((key, value))
}

fn known_field(body: &str) -> Option<&'static str> {
    let (key, _) = split_field(body)?;
    match key.to_ascii_lowercase().as_str() {
        "from" => Some("FROM"),
        "to" => Some("TO"),
        "subject" => Some("SUBJECT"),
        "body" => Some("BODY"),
        "text" => Some("TEXT"),
        "since" => Some("SINCE"),
        "before" => Some("BEFORE"),
        "larger" => Some("LARGER"),
        "smaller" => Some("SMALLER"),
        _ => None,
    }
}

fn flag_key(body: &str) -> Option<&'static str> {
    if body.contains(':') {
        return None;
    }
    match body.to_ascii_lowercase().as_str() {
        "seen" => Some("SEEN"),
        "unseen" => Some("UNSEEN"),
        "flagged" => Some("FLAGGED"),
        "unflagged" => Some("UNFLAGGED"),
        _ => None,
    }
}

fn field_criteria(key: &str, value: &str) -> Result<String, String> {
    match key {
        "FROM" | "TO" | "SUBJECT" | "BODY" | "TEXT" => {
            if value.trim().is_empty() {
                return Err(format!(
                    "search field {}: needs a value",
                    key.to_ascii_lowercase()
                ));
            }
            Ok(format!("{key} {}", quote_search(value)?))
        }
        "SINCE" | "BEFORE" => {
            let date = parse_imap_date(value.trim())?;
            Ok(format!("{key} {date}"))
        }
        "LARGER" | "SMALLER" => {
            let bytes = parse_size(value.trim())?;
            Ok(format!("{key} {bytes}"))
        }
        _ => Err(format!("unknown search field {key:?}")),
    }
}

fn quote_search(value: &str) -> Result<String, String> {
    if value.is_empty() {
        return Err("search value must not be empty".into());
    }
    if value.chars().any(|ch| matches!(ch, '\r' | '\n' | '\0')) {
        return Err("search value contains a control character".into());
    }
    Ok(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

fn parse_imap_date(value: &str) -> Result<String, String> {
    let parts: Vec<&str> = value.split('-').collect();
    if parts.len() != 3
        || parts[0].len() != 4
        || !(1..=2).contains(&parts[1].len())
        || !(1..=2).contains(&parts[2].len())
        || parts
            .iter()
            .any(|part| !part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err(format!("invalid date {value:?}; use YYYY-MM-DD"));
    }
    let year = parts[0]
        .parse::<u32>()
        .ok()
        .filter(|year| (1900..=9999).contains(year))
        .ok_or_else(|| format!("invalid date {value:?}; year must be 1900-9999"))?;
    let month = parts[1]
        .parse::<u32>()
        .ok()
        .filter(|month| (1..=12).contains(month))
        .ok_or_else(|| format!("invalid date {value:?}; month must be 01-12"))?;
    let day = parts[2]
        .parse::<u32>()
        .ok()
        .filter(|day| (1..=days_in_month(year, month)).contains(day))
        .ok_or_else(|| format!("invalid date {value:?}; day is out of range for the month"))?;
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    Ok(format!(
        "{day:02}-{}-{year:04}",
        months[(month - 1) as usize]
    ))
}

fn days_in_month(year: u32, month: u32) -> u32 {
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    }
}

fn parse_size(value: &str) -> Result<u64, String> {
    if value.is_empty() {
        return Err("size search needs a byte count".into());
    }
    let upper = value.to_ascii_uppercase();
    let (digits, multiplier) = if let Some(digits) = upper.strip_suffix('K') {
        (digits, 1024)
    } else if let Some(digits) = upper.strip_suffix('M') {
        (digits, 1024 * 1024)
    } else if let Some(digits) = upper.strip_suffix('G') {
        (digits, 1024 * 1024 * 1024)
    } else {
        (upper.as_str(), 1)
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!(
            "invalid size {value:?}; use a positive number of bytes, optionally followed by K, M or G"
        ));
    }
    let count = digits
        .parse::<u64>()
        .ok()
        .filter(|count| *count > 0)
        .ok_or_else(|| format!("invalid size {value:?}; must be positive"))?;
    count
        .checked_mul(multiplier)
        .ok_or_else(|| format!("invalid size {value:?}; value is too large"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_fields_dates_sizes_flags_and_negation() {
        let criteria = build_search_criteria(Some(
            "from:alice@example.com subject:\"quarterly report\" since:2024-02-29 larger:1M -unseen -body:\"draft note\"",
        ))
        .expect("valid query");
        assert_eq!(
            criteria,
            "FROM \"alice@example.com\" SUBJECT \"quarterly report\" SINCE 29-Feb-2024 LARGER 1048576 NOT UNSEEN NOT BODY \"draft note\""
        );
        assert_eq!(
            build_search_criteria(Some("\"exact phrase\" spam")).expect("quoted phrase"),
            "TEXT \"exact phrase\" TEXT \"spam\""
        );
        assert_eq!(build_search_criteria(None).expect("default"), "ALL");
        assert_eq!(build_search_criteria(Some("  ")).expect("blank"), "ALL");
    }

    #[test]
    fn rejects_bad_query_syntax_before_network_access() {
        for (query, expected) in [
            ("from:", "needs a value"),
            ("unknown:value", "unknown search field"),
            ("\"unterminated", "unterminated quote"),
            ("sinces:2024-01-01", "unknown search field"),
            ("since:2024-02-30", "day is out of range"),
            ("since:2024-13-01", "month must be"),
            ("since:24-01-01", "use YYYY-MM-DD"),
            ("larger:0", "must be positive"),
            ("larger:abc", "invalid size"),
            ("-", "lone '-'"),
            ("\"\"", "empty term"),
            ("a\r\nb", "control character"),
        ] {
            let error = build_search_criteria(Some(query)).expect_err("bad query must be rejected");
            assert!(
                error.contains(expected),
                "query {query:?}: {error} did not contain {expected:?}"
            );
        }
        let too_many = (0..17).map(|_| "x").collect::<Vec<_>>().join(" ");
        assert!(build_search_criteria(Some(&too_many))
            .expect_err("too many terms")
            .contains("more than"));
        let too_long = "x".repeat(MAX_QUERY_CHARS + 1);
        assert!(build_search_criteria(Some(&too_long))
            .expect_err("too long")
            .contains("exceeds"));
    }

    #[test]
    fn sizes_support_k_m_g_and_reject_overflow() {
        assert_eq!(parse_size("512").expect("bytes"), 512);
        assert_eq!(parse_size("2k").expect("kib"), 2048);
        assert_eq!(parse_size("3M").expect("mib"), 3 * 1024 * 1024);
        assert_eq!(parse_size("1G").expect("gib"), 1024 * 1024 * 1024);
        assert!(parse_size("18446744073709551615G").is_err());
    }
}
