//! The index contract, apart from the SQLite index that satisfies it.
//!
//! The session log is the only source of truth; every row in an index is a
//! projection that can be thrown away and rebuilt with [`Store::rebuild`]. That
//! property is what makes a second backend reasonable at all: an alternative
//! index has to answer these ten questions over the log, and nothing above this
//! crate gets to assume SQLite, WAL, or a file whose name ends in `.db`.
//!
//! Three things the signatures say on purpose:
//!
//! * `list` returns `(rows, cursor)`. The cursor is the backend's own token, so
//!   a caller can page without knowing that the SQLite one is a keyset.
//! * `recorded`/`is_stale` are about the projection's freshness against the log
//!   directory, not against a database file. An index that lives in memory is
//!   stale by construction and says so, instead of pretending to be caught up.
//! * `path` stays in the contract because operators print it, but it is the
//!   only method allowed to be meaningless for a backend (an in-memory index
//!   returns a path it never opens).

use std::path::Path;

use super::store::Store;
use crate::{Fingerprint, Hit, Query, Result, Session, Stats};

/// A rebuildable projection of the session logs.
///
/// Implementations must be safe to share across threads: the CLI prints from
/// one, the panel rebuilds from another, and nothing above may serialize them
/// beyond what [`Index::close`] implies.
pub trait Index: Send + Sync {
    /// Where this index lives, for operator output. Not a promise that a
    /// backend opens it.
    fn path(&self) -> &Path;

    /// Release the writer. Later writes fail with the closed sentinel, which
    /// [`crate::is_closed`] recognises; reads that already hold a reader may
    /// finish.
    fn close(&self) -> Result<()>;

    /// Insert or replace one session row.
    fn put(&self, value: &Session) -> Result<()>;

    /// Forget one session row. Missing is not an error: the log may already
    /// have dropped it.
    fn delete(&self, id: &str) -> Result<()>;

    /// One page of sessions, newest first, plus the cursor for the next page.
    /// An empty cursor means the page was the last one.
    fn list(&self, query: Query) -> Result<(Vec<Session>, String)>;

    /// Full-text hits over the indexed events, newest first, bounded by
    /// `query.limit`.
    fn search(&self, text: &str, query: Query) -> Result<Vec<Hit>>;

    /// Aggregate counters over everything currently indexed.
    fn stats(&self) -> Result<Stats>;

    /// The fingerprint this index was built from, or `None` when it has never
    /// completed a rebuild.
    fn recorded(&self) -> Result<Option<Fingerprint>>;

    /// Whether the log directory has moved on since [`Index::recorded`].
    fn is_stale(&self, data_dir: &Path) -> Result<bool>;

    /// Rebuild every row from the logs under `data_dir`, returning how many
    /// sessions were projected.
    fn rebuild(&self, data_dir: &Path) -> Result<usize>;
}

/// The SQLite index is the shipped backend, not a privileged one: it reaches the
/// contract through the same methods a second backend would have to write.
impl Index for Store {
    fn path(&self) -> &Path {
        Store::path(self)
    }

    fn close(&self) -> Result<()> {
        Store::close(self)
    }

    fn put(&self, value: &Session) -> Result<()> {
        Store::put(self, value)
    }

    fn delete(&self, id: &str) -> Result<()> {
        Store::delete(self, id)
    }

    fn list(&self, query: Query) -> Result<(Vec<Session>, String)> {
        Store::list(self, query)
    }

    fn search(&self, text: &str, query: Query) -> Result<Vec<Hit>> {
        Store::search(self, text, query)
    }

    fn stats(&self) -> Result<Stats> {
        Store::stats(self)
    }

    fn recorded(&self) -> Result<Option<Fingerprint>> {
        Store::recorded(self)
    }

    fn is_stale(&self, data_dir: &Path) -> Result<bool> {
        Store::is_stale(self, data_dir)
    }

    fn rebuild(&self, data_dir: &Path) -> Result<usize> {
        Store::rebuild(self, data_dir)
    }
}
