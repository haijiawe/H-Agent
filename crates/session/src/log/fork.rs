//! Forking a session: copy a prefix of one log into a new session.
//!
//! A fork is a new log, not a pointer into the parent. That keeps the parent
//! immutable (its hash must not change because someone branched from it) and
//! means a child can be replayed, moved or deleted without consulting the
//! parent. The only relationship left is provenance recorded in the child's
//! `session/start` payload.
//!
//! A cut may land inside a turn. The child then inherits an open step or an
//! unanswered tool call. Rather than refusing a useful branch point, the child
//! closes that tail with explicit repair records: every abandoned call gets a
//! `tool/result` with `ok=false, code="abandoned"`, every open step gets a
//! `step/end`, and the open turn gets a `turn/end` with `reason="interrupted"`.
//! Each carries `synthetic:true`, so a reader can tell a repair from something
//! a model or tool actually produced. The parent is never touched.

use agent_evolution_core::{new_id, now_millis, Error, ErrorKind, Event, EventType, Result};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::log::repair::{close_open_tail, OpenTail};
use crate::projection::Projection;

/// Exact refusal texts. They are public so a caller can distinguish the
/// situations without parsing an error string, while the `ErrorKind` keeps the
/// usual branch (`NotFound`, `Conflict`, `Invalid`).
pub const ERR_FORK_PARENT_MISSING: &str = "session: fork parent log does not exist";
pub const ERR_FORK_TARGET_EXISTS: &str = "session: fork target already exists";
pub const ERR_FORK_NO_POINT: &str = "session: fork needs a completed turn to cut at";
pub const ERR_FORK_POINT_MISSING: &str = "session: fork point is not a seq in the parent log";
pub const ERR_FORK_PARENT_INVALID: &str = "session: fork parent log is not a copyable v1 log";
pub const ERR_FORK_INVALID_REQUEST: &str = "session: invalid fork request";

#[derive(Debug, Clone, Default)]
pub struct ForkOptions {
    pub parent_path: PathBuf,
    pub target_path: PathBuf,
    pub target_id: String,
    /// Cut after the event with this seq. `0` means "after the last completed
    /// turn", which is the only cut that never splits a turn by construction.
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkResult {
    pub session_id: String,
    pub parent_id: String,
    pub forked_at_seq: u64,
    pub events: usize,
    pub bytes: u64,
}

/// Copy `parent_path` into `target_path` under `target_id`.
///
/// Accepts either an owned [`ForkOptions`] or a borrowed one; the Go reference
/// takes the value, while Rust callers often keep the request around to log it.
pub fn fork<O>(options: O) -> Result<ForkResult>
where
    O: std::borrow::Borrow<ForkOptions>,
{
    let options = options.borrow();
    if options.target_id.is_empty()
        || options.parent_path.as_os_str().is_empty()
        || options.target_path.as_os_str().is_empty()
    {
        return Err(Error::new(ErrorKind::Invalid, ERR_FORK_INVALID_REQUEST));
    }
    let expected_name = format!("{}.jsonl", options.target_id);
    match options.target_path.file_name().and_then(|n| n.to_str()) {
        Some(name) if name == expected_name => {}
        _ => {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("{ERR_FORK_INVALID_REQUEST}: target file must be named {expected_name}"),
            ))
        }
    }
    if options.target_path.exists() {
        return Err(Error::new(ErrorKind::Conflict, ERR_FORK_TARGET_EXISTS));
    }

    let parent = scan_fork_parent(&options.parent_path, options.at)?;
    let parent_id = parent.parent_id.clone();
    let snapshot = fork_projection(&options.parent_path, parent.cut)?;

    let at_seq = parent.at_seq;
    let now = now_millis();

    // The branch value is the index of the first parent record the child still
    // has to copy: 1 when the parent's own session/start became the child's
    // head, 0 when a fresh head was synthesised in front of every parent record.
    let (head, copy_from) = if parent.first.typ == EventType::SESSION_START.as_str() {
        let mut head = parent.first.clone();
        head.seq = 1;
        // The id is copied, not minted: events-v1 §4.1 allows exactly two
        // envelope changes per copied record (session and seq), and says why —
        // a reader must be able to correlate a copied record with the one in
        // the parent. Uniqueness is a per-log invariant (§9), so an id that
        // appears in two logs is not a collision.
        head.session = options.target_id.clone();
        head.payload = Some(fork_head_payload(
            &parent.first.payload,
            &parent_id,
            at_seq,
            now,
        )?);
        (head, 1)
    } else {
        // A parent that starts with a turn is still a readable v1 log (the
        // projection synthesises a turn for `turn/end`), but a child needs a
        // session/start so later readers know its model and workspace. The
        // values come from the fold, never from guesswork.
        let mut head = Event::new(
            options.target_id.clone(),
            EventType::SESSION_START,
            Some(Value::Object(Map::from_iter([
                ("workspace".to_string(), Value::String(snapshot.cwd.clone())),
                ("model".to_string(), Value::String(snapshot.model.clone())),
                (
                    "profile".to_string(),
                    Value::String(snapshot.profile.clone()),
                ),
                ("startedBy".to_string(), Value::String("fork".to_string())),
                ("forkedFrom".to_string(), Value::String(parent_id.clone())),
                ("forkedAtSeq".to_string(), Value::Number(at_seq.into())),
                ("forkedAt".to_string(), Value::Number(now.into())),
            ]))),
        );
        head.seq = 1;
        head.ts = now;
        head.id = new_id()?;
        // No record was consumed for the head: every parent record is history
        // the child must keep.
        (head, 0)
    };

    let (bytes, events) = write_fork_log(
        &options.target_path,
        &head,
        &options.parent_path,
        copy_from,
        parent.cut,
        &options.target_id,
        &parent.open_tail,
        now,
    )?;
    Ok(ForkResult {
        session_id: options.target_id.clone(),
        parent_id,
        forked_at_seq: at_seq,
        events,
        bytes,
    })
}

