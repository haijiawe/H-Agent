//! Authoritative rebuild from the event logs.
//!
//! The index is a cache: every fact in it can be regenerated from
//! `<dataDir>/sessions/*.jsonl`. Rebuild therefore clears the whole index in
//! one transaction and commits only after every log has been folded. A crash
//! leaves the previous index intact — never a half-built one.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;

use agent_evolution_core::{Error, ErrorKind, Event, Result};
use agent_evolution_session::{Projection, SessionView};
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Transaction};
use serde_json::Value as JsonValue;

use crate::schema::{
    trigger_statements, META_BYTES_KEY, META_DIR_BYTES_KEY, META_DIR_COUNT_KEY, META_DIR_HASH_KEY,
    META_DIR_MTIME_KEY,
};
use crate::store::{err_closed, store_err, Fingerprint, Session, Store};

const MAX_SCAN_WORKERS: usize = 8;
const MESSAGE_BATCH_ROWS: usize = 200;

#[derive(Debug, Clone)]
struct MessageRow {
    session_id: String,
    seq: u64,
    turn: u32,
    event_type: String,
    text: String,
}

#[derive(Debug)]
struct Scanned {
    session: Session,
    messages: Vec<MessageRow>,
    bytes: i64,
}

#[derive(Debug)]
enum ScanFailure {
    Unsupported,
    Other(Error),
}

type ScanOutcome = std::result::Result<Option<Scanned>, ScanFailure>;

#[derive(Debug)]
struct ScanJob {
    id: String,
    path: PathBuf,
}

fn valid_session_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 128 || id.contains("..") {
        return false;
    }
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn field_string(payload: Option<&JsonValue>, names: &[&str]) -> String {
    let Some(object) = payload.and_then(JsonValue::as_object) else {
        return String::new();
    };
    for name in names {
        if let Some(text) = object.get(*name).and_then(JsonValue::as_str) {
            if !text.is_empty() {
                return text.to_owned();
            }
        }
    }
    String::new()
}

#[derive(Default)]
struct FoldState {
    created_at: i64,
    updated_at: i64,
    last_seq_seen: u64,
    messages: Vec<MessageRow>,
    saw_event: bool,
    /// `session/archived` is a fact, not a filter: the row still lists.
    archived: bool,
}

impl FoldState {
    /// Collect only what `SessionView` cannot answer for the index: timestamps,
    /// the last sequence, and the searchable message rows. Title, status,
    /// workspace, model and turn count come from the shared view, so a rebuild
    /// and a live server cannot disagree about them.
    fn apply(&mut self, event: &Event) {
        if event.ts > 0 {
            if self.created_at == 0 || event.ts < self.created_at {
                self.created_at = event.ts;
            }
            if event.ts > self.updated_at {
                self.updated_at = event.ts;
            }
        }
        if event.seq > self.last_seq_seen {
            self.last_seq_seen = event.seq;
        }
        let payload = event.payload.as_ref();
        match event.typ.as_str() {
            "user/message" | "assistant/message" => {
                self.add_message(event, message_text(payload));
            }
            "session/archived" => self.archived = true,
            _ => {}
        }
    }

    fn add_message(&mut self, event: &Event, text: String) {
        if text.trim().is_empty() {
            return;
        }
        if let Some(last) = self.messages.last() {
            if event.seq <= last.seq {
                return;
            }
        }
        self.messages.push(MessageRow {
            session_id: String::new(),
            seq: event.seq,
            turn: event.turn,
            event_type: event.typ.clone(),
            text,
        });
    }
}

fn message_text(payload: Option<&JsonValue>) -> String {
    field_string(payload, &["text", "content"])
}

