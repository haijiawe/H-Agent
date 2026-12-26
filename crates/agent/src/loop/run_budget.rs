//! A shared, thread-safe budget for one run and every nested call it makes.
//!
//! `max_steps`, tool deadlines and cancellation already exist, but each ends at
//! a different boundary: a step cap only counts model calls, a tool deadline
//! only bounds one tool, and neither bounds a subagent or a retry started from
//! inside the turn. This module is the one ledger those boundaries can share:
//! a parent hands the same [`RunBudget`] to nested work, and every call takes
//! calls and money out of it atomically before doing anything.
//!
//! Two rules are deliberately conservative:
//!
//! * An unknown price is never treated as zero. When a cost limit is set, a
//!   call whose cost is [`CostEstimate::Unknown`] is refused instead of running
//!   for free.
//! * An unsettled lease is charged as unknown when it is dropped: a cancelled or
//!   failed call may still have cost money, so dropping it does not refund the
//!   reservation as if nothing happened.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use crate::cancel::{Cancel, Cause};

/// What the caller knows about one call's price before starting it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostEstimate {
    /// A known price in micros (1e-6 of the billing currency).
    Known(u64),
    /// The price is not known. It is refused under a cost limit, never charged
    /// as zero.
    Unknown,
}

/// Upper bounds shared by a run and its nested calls. `None` means unbounded on
/// that axis; the budget still tracks usage.
#[derive(Debug, Clone, Default)]
pub struct RunLimits {
    pub max_calls: Option<u64>,
    pub max_cost_micros: Option<u64>,
    pub deadline: Option<Instant>,
}

/// Why a call was not allowed to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetDenial {
    Cancelled(Cause),
    Deadline,
    CallsExhausted {
        limit: u64,
    },
    CostExhausted {
        limit: u64,
        needed: u64,
        remaining: u64,
    },
    UnknownCost {
        limit: u64,
    },
}

impl BudgetDenial {
    /// Stable machine code for the error event.
    pub fn code(&self) -> &'static str {
        match self {
            BudgetDenial::Cancelled(_) => "cancelled",
            BudgetDenial::Deadline => "budget_deadline",
            BudgetDenial::CallsExhausted { .. } => "budget_calls",
            BudgetDenial::CostExhausted { .. } => "budget_cost",
            BudgetDenial::UnknownCost { .. } => "budget_unknown_cost",
        }
    }

    /// Human-readable explanation, recorded next to the code.
    pub fn message(&self) -> String {
        match self {
            BudgetDenial::Cancelled(cause) => format!("cancelled ({})", cause.as_str()),
            BudgetDenial::Deadline => "h-agent: run budget deadline has passed".to_string(),
            BudgetDenial::CallsExhausted { limit } => {
                format!("h-agent: run budget allows {limit} call(s), all spent")
            }
            BudgetDenial::CostExhausted {
                limit,
                needed,
                remaining,
            } => format!(
                "h-agent: run budget costs at most {limit} micros; this call needs {needed}, {remaining} left"
            ),
            BudgetDenial::UnknownCost { limit } => format!(
                "h-agent: run budget costs at most {limit} micros and this call's price is unknown; an unknown price is not charged as zero"
            ),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, BudgetDenial::Cancelled(_))
    }
}

/// A point-in-time view of what is left. Used to hand a child a bounded slice
/// and to explain why a later call was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetSnapshot {
    pub calls_used: u64,
    pub calls_remaining: Option<u64>,
    pub cost_spent_micros: u64,
    pub cost_reserved_micros: u64,
    pub cost_remaining_micros: Option<u64>,
    pub unknown_cost_calls: u64,
    pub time_remaining: Option<Duration>,
    pub expired: bool,
}

#[derive(Debug, Default)]
struct State {
    calls_used: u64,
    /// Calls that started and were charged as unknown (no reliable price).
    unknown_cost_calls: u64,
    /// Money provisionally taken for in-flight leases.
    cost_reserved: u64,
    /// Money settled as spent (including unsettled leases charged conservatively).
    cost_spent: u64,
}

