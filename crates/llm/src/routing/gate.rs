//! One cold start per shared prefix, not one per concurrent request.
//!
//! Several callers can open a stream at the same time with the same system
//! prompt and tool table: team workers, sibling subagents, or a title request
//! racing its main turn. A provider that caches a static prefix warms it on the
//! first request that finishes prefill; every request that arrived before that
//! moment paid for the same prefix again.
//!
//! [`GatedProvider`] serialises that burst without serialising the whole turn.
//! The first request is the leader; followers wait at most [`GATE_WAIT`] for the
//! leader's first stream event, then open their own stream. The gate is keyed by
//! the bytes the provider would cache (provider, model, system prompt, tool
//! table), never by the user message, so two workers with different tasks still
//! share a group when their opening is identical.
//!
//! This only runs for a line that declares `staticPrefix`; an unknown line is
//! not worth a two-and-a-half second delay. It also does not claim a cached
//! prefix is warm after the leader finishes: [`CachePolicy::ttl_ms`] is the only
//! lifetime the harness is allowed to remember, and when it is absent the gate
//! coordinates the in-flight burst and nothing more.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use haijiawe_core::{fingerprint, Result};

use crate::cache::{tools_fingerprint, CacheMode, CachePolicy};
use crate::contract::{Delta, Request, Role, Stream};
use crate::Provider;

/// How long a follower waits for the leader's first event. Long enough for a
/// prefill to begin, short enough that a stuck leader cannot hold a team.
pub const GATE_WAIT: Duration = Duration::from_millis(2_500);

/// A provider that makes concurrent requests with one static prefix take turns
/// opening their streams.
pub struct GatedProvider {
    inner: Arc<dyn Provider>,
    label: String,
    policy: CachePolicy,
    gate: PrefixGate,
}

impl GatedProvider {
    /// Wrap `inner` with the default wait.
    pub fn new(inner: Arc<dyn Provider>, label: impl Into<String>, policy: CachePolicy) -> Self {
        Self::with_wait(inner, label, policy, GATE_WAIT)
    }

    /// Wrap `inner` with an explicit wait. Tests use a short one; production
    /// callers use [`GatedProvider::new`].
    pub fn with_wait(
        inner: Arc<dyn Provider>,
        label: impl Into<String>,
        policy: CachePolicy,
        wait: Duration,
    ) -> Self {
        Self {
            inner,
            label: label.into(),
            policy,
            gate: PrefixGate::new(wait, 256),
        }
    }
}

impl Provider for GatedProvider {
    fn stream(&self, request: &Request) -> Result<Box<dyn Stream>> {
        // A line that has not declared a reusable opening is not worth a delay.
        if !self.policy.static_prefix || self.policy.mode == CacheMode::Unknown {
            return self.inner.stream(request);
        }
        // Validate before waiting, so a malformed request does not hold a group.
        request.validate()?;
        let key = prefix_group_key(&self.label, request);
        let ttl = self.policy.ttl_ms.map(Duration::from_millis);
        let lease = self.gate.acquire(&key, ttl);
        if !lease.is_leader() {
            drop(lease);
            return self.inner.stream(request);
        }
        match self.inner.stream(request) {
            Ok(stream) => Ok(Box::new(GatedStream {
                inner: stream,
                lease: Some(lease),
            })),
            Err(err) => {
                // The leader failed before it could warm anything; let the
                // followers through now rather than making them wait out the
                // full timeout for a cache that will not appear.
                drop(lease);
                Err(err)
            }
        }
    }
}

/// The bytes a provider can reuse: the system opening, the tool table, the
/// model and the endpoint. The user message is deliberately absent.
pub fn prefix_group_key(provider: &str, request: &Request) -> String {
    let mut system = String::new();
    for message in &request.messages {
        if message.role != Role::System {
            break;
        }
        system.push_str(&message.content);
        system.push('\u{1f}');
    }
    format!(
        "{provider}\u{1e}{}\u{1e}{}\u{1e}{}",
        request.model,
        fingerprint(system.as_bytes()),
        tools_fingerprint(&request.tools)
    )
}