/// Fold one log without keeping its records. A final line without a newline is
/// a torn append; an unparseable record ends the prefix at that line. A log from
/// a different format generation is refused whole, not partly indexed; a
/// non-dense sequence or duplicate id is also refused whole, because those are
/// properties of the file rather than of its tail.
fn scan_session_log(id: &str, path: &Path) -> std::result::Result<Option<Scanned>, ScanFailure> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return Ok(None), // directories and unreadable files are skipped
    };
    let size = match fs::metadata(path) {
        Ok(metadata) => i64::try_from(metadata.len()).unwrap_or(i64::MAX),
        Err(_) => return Ok(None),
    };
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut line_no = 0usize;
    let mut events = 0usize;
    let mut seen_ids = HashSet::new();
    let mut state = FoldState::default();
    let mut projection = Projection::new();

    loop {
        line.clear();
        line_no += 1;
        let read = match reader.read_until(b'\n', &mut line) {
            Ok(read) => read,
            Err(_) => return Ok(None),
        };
        if read == 0 {
            break;
        }
        let has_newline = line.last() == Some(&b'\n');
        let raw = if has_newline {
            &line[..line.len() - 1]
        } else {
            &line[..]
        };
        let text = String::from_utf8_lossy(raw);
        let text = text.trim();
        if text.is_empty() {
            if has_newline {
                continue;
            }
            break;
        }
        if !has_newline {
            // A torn append was never a record; the readable prefix ends
            // before it and the file is left untouched.
            break;
        }
        let event = match Event::parse_line(text) {
            Ok(event) => event,
            Err(error) if error.kind() == ErrorKind::UnsupportedVersion => {
                return Err(ScanFailure::Unsupported)
            }
            Err(_) => break,
        };
        let want = events as u64 + 1;
        if event.seq != want {
            return Err(ScanFailure::Other(Error::new(
                ErrorKind::NotDense,
                format!(
                    "line {line_no}: sequence numbers are not dense: expected {want}, found {}",
                    event.seq
                ),
            )));
        }
        if !seen_ids.insert(event.id.clone()) {
            return Err(ScanFailure::Other(Error::new(
                ErrorKind::DuplicateId,
                format!("line {line_no}: duplicate event id {}", event.id),
            )));
        }
        events += 1;
        // A malformed payload of a known type costs that event, not the whole
        // session. Any other projection error means the log is unusable.
        match projection.apply(&event) {
            Ok(()) => {}
            Err(error)
                if error.kind() == ErrorKind::Invalid
                    && error.message().contains("malformed payload") => {}
            Err(error) => return Err(ScanFailure::Other(error)),
        }
        state.saw_event = true;
        state.apply(&event);
    }

    if !state.saw_event {
        return Ok(None);
    }
    let snapshot = projection.snapshot();
    let created_at = state.created_at;
    let updated_at = if state.updated_at == 0 {
        created_at
    } else {
        state.updated_at
    };
    let view = SessionView::from_snapshot(&snapshot, created_at, updated_at, state.archived);
    let mut session = Session {
        id: id.to_owned(),
        workspace: view.workspace,
        model: view.model,
        title: view.title,
        status: view.status,
        created_at,
        updated_at,
        turns: i64::from(view.turns),
        last_seq: state.last_seq_seen.max(view.last_seq),
        archived: view.archived,
    };
    // Put's normalization rules also apply to Rebuild, so rows are identical
    // whichever path produced them.
    if session.status.is_empty() {
        session.status = agent_evolution_protocol::status::IDLE.to_owned();
    }
    for message in &mut state.messages {
        message.session_id = id.to_owned();
    }
    Ok(Some(Scanned {
        session,
        messages: state.messages,
        bytes: size,
    }))
}

fn flush_messages(tx: &Transaction<'_>, rows: &[MessageRow]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut sql = String::from("INSERT INTO messages (session_id, seq, turn, type, text) VALUES ");
    for index in 0..rows.len() {
        if index > 0 {
            sql.push_str(", ");
        }
        sql.push_str("(?, ?, ?, ?, ?)");
    }
    let mut values = Vec::with_capacity(rows.len() * 5);
    for row in rows {
        values.push(Value::Text(row.session_id.clone()));
        values.push(Value::Integer(i64::try_from(row.seq).unwrap_or(i64::MAX)));
        values.push(Value::Integer(i64::from(row.turn)));
        values.push(Value::Text(row.event_type.clone()));
        values.push(Value::Text(row.text.clone()));
    }
    tx.execute(&sql, params_from_iter(values.iter()))
        .map_err(|e| store_err("rebuild: insert messages", e))?;
    Ok(())
}