#[derive(Debug)]
struct Inner {
    limits: RunLimits,
    state: Mutex<State>,
}

/// A cloneable handle to one shared budget. Clones are the same ledger, so two
/// subtasks racing for the last call or the last micro only one gets it.
#[derive(Debug, Clone)]
pub struct RunBudget {
    inner: Arc<Inner>,
    /// Set only for a budget derived with [`RunBudget::narrow`]. Every call
    /// through it also spends the parent's ledger.
    parent: Arc<OnceLock<RunBudget>>,
}

impl RunBudget {
    pub fn new(limits: RunLimits) -> Self {
        Self {
            inner: Arc::new(Inner {
                limits,
                state: Mutex::new(State::default()),
            }),
            parent: Arc::new(OnceLock::new()),
        }
    }

    fn with_parent(limits: RunLimits, parent: RunBudget) -> Self {
        let budget = Self::new(limits);
        let _ = budget.parent.set(parent);
        budget
    }

    pub fn limits(&self) -> &RunLimits {
        &self.inner.limits
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Take one call and its estimated cost from the ledger, or say why not.
    ///
    /// Cancellation and the deadline are checked before anything is consumed,
    /// so a cancelled or expired run never starts another call. Calls and cost
    /// are committed together under one lock; a refusal on either axis
    /// consumes neither.
    pub fn try_acquire(
        &self,
        cancel: &Cancel,
        cost: CostEstimate,
    ) -> Result<BudgetLease, BudgetDenial> {
        if cancel.is_cancelled() {
            return Err(BudgetDenial::Cancelled(
                cancel.cause().unwrap_or(Cause::Unknown),
            ));
        }
        let mut state = self.lock();
        let limits = &self.inner.limits;
        if let Some(deadline) = limits.deadline {
            if Instant::now() >= deadline {
                return Err(BudgetDenial::Deadline);
            }
        }
        if let Some(limit) = limits.max_calls {
            if state.calls_used >= limit {
                return Err(BudgetDenial::CallsExhausted { limit });
            }
        }
        let reserved = match cost {
            CostEstimate::Known(micros) => micros,
            CostEstimate::Unknown => 0,
        };
        if let Some(limit) = limits.max_cost_micros {
            if cost == CostEstimate::Unknown {
                return Err(BudgetDenial::UnknownCost { limit });
            }
            let committed = state
                .cost_spent
                .saturating_add(state.cost_reserved)
                .saturating_add(reserved);
            if committed > limit {
                let remaining =
                    limit.saturating_sub(state.cost_spent.saturating_add(state.cost_reserved));
                return Err(BudgetDenial::CostExhausted {
                    limit,
                    needed: reserved,
                    remaining,
                });
            }
        }
        state.calls_used = state.calls_used.saturating_add(1);
        state.cost_reserved = state.cost_reserved.saturating_add(reserved);
        Ok(BudgetLease {
            budget: self.clone(),
            reserved_micros: reserved,
            settled: false,
            parent_reserved: None,
        })
    }

    /// Settle a lease with what the call actually cost. Called by
    /// [`BudgetLease::settle`].
    fn settle(&self, reserved: u64, actual: CostEstimate) {
        let mut state = self.lock();
        state.cost_reserved = state.cost_reserved.saturating_sub(reserved);
        match actual {
            CostEstimate::Known(micros) => {
                state.cost_spent = state.cost_spent.saturating_add(micros);
            }
            CostEstimate::Unknown => {
                // The reservation is what was set aside; an unknown final price
                // cannot be proven smaller, so it is conservatively spent in
                // full and counted as an unknown-price call.
                state.cost_spent = state.cost_spent.saturating_add(reserved);
                state.unknown_cost_calls = state.unknown_cost_calls.saturating_add(1);
            }
        }
    }

    /// A consistent snapshot of usage and what remains.
    pub fn snapshot(&self) -> BudgetSnapshot {
        let state = self.lock();
        let limits = &self.inner.limits;
        let committed = state.cost_spent.saturating_add(state.cost_reserved);
        let deadline = limits
            .deadline
            .map(|d| d.saturating_duration_since(Instant::now()));
        BudgetSnapshot {
            calls_used: state.calls_used,
            calls_remaining: limits
                .max_calls
                .map(|limit| limit.saturating_sub(state.calls_used)),
            cost_spent_micros: state.cost_spent,
            cost_reserved_micros: state.cost_reserved,
            cost_remaining_micros: limits
                .max_cost_micros
                .map(|limit| limit.saturating_sub(committed)),
            unknown_cost_calls: state.unknown_cost_calls,
            time_remaining: deadline,
            expired: deadline == Some(Duration::ZERO),
        }
    }

    /// Derive a stricter child budget that also spends this parent's ledger.
    ///
    /// The child's limits are capped by what the parent has left *now*; a
    /// separate local counter enforces the child's own slice, while each child
    /// call still acquires from the parent first, so siblings and the parent
    /// never overspend the shared total.
    pub fn narrow(&self, limits: RunLimits) -> RunBudget {
        let now = self.snapshot();
        let capped_calls = cap(limits.max_calls, now.calls_remaining);
        let capped_cost = cap(limits.max_cost_micros, now.cost_remaining_micros);
        let capped_deadline = match (limits.deadline, self.inner.limits.deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, b) => b,
        };
        RunBudget::with_parent(
            RunLimits {
                max_calls: capped_calls,
                max_cost_micros: capped_cost,
                deadline: capped_deadline,
            },
            self.clone(),
        )
    }

