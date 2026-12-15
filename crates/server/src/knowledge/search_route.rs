//! Cross-session message search for `GET /api/search`.
//!
//! Every session keeps its transcript at `<dataDir>/sessions/<id>.jsonl`, one
//! record per line. This module walks that directory and answers which messages
//! mention a substring -- across *all* sessions, which is the one thing no
//! single-session route can answer.
//!
//! The reader here parses each line into the shared event envelope with
//! `haijiawe_core` (`Event` is the format this crate already owns) but reads
//! payload members as `serde_json::Value`, exactly as `crates/server/src/collaboration/teams.rs` does and
//! for the same reason: the payload is described by the contract and never
//! enforced by the reader, so a message written by a build that added a member
//! must still be searchable here. Three rules follow, and they are the whole
//! point of the module:
//!
//! * It only reads. Nothing here appends an event, creates a directory, builds
//!   an index or starts a process: a route that opened a store would create one
//!   on a machine that has never searched. The answer must be computable on a
//!   brand-new empty data directory.
//! * An unknown **version** refuses its file; an unknown **type** is data. A
//!   `v: 2` line means this build cannot say what the rest of that file means, so
//!   the file is reported, not guessed at (AGENTS.md, law 2). A `future/thing` line
//!   is skipped, because skipping loses nothing a reader understood.
//! * One broken session is a diagnostic on that session, never a failure of the
//!   route: an operator with twelve sessions and one truncated `.jsonl` must
//!   still see the other eleven. Only when **every** file failed does the route
//!   answer 500 -- an empty list would claim "no such message" about logs this
//!   build never read, which is the one thing a search must not do.
//!
//! ## Ordering: newest session first, then reading order
//!
//! Time, not relevance: relevance needs a ranking function, and anything this
//! module could invent (match position, term frequency) would be a number the
//! reader cannot check against the log. Time is checkable -- a hit's `seq` points
//! at a real line. Sessions are ordered by their file's modification time,
//! newest first, because a session log is append-only: the mtime of the file is
//! the moment of its last record. Within one session, hits come out in `seq`
//! order, which is the order a person reads that transcript back. Using the
//! timestamp *inside* the log would order better, but reading every log to sort
//! them turns a capped search into an uncapped one; the mtime is the cheap
//! approximation, and the session id breaks ties so two files touched in the
//! same instant still come out in a stable order.

use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::time::UNIX_EPOCH;

use haijiawe_core::error::ErrorKind;
use haijiawe_core::{Event, EventType};
use haijiawe_protocol::{SearchHit, SearchReport};
use serde_json::Value;

use crate::server::{session_title, valid_session_id};

/// Directory under the data dir that the session store appends into.
const SESSIONS_DIR: &str = "sessions";
/// A log bigger than this is reported instead of searched. A session with a
/// hundred thousand events is a real thing, and slurping it into memory on a
/// keystroke is how a search box takes the server down with it.
const MAX_SESSION_BYTES: u64 = 32 << 20;
/// How many characters of context a snippet keeps on each side of the match.
/// Wide enough to recognise the sentence, narrow enough that twenty hits fit on
/// a screen.
const SNIPPET_PAD: usize = 40;
/// How much of a failure message a diagnostic keeps: it is rendered in a
/// browser row, not written to a log file.
const MAX_DIAGNOSTIC: usize = 240;

/// The sessions directory could not be read at all, or **every** session file
/// failed. A single junk file is a diagnostic, never this.
#[derive(Debug)]
pub struct Unreadable(pub String);

/// One session file, as far as this search is concerned.
struct Scanned {
    hits: Vec<SearchHit>,
    /// Whether this file is a session at all -- a file that parsed to zero
    /// events is not a session, and is not counted in `sessions` either. That
    /// count answers "how much did you actually look at", so counting a file
    /// this build could make nothing of would overstate the answer.
    is_session: bool,
}

