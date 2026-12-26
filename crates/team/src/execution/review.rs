//! Review of results produced by several workers on one task.
//!
//! Two workers repeating the same claim is not proof when both point at the
//! same evidence digest: corroboration counts **distinct evidence**, not
//! citations or agents. A receipt from an older task revision is kept as
//! rejected history and can never overwrite the current revision, and a review
//! only counts as independent when its reviewer is not one of the producers of
//! that claim.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// One piece of evidence, identified by the digest of its content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    /// Content digest or another stable identity of the evidence itself.
    /// Two citations with the same digest are one piece of evidence.
    pub digest: String,
    /// Where a human can find it (path, URL, page, row). Different locators do
    /// not make a second copy of the same digest.
    pub locator: String,
}

impl Evidence {
    pub fn new(digest: impl Into<String>, locator: impl Into<String>) -> Evidence {
        Evidence {
            digest: digest.into(),
            locator: locator.into(),
        }
    }
}

/// One factual claim in a worker's submission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    /// Question or topic this claim answers; claims with the same key are
    /// compared with each other.
    pub key: String,
    /// The asserted value (a number, a date, a short finding).
    pub value: String,
    /// Evidence the worker cites for this value.
    pub evidence: Vec<Evidence>,
}

impl Claim {
    pub fn new(key: impl Into<String>, value: impl Into<String>, evidence: Vec<Evidence>) -> Claim {
        Claim {
            key: key.into(),
            value: value.into(),
            evidence,
        }
    }
}

/// A structured result a worker submits for a task revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimSubmission {
    pub task: String,
    /// Task revision this result was produced against (`Task::revision`).
    pub revision: u32,
    pub producer: String,
    pub claims: Vec<Claim>,
}

impl ClaimSubmission {
    pub fn new(
        task: impl Into<String>,
        revision: u32,
        producer: impl Into<String>,
        claims: Vec<Claim>,
    ) -> ClaimSubmission {
        ClaimSubmission {
            task: task.into(),
            revision,
            producer: producer.into(),
            claims,
        }
    }
}

/// An independent check of one claim by someone who did not produce it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndependentReview {
    pub task: String,
    pub revision: u32,
    pub reviewer: String,
    pub key: String,
    pub value: String,
    pub evidence: Vec<Evidence>,
}

impl IndependentReview {
    pub fn new(
        task: impl Into<String>,
        revision: u32,
        reviewer: impl Into<String>,
        key: impl Into<String>,
        value: impl Into<String>,
        evidence: Vec<Evidence>,
    ) -> IndependentReview {
        IndependentReview {
            task: task.into(),
            revision,
            reviewer: reviewer.into(),
            key: key.into(),
            value: value.into(),
            evidence,
        }
    }
}

/// Where a record came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordKind {
    Submission,
    Review,
}

/// Why a record was kept out of the current result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    WrongTask,
    StaleRevision,
    FutureRevision,
    SelfReview,
}

/// A record that was refused, preserved so the caller can see what was ignored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedRecord {
    pub kind: RecordKind,
    pub producer: String,
    pub revision: u32,
    pub reason: RejectReason,
}

/// All support gathered for one candidate value of a claim.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueSupport {
    pub value: String,
    /// Distinct workers that submitted this value.
    pub producers: Vec<String>,
    /// Distinct independent reviewers that confirmed this value.
    pub reviewers: Vec<String>,
    /// Distinct non-empty evidence digests; duplicates collapsed.
    pub evidence: Vec<String>,
    pub distinct_evidence: usize,
}

/// How strong the current answer for one claim key is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeStatus {
    /// All current records agree, but no evidence digest was supplied.
    NoEvidence,
    /// All current records agree on exactly one distinct evidence digest.
    SingleSource,
    /// All current records agree and cite at least two distinct digests.
    Corroborated,
    /// Values conflict; one value has strictly more distinct evidence than the
    /// next one and is chosen explicitly.
    Decided,
    /// Values conflict and the top evidence counts tie; nothing is chosen.
    Unresolved,
}

/// Review result for one claim key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewedClaim {
    pub key: String,
    pub status: OutcomeStatus,
    /// The chosen value, present only for `Corroborated`, `SingleSource`,
    /// `NoEvidence` (the agreed value) and `Decided` (the winner).
    pub winner: Option<String>,
    /// Every candidate value, sorted by value string for stable output.
    pub values: Vec<ValueSupport>,
}