    /// Take a call from a child budget: check the child's own slice first, then
    /// acquire from its parent (which may itself be a child), and only then
    /// commit the child's ledger. A refusal on either ledger consumes neither.
    pub fn try_call(
        &self,
        cancel: &Cancel,
        cost: CostEstimate,
    ) -> Result<BudgetLease, BudgetDenial> {
        let Some(parent) = self.parent.get() else {
            return self.try_acquire(cancel, cost);
        };
        if cancel.is_cancelled() {
            return Err(BudgetDenial::Cancelled(
                cancel.cause().unwrap_or(Cause::Unknown),
            ));
        }
        let mut state = self.lock();
        // Probe the child's slice while holding its lock, then acquire from
        // the parent (which may itself be a child), then commit the child's
        // ledger. Lock order is always child then parent; a refusal on either
        // ledger consumes neither.
        self.check_local(&state, cost)?;
        let parent_lease = parent.try_call(cancel, cost)?;
        let reserved = match cost {
            CostEstimate::Known(m) => m,
            CostEstimate::Unknown => 0,
        };
        state.calls_used = state.calls_used.saturating_add(1);
        state.cost_reserved = state.cost_reserved.saturating_add(reserved);
        drop(state);
        Ok(BudgetLease {
            budget: self.clone(),
            reserved_micros: reserved,
            settled: false,
            parent_reserved: Some((parent.clone(), Box::new(parent_lease))),
        })
    }

    fn check_local(&self, state: &State, cost: CostEstimate) -> Result<(), BudgetDenial> {
        let limits = &self.inner.limits;
        if let Some(deadline) = limits.deadline {
            if Instant::now() >= deadline {
                return Err(BudgetDenial::Deadline);
            }
        }
        if let Some(limit) = limits.max_calls {
            if state.calls_used >= limit {
                return Err(BudgetDenial::CallsExhausted { limit });
            }
        }
        if let Some(limit) = limits.max_cost_micros {
            if cost == CostEstimate::Unknown {
                return Err(BudgetDenial::UnknownCost { limit });
            }
            let reserved = match cost {
                CostEstimate::Known(m) => m,
                CostEstimate::Unknown => 0,
            };
            let committed = state
                .cost_spent
                .saturating_add(state.cost_reserved)
                .saturating_add(reserved);
            if committed > limit {
                return Err(BudgetDenial::CostExhausted {
                    limit,
                    needed: reserved,
                    remaining: limit
                        .saturating_sub(state.cost_spent.saturating_add(state.cost_reserved)),
                });
            }
        }
        Ok(())
    }
}

