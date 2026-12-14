//! Consumer-owned error metadata.
//!
//! `agent_evolution_llm` deliberately keeps retry fields in `ProviderError`, which does
//! not implement `std::error::Error` and therefore cannot travel as the `source`
//! of a `agent_evolution_core::Error`. To keep the retry policy in this crate (and avoid
//! a dependency on any concrete provider), the scripted fake — and, later, a
//! real provider adapter — attaches [`ProviderFailure`] as the source. The
//! helpers here downcast that source to recover `code`, `retryable` and
//! `retry_after`.

use agent_evolution_core::{Error, ErrorKind};
use std::fmt;
use std::time::Duration;

/// Retry-relevant details carried as the source of a `agent_evolution_core::Error`.
#[derive(Debug, Clone)]
pub struct ProviderFailure {
    pub message: String,
    pub code: String,
    pub retryable: bool,
    pub retry_after: Duration,
    pub cancelled: bool,
}

impl fmt::Display for ProviderFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProviderFailure {}

/// Build a provider-shaped error with retry metadata attached.
pub fn provider_error(
    message: impl Into<String>,
    code: impl Into<String>,
    retryable: bool,
    retry_after: Duration,
) -> Error {
    let message = message.into();
    Error::new(ErrorKind::Refused, message.clone()).with_source(ProviderFailure {
        message,
        code: code.into(),
        retryable,
        retry_after,
        cancelled: false,
    })
}

/// The cancellation sentinel. Never retryable; never recorded as an `error`
/// event by the turn loop.
pub fn cancelled_error() -> Error {
    Error::new(ErrorKind::Refused, "agent: cancelled").with_source(ProviderFailure {
        message: "agent: cancelled".to_string(),
        code: "cancelled".to_string(),
        retryable: false,
        retry_after: Duration::ZERO,
        cancelled: true,
    })
}

fn failure(err: &Error) -> Option<&ProviderFailure> {
    std::error::Error::source(err)?.downcast_ref::<ProviderFailure>()
}

pub fn is_cancelled(err: &Error) -> bool {
    failure(err).map(|f| f.cancelled).unwrap_or(false)
}

pub fn code_of(err: &Error) -> &str {
    failure(err).map(|f| f.code.as_str()).unwrap_or("")
}

pub fn retryable_of(err: &Error) -> bool {
    failure(err).map(|f| f.retryable).unwrap_or(false)
}

pub fn retry_after_of(err: &Error) -> Duration {
    failure(err)
        .map(|f| f.retry_after)
        .unwrap_or(Duration::ZERO)
}

/// How long the loop waits before retrying `err` on `attempt` (zero-based).
///
/// A provider that named `retry_after` wins: it knows its own reset window. A
/// transport failure usually has no such header, so the fallback is exponential
/// from 250 ms to an 8 s base, plus deterministic jitter up to half the base.
/// The jitter spreads clients that failed together; `seed` is the loop clock,
/// which keeps tests reproducible and needs no random-number dependency.
pub fn retry_delay(err: &Error, attempt: u32, seed: u64) -> Duration {
    let retry_after = retry_after_of(err);
    if !retry_after.is_zero() {
        return retry_after;
    }
    let base_ms = 250u64.saturating_mul(1u64 << attempt.min(5)).min(8_000);
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    seed.hash(&mut hasher);
    attempt.hash(&mut hasher);
    code_of(err).hash(&mut hasher);
    let jitter_ms = hasher.finish() % (base_ms / 2 + 1);
    Duration::from_millis((base_ms + jitter_ms).min(10_000))
}

/// The internal error for a model that asked for tools none can run. The code
/// is carried as metadata so the loop can record it on the `error` event.
pub fn refusal_error(message: impl Into<String>, code: impl Into<String>) -> Error {
    let message = message.into();
    Error::new(ErrorKind::Refused, message.clone()).with_source(ProviderFailure {
        message,
        code: code.into(),
        retryable: false,
        retry_after: Duration::ZERO,
        cancelled: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_wins_over_backoff() {
        let err = provider_error("busy", "busy", true, Duration::from_secs(7));
        assert_eq!(retry_delay(&err, 0, 42), Duration::from_secs(7));
    }

    #[test]
    fn backoff_grows_and_stays_under_the_cap() {
        let err = provider_error("reset", "io", true, Duration::ZERO);
        let mut previous = Duration::ZERO;
        for attempt in 0..6 {
            let delay = retry_delay(&err, attempt, 42);
            assert!(delay > previous, "attempt {attempt}: {delay:?}");
            assert!(
                delay <= Duration::from_secs(10),
                "attempt {attempt}: {delay:?}"
            );
            previous = delay;
        }
    }

    #[test]
    fn jitter_depends_on_the_seed() {
        let err = provider_error("reset", "io", true, Duration::ZERO);
        let delays: std::collections::BTreeSet<u64> = (0..8)
            .map(|seed| retry_delay(&err, 0, seed).as_millis() as u64)
            .collect();
        assert!(delays.len() > 1, "jitter did not vary: {delays:?}");
        for delay in delays {
            assert!((250..=375).contains(&delay), "delay {delay}");
        }
    }
}
