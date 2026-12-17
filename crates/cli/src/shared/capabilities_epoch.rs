//! A process-local witness that a capability file changed.
//!
//! The Web host builds its tool registry (skills, MCP clients, plugins) once and
//! keeps it resident. Settings writes happen in the same process but do not
//! touch the session log, so the host cannot notice them through the log. This
//! counter is the out-of-band signal: every successful capability mutation
//! bumps it, and `host_for` drops a resident host built under an older level.
//!
//! It is deliberately process-local. A CLI invocation in another process edits
//! the files but cannot invalidate a host it does not own; the next `web`
//! restart is that boundary. The settings page is the path this covers.

use std::sync::atomic::{AtomicU64, Ordering};

static EPOCH: AtomicU64 = AtomicU64::new(0);

/// The level a host was built under. Zero is the process start.
pub(crate) fn current() -> u64 {
    EPOCH.load(Ordering::SeqCst)
}

/// Record one successful capability mutation. Returns the new level.
pub(crate) fn bump() -> u64 {
    EPOCH.fetch_add(1, Ordering::SeqCst).wrapping_add(1)
}