/// Task-level review over the current revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutcomeReview {
    pub task: String,
    pub revision: u32,
    /// Claim keys sorted lexicographically.
    pub claims: Vec<ReviewedClaim>,
    /// Stale, future, wrong-task and self-review records that were refused.
    pub rejected: Vec<RejectedRecord>,
}

#[derive(Default)]
struct Accum {
    producers: BTreeSet<String>,
    reviewers: BTreeSet<String>,
    evidence: BTreeSet<String>,
}

fn is_current(
    rejected: &mut Vec<RejectedRecord>,
    kind: RecordKind,
    task: &str,
    revision: u32,
    actual_task: &str,
    actual_revision: u32,
    producer: &str,
) -> bool {
    if actual_task != task {
        rejected.push(RejectedRecord {
            kind,
            producer: producer.to_string(),
            revision: actual_revision,
            reason: RejectReason::WrongTask,
        });
        return false;
    }
    if actual_revision < revision {
        rejected.push(RejectedRecord {
            kind,
            producer: producer.to_string(),
            revision: actual_revision,
            reason: RejectReason::StaleRevision,
        });
        return false;
    }
    if actual_revision > revision {
        rejected.push(RejectedRecord {
            kind,
            producer: producer.to_string(),
            revision: actual_revision,
            reason: RejectReason::FutureRevision,
        });
        return false;
    }
    true
}

impl OutcomeReview {
    /// Assemble the current outcome for `task` at `revision`.
    ///
    /// Only submissions and reviews for exactly this task and revision take
    /// part. Older records land in `rejected` as `StaleRevision`, newer ones as
    /// `FutureRevision`; a review whose reviewer also produced any claim under
    /// the same key lands as `SelfReview`.
    pub fn assemble(
        task: &str,
        revision: u32,
        submissions: &[ClaimSubmission],
        reviews: &[IndependentReview],
    ) -> OutcomeReview {
        let mut rejected = Vec::new();
        let mut by_key: BTreeMap<String, BTreeMap<String, Accum>> = BTreeMap::new();
        let mut producers_by_key: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

        for submission in submissions {
            if !is_current(
                &mut rejected,
                RecordKind::Submission,
                task,
                revision,
                &submission.task,
                submission.revision,
                &submission.producer,
            ) {
                continue;
            }
            for claim in &submission.claims {
                producers_by_key
                    .entry(claim.key.clone())
                    .or_default()
                    .insert(submission.producer.clone());
                let slot = by_key
                    .entry(claim.key.clone())
                    .or_default()
                    .entry(claim.value.clone())
                    .or_default();
                slot.producers.insert(submission.producer.clone());
                for evidence in &claim.evidence {
                    if !evidence.digest.is_empty() {
                        slot.evidence.insert(evidence.digest.clone());
                    }
                }
            }
        }

        for review in reviews {
            if !is_current(
                &mut rejected,
                RecordKind::Review,
                task,
                revision,
                &review.task,
                review.revision,
                &review.reviewer,
            ) {
                continue;
            }
            let self_review = producers_by_key
                .get(&review.key)
                .is_some_and(|producers| producers.contains(&review.reviewer));
            if self_review {
                rejected.push(RejectedRecord {
                    kind: RecordKind::Review,
                    producer: review.reviewer.clone(),
                    revision: review.revision,
                    reason: RejectReason::SelfReview,
                });
                continue;
            }
            let slot = by_key
                .entry(review.key.clone())
                .or_default()
                .entry(review.value.clone())
                .or_default();
            slot.reviewers.insert(review.reviewer.clone());
            for evidence in &review.evidence {
                if !evidence.digest.is_empty() {
                    slot.evidence.insert(evidence.digest.clone());
                }
            }
        }

        let mut claims = Vec::with_capacity(by_key.len());
        for (key, candidates) in by_key {
            let values: Vec<ValueSupport> = candidates
                .into_iter()
                .map(|(value, slot)| ValueSupport {
                    value,
                    producers: slot.producers.into_iter().collect(),
                    reviewers: slot.reviewers.into_iter().collect(),
                    distinct_evidence: slot.evidence.len(),
                    evidence: slot.evidence.into_iter().collect(),
                })
                .collect();

            let status = if values.len() == 1 {
                let single = &values[0];
                match single.distinct_evidence {
                    0 => OutcomeStatus::NoEvidence,
                    1 => OutcomeStatus::SingleSource,
                    _ => OutcomeStatus::Corroborated,
                }
            } else {
                let mut ranked: Vec<&ValueSupport> = values.iter().collect();
                ranked.sort_by(|a, b| {
                    b.distinct_evidence
                        .cmp(&a.distinct_evidence)
                        .then_with(|| a.value.cmp(&b.value))
                });
                let top = ranked[0].distinct_evidence;
                let second = ranked[1].distinct_evidence;
                if top > second {
                    OutcomeStatus::Decided
                } else {
                    OutcomeStatus::Unresolved
                }
            };
            let winner = match status {
                OutcomeStatus::Corroborated
                | OutcomeStatus::SingleSource
                | OutcomeStatus::NoEvidence => Some(values[0].value.clone()),
                OutcomeStatus::Decided => {
                    let mut ranked: Vec<&ValueSupport> = values.iter().collect();
                    ranked.sort_by(|a, b| {
                        b.distinct_evidence
                            .cmp(&a.distinct_evidence)
                            .then_with(|| a.value.cmp(&b.value))
                    });
                    Some(ranked[0].value.clone())
                }
                OutcomeStatus::Unresolved => None,
            };
            claims.push(ReviewedClaim {
                key,
                status,
                winner,
                values,
            });
        }

        OutcomeReview {
            task: task.to_string(),
            revision,
            claims,
            rejected,
        }
    }

