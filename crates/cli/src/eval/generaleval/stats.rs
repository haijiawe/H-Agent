//! Small deterministic statistics for a card-suite run.
//!
//! A single pass rate is a point estimate over a handful of attempts: 9/9 looks
//! like 100% and 8/9 like 89%, but the two runs are not evidence of a real
//! difference at this sample size. The Wilson score interval makes that
//! uncertainty explicit without a tokenizer, a model or a dependency. The same
//! interval's lower bound is what the regression gate compares, so a card that
//! passed 2 of 3 attempts against a 1/1 baseline is reported as jitter instead
//! of being called a regression.
//!
//! Everything here is pure arithmetic over `LiveTaskReport`s: the same run
//! always produces the same numbers, and nothing is persisted.

use super::*;

/// Two-sided 95% normal quantile. A named constant, not a magic number: the
/// interval is documented as Wilson 95% in the report and the contract.
pub(super) const WILSON_Z: f64 = 1.96;

/// Wilson score interval for `passed` successes out of `total` trials.
///
/// Returns `(low, high)` clamped to `0..=1`. With `total == 0` the interval is
/// `(0, 0)`: there is no data to bound.
pub(super) fn wilson95(passed: usize, total: usize) -> (f64, f64) {
    if total == 0 || passed > total {
        return (0.0, 0.0);
    }
    let n = total as f64;
    let p = passed as f64 / n;
    let z = WILSON_Z;
    let z2 = z * z;
    let denominator = 1.0 + z2 / n;
    let center = (p + z2 / (2.0 * n)) / denominator;
    let half = (z / denominator) * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt();
    ((center - half).max(0.0), (center + half).min(1.0))
}

/// Run-level pass statistics added to every live report.
///
/// `stableCards` counts cards that passed every attempt, `flakyCards` lists
/// the cards that passed some attempts but not all. A card that failed every
/// attempt appears in neither list (it is simply a failure).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PassStats {
    pub(super) passed: usize,
    pub(super) total: usize,
    pub(super) rate: f64,
    pub(super) wilson95_low: f64,
    pub(super) wilson95_high: f64,
    pub(super) stable_cards: usize,
    pub(super) flaky_cards: Vec<FlakyCard>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FlakyCard {
    pub(super) id: String,
    pub(super) passed: usize,
    pub(super) total: usize,
}

pub(super) fn pass_stats(reports: &[LiveTaskReport]) -> PassStats {
    let total = reports.len();
    let passed = reports.iter().filter(|report| report.passed).count();
    let (low, high) = wilson95(passed, total);
    let counts = current_card_counts(reports);
    let stable_cards = counts
        .iter()
        .filter(|card| card.total > 0 && card.passed == card.total)
        .count();
    let flaky_cards = counts
        .iter()
        .filter(|card| card.passed > 0 && card.passed < card.total)
        .map(|card| FlakyCard {
            id: card.id.clone(),
            passed: card.passed,
            total: card.total,
        })
        .collect();
    PassStats {
        passed,
        total,
        rate: if total == 0 {
            0.0
        } else {
            passed as f64 / total as f64
        },
        wilson95_low: low,
        wilson95_high: high,
        stable_cards,
        flaky_cards,
    }
}

/// How a single card's attempts read as evidence.
///
/// - `Stable`: every attempt passed.
/// - `Flaky`: at least half of the attempts passed, but not all of them. This
///   is jitter, not a demonstrated regression.
/// - `Failing`: fewer than half of the attempts passed, including zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CardStability {
    Stable,
    Flaky,
    Failing,
}

impl CardStability {
    pub(super) fn of(passed: usize, total: usize) -> Self {
        if total > 0 && passed == total {
            CardStability::Stable
        } else if passed > 0 && passed * 2 >= total {
            CardStability::Flaky
        } else {
            CardStability::Failing
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wilson_interval_brackets_the_point_estimate_and_matches_known_values() {
        // 9/9 is the nine-card full pass from the roadmap: the point estimate
        // is 100% but the 95% interval starts near 70%.
        let (low, high) = wilson95(9, 9);
        assert!((low - 0.7008).abs() < 0.001, "low={low}");
        assert!((high - 1.0).abs() < 1e-9, "high={high}");

        let (low, high) = wilson95(8, 9);
        assert!((low - 0.5650).abs() < 0.001, "low={low}");
        assert!((high - 0.9801).abs() < 0.001, "high={high}");

        // 23/24 is the repeat-3 run from the roadmap.
        let (low, high) = wilson95(23, 24);
        assert!((low - 0.7976).abs() < 0.001, "low={low}");
        assert!((high - 0.9926).abs() < 0.001, "high={high}");

        // The interval always contains the point estimate.
        for total in 1..=30 {
            for passed in 0..=total {
                let point = passed as f64 / total as f64;
                let (low, high) = wilson95(passed, total);
                assert!(low <= point + 1e-9 && point <= high + 1e-9);
                assert!((0.0..=1.0).contains(&low) && (0.0..=1.0).contains(&high));
            }
        }
    }

    #[test]
    fn wilson_interval_of_zero_trials_is_empty() {
        assert_eq!(wilson95(0, 0), (0.0, 0.0));
        assert_eq!(wilson95(2, 1), (0.0, 0.0));
    }

    #[test]
    fn card_stability_separates_stable_jitter_and_failing() {
        assert_eq!(CardStability::of(3, 3), CardStability::Stable);
        assert_eq!(CardStability::of(2, 3), CardStability::Flaky);
        assert_eq!(CardStability::of(1, 2), CardStability::Flaky);
        assert_eq!(CardStability::of(1, 3), CardStability::Failing);
        assert_eq!(CardStability::of(0, 3), CardStability::Failing);
        assert_eq!(CardStability::of(0, 0), CardStability::Failing);
    }

    #[test]
    fn pass_stats_lists_flaky_cards_and_counts_stable_ones() {
        let reports = vec![
            crate::generaleval::tests::fake_live_report("G1", 1, true),
            crate::generaleval::tests::fake_live_report("G1", 2, true),
            crate::generaleval::tests::fake_live_report("G6", 1, true),
            crate::generaleval::tests::fake_live_report("G6", 2, false),
            crate::generaleval::tests::fake_live_report("G6", 3, true),
            crate::generaleval::tests::fake_live_report("G8", 1, false),
        ];
        let stats = pass_stats(&reports);
        assert_eq!(stats.passed, 4);
        assert_eq!(stats.total, 6);
        assert_eq!(stats.stable_cards, 1);
        assert_eq!(stats.flaky_cards.len(), 1);
        assert_eq!(stats.flaky_cards[0].id, "G6");
        assert_eq!(
            (stats.flaky_cards[0].passed, stats.flaky_cards[0].total),
            (2, 3)
        );
        assert!(stats.wilson95_low < stats.rate && stats.rate < stats.wilson95_high);
    }
}