impl Store {
    /// Replace the entire index with the contents of the event logs and return
    /// the number of sessions indexed. Unreadable logs are skipped, never
    /// repaired: Rebuild only reads.
    pub fn rebuild(&self, data_dir: impl AsRef<Path>) -> Result<usize> {
        let _gate = self.read_gate()?;
        let _rebuild = self.rebuild_lock();
        self.ensure_open()?;
        let data_dir = data_dir.as_ref();
        if data_dir.as_os_str().is_empty() {
            return Err(Error::new(
                ErrorKind::Invalid,
                "store: rebuild: empty data directory",
            ));
        }
        let sessions_dir = data_dir.join("sessions");
        // Measured *before* the scan: if a log is appended while we are folding,
        // the stored fingerprint is already behind and the next reader rebuilds
        // rather than trusting a row set that missed the tail.
        let fingerprint = Fingerprint::of(data_dir)?;
        let mut jobs = Vec::new();
        match fs::read_dir(&sessions_dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = match entry {
                        Ok(entry) => entry,
                        Err(_) => continue,
                    };
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if !name.ends_with(".jsonl") {
                        continue;
                    }
                    let id = name.trim_end_matches(".jsonl").to_owned();
                    if !valid_session_id(&id) {
                        continue;
                    }
                    jobs.push(ScanJob {
                        id,
                        path: entry.path(),
                    });
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        jobs.sort_by(|left, right| left.id.cmp(&right.id));

        // Folding is CPU-bound and independent per file; the single writer is
        // still deterministic. Without this fan-out a 100k-event rebuild is
        // dominated by JSON parsing rather than SQLite.
        let next = AtomicUsize::new(0);
        let outcomes: Mutex<Vec<(String, ScanOutcome)>> =
            Mutex::new(Vec::with_capacity(jobs.len()));
        let workers = MAX_SCAN_WORKERS.min(jobs.len().max(1));
        thread::scope(|scope| {
            for _ in 0..workers {
                let next = &next;
                let outcomes = &outcomes;
                let jobs = &jobs;
                scope.spawn(move || loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(job) = jobs.get(index) else {
                        break;
                    };
                    let scanned = scan_session_log(&job.id, &job.path);
                    let mut collected = outcomes.lock().unwrap_or_else(|p| p.into_inner());
                    collected.push((job.id.clone(), scanned));
                });
            }
        });
        let mut collected = outcomes.into_inner().unwrap_or_else(|p| p.into_inner());
        collected.sort_by(|left, right| left.0.cmp(&right.0));

        let mut guard = self.writer_conn()?;
        let connection = guard.as_mut().ok_or_else(err_closed)?;
        let tx = connection
            .transaction()
            .map_err(|e| store_err("rebuild: begin", e))?;

        // Drop before clearing. Otherwise every previously indexed message
        // fires an FTS delete trigger just to throw the index away; three
        // back-to-back rebuilds of the same corpus degraded from ~0.9 s to
        // 6.5 s in the Go oracle when the drop came after the clear.
        for name in ["messages_ai", "messages_ad", "messages_au"] {
            tx.execute_batch(&format!("DROP TRIGGER IF EXISTS {name}"))
                .map_err(|e| store_err("rebuild: pause FTS triggers", e))?;
        }
        for statement in [
            "DELETE FROM messages",
            "DELETE FROM sessions",
            "DELETE FROM meta",
        ] {
            tx.execute_batch(statement)
                .map_err(|e| store_err("rebuild: clear index", e))?;
        }

        let mut insert_session = tx
            .prepare(
                "INSERT INTO sessions
                    (id, workspace, model, title, status, created_at, updated_at, turns, last_seq,
                     archived)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )
            .map_err(|e| store_err("rebuild: prepare session", e))?;
        let mut indexed = 0usize;
        let mut total_bytes = 0i64;
        let mut batch: Vec<MessageRow> = Vec::new();
        for (id, outcome) in collected {
            let scanned = match outcome {
                Ok(Some(scanned)) => scanned,
                Ok(None) => continue,
                Err(ScanFailure::Unsupported) => {
                    eprintln!("store: skipping session log from another format version: {id}");
                    continue;
                }
                // One bad log is not allowed to cost the other thousand. There
                // is no logger in this tree, so say what was skipped on stderr.
                Err(ScanFailure::Other(error)) => {
                    eprintln!("store: skipping unreadable session log {id}: {error}");
                    continue;
                }
            };
            let session = scanned.session;
            let last_seq = i64::try_from(session.last_seq).unwrap_or(i64::MAX);
            insert_session
                .execute(params![
                    session.id,
                    session.workspace,
                    session.model,
                    session.title,
                    session.status,
                    session.created_at,
                    session.updated_at,
                    session.turns,
                    last_seq,
                    session.archived,
                ])
                .map_err(|e| store_err("rebuild: insert session", e))?;
            batch.extend(scanned.messages);
            if batch.len() >= MESSAGE_BATCH_ROWS {
                flush_messages(&tx, &batch)?;
                batch.clear();
            }
            indexed += 1;
            total_bytes = total_bytes.saturating_add(scanned.bytes);
        }
        drop(insert_session);
        flush_messages(&tx, &batch)?;

        // FTS5's own bulk-load path re-reads the content table in one pass.
        tx.execute_batch("INSERT INTO messages_fts (messages_fts) VALUES ('rebuild')")
            .map_err(|e| store_err("rebuild: index messages for search", e))?;
        for statement in trigger_statements() {
            tx.execute_batch(statement)
                .map_err(|e| store_err("rebuild: restore FTS triggers", e))?;
        }
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![META_BYTES_KEY, total_bytes],
        )
        .map_err(|e| store_err("rebuild: record size", e))?;
        // What this index was built from. Written last, in the same transaction
        // as the rows: a reader that sees a fingerprint sees a complete index.
        for (key, value) in [
            (META_DIR_HASH_KEY, fingerprint.dir_hash),
            (META_DIR_COUNT_KEY, fingerprint.count),
            (META_DIR_MTIME_KEY, fingerprint.max_mtime_ms),
            (META_DIR_BYTES_KEY, fingerprint.bytes),
        ] {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map_err(|e| store_err("rebuild: record fingerprint", e))?;
        }
        tx.commit().map_err(|e| store_err("rebuild: commit", e))?;
        Ok(indexed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(seq: u64, typ: &str) -> String {
        format!(
            "{{\"v\":1,\"seq\":{seq},\"id\":\"e{seq}\",\"ts\":1700000000000,\"session\":\"s1\",\"type\":\"{typ}\"}}"
        )
    }

    #[test]
    fn session_ids_match_the_list_api_shape() {
        assert!(valid_session_id("a"));
        assert!(valid_session_id("A.b_c-9"));
        assert!(!valid_session_id(".abc"));
        assert!(!valid_session_id("bad..id"));
        assert!(!valid_session_id(&"a".repeat(129)));
    }

    #[test]
    fn abort_reasons_are_case_insensitive() {
        assert!(agent_evolution_session::projection::is_abort_reason(
            "  Cancelled "
        ));
        assert!(agent_evolution_session::projection::is_abort_reason(
            "timeout"
        ));
        assert!(!agent_evolution_session::projection::is_abort_reason(
            "done"
        ));
    }

    #[test]
    fn torn_final_line_is_dropped_without_touching_the_file() {
        let dir = std::env::temp_dir().join(format!(
            "agent-evolution-rebuild-torn-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("s1.jsonl");
        let text = format!("{}\n{{\"v\":1,\"seq\":2", line(1, "session/start"));
        fs::write(&path, &text).expect("write log");
        let before = fs::read(&path).expect("read before");

        let scanned = scan_session_log("s1", &path)
            .expect("scan")
            .expect("one session");
        assert_eq!(scanned.session.last_seq, 1);
        assert_eq!(fs::read(&path).expect("read after"), before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn approval_ids_prefer_camel_case() {
        let payload: JsonValue =
            serde_json::from_str("{\"approvalId\":\"camel\",\"id\":\"snake\"}").expect("json");
        assert_eq!(field_string(Some(&payload), &["approvalId"]), "camel");
        assert_eq!(field_string(Some(&payload), &["id"]), "snake");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "agent-evolution-rebuild-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sessions")).expect("temp dir");
        dir
    }

    fn write_log(dir: &Path, id: &str, rows: &[String]) {
        let mut text = String::new();
        for row in rows {
            text.push_str(row);
            text.push('\n');
        }
        fs::write(dir.join("sessions").join(format!("{id}.jsonl")), text).expect("write log");
    }

    fn open(dir: &Path) -> Store {
        Store::open(crate::Options {
            path: dir.join("index.db"),
            now: None,
        })
        .expect("open index")
    }

    #[test]
    fn a_rebuild_records_what_it_was_built_from_and_notices_an_append() {
        let dir = scratch("fingerprint");
        write_log(&dir, "s1", &[line(1, "session/start")]);
        let store = open(&dir);
        store.rebuild(&dir).expect("rebuild");

        let recorded = store.recorded().expect("recorded").expect("a fingerprint");
        assert_eq!(recorded.count, 1);
        assert!(recorded.max_mtime_ms > 0);
        assert!(!store.is_stale(&dir).expect("stale?"));

        // A second log is a different directory.
        write_log(&dir, "s2", &[line(1, "session/start")]);
        assert!(store.is_stale(&dir).expect("stale after a new log"));

        store.rebuild(&dir).expect("rebuild again");
        assert!(!store.is_stale(&dir).expect("stale?"));
        assert_eq!(store.recorded().expect("recorded").unwrap().count, 2);

        // Appending to an existing log changes its size and mtime, so the
        // fingerprint moves even though the file count does not.
        let path = dir.join("sessions").join("s1.jsonl");
        let mut text = fs::read_to_string(&path).expect("read log");
        text.push_str(&line(2, "turn/start"));
        text.push('\n');
        fs::write(&path, text).expect("append");
        assert!(store.is_stale(&dir).expect("stale after an append"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_archived_is_a_column_not_a_deletion() {
        let dir = scratch("archived");
        write_log(
            &dir,
            "s1",
            &[line(1, "session/start"), line(2, "session/archived")],
        );
        write_log(&dir, "s2", &[line(1, "session/start")]);
        let store = open(&dir);
        store.rebuild(&dir).expect("rebuild");

        let (rows, cursor) = store
            .list(crate::Query {
                limit: 10,
                ..crate::Query::default()
            })
            .expect("list");
        assert!(cursor.is_empty());
        assert_eq!(rows.len(), 2, "an archived session still lists");
        let archived: Vec<&str> = rows
            .iter()
            .filter(|row| row.archived)
            .map(|row| row.id.as_str())
            .collect();
        assert_eq!(archived, vec!["s1"]);
        let _ = fs::remove_dir_all(&dir);
    }
}
