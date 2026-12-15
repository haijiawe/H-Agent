//! A second `Index` implementation, so the trait is a seam and not a
//! one-implementation interface.
//!
//! `Store` is the shipped backend and it is the one the CLI opens. That is
//! exactly why a contract that only SQLite can satisfy would stay invisible:
//! nothing would fail until someone tried to write the second one. The memory
//! index below is deliberately naive — a map, no full-text search, no file —
//! and the shared suite is what both must pass. If a change makes the contract
//! depend on SQLite again, this file stops compiling or stops passing.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use agent_evolution_core::{Error, ErrorKind};
use agent_evolution_store::{
    is_closed, Fingerprint, Hit, Index, Options, Query, Result, Session, Stats, Store,
};

const BASE_TS: i64 = 1_700_000_000_000;

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "agent-evolution-index-contract-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn index(&self) -> PathBuf {
        self.path.join("index.db")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn session(id: &str, updated_at: i64) -> Session {
    Session {
        id: id.to_owned(),
        workspace: "/w".to_owned(),
        model: "test-model".to_owned(),
        title: format!("title {id}"),
        status: "idle".to_owned(),
        created_at: updated_at - 10,
        updated_at,
        turns: 1,
        last_seq: 1,
        archived: false,
    }
}

fn ids(rows: &[Session]) -> Vec<String> {
    rows.iter().map(|row| row.id.clone()).collect()
}

/// A backend small enough to read in one sitting: rows in a map, newest first,
/// its own cursor, and the same closed sentinel the SQLite index uses.
struct Memory {
    path: PathBuf,
    rows: Mutex<BTreeMap<String, Session>>,
    closed: Mutex<bool>,
}

impl Memory {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            rows: Mutex::new(BTreeMap::new()),
            closed: Mutex::new(false),
        }
    }

    fn open(&self) -> Result<()> {
        let closed = self.closed.lock().expect("closed flag");
        if *closed {
            return Err(Error::new(
                ErrorKind::Refused,
                "store: closed: memory index",
            ));
        }
        Ok(())
    }
}

impl Index for Memory {
    fn path(&self) -> &Path {
        &self.path
    }

    fn close(&self) -> Result<()> {
        *self.closed.lock().expect("closed flag") = true;
        Ok(())
    }

    fn put(&self, value: &Session) -> Result<()> {
        self.open()?;
        self.rows
            .lock()
            .expect("rows")
            .insert(value.id.clone(), value.clone());
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<()> {
        self.open()?;
        self.rows.lock().expect("rows").remove(id);
        Ok(())
    }

    fn list(&self, query: Query) -> Result<(Vec<Session>, String)> {
        self.open()?;
        let limit = if query.limit <= 0 {
            50
        } else {
            query.limit.min(200) as usize
        };
        let mut rows: Vec<Session> = self
            .rows
            .lock()
            .expect("rows")
            .values()
            .filter(|row| query.status.is_empty() || row.status == query.status)
            .filter(|row| query.workspace.is_empty() || row.workspace == query.workspace)
            .cloned()
            .collect();
        rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
        if !query.cursor.is_empty() {
            // The cursor is this backend's own token: the last id handed out.
            if let Some(at) = rows.iter().position(|row| row.id == query.cursor) {
                rows.drain(..=at);
            }
        }
        let next = if rows.len() > limit {
            rows.truncate(limit);
            rows.last().map(|row| row.id.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        Ok((rows, next))
    }

    fn search(&self, _text: &str, _query: Query) -> Result<Vec<Hit>> {
        self.open()?;
        // No event text is indexed here, so there is nothing to hit. Empty is
        // the honest answer; inventing rows from titles would be a second
        // meaning of `search` that the SQLite backend does not have.
        Ok(Vec::new())
    }

    fn stats(&self) -> Result<Stats> {
        self.open()?;
        Ok(Stats {
            sessions: self.rows.lock().expect("rows").len() as i64,
            ..Stats::default()
        })
    }

    fn recorded(&self) -> Result<Option<Fingerprint>> {
        self.open()?;
        Ok(None)
    }

    fn is_stale(&self, _data_dir: &Path) -> Result<bool> {
        self.open()?;
        // Nothing was ever read from a log directory, so this index cannot be
        // caught up with one.
        Ok(true)
    }

    fn rebuild(&self, _data_dir: &Path) -> Result<usize> {
        self.open()?;
        Ok(0)
    }
}

/// The contract both backends have to satisfy, written once.
fn it_stores_lists_and_forgets(index: &dyn Index) {
    assert_eq!(
        index.stats().expect("stats on a fresh index").sessions,
        0,
        "a fresh index holds no sessions"
    );

    index.put(&session("a", BASE_TS)).expect("put a");
    index.put(&session("b", BASE_TS + 1)).expect("put b");
    index.put(&session("b", BASE_TS + 2)).expect("put b again");

    let (rows, last_page) = index.list(Query::default()).expect("list");
    assert_eq!(ids(&rows), vec!["b", "a"], "newest first, one row per id");
    assert!(
        last_page.is_empty(),
        "a page that held every row must not hand out a cursor: {last_page:?}"
    );
    assert_eq!(
        index.stats().expect("stats").sessions,
        2,
        "a replace is not a second session"
    );

    let (first, next) = index
        .list(Query {
            limit: 1,
            ..Query::default()
        })
        .expect("list one");
    assert_eq!(ids(&first), vec!["b"], "the page is the newest row");
    assert!(!next.is_empty(), "a clipped page hands out a cursor");
    let (second, _) = index
        .list(Query {
            limit: 1,
            cursor: next,
            ..Query::default()
        })
        .expect("list the second page");
    assert_eq!(
        ids(&second),
        vec!["a"],
        "the cursor resumes where it stopped"
    );

    index.delete("b").expect("delete b");
    index
        .delete("b")
        .expect("deleting a missing row is not an error");
    let (rows, _) = index.list(Query::default()).expect("list after delete");
    assert_eq!(ids(&rows), vec!["a"]);
    assert_eq!(index.stats().expect("stats").sessions, 1);

    // The two methods that describe freshness against a log directory, not
    // against this backend's own storage.
    let _ = index.recorded().expect("recorded");
    let _ = index
        .is_stale(Path::new("/tmp/no-such-data-dir"))
        .expect("is_stale");

    index.close().expect("close");
    let err = index.stats().expect_err("a closed index must refuse");
    assert!(
        is_closed(&err),
        "a closed index must use the closed sentinel, got {:?}",
        err.message()
    );
}

#[test]
fn the_sqlite_index_satisfies_the_contract() {
    let temp = TempDir::new("sqlite");
    let store = Store::open(Options {
        path: temp.index(),
        now: None,
    })
    .expect("open store");
    it_stores_lists_and_forgets(&store);
}

#[test]
fn a_second_backend_satisfies_the_same_contract_in_memory() {
    let temp = TempDir::new("memory");
    it_stores_lists_and_forgets(&Memory::new(temp.index()));
}

/// The CLI holds the index as `Box<dyn Index>`. Walking the same operations
/// through a box is what proves the seam is object-safe in the shape the caller
/// actually uses, not only behind a reference.
#[test]
fn the_contract_survives_the_boxed_dyn_shape_the_cli_uses() {
    let temp = TempDir::new("boxed");
    let index: Box<dyn Index> = Box::new(
        Store::open(Options {
            path: temp.index(),
            now: None,
        })
        .expect("open store"),
    );
    index.put(&session("only", BASE_TS)).expect("put");
    let (rows, _) = index.list(Query::default()).expect("list");
    assert_eq!(ids(&rows), vec!["only"]);
}