/// Every message in every session log that contains `query`, newest session first.
///
/// `query` is matched case-insensitively; the caller has already refused a blank
/// one, because an empty needle matches every line and that is never what
/// somebody typed into a search box.
pub fn search(data_dir: &Path, query: &str, limit: usize) -> Result<SearchReport, Unreadable> {
    let root = data_dir.join(SESSIONS_DIR);
    // `is_dir` follows symlinks; `read_dir` on a file or a missing path would report a
    // misleading error, and "no sessions" is the honest answer to both. This is
    // also what makes the route answerable on a data dir that does not exist
    // yet, without creating it.
    if !root.is_dir() {
        return Ok(SearchReport {
            query: query.to_string(),
            sessions: 0,
            truncated: false,
            hits: Vec::new(),
            diagnostics: Vec::new(),
        });
    }
    let entries =
        fs::read_dir(&root).map_err(|error| Unreadable(format!("{}: {error}", root.display())))?;

    // Collect the candidate files first so they can be ordered by mtime before
    // anything is parsed; see the module comment on why that order.
    let mut files: Vec<(i64, String, std::path::PathBuf)> = Vec::new();
    for entry in entries {
        // One unreadable entry must not cost the caller the other eleven.
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".jsonl") else {
            continue;
        };
        if !valid_session_id(id) {
            continue;
        }
        let path = entry.path();
        // `symlink_metadata` does not follow links: a link is not a session log,
        // and following one would let a search read a file outside the data dir.
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let seconds = metadata
            .modified()
            .ok()
            .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
            .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
            .unwrap_or(0);
        files.push((seconds, id.to_string(), path));
    }
    // Newest first; the id breaks ties so two logs touched in the same second
    // keep a stable order instead of whatever the filesystem handed us.
    files.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));

    let needle = query.to_lowercase();
    let mut report = SearchReport {
        query: query.to_string(),
        sessions: 0,
        truncated: false,
        hits: Vec::new(),
        diagnostics: Vec::new(),
    };
    let mut attempted = 0usize;
    for (_, id, path) in &files {
        attempted += 1;
        match scan(id, path, &needle, limit - report.hits.len()) {
            Ok(scanned) => {
                if scanned.is_session {
                    report.sessions += 1;
                }
                report.hits.extend(scanned.hits);
            }
            Err(reason) => report.diagnostics.push(format!("{id}.jsonl {reason}")),
        }
        // One hit past the limit is how "there is more" is known without reading
        // the rest: the truncated report keeps exactly `limit` of them.
        if report.hits.len() > limit {
            report.hits.truncate(limit);
            report.truncated = true;
            break;
        }
    }
    // Fail closed. Every file failed, so this build has read none of the logs it
    // was asked about: an empty hit list here would be a claim about logs nobody
    // looked at. The one exception is a directory with no session files at all,
    // where "nothing has been written yet" really is the answer.
    if attempted > 0
        && report.sessions == 0
        && report.hits.is_empty()
        && !report.diagnostics.is_empty()
    {
        return Err(Unreadable(format!(
            "none of the {attempted} session log(s) in {} could be read",
            root.display()
        )));
    }
    Ok(report)
}

/// One session log: its title, and the messages in it that mention `needle`.
///
/// `budget` is how many hits are still wanted; one more than that is collected so
/// the caller can tell "exactly enough" from "there is more".
fn scan(id: &str, path: &Path, needle: &str, budget: usize) -> Result<Scanned, String> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(
                "disappeared while it was being read (a session deleted mid-search)".to_string(),
            );
        }
        Err(error) => return Err(format!("could not be inspected: {error}")),
    };
    if metadata.len() > MAX_SESSION_BYTES {
        return Err(format!(
            "is {} bytes, larger than the {MAX_SESSION_BYTES} bytes this route reads",
            metadata.len()
        ));
    }
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) => return Err(format!("could not be read: {error}")),
    };

    let mut hits = Vec::new();
    // The title a session shows is the fold of its first non-blank user message,
    // and a rename outranks it -- the same two rules `server.rs` folds with, applied
    // here because reading every log twice to borrow that state would double the
    // cost of a keystroke. `tests/search_route.rs` pins the two to agree.
    let mut renamed_to: Option<String> = None;
    let mut first_message: Option<String> = None;
    let mut saw_event = false;
    let mut torn = 0usize;

    for line in BufReader::new(file).lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => return Err(format!("could not be read: {error}")),
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let record = match serde_json::from_str::<Value>(line) {
            Ok(value) => value,
            Err(_) => {
                // A torn write is data this build cannot parse, not a reason to
                // refuse the whole log: the lines around it still describe a
                // session, and the reader is told how many were lost.
                torn += 1;
                continue;
            }
        };
        let event = match Event::from_value(record) {
            Ok(event) => event,
            Err(error) if error.kind() == ErrorKind::UnsupportedVersion => {
                // Law 2: an unknown version is an error, and this build must not
                // touch a file whose records it cannot interpret.
                return Err(format!(
                    "is not a log this build can read: {}",
                    short(&error.to_string())
                ));
            }
            Err(_) => {
                torn += 1;
                continue;
            }
        };
        saw_event = true;
        let typ = event.typ.as_str();
        if typ == EventType::SESSION_RENAMED.0 {
            let title = payload_str(&event.payload, "title");
            if !title.is_empty() {
                renamed_to = Some(title);
            }
            continue;
        }
        if typ != EventType::USER_MESSAGE.0 && typ != EventType::ASSISTANT_MESSAGE.0 {
            // Every other type is data this route does not search: an unknown
            // type is skipped, counted nowhere, and never an error.
            continue;
        }
        let text_body = payload_str(&event.payload, "text");
        if text_body.is_empty() {
            continue;
        }
        if typ == EventType::USER_MESSAGE.0 && first_message.is_none() {
            let folded = session_title(&text_body);
            if !folded.is_empty() {
                first_message = Some(folded);
            }
        }
        // One more than the budget is collected on purpose: that is how the
        // caller tells "exactly enough" from "there is more" without reading
        // the rest of the directory. Stopping at the budget itself would report
        // a complete answer that is not complete.
        if hits.len() > budget {
            continue;
        }
        // 超出预算之后不再折 lowercase：一次只读一行的匹配，成本主要就在这一次
        // 分配上，而这条路径在常用词的搜索里会被走很多次。
        if let Some((at, width)) = locate(&text_body, needle) {
            hits.push(SearchHit {
                session_id: id.to_string(),
                // Filled in below, once the whole file has been read: a rename
                // may come after the message that matched.
                title: String::new(),
                seq: event.seq,
                typ: typ.to_string(),
                snippet: snippet(&text_body, at, width),
                turn: event.turn,
            });
        }
    }

    if !saw_event {
        // A file with no readable record is not a session this build can
        // describe. `sessions` must not claim to have searched it.
        return Err(format!(
            "holds no event this build can read ({torn} line(s) were not JSON)"
        ));
    }
    let title = renamed_to.or(first_message).unwrap_or_default();
    for hit in &mut hits {
        hit.title = title.clone();
    }
    Ok(Scanned {
        hits,
        is_session: true,
    })
}

