//! Optional SQLite event-log backend.
//!
//! The JSONL store remains the default and the format of record; this backend
//! stores the same canonical v1 envelopes in one append-only SQLite table. A
//! caller that already depends on SQLite can choose it as an agent's `EventLog`
//! without changing any projection or loop code.
//!
//! `seq` is the primary key and the only ordering. `read_after` uses it as the
//! opaque cursor value, so a resident loop can incrementally project without
//! re-reading the whole database.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use haijiawe_core::event::{RecordRef, FORMAT_VERSION};
use haijiawe_core::{Error, ErrorKind, Event, Result};
use rusqlite::{params, Connection, OptionalExtension};

use super::validate;

/// Append-only SQLite event log with the same envelope as the JSONL store.
pub struct SqliteLog {
    conn: Mutex<Connection>,
}

impl SqliteLog {
    /// Open or create a database at `path`, creating the event table if needed.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path).map_err(sqlite_err)?;
        Self::from_connection(conn, true)
    }

    /// In-memory variant for tests and throwaway resident sessions.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().map_err(sqlite_err)?;
        Self::from_connection(conn, false)
    }

    fn from_connection(conn: Connection, wal: bool) -> Result<Self> {
        if wal {
            let _ = conn.pragma_update(None, "journal_mode", "WAL");
        }
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(sqlite_err)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS events (
                seq INTEGER PRIMARY KEY,
                id TEXT NOT NULL,
                session TEXT NOT NULL,
                type TEXT NOT NULL,
                body TEXT NOT NULL
            );",
        )
        .map_err(sqlite_err)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Append one event, assigning the next dense `seq`. Mirrors the JSONL
    /// store: the caller's seq is ignored and the returned seq is authoritative.
    pub fn append(&self, event: &Event) -> Result<u64> {
        validate::event(event)?;
        let conn = self.lock();
        let previous: i64 = conn
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |row| {
                row.get(0)
            })
            .map_err(sqlite_err)?;
        let seq = (previous.max(0) as u64)
            .checked_add(1)
            .ok_or_else(|| Error::new(ErrorKind::Invalid, "sqlite log: sequence overflow"))?;
        let ts = if event.ts > 0 {
            event.ts
        } else {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(1)
        };
        let id = if event.id.is_empty() {
            haijiawe_core::new_id()?
        } else {
            event.id.clone()
        };
        let record = RecordRef {
            v: FORMAT_VERSION,
            seq,
            id: &id,
            ts,
            session: &event.session,
            turn: event.turn,
            step: event.step,
            typ: &event.typ,
            payload: event.payload.as_ref(),
        };
        record.validate()?;
        let body = serde_json::to_string(&record)
            .map_err(|e| Error::new(ErrorKind::Json, format!("sqlite log: encode: {e}")))?;
        conn.execute(
            "INSERT INTO events (seq, id, session, type, body) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![seq as i64, id, event.session, event.typ, body],
        )
        .map_err(sqlite_err)?;
        Ok(seq)
    }

    pub fn last_seq(&self) -> u64 {
        self.lock()
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |row| {
                row.get::<_, i64>(0)
            })
            .map(|n| n.max(0) as u64)
            .unwrap_or(0)
    }

    pub fn read_all(&self) -> Result<Vec<Event>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT body FROM events ORDER BY seq ASC")
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sqlite_err)?;
        let mut out = Vec::new();
        for row in rows {
            let body = row.map_err(sqlite_err)?;
            out.push(Event::parse_line(&body)?);
        }
        Ok(out)
    }

    /// Visit events with `seq > offset`; `offset` is the last sequence the
    /// caller has already folded. Returns the new cursor.
    pub fn read_after(
        &self,
        offset: u64,
        f: &mut dyn FnMut(&Event) -> Result<()>,
    ) -> Result<Option<u64>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT body FROM events WHERE seq > ?1 ORDER BY seq ASC")
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![offset as i64], |row| row.get::<_, String>(0))
            .map_err(sqlite_err)?;
        let mut last = offset;
        for row in rows {
            let body = row.map_err(sqlite_err)?;
            let event = Event::parse_line(&body)?;
            last = event.seq;
            f(&event)?;
        }
        Ok(Some(last))
    }

    pub fn tail_offset(&self) -> Result<Option<u64>> {
        Ok(Some(self.last_seq()))
    }

    /// Force a WAL checkpoint so the rows survive a power cut with the same
    /// durability promise as the JSONL store's `sync`.
    pub fn sync(&self) -> Result<()> {
        let conn = self.lock();
        let _: Option<i64> = conn
            .query_row("PRAGMA wal_checkpoint(FULL)", [], |row| row.get(0))
            .optional()
            .map_err(sqlite_err)?;
        Ok(())
    }

    pub fn len(&self) -> u64 {
        self.last_seq()
    }

    pub fn is_empty(&self) -> bool {
        self.last_seq() == 0
    }
}

fn sqlite_err(error: rusqlite::Error) -> Error {
    Error::new(ErrorKind::Io, format!("sqlite log: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(typ: haijiawe_core::EventType) -> Event {
        Event::new("s1", typ, Some(serde_json::json!({"k": 1})))
    }

    #[test]
    fn append_assigns_dense_sequences_and_read_all_round_trips() {
        let log = SqliteLog::open_in_memory().expect("open");
        assert_eq!(
            log.append(&event(haijiawe_core::EventType::SESSION_START))
                .expect("append"),
            1
        );
        assert_eq!(
            log.append(&event(haijiawe_core::EventType::TURN_START))
                .expect("append"),
            2
        );
        assert_eq!(log.last_seq(), 2);
        let events = log.read_all().expect("read");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].seq, 1);
        assert_eq!(events[1].typ, "turn/start");
    }

    #[test]
    fn read_after_uses_sequence_as_cursor() {
        let log = SqliteLog::open_in_memory().expect("open");
        for typ in [
            haijiawe_core::EventType::SESSION_START,
            haijiawe_core::EventType::TURN_START,
            haijiawe_core::EventType::USER_MESSAGE,
        ] {
            log.append(&event(typ)).expect("append");
        }
        let mut seen = Vec::new();
        let cursor = log
            .read_after(1, &mut |event| {
                seen.push(event.seq);
                Ok(())
            })
            .expect("read_after")
            .expect("cursor");
        assert_eq!(seen, vec![2, 3]);
        assert_eq!(cursor, 3);
        assert_eq!(log.tail_offset().expect("tail"), Some(3));
    }

    #[test]
    fn reopened_file_keeps_events_and_sync_is_a_checkpoint() {
        let path =
            std::env::temp_dir().join(format!("haijiawe-sqlite-log-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let log = SqliteLog::open(&path).expect("open");
            log.append(&event(haijiawe_core::EventType::SESSION_START))
                .expect("append");
            log.sync().expect("sync");
        }
        let log = SqliteLog::open(&path).expect("reopen");
        assert_eq!(log.last_seq(), 1);
        let _ = std::fs::remove_file(&path);
    }
}
