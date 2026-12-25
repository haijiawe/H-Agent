//! A process-local witness that a capability file changed.
//!
//! The Web host builds its tool registry (skills, MCP clients, plugins) once and
//! keeps it resident. Settings writes happen in the same process but do not
//! touch the session log, so the host cannot notice them through the log. This
//! counter is the out-of-band signal: every successful capability mutation
//! bumps it, and `host_for` drops a resident host built under an older level.
//!
//! It is deliberate that this counter is process-local: a mutation made by
//! another process (for example the creator writing a plugin or mode file with
//! its file tools) cannot bump it. That case is covered separately by the
//! capability-file fingerprint in `web::runner`, which `host_for` compares on
//! every turn before reusing a resident host. The epoch remains the cheap
//! in-process signal for settings writes and explicit reloads.

use std::sync::atomic::{AtomicU64, Ordering};

static EPOCH: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
thread_local! {
    /// Per-thread bump count, so a test can prove its own operation did not
    /// bump the epoch without racing other tests that mutate capabilities.
    static LOCAL_BUMPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The level a host was built under. Zero is the process start.
pub(crate) fn current() -> u64 {
    EPOCH.load(Ordering::SeqCst)
}

/// Record one successful capability mutation. Returns the new level.
pub(crate) fn bump() -> u64 {
    #[cfg(test)]
    LOCAL_BUMPS.with(|bumps| bumps.set(bumps.get() + 1));
    EPOCH.fetch_add(1, Ordering::SeqCst).wrapping_add(1)
}

/// How many times this test thread has called `bump`. Other tests running in
/// parallel bump the shared epoch, so unit tests use this to prove that one
/// operation did or did not mutate capabilities.
#[cfg(test)]
pub(crate) fn bumps_on_this_thread() -> u64 {
    LOCAL_BUMPS.with(std::cell::Cell::get)
}
