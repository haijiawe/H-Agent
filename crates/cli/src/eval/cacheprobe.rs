//! `haijiawe cache probe` — how long does this line keep a prefix warm?
//!
//! Keepalive (ADR-0009 §5.1) cannot be built on a guessed lifetime: a warmup
//! request that lands after the entry expired buys nothing and is billed in
//! full. This command measures the lifetime the only way it can be measured —
//! send one fixed prefix, wait, send it again, and read what the provider says
//! about the cache. Every round is a real request, so it refuses to run without
//! `--yes` and prints what it is about to spend.
//!
//! What it does not do: decide anything. It prints a bracket (`TTL between 25m
//! and 35m`) and leaves the warmup window to the operator. A bracket is a
//! measurement; a midpoint would be a guess wearing its clothes.

use std::io::Write;
use std::time::Duration;

use haijiawe_core::Result as HaijiaweResult;
use haijiawe_llm::{Client as LlmClient, Message, Provider, Request, Usage};

const USAGE: &str = "\
haijiawe cache probe [flags]

Measure how long one line keeps a cached prefix warm. Spends real tokens.

flags:
  --model <id>         model to probe (otherwise config.json's \"model\")
  --wait <list>        follow-up offsets from the first send, comma separated;
                       units s|m|h (default 25m,30m,35m)
  --prefix-words <n>   size of the fixed prefix in words (default 1200)
  --yes                actually send the requests
  -h, --help           print this

The first send is the baseline; every `--wait` offset re-sends the same prefix.
A round counts as warm when the provider reports cache-hit input tokens.
Vendors publish their own minimum cacheable prefix (OpenAI: 1024 tokens); a
cold result on a prefix below that minimum measures the minimum, not the TTL.
";

/// The smallest thing worth printing: one request and what it cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Point {
    /// Offset from the baseline send. Zero for the baseline itself.
    pub after: Duration,
    pub usage: Usage,
}

impl Point {
    /// Whether this round found the prefix still cached.
    ///
    /// `cache_read_tokens > 0` is the only portable signal: OpenAI and DeepSeek
    /// both report the cached part of the prompt, and a line that reports
    /// nothing cannot be probed at all (that case is handled above, not here).
    pub fn warm(&self) -> bool {
        self.usage.cache_read_tokens > 0
    }
}

/// Where the prefix stopped being warm.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bracket {
    /// Latest follow-up that still hit. `None` means none did.
    pub last_hot: Option<Duration>,
    /// Earliest follow-up that missed. `None` means none did within the marks.
    pub first_cold: Option<Duration>,
}

/// Fold the rounds into the two facts a warmup window needs.
///
/// The baseline is excluded from `last_hot`: it is the send that *writes* the
/// entry, so counting it as evidence of warmth would make every line look warm
/// at zero minutes.
pub fn bracket(points: &[Point]) -> Bracket {
    let mut out = Bracket::default();
    for point in points.iter().filter(|p| !p.after.is_zero()) {
        if point.warm() {
            if out.last_hot.is_none_or(|seen| point.after > seen) {
                out.last_hot = Some(point.after);
            }
        } else if out.first_cold.is_none_or(|seen| point.after < seen) {
            out.first_cold = Some(point.after);
        }
    }
    out
}

/// `25m` / `90s` / `2h`. A bare number is refused: seconds and minutes are far
/// enough apart that guessing is worse than a usage error.
pub fn parse_duration(text: &str) -> Option<Duration> {
    let text = text.trim();
    let (number, unit) = text.split_at(text.len().checked_sub(1)?);
    let amount: u64 = number.parse().ok()?;
    let seconds = match unit {
        "s" => amount,
        "m" => amount.checked_mul(60)?,
        "h" => amount.checked_mul(3600)?,
        _ => return None,
    };
    Some(Duration::from_secs(seconds))
}

/// The offsets to probe at, after the baseline. Must be strictly increasing:
/// two marks at the same instant would be two measurements of one moment.
pub fn parse_marks(spec: &str) -> Result<Vec<Duration>, String> {
    let mut marks = Vec::new();
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let mark = parse_duration(part)
            .ok_or_else(|| format!("--wait {part:?} is not a duration (want 90s, 25m or 2h)"))?;
        if let Some(previous) = marks.last() {
            if mark <= *previous {
                return Err(format!(
                    "--wait offsets must increase; {part:?} is not after the previous one"
                ));
            }
        }
        marks.push(mark);
    }
    if marks.is_empty() {
        return Err("--wait names no offsets".to_string());
    }
    Ok(marks)
}