/// The character index of the first case-insensitive occurrence of `needle`, and
/// how many characters long that occurrence is.
///
/// `needle` must already be lower-cased -- `search` does that once for the whole
/// call, and folding it per line here would allocate on every message in every
/// log. [`search_route_matches_whatever_case_the_caller_typed`] in
/// `tests/search_route.rs` is what holds the end-to-end promise that an
/// upper-case query still matches.
///
/// Characters, not bytes: a byte offset into a log full of CJK points at the
/// middle of a character, and a snippet cut there is mojibake.
fn locate(text: &str, needle: &str) -> Option<(usize, usize)> {
    let lowered = text.to_lowercase();
    let byte = lowered.find(needle)?;
    // `to_lowercase` may expand a character (`İ` becomes two), so the
    // offset is clamped against the original: a snippet that starts one
    // character late is a cosmetic difference, a panic is not.
    let at = lowered[..byte].chars().count();
    let width = needle.chars().count();
    Some((at.min(text.chars().count()), width))
}

/// `SNIPPET_PAD` characters either side of the match, with `…` where the text was cut.
///
/// Newlines and tabs become spaces: a hit is rendered as one row in a browser,
/// and a snippet carrying the log's line breaks would either draw several rows
/// or silently lose the rest of itself.
fn snippet(text: &str, at: usize, width: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let start = at.saturating_sub(SNIPPET_PAD);
    let end = (at + width + SNIPPET_PAD).min(chars.len());
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    for ch in &chars[start..end] {
        out.push(if ch.is_whitespace() { ' ' } else { *ch });
    }
    if end < chars.len() {
        out.push('…');
    }
    out
}

/// A payload string member, or the empty string.
///
/// Absent and non-string are the same answer here, and neither is an error: the
/// payload is described by the contract, never enforced by the reader, so a
/// message whose `text` arrived as something else is a message with nothing to
/// search rather than a reason to refuse a session.
fn payload_str(payload: &Option<Value>, key: &str) -> String {
    payload
        .as_ref()
        .and_then(|value| value.get(key))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// One line of somebody else's error message, for a diagnostic rendered in a row.
fn short(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    if line.chars().count() > MAX_DIAGNOSTIC {
        let mut clipped: String = line.chars().take(MAX_DIAGNOSTIC).collect();
        clipped.push_str("...");
        clipped
    } else {
        line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snippet_is_cut_on_character_boundaries() {
        let text = "把登录页的报错改成中文，因为英文报错没人看得懂";
        let (at, width) = locate(text, "登录").expect("found");
        let out = snippet(text, at, width);
        assert!(out.contains("登录"), "{out}");
        assert!(out.starts_with('…') || out.starts_with('把'), "{out}");
    }

    #[test]
    fn matching_ignores_case_in_the_text_but_expects_a_lowered_needle() {
        assert!(locate("Login Page", "login").is_some());
        assert!(locate("LOGIN PAGE", "login").is_some());
        assert!(locate("登录页", "登录").is_some());
        assert!(locate("登录页", "退出").is_none());
    }

    #[test]
    fn a_whitespace_run_never_reaches_the_reader_as_a_line_break() {
        let out = snippet("first\nsecond", 0, 5);
        assert!(!out.contains('\n'), "{out:?}");
        assert!(out.starts_with("first second"), "{out:?}");
    }
}