/// One leader/follower slot. `None` means the request was a follower or the
/// group was already warm; it never carries a leader id.
#[derive(Clone)]
struct PrefixGate {
    inner: Arc<GateInner>,
}

impl PrefixGate {
    fn new(wait: Duration, max_groups: usize) -> Self {
        Self {
            inner: Arc::new(GateInner {
                state: Mutex::new(State::default()),
                wait,
                max_groups: max_groups.max(1),
            }),
        }
    }

    fn acquire(&self, key: &str, warm_ttl: Option<Duration>) -> Lease {
        if key.is_empty() {
            return Lease::noop();
        }
        let mut state = lock(&self.inner.state);
        if let Some(ttl) = warm_ttl {
            if let Some(at) = state.warm.get(key).copied() {
                if at.elapsed() < ttl {
                    return Lease::noop();
                }
                state.warm.remove(key);
            }
        }
        loop {
            let (fresh, waiter) = match state.leaders.get(key) {
                Some(entry) => (
                    entry.started.elapsed() < self.inner.wait,
                    Some(Arc::clone(&entry.waiters)),
                ),
                None => (false, None),
            };
            if let Some(waiter) = waiter {
                if fresh {
                    drop(state);
                    waiter.wait(self.inner.wait);
                    return Lease::noop();
                }
                // An old leader is past the wait window. Replace it so later
                // requests do not each pay the full timeout behind a stuck one.
                let old = state.leaders.remove(key);
                drop(state);
                if let Some(old) = old {
                    old.waiters.wake();
                }
                state = lock(&self.inner.state);
                continue;
            }
            let id = state.next_id;
            state.next_id = state.next_id.wrapping_add(1);
            let waiters = Arc::new(Waiter::default());
            state.leaders.insert(
                key.to_string(),
                LeaderEntry {
                    id,
                    started: Instant::now(),
                    waiters,
                },
            );
            return Lease {
                inner: Some(Arc::clone(&self.inner)),
                key: key.to_string(),
                id,
                leader: true,
                warmed: AtomicBool::new(false),
            };
        }
    }
}

struct GateInner {
    state: Mutex<State>,
    wait: Duration,
    max_groups: usize,
}

impl GateInner {
    fn release(&self, key: &str, id: u64) {
        let entry = {
            let mut state = lock(&self.state);
            match state.leaders.get(key) {
                Some(entry) if entry.id == id => state.leaders.remove(key),
                _ => None,
            }
        };
        if let Some(entry) = entry {
            entry.waiters.wake();
        }
    }

    fn mark_warm(&self, key: &str) {
        let mut state = lock(&self.state);
        state.warm.insert(key.to_string(), Instant::now());
        while state.warm.len() > self.max_groups {
            let oldest = state
                .warm
                .iter()
                .min_by_key(|(_, at)| **at)
                .map(|(key, _)| key.clone());
            match oldest {
                Some(key) => {
                    state.warm.remove(&key);
                }
                None => break,
            }
        }
    }
}

#[derive(Default)]
struct State {
    leaders: HashMap<String, LeaderEntry>,
    warm: HashMap<String, Instant>,
    next_id: u64,
}

struct LeaderEntry {
    id: u64,
    started: Instant,
    waiters: Arc<Waiter>,
}

#[derive(Default)]
struct Waiter {
    done: Mutex<bool>,
    wake: Condvar,
}

impl Waiter {
    fn wait(&self, timeout: Duration) {
        let done = lock(&self.done);
        if *done {
            return;
        }
        // One wait is enough: a notification or the timeout lets the follower
        // proceed, and proceeding early is safe. A poisoned lock is treated the
        // same as a timeout rather than panicking a team.
        let _ = self.wake.wait_timeout(done, timeout);
    }