    /// Look up a reviewed claim by key.
    pub fn claim(&self, key: &str) -> Option<&ReviewedClaim> {
        self.claims.iter().find(|claim| claim.key == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(digest: &str, locator: &str) -> Evidence {
        Evidence::new(digest, locator)
    }

    fn submission(
        producer: &str,
        revision: u32,
        key: &str,
        value: &str,
        evidence: Vec<Evidence>,
    ) -> ClaimSubmission {
        ClaimSubmission::new(
            "t1",
            revision,
            producer,
            vec![Claim::new(key, value, evidence)],
        )
    }

    #[test]
    fn two_workers_citing_one_wrong_digest_are_not_double_evidence() {
        let out = OutcomeReview::assemble(
            "t1",
            3,
            &[
                submission("a", 3, "revenue", "42", vec![ev("sha:wrong", "a.md:1")]),
                submission("b", 3, "revenue", "42", vec![ev("sha:wrong", "b.md:2")]),
            ],
            &[],
        );
        let claim = out.claim("revenue").expect("claim");
        assert_eq!(claim.status, OutcomeStatus::SingleSource);
        assert_eq!(claim.values[0].distinct_evidence, 1);
        assert_eq!(claim.values[0].producers, ["a", "b"]);
        assert_eq!(claim.values[0].evidence, ["sha:wrong"]);
        assert_eq!(claim.winner.as_deref(), Some("42"));
    }

    #[test]
    fn two_distinct_digests_corroborate_and_no_evidence_is_explicit() {
        let out = OutcomeReview::assemble(
            "t1",
            3,
            &[
                submission("a", 3, "revenue", "42", vec![ev("sha:a", "a.md")]),
                submission("b", 3, "revenue", "42", vec![ev("sha:b", "b.md")]),
                submission("a", 3, "guess", "maybe", vec![]),
            ],
            &[],
        );
        let revenue = out.claim("revenue").expect("revenue");
        assert_eq!(revenue.status, OutcomeStatus::Corroborated);
        assert_eq!(revenue.values[0].distinct_evidence, 2);
        let guess = out.claim("guess").expect("guess");
        assert_eq!(guess.status, OutcomeStatus::NoEvidence);
        assert_eq!(guess.winner.as_deref(), Some("maybe"));
    }

    #[test]
    fn conflicting_values_are_decided_by_distinct_evidence_or_left_unresolved() {
        let out = OutcomeReview::assemble(
            "t1",
            3,
            &[
                submission("a", 3, "refund", "10", vec![ev("sha:a", "a.md")]),
                submission("b", 3, "refund", "10", vec![ev("sha:b", "b.md")]),
                submission("c", 3, "refund", "12", vec![ev("sha:c", "c.md")]),
            ],
            &[],
        );
        let refund = out.claim("refund").expect("refund");
        assert_eq!(refund.status, OutcomeStatus::Decided);
        assert_eq!(refund.winner.as_deref(), Some("10"));

        let tied = OutcomeReview::assemble(
            "t1",
            3,
            &[
                submission("a", 3, "refund", "10", vec![ev("sha:a", "a.md")]),
                submission("b", 3, "refund", "12", vec![ev("sha:b", "b.md")]),
            ],
            &[],
        );
        let refund = tied.claim("refund").expect("refund");
        assert_eq!(refund.status, OutcomeStatus::Unresolved);
        assert_eq!(refund.winner, None);
    }

    #[test]
    fn stale_and_future_receipts_cannot_overwrite_the_current_revision() {
        let out = OutcomeReview::assemble(
            "t1",
            3,
            &[
                submission(
                    "old",
                    2,
                    "refund",
                    "99",
                    vec![ev("sha:old1", "old1"), ev("sha:old2", "old2")],
                ),
                submission("new", 3, "refund", "10", vec![ev("sha:new", "new")]),
                submission("future", 4, "refund", "77", vec![ev("sha:f", "f")]),
                ClaimSubmission::new(
                    "other-task",
                    3,
                    "elsewhere",
                    vec![Claim::new("refund", "55", vec![ev("sha:e", "e")])],
                ),
            ],
            &[],
        );
        let refund = out.claim("refund").expect("refund");
        assert_eq!(refund.status, OutcomeStatus::SingleSource);
        assert_eq!(refund.winner.as_deref(), Some("10"));
        assert_eq!(refund.values.len(), 1);
        assert_eq!(out.rejected.len(), 3, "old + future + wrong task");
    }

    #[test]
    fn a_review_counts_only_when_independent_and_adds_distinct_evidence_only() {
        let reviews = [
            IndependentReview::new(
                "t1",
                3,
                "reviewer",
                "revenue",
                "42",
                vec![ev("sha:a", "a.md")],
            ),
            IndependentReview::new("t1", 3, "a", "revenue", "42", vec![ev("sha:b", "b.md")]),
            IndependentReview::new(
                "t1",
                2,
                "reviewer",
                "revenue",
                "42",
                vec![ev("sha:c", "c.md")],
            ),
            IndependentReview::new(
                "t1",
                3,
                "reviewer2",
                "revenue",
                "42",
                vec![ev("sha:d", "d.md")],
            ),
        ];
        let out = OutcomeReview::assemble(
            "t1",
            3,
            &[submission(
                "a",
                3,
                "revenue",
                "42",
                vec![ev("sha:a", "a.md")],
            )],
            &reviews,
        );
        let claim = out.claim("revenue").expect("revenue");
        // reviewer cited same digest as producer -> still one distinct piece;
        // reviewer2 added a second distinct digest -> corroborated.
        assert_eq!(claim.status, OutcomeStatus::Corroborated);
        assert_eq!(claim.values[0].distinct_evidence, 2);
        assert_eq!(claim.values[0].reviewers, ["reviewer", "reviewer2"]);
        let reasons: Vec<RejectReason> = out.rejected.iter().map(|r| r.reason).collect();
        assert_eq!(
            reasons,
            [RejectReason::SelfReview, RejectReason::StaleRevision]
        );
    }

    #[test]
    fn a_disagreeing_review_is_counted_as_support_for_its_own_value() {
        let out = OutcomeReview::assemble(
            "t1",
            3,
            &[submission(
                "a",
                3,
                "refund",
                "10",
                vec![ev("sha:a", "a.md")],
            )],
            &[IndependentReview::new(
                "t1",
                3,
                "reviewer",
                "refund",
                "12",
                vec![ev("sha:b", "b.md"), ev("sha:c", "c.md")],
            )],
        );
        let refund = out.claim("refund").expect("refund");
        assert_eq!(refund.status, OutcomeStatus::Decided);
        assert_eq!(refund.winner.as_deref(), Some("12"));
    }
}