fn cap(child: Option<u64>, parent_remaining: Option<u64>) -> Option<u64> {
    match (child, parent_remaining) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// One live call's hold on a [`RunBudget`].
#[derive(Debug)]
pub struct BudgetLease {
    budget: RunBudget,
    reserved_micros: u64,
    settled: bool,
    parent_reserved: Option<(RunBudget, Box<BudgetLease>)>,
}

impl BudgetLease {
    /// Record what the call actually cost. A known price replaces the
    /// reservation (it may be lower or higher; a higher actual cost makes later
    /// calls fail, it does not rewrite the past). An unknown price conservatively
    /// spends the whole reservation and counts as an unknown-price call.
    pub fn settle(mut self, actual: CostEstimate) {
        self.finish(actual);
        self.settled = true;
    }

    fn finish(&mut self, actual: CostEstimate) {
        if let Some((_, parent_lease)) = self.parent_reserved.take() {
            (*parent_lease).settle(actual);
        }
        self.budget.settle(self.reserved_micros, actual);
    }
}

impl Drop for BudgetLease {
    fn drop(&mut self) {
        if !self.settled {
            // A lease dropped without a report (error, cancellation, early
            // return) may still have spent money: charge it as unknown rather
            // than silently refunding it.
            self.finish(CostEstimate::Unknown);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_price_is_refused_under_a_cost_limit_and_not_charged_as_zero() {
        let budget = RunBudget::new(RunLimits {
            max_cost_micros: Some(1_000),
            ..Default::default()
        });
        let cancel = Cancel::default();
        let denied = budget
            .try_acquire(&cancel, CostEstimate::Unknown)
            .expect_err("unknown price must not run under a cost cap");
        assert_eq!(denied, BudgetDenial::UnknownCost { limit: 1_000 });
        assert_eq!(denied.code(), "budget_unknown_cost");
        let snap = budget.snapshot();
        assert_eq!(snap.cost_spent_micros, 0);
        assert_eq!(snap.calls_used, 0);
        assert_eq!(snap.unknown_cost_calls, 0);
    }

    #[test]
    fn without_a_cost_limit_an_unknown_price_is_tracked_not_zero() {
        let budget = RunBudget::new(RunLimits {
            max_calls: Some(2),
            ..Default::default()
        });
        let cancel = Cancel::default();
        let lease = budget
            .try_acquire(&cancel, CostEstimate::Unknown)
            .expect("no cost cap");
        lease.settle(CostEstimate::Unknown);
        let snap = budget.snapshot();
        assert_eq!(snap.unknown_cost_calls, 1);
        assert_eq!(snap.calls_used, 1);
        assert_eq!(snap.calls_remaining, Some(1));
    }

    #[test]
    fn an_unsettled_lease_is_charged_as_unknown_not_refunded() {
        let budget = RunBudget::new(RunLimits {
            max_cost_micros: Some(1_000),
            ..Default::default()
        });
        let cancel = Cancel::default();
        {
            let _lease = budget
                .try_acquire(&cancel, CostEstimate::Known(400))
                .expect("within budget");
        }
        let snap = budget.snapshot();
        assert_eq!(snap.cost_spent_micros, 400);
        assert_eq!(snap.unknown_cost_calls, 1);
        assert_eq!(snap.cost_remaining_micros, Some(600));
    }

    #[test]
    fn a_settled_lease_refunds_to_actual_cost_but_a_higher_actual_denies_the_next() {
        let budget = RunBudget::new(RunLimits {
            max_cost_micros: Some(1_000),
            ..Default::default()
        });
        let cancel = Cancel::default();
        let lease = budget
            .try_acquire(&cancel, CostEstimate::Known(800))
            .expect("within budget");
        lease.settle(CostEstimate::Known(900));
        let denied = budget
            .try_acquire(&cancel, CostEstimate::Known(101))
            .expect_err("only 100 left");
        assert_eq!(
            denied,
            BudgetDenial::CostExhausted {
                limit: 1_000,
                needed: 101,
                remaining: 100
            }
        );
    }

    #[test]
    fn two_parallel_subtasks_racing_for_the_last_quota_only_one_succeeds() {
        // 1000 micros, each asks for 600: exactly one can start. Both race on
        // two OS threads using clones of the same budget.
        let budget = RunBudget::new(RunLimits {
            max_cost_micros: Some(1_000),
            ..Default::default()
        });
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let budget = budget.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let cancel = Cancel::default();
                barrier.wait();
                budget
                    .try_acquire(&cancel, CostEstimate::Known(600))
                    .is_ok()
            }));
        }
        let wins: usize = handles
            .into_iter()
            .map(|h| h.join().expect("thread") as usize)
            .sum();
        assert_eq!(wins, 1, "the last quota must only be sold once");
        assert_eq!(budget.snapshot().calls_used, 1);
    }

    #[test]
    fn a_cancelled_run_does_not_start_another_call() {
        let budget = RunBudget::new(RunLimits {
            max_calls: Some(5),
            ..Default::default()
        });
        let cancel = Cancel::default();
        let first = budget
            .try_acquire(&cancel, CostEstimate::Known(1))
            .expect("first call");
        first.settle(CostEstimate::Known(1));
        cancel.cancel_with(Cause::User);
        let denied = budget
            .try_acquire(&cancel, CostEstimate::Known(1))
            .expect_err("cancelled");
        assert_eq!(denied, BudgetDenial::Cancelled(Cause::User));
        assert!(denied.is_cancelled());
        assert_eq!(budget.snapshot().calls_used, 1);
    }

    #[test]
    fn a_past_deadline_refuses_without_consuming_calls() {
        let budget = RunBudget::new(RunLimits {
            max_calls: Some(3),
            deadline: Some(Instant::now() - Duration::from_millis(1)),
            ..Default::default()
        });
        let cancel = Cancel::default();
        let denied = budget
            .try_acquire(&cancel, CostEstimate::Known(1))
            .expect_err("deadline has passed");
        assert_eq!(denied, BudgetDenial::Deadline);
        let snap = budget.snapshot();
        assert_eq!(snap.calls_used, 0);
        assert!(snap.expired);
        assert_eq!(snap.time_remaining, Some(Duration::ZERO));
    }

    #[test]
    fn a_narrow_child_is_capped_by_the_parents_remaining_quota() {
        let parent = RunBudget::new(RunLimits {
            max_calls: Some(3),
            max_cost_micros: Some(1_000),
            ..Default::default()
        });
        let cancel = Cancel::default();
        parent
            .try_acquire(&cancel, CostEstimate::Known(700))
            .expect("parent call")
            .settle(CostEstimate::Known(700));
        let child = parent.narrow(RunLimits {
            max_calls: Some(10),
            max_cost_micros: Some(5_000),
            deadline: None,
        });
        let snap = child.snapshot();
        assert_eq!(snap.calls_remaining, Some(2));
        assert_eq!(snap.cost_remaining_micros, Some(300));
        // Child's first call spends from both ledgers...
        child
            .try_call(&cancel, CostEstimate::Known(200))
            .expect("within both")
            .settle(CostEstimate::Known(200));
        assert_eq!(parent.snapshot().calls_used, 2);
        assert_eq!(parent.snapshot().cost_spent_micros, 900);
        // ...and a child call over what the parent has left is refused by the parent.
        let denied = child
            .try_call(&cancel, CostEstimate::Known(200))
            .expect_err("child slice only has 100 left");
        assert_eq!(
            denied,
            BudgetDenial::CostExhausted {
                // The child's slice was capped at the parent's 300 remaining.
                limit: 300,
                needed: 200,
                remaining: 100
            }
        );
        assert_eq!(
            child.snapshot().calls_used,
            1,
            "refusal consumes neither ledger"
        );
    }
}