    fn wake(&self) {
        let mut done = lock(&self.done);
        *done = true;
        drop(done);
        self.wake.notify_all();
    }
}

/// A leader's claim. Dropping it releases the group; `mark_warm` records the
/// lifetime the policy actually published.
struct Lease {
    inner: Option<Arc<GateInner>>,
    key: String,
    id: u64,
    leader: bool,
    warmed: AtomicBool,
}

impl Lease {
    fn noop() -> Self {
        Self {
            inner: None,
            key: String::new(),
            id: 0,
            leader: false,
            warmed: AtomicBool::new(true),
        }
    }

    fn is_leader(&self) -> bool {
        self.leader && self.inner.is_some()
    }

    fn mark_warm(&self) {
        if !self.is_leader() || self.warmed.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(inner) = &self.inner {
            inner.mark_warm(&self.key);
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if self.leader {
            if let Some(inner) = self.inner.take() {
                inner.release(&self.key, self.id);
            }
        }
    }
}

struct GatedStream {
    inner: Box<dyn Stream>,
    lease: Option<Lease>,
}

impl Stream for GatedStream {
    fn recv(&mut self) -> Result<Option<Delta>> {
        let result = self.inner.recv();
        if let Some(lease) = self.lease.take() {
            // The first non-empty event means prefill reached the wire; that is
            // the moment a follower can reuse the prefix. A clean empty stream
            // proves nothing about the cache, so it does not mark warm.
            if matches!(result, Ok(Some(_))) {
                lease.mark_warm();
            }
            drop(lease);
        }
        result
    }