/// What a streaming scan of the parent established: the first record (for the
/// copied head), the cut, and the last sequence the cut covers.
struct ForkParent {
    first: Event,
    parent_id: String,
    cut: usize,
    at_seq: u64,
    open_tail: OpenTail,
}

/// Scan a parent log without keeping it. Density, duplicate ids and the format
/// version are checked over the whole file, not only up to the cut: a fork that
/// ignores a corrupt tail would claim a prefix the parent itself cannot replay.
/// A torn final line is not an error: it was never a record.
fn scan_fork_parent(path: &Path, at: u64) -> Result<ForkParent> {
    let mut reader = BufReader::new(open_fork_parent(path)?);
    let mut line = Vec::new();
    let mut events = 0usize;
    let mut first: Option<Event> = None;
    let mut cut: Option<(usize, u64)> = None;
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut open_tail = OpenTail::default();

    while let Some(event) = next_fork_event(&mut reader, &mut line)? {
        let want = events as u64 + 1;
        if event.seq != want {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!(
                    "{ERR_FORK_PARENT_INVALID}: seq {} is not dense at index {events}",
                    event.seq
                ),
            ));
        }
        if !seen_ids.insert(event.id.clone()) {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("{ERR_FORK_PARENT_INVALID}: duplicate event id {}", event.id),
            ));
        }
        if first.is_none() {
            first = Some(event.clone());
        }
        events += 1;
        if cut.is_none() {
            open_tail.observe(&event);
        }
        if at == 0 {
            if event.typ == EventType::TURN_END.as_str() {
                cut = Some((events, event.seq));
                open_tail = OpenTail::default();
            }
        } else if event.seq == at {
            cut = Some((events, event.seq));
        }
    }

    let Some(first) = first else {
        return Err(Error::new(ErrorKind::Invalid, ERR_FORK_PARENT_INVALID));
    };
    let (cut, at_seq) = match cut {
        Some(cut) => cut,
        None if at == 0 => return Err(Error::new(ErrorKind::Invalid, ERR_FORK_NO_POINT)),
        None => return Err(Error::new(ErrorKind::Invalid, ERR_FORK_POINT_MISSING)),
    };
    Ok(ForkParent {
        parent_id: first.session.clone(),
        first,
        cut,
        at_seq,
        open_tail,
    })
}

/// Fold only the prefix being copied. This is a second pass on purpose: the
/// first pass has to see the whole log for the version and density checks, and
/// the projection must not see records after the cut.
fn fork_projection(path: &Path, cut: usize) -> Result<crate::projection::Snapshot> {
    let mut reader = BufReader::new(open_fork_parent(path)?);
    let mut line = Vec::new();
    let mut projection = Projection::new();
    for _ in 0..cut {
        let Some(event) = next_fork_event(&mut reader, &mut line)? else {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("{ERR_FORK_PARENT_INVALID}: log ended before the fork point"),
            ));
        };
        projection.apply(&event)?;
    }
    Ok(projection.snapshot())
}

fn open_fork_parent(path: &Path) -> Result<File> {
    match File::open(path) {
        Ok(file) => Ok(file),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(Error::new(ErrorKind::NotFound, ERR_FORK_PARENT_MISSING))
        }
        Err(e) => Err(e.into()),
    }
}