/// A fixed prefix of roughly `words` words, unique to this run.
///
/// The run id sits at the *front*: without it a second probe inside the TTL
/// would start warm and every offset would look hot. With it, the baseline
/// always writes a fresh entry and the follow-ups measure what they claim to.
pub fn prefix_text(words: usize, run_id: &str) -> String {
    let mut text = format!("cache probe run {run_id}\n");
    for i in 0..words {
        // No newlines: one long paragraph is one stable span, and a provider
        // that splits on lines would otherwise see a different block each time.
        if i > 0 {
            text.push(' ');
        }
        text.push_str(&format!("token{i}"));
    }
    text
}

fn human(duration: Duration) -> String {
    let seconds = duration.as_secs();
    if seconds.is_multiple_of(3600) && seconds > 0 {
        format!("{}h", seconds / 3600)
    } else if seconds.is_multiple_of(60) {
        format!("{}m", seconds / 60)
    } else {
        format!("{seconds}s")
    }
}

/// One line per round, in the shape `haijiawe trace` uses for its own counts.
pub fn render_table(points: &[Point]) -> String {
    let mut out = String::new();
    for point in points {
        let usage = &point.usage;
        let verdict = if point.warm() {
            let total = usage.cache_read_tokens + usage.uncached_input_tokens.unwrap_or(0);
            if total > 0 {
                format!("hot ({:.2})", usage.cache_read_tokens as f64 / total as f64)
            } else {
                "hot".to_string()
            }
        } else if usage.cache_write_tokens > 0 || point.after.is_zero() {
            "cold (write)".to_string()
        } else {
            "cold".to_string()
        };
        out.push_str(&format!(
            "probe {:<5} input={} cacheRead={} cacheWrite={} uncached={}  {}\n",
            human(point.after),
            usage.input_tokens,
            usage.cache_read_tokens,
            usage.cache_write_tokens,
            usage
                .uncached_input_tokens
                .map_or_else(|| "-".to_string(), |n| n.to_string()),
            verdict
        ));
    }
    out
}

/// The sentence an operator can put in `[cache]`, or the reason they cannot.
pub fn render_verdict(found: &Bracket, marks: &[Duration]) -> String {
    match (found.last_hot, found.first_cold) {
        (Some(hot), Some(cold)) => format!(
            "ttl between {} and {} (last hit {}, first miss {})\n",
            human(hot),
            human(cold),
            human(hot),
            human(cold)
        ),
        (Some(hot), None) => format!(
            "still warm at the last mark: ttl >= {} (the marks stop before the entry did)\n",
            human(hot)
        ),
        (None, Some(cold)) => format!(
            "cold at the first follow-up: ttl < {} (probe again with a shorter window)\n",
            human(cold)
        ),
        (None, None) => {
            let last = marks.last().copied().unwrap_or_default();
            format!(
                "no follow-up was measured (marks up to {}); nothing to say about ttl\n",
                human(last)
            )
        }
    }
}

fn now_ms() -> u128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Send one request and return the usage report the provider attached to it.
fn send_once(provider: &dyn Provider, request: &Request) -> HaijiaweResult<Option<Usage>> {
    let mut stream = provider.stream(request)?;
    let mut usage = None;
    loop {
        match stream.recv() {
            Ok(Some(delta)) => {
                if let Some(reported) = delta.usage {
                    usage = Some(reported);
                }
            }
            Ok(None) => break,
            Err(error) => {
                stream.close();
                return Err(error);
            }
        }
    }
    stream.close();
    Ok(usage)
}

fn runtime_error(stderr: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(stderr, "haijiawe cache probe: {message}");
    1
}

pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    // `haijiawe cache probe` is the only sub-command today; `probe` is part of the
    // spelling, not a flag, so it is consumed here and nowhere else.
    let args = match args.first().map(String::as_str) {
        Some("probe") => &args[1..],
        _ => {
            let _ = stderr.write_all(USAGE.as_bytes());
            return 2;
        }
    };
    let mut model = String::new();
    let mut waits = "25m,30m,35m".to_string();
    let mut prefix_words = 1200usize;
    let mut confirmed = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                let _ = stdout.write_all(USAGE.as_bytes());
                return 0;
            }
            "--yes" => {
                confirmed = true;
                i += 1;
            }
            "--model" => match args.get(i + 1) {
                Some(value) => {
                    model = value.clone();
                    i += 2;
                }
                None => {
                    let _ = writeln!(stderr, "haijiawe cache probe: --model needs a value");
                    return 2;
                }
            },
            "--wait" => match args.get(i + 1) {
                Some(value) => {
                    waits = value.clone();
                    i += 2;
                }
                None => {
                    let _ = writeln!(stderr, "haijiawe cache probe: --wait needs a value");
                    return 2;
                }
            },
            "--prefix-words" => match args.get(i + 1).and_then(|v| v.parse().ok()) {
                Some(value) => {
                    prefix_words = value;
                    i += 2;
                }
                None => {
                    let _ = writeln!(
                        stderr,
                        "haijiawe cache probe: --prefix-words needs a number"
                    );
                    return 2;
                }
            },
            other => {
                let _ = writeln!(stderr, "haijiawe cache probe: unknown flag {other:?}");
                let _ = stderr.write_all(USAGE.as_bytes());
                return 2;
            }
        }
    }
    let marks = match parse_marks(&waits) {
        Ok(marks) => marks,
        Err(message) => {
            let _ = writeln!(stderr, "haijiawe cache probe: {message}");
            return 2;
        }
    };
    if prefix_words == 0 {
        let _ = writeln!(
            stderr,
            "haijiawe cache probe: --prefix-words must be positive"
        );
        return 2;
    }

    let path = match haijiawe_config::default_path() {
        Ok(path) => path,
        Err(error) => return runtime_error(stderr, &format!("config: {}", error.message())),
    };
    let cfg = match haijiawe_config::Config::load(&path) {
        Ok(cfg) => cfg,
        Err(error) => return runtime_error(stderr, &format!("config: {}", error.message())),
    };
    if model.is_empty() {
        if cfg.model.is_empty() {
            return runtime_error(
                stderr,
                "no model configured: pass --model or set \"model\" in config.json",
            );
        }
        model = cfg.model.clone();
    }

    let rounds = marks.len() + 1;
    if !confirmed {
        let _ = writeln!(
            stdout,
            "would probe {model} at 0m,{} ({rounds} requests of ~{prefix_words} words each)",
            marks
                .iter()
                .map(|mark| human(*mark))
                .collect::<Vec<_>>()
                .join(",")
        );
        let _ = writeln!(stdout, "this spends tokens. re-run with --yes to send them");
        return 2;
    }

    let client = match LlmClient::new(crate::llm_options(&cfg)) {
        Ok(client) => client,
        Err(error) => {
            return runtime_error(stderr, &format!("no LLM provider: {}", error.message()))
        }
    };
    let provider: &dyn Provider = &client;
    let run_id = format!("{:x}", now_ms());
    let prefix = prefix_text(prefix_words, &run_id);
    let _ = writeln!(
        stderr,
        "cache probe: prefix {prefix_words} words, run {run_id}, {} rounds",
        rounds
    );

    let mut points: Vec<Point> = Vec::new();
    let mut elapsed = Duration::ZERO;
    let mut first = true;
    for (index, after) in std::iter::once(Duration::ZERO)
        .chain(marks.iter().copied())
        .enumerate()
    {
        if !first {
            let wait = after.saturating_sub(elapsed);
            let _ = writeln!(stderr, "waiting {} before round {}", human(wait), index + 1);
            let _ = stderr.flush();
            std::thread::sleep(wait);
        }
        first = false;
        elapsed = after;
        let request = Request {
            model: model.clone(),
            messages: vec![
                Message::system(&prefix),
                Message::user("Reply with the single word: ok"),
            ],
            tools: Vec::new(),
            temperature: Some(0.0),
            max_tokens: Some(8),
            stop: Vec::new(),
            ..Request::default()
        };
        match send_once(provider, &request) {
            Ok(Some(usage)) => points.push(Point { after, usage }),
            Ok(None) => {
                let _ = stdout.write_all(render_table(&points).as_bytes());
                return runtime_error(
                    stderr,
                    "this line reported no usage, so nothing about its cache can be measured",
                );
            }
            Err(error) => {
                let _ = stdout.write_all(render_table(&points).as_bytes());
                return runtime_error(
                    stderr,
                    &format!("round {} failed: {}", index + 1, error.message()),
                );
            }
        }
        let _ = stdout.write_all(render_table(&points[points.len() - 1..]).as_bytes());
        let _ = stdout.flush();
    }

    let found = bracket(&points);
    let _ = writeln!(stdout, "{}", render_verdict(&found, &marks).trim_end());
    let _ = writeln!(
        stdout,
        "note: a vendor only caches above its own minimum prefix (OpenAI: 1024 tokens).\n      a cold result below that minimum measures the minimum, not the lifetime."
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(after: Duration, read: i64, write: i64) -> Point {
        Point {
            after,
            usage: Usage {
                input_tokens: 1500,
                cache_read_tokens: read,
                cache_write_tokens: write,
                uncached_input_tokens: Some(1500 - read),
                ..Usage::default()
            },
        }
    }

    #[test]
    fn a_quarter_hour_and_a_minute_are_not_the_same_duration() {
        assert_eq!(parse_duration("25m"), Some(Duration::from_secs(1500)));
        assert_eq!(parse_duration("90s"), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("2h"), Some(Duration::from_secs(7200)));
        // A bare number is ambiguous, and this command sleeps for what it is told.
        assert_eq!(parse_duration("25"), None);
        assert_eq!(parse_duration("m"), None);
        assert_eq!(parse_duration("25d"), None);
    }

    #[test]
    fn marks_must_increase_or_the_wait_is_a_measurement_of_nothing() {
        assert_eq!(
            parse_marks("25m,30m,35m").expect("three marks"),
            vec![
                Duration::from_secs(1500),
                Duration::from_secs(1800),
                Duration::from_secs(2100)
            ]
        );
        assert!(parse_marks("30m,25m").is_err());
        assert!(parse_marks("25m,25m").is_err());
        assert!(parse_marks("").is_err());
        assert!(parse_marks("25m,later").is_err());
    }

    #[test]
    fn the_baseline_writes_and_never_counts_as_evidence_of_warmth() {
        // Baseline: a write, no read. Then 25m hit, then 35m miss.
        let points = [
            point(Duration::ZERO, 0, 1500),
            point(Duration::from_secs(1500), 1500, 0),
            point(Duration::from_secs(2100), 0, 0),
        ];
        let found = bracket(&points);
        assert_eq!(found.last_hot, Some(Duration::from_secs(1500)));
        assert_eq!(found.first_cold, Some(Duration::from_secs(2100)));
        assert_eq!(
            render_verdict(&found, &[]),
            "ttl between 25m and 35m (last hit 25m, first miss 35m)\n"
        );
    }

    #[test]
    fn a_prefix_that_stays_warm_gets_a_lower_bound_not_a_number() {
        let points = [
            point(Duration::ZERO, 0, 1500),
            point(Duration::from_secs(1500), 1500, 0),
            point(Duration::from_secs(2100), 1500, 0),
        ];
        let found = bracket(&points);
        assert_eq!(found.first_cold, None);
        assert_eq!(
            render_verdict(&found, &[]),
            "still warm at the last mark: ttl >= 35m (the marks stop before the entry did)\n"
        );
    }

    #[test]
    fn a_miss_at_the_first_follow_up_says_the_window_was_too_wide() {
        let points = [
            point(Duration::ZERO, 0, 1500),
            point(Duration::from_secs(1500), 0, 0),
        ];
        let found = bracket(&points);
        assert_eq!(found.last_hot, None);
        assert_eq!(
            render_verdict(&found, &[]),
            "cold at the first follow-up: ttl < 25m (probe again with a shorter window)\n"
        );
    }

    #[test]
    fn the_table_names_the_hit_ratio_and_the_write() {
        let points = [
            point(Duration::ZERO, 0, 1500),
            point(Duration::from_secs(1500), 1499, 0),
        ];
        let table = render_table(&points);
        assert!(
            table.contains("probe 0m    input=1500 cacheRead=0 cacheWrite=1500"),
            "{table}"
        );
        assert!(
            table.contains("probe 25m   input=1500 cacheRead=1499 cacheWrite=0"),
            "{table}"
        );
        assert!(table.contains("cold (write)"), "{table}");
        assert!(table.contains("hot ("), "{table}");
    }

    #[test]
    fn the_prefix_is_unique_per_run_and_keeps_its_word_count() {
        let a = prefix_text(10, "aa");
        let b = prefix_text(10, "bb");
        assert_ne!(a, b);
        assert!(a.starts_with("cache probe run aa"));
        assert_eq!(a.split_whitespace().count(), 14, "four marker words + ten");
        assert!(!a.contains('\n') || a.starts_with("cache probe run aa\n"));
    }
}