    fn close(&mut self) {
        self.inner.close();
        // Closing a leader before its first event must wake the group.
        self.lease.take();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{Message, ToolSpec};
    use crate::{CacheScope, Delta};
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::thread;

    fn request(system: &str, user: &str) -> Request {
        Request {
            model: "test-model".into(),
            messages: vec![Message::system(system), Message::user(user)],
            tools: vec![ToolSpec {
                name: "fs_read".into(),
                description: "read a file".into(),
                schema: json!({"type": "object"}),
            }],
            temperature: None,
            max_tokens: None,
            stop: Vec::new(),
            ..Request::default()
        }
    }

    fn policy() -> CachePolicy {
        CachePolicy {
            mode: CacheMode::Automatic,
            scope: CacheScope::Shared,
            ttl_ms: None,
            static_prefix: true,
            allows_history_rewrite: false,
        }
    }

    fn gate(wait_ms: u64) -> PrefixGate {
        PrefixGate::new(Duration::from_millis(wait_ms), 16)
    }

    #[test]
    fn a_system_or_tool_change_is_a_different_group() {
        let base = prefix_group_key("host", &request("system", "one"));
        assert_eq!(base, prefix_group_key("host", &request("system", "two")));
        assert_ne!(base, prefix_group_key("host", &request("other", "one")));
        let mut changed = request("system", "one");
        changed.tools.clear();
        assert_ne!(base, prefix_group_key("host", &changed));
        assert_ne!(
            base,
            prefix_group_key("host", &{
                let mut other = request("system", "one");
                other.model = "other-model".into();
                other
            })
        );
    }

    #[test]
    fn a_second_request_waits_for_the_leader() {
        let gate = gate(500);
        let leader = gate.acquire("same", None);
        assert!(leader.is_leader());
        let (tx, rx) = mpsc::channel();
        let follower_gate = gate.clone();
        let handle = thread::spawn(move || {
            let follower = follower_gate.acquire("same", None);
            let _ = tx.send(follower.is_leader());
        });
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        drop(leader);
        assert_eq!(rx.recv_timeout(Duration::from_millis(500)), Ok(false));
        handle.join().expect("follower thread");
    }

    #[test]
    fn a_different_prefix_does_not_wait() {
        let gate = gate(500);
        let _leader = gate.acquire("one", None);
        let started = Instant::now();
        let other = gate.acquire("two", None);
        assert!(other.is_leader());
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn a_warm_group_skips_the_gate() {
        let gate = gate(500);
        let leader = gate.acquire("same", Some(Duration::from_secs(1)));
        leader.mark_warm();
        drop(leader);
        let started = Instant::now();
        let warm = gate.acquire("same", Some(Duration::from_secs(1)));
        assert!(!warm.is_leader());
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn a_silent_leader_does_not_hold_a_follower_forever() {
        let gate = gate(50);
        let _leader = gate.acquire("same", None);
        let started = Instant::now();
        let follower = gate.acquire("same", None);
        assert!(!follower.is_leader());
        assert!(started.elapsed() >= Duration::from_millis(40));
    }

    #[test]
    fn a_leader_error_wakes_the_group() {
        let gate = gate(500);
        let leader = gate.acquire("same", None);
        let (tx, rx) = mpsc::channel();
        let follower_gate = gate.clone();
        let _handle = thread::spawn(move || {
            let follower = follower_gate.acquire("same", None);
            let _ = tx.send(follower.is_leader());
        });
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        drop(leader);
        assert_eq!(rx.recv_timeout(Duration::from_millis(500)), Ok(false));
    }

    struct ProbeProvider {
        calls: Arc<AtomicUsize>,
    }

    impl Provider for ProbeProvider {
        fn stream(&self, _request: &Request) -> Result<Box<dyn Stream>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(ProbeStream { first: true }))
        }
    }

    struct ProbeStream {
        first: bool,
    }

    impl Stream for ProbeStream {
        fn recv(&mut self) -> Result<Option<Delta>> {
            if self.first {
                self.first = false;
                Ok(Some(Delta {
                    text: "x".into(),
                    ..Delta::default()
                }))
            } else {
                Ok(None)
            }
        }

        fn close(&mut self) {}
    }

    #[test]
    fn a_gated_provider_releases_the_follower_on_the_first_event() {
        let calls = Arc::new(AtomicUsize::new(0));
        let provider = Arc::new(GatedProvider::with_wait(
            Arc::new(ProbeProvider {
                calls: Arc::clone(&calls),
            }),
            "host",
            policy(),
            Duration::from_millis(500),
        ));
        let request = request("system", "one");
        let mut leader = provider.stream(&request).expect("leader stream");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let (tx, rx) = mpsc::channel();
        let follower_provider = Arc::clone(&provider);
        let follower_request = request.clone();
        let _handle = thread::spawn(move || {
            let stream = follower_provider.stream(&follower_request);
            let _ = tx.send(stream.is_ok());
        });
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        let first = leader.recv().expect("first delta");
        assert!(first.is_some());
        assert_eq!(rx.recv_timeout(Duration::from_millis(500)), Ok(true));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_gated_provider_releases_when_the_leader_is_dropped() {
        let calls = Arc::new(AtomicUsize::new(0));
        let provider = Arc::new(GatedProvider::with_wait(
            Arc::new(ProbeProvider {
                calls: Arc::clone(&calls),
            }),
            "host",
            policy(),
            Duration::from_millis(500),
        ));
        let request = request("system", "one");
        let leader = provider.stream(&request).expect("leader stream");
        drop(leader);
        let started = Instant::now();
        let follower = provider.stream(&request).expect("follower stream");
        assert!(started.elapsed() < Duration::from_millis(100));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        drop(follower);
    }

    #[test]
    fn a_gated_provider_does_not_wait_on_an_unknown_line() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut unknown = policy();
        unknown.mode = CacheMode::Unknown;
        let provider = Arc::new(GatedProvider::with_wait(
            Arc::new(ProbeProvider {
                calls: Arc::clone(&calls),
            }),
            "host",
            unknown,
            Duration::from_millis(500),
        ));
        let request = request("system", "one");
        let started = Instant::now();
        let _first = provider.stream(&request).expect("first stream");
        let _second = provider.stream(&request).expect("second stream");
        assert!(started.elapsed() < Duration::from_millis(100));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