/// One complete record, or `None` at EOF, a torn tail, or the first record that
/// is not part of the readable prefix. An unsupported version is the exception:
/// it is never treated as a prefix boundary.
fn next_fork_event(reader: &mut BufReader<File>, line: &mut Vec<u8>) -> Result<Option<Event>> {
    loop {
        line.clear();
        if reader.read_until(b'\n', line)? == 0 {
            return Ok(None);
        }
        let has_newline = line.last() == Some(&b'\n');
        let raw = if has_newline {
            &line[..line.len() - 1]
        } else {
            &line[..]
        };
        let Ok(text) = std::str::from_utf8(raw) else {
            return Ok(None);
        };
        let text = text.trim();
        if text.is_empty() {
            // A final whitespace-only fragment is not a record either. Keep
            // reading only when the line was actually terminated.
            if has_newline {
                continue;
            }
            return Ok(None);
        }
        if !has_newline {
            // A writer can be between `write` and the newline. The fragment was
            // never an event, so the readable prefix ends before it.
            return Ok(None);
        }
        return match Event::parse_line(text) {
            Ok(event) => Ok(Some(event)),
            Err(e) if e.kind() == ErrorKind::UnsupportedVersion => Err(e),
            Err(_) => Ok(None),
        };
    }
}

fn fork_head_payload(
    payload: &Option<Value>,
    parent_id: &str,
    at_seq: u64,
    now: i64,
) -> Result<Value> {
    let mut map = match payload {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("{ERR_FORK_PARENT_INVALID}: session/start payload is not an object"),
            ))
        }
    };
    map.insert(
        "forkedFrom".to_string(),
        Value::String(parent_id.to_string()),
    );
    map.insert("forkedAtSeq".to_string(), Value::Number(at_seq.into()));
    map.insert("forkedAt".to_string(), Value::Number(now.into()));
    Ok(Value::Object(map))
}

#[allow(clippy::too_many_arguments)]
fn write_fork_log(
    path: &Path,
    head: &Event,
    parent_path: &Path,
    copy_from: usize,
    cut: usize,
    target_id: &str,
    open_tail: &OpenTail,
    now: i64,
) -> Result<(u64, usize)> {
    let file = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(Error::new(ErrorKind::Conflict, ERR_FORK_TARGET_EXISTS))
        }
        Err(e) => return Err(e.into()),
    };
    let result = write_fork_stream(
        file,
        head,
        parent_path,
        copy_from,
        cut,
        target_id,
        open_tail,
        now,
    );
    if result.is_err() {
        // A half-written child would be indistinguishable from a torn log that
        // was once valid. Remove it so the caller can retry cleanly.
        let _ = fs::remove_file(path);
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn write_fork_stream(
    file: File,
    head: &Event,
    parent_path: &Path,
    copy_from: usize,
    cut: usize,
    target_id: &str,
    open_tail: &OpenTail,
    now: i64,
) -> Result<(u64, usize)> {
    let mut writer = BufWriter::new(file);
    let mut bytes = 0u64;
    let mut events = 0usize;
    write_fork_event(&mut writer, head, &mut bytes)?;
    events += 1;

    if copy_from < cut {
        let mut reader = BufReader::new(open_fork_parent(parent_path)?);
        let mut line = Vec::new();
        for index in 0..cut {
            let Some(mut event) = next_fork_event(&mut reader, &mut line)? else {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    format!("{ERR_FORK_PARENT_INVALID}: log ended before the fork point"),
                ));
            };
            if index < copy_from {
                continue;
            }
            event.seq = events as u64 + 1;
            // Two envelope changes only: session and seq. The id, timestamp,
            // turn, step, type and payload are the parent's bytes — that is what
            // makes a forked record attributable to the record it came from.
            event.session = target_id.to_string();
            write_fork_event(&mut writer, &event, &mut bytes)?;
            events += 1;
        }
    }

    for mut event in close_open_tail(target_id, now, open_tail)? {
        event.seq = events as u64 + 1;
        write_fork_event(&mut writer, &event, &mut bytes)?;
        events += 1;
    }

    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok((bytes, events))
}

fn write_fork_event(writer: &mut BufWriter<File>, event: &Event, bytes: &mut u64) -> Result<()> {
    let line = event.canonical()?;
    writer.write_all(line.as_bytes())?;
    writer.write_all(b"\n")?;
    *bytes += line.len() as u64 + 1;
    Ok(())
}
