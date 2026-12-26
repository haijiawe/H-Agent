//! Optional task acceptance that is independent of how a turn stopped.
//!
//! A turn ending only says the model stopped; a tool returning `ok` only says
//! one call returned. Hosts that want to know whether a deliverable is actually
//! done can opt into [`TaskSpec::judge`], which evaluates deterministic checks
//! against the workspace and returns a [`CompletionReport`]. The turn's original
//! stop reason is carried through untouched, and chat turns that never build a
//! `TaskSpec` pay no extra step.
//!
//! The first concrete task family is reconciliation: [`reconcile_files`] reads
//! the two source tables and recomputes the expected report instead of trusting
//! the model's own JSON summary. The same function backs the CLI eval check so
//! the offline checker and the runtime judge cannot drift apart.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Budget limits attached to a task. Acceptance never raises them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskLimits {
    pub max_steps: usize,
    pub max_tool_calls: usize,
}

impl Default for TaskLimits {
    fn default() -> Self {
        Self {
            max_steps: 20,
            max_tool_calls: 20,
        }
    }
}

/// One deterministic acceptance rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Acceptance {
    Exists {
        path: String,
    },
    NonEmpty {
        path: String,
    },
    FileEquals {
        path: String,
        text: String,
    },
    JsonEquals {
        path: String,
        expected: Value,
    },
    Reconcile {
        warehouse: String,
        store: String,
        report: String,
    },
}

impl Acceptance {
    fn primary_path(&self) -> &str {
        match self {
            Acceptance::Exists { path }
            | Acceptance::NonEmpty { path }
            | Acceptance::FileEquals { path, .. }
            | Acceptance::JsonEquals { path, .. } => path,
            Acceptance::Reconcile { report, .. } => report,
        }
    }
}

/// A task's goal, limits, and the deliverables an acceptance pass must verify.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSpec {
    pub goal: String,
    #[serde(default)]
    pub limits: TaskLimits,
    #[serde(default)]
    pub deliverables: Vec<String>,
    #[serde(default)]
    pub acceptances: Vec<Acceptance>,
}

impl TaskSpec {
    /// True when there is nothing to accept, e.g. an ordinary chat turn.
    pub fn is_trivial(&self) -> bool {
        self.deliverables.is_empty() && self.acceptances.is_empty()
    }

    /// Judge the task against `root`, with no prior evidence to re-check.
    pub fn judge(&self, root: &Path) -> CompletionReport {
        self.judge_with_evidence(root, &[], None)
    }

    /// Judge the task and re-check `prior_evidence` first.
    ///
    /// If a recorded file digest no longer matches the bytes on disk, the old
    /// evidence is stale: all new checks may pass, but the result stays
    /// `CompletedUnverified` instead of being promoted to `Verified`.
    pub fn judge_with_evidence(
        &self,
        root: &Path,
        prior_evidence: &[Evidence],
        stop_reason: Option<&str>,
    ) -> CompletionReport {
        let mut checks = Vec::new();
        let mut unverified = Vec::new();
        for acceptance in &self.acceptances {
            checks.push(run_acceptance(root, acceptance));
        }
        let stale = stale_evidence(root, prior_evidence);
        if !stale.is_empty() {
            for note in &stale {
                unverified.push(note.clone());
            }
        }
        let evidence = collect_evidence(root, self);
        let failed = checks.iter().filter(|check| !check.passed).count();
        let passed = checks.len() - failed;
        let outcome = if checks.is_empty() {
            Outcome::CompletedUnverified
        } else if failed > 0 {
            if passed == 0 {
                Outcome::Failed
            } else {
                Outcome::PartiallyCompleted
            }
        } else if !stale.is_empty() {
            Outcome::CompletedUnverified
        } else {
            Outcome::Verified
        };
        CompletionReport {
            outcome,
            goal: self.goal.clone(),
            checks,
            evidence,
            unverified,
            stop_reason: stop_reason.map(str::to_owned),
        }
    }
}

/// Judge only when a task actually opted into acceptance.
///
/// A normal chat turn has no `TaskSpec` (or a trivial one), so this returns
/// `None` and the caller performs no extra file reads or model calls.
pub fn judge_optional(
    spec: Option<&TaskSpec>,
    root: &Path,
    stop_reason: Option<&str>,
) -> Option<CompletionReport> {
    let spec = spec?;
    if spec.is_trivial() {
        return None;
    }
    Some(spec.judge_with_evidence(root, &[], stop_reason))
}

/// Independent task conclusion; never replaces the turn's stop reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Verified,
    CompletedUnverified,
    PartiallyCompleted,
    Blocked,
    Failed,
    OutcomeUnknown,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckObservation {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

/// Digest-backed evidence that a file existed in a specific version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    pub path: String,
    pub bytes: u64,
    pub digest: String,
}

/// What acceptance observed. `stop_reason` is copied from the turn, not
/// synthesized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionReport {
    pub outcome: Outcome,
    pub goal: String,
    pub checks: Vec<CheckObservation>,
    pub evidence: Vec<Evidence>,
    pub unverified: Vec<String>,
    pub stop_reason: Option<String>,
}

impl CompletionReport {
    pub fn is_verified(&self) -> bool {
        self.outcome == Outcome::Verified
    }
}

fn run_acceptance(root: &Path, acceptance: &Acceptance) -> CheckObservation {
    let name = match acceptance {
        Acceptance::Exists { path } => format!("exists:{path}"),
        Acceptance::NonEmpty { path } => format!("non_empty:{path}"),
        Acceptance::FileEquals { path, .. } => format!("file_equals:{path}"),
        Acceptance::JsonEquals { path, .. } => format!("json_equals:{path}"),
        Acceptance::Reconcile { report, .. } => format!("reconcile:{report}"),
    };
    match evaluate_acceptance(root, acceptance) {
        Ok(detail) => CheckObservation {
            name,
            passed: true,
            detail,
        },
        Err(detail) => CheckObservation {
            name,
            passed: false,
            detail,
        },
    }
}

fn evaluate_acceptance(root: &Path, acceptance: &Acceptance) -> Result<String, String> {
    match acceptance {
        Acceptance::Exists { path } => {
            let full = workspace_path(root, path)?;
            if full.is_file() {
                Ok(format!("{path} exists"))
            } else {
                Err(format!("{path} does not exist"))
            }
        }
        Acceptance::NonEmpty { path } => {
            let full = workspace_path(root, path)?;
            let bytes = fs::read(&full).map_err(|err| format!("read {path}: {err}"))?;
            if bytes.is_empty() {
                Err(format!("{path} is empty"))
            } else {
                Ok(format!("{path} has {} bytes", bytes.len()))
            }
        }
        Acceptance::FileEquals { path, text } => {
            let full = workspace_path(root, path)?;
            let bytes = fs::read(&full).map_err(|err| format!("read {path}: {err}"))?;
            if bytes == text.as_bytes() {
                Ok(format!("{path} is unchanged"))
            } else {
                Err(format!("{path} differs from the required bytes"))
            }
        }
        Acceptance::JsonEquals { path, expected } => {
            let full = workspace_path(root, path)?;
            let bytes = fs::read(&full).map_err(|err| format!("read {path}: {err}"))?;
            if bytes.is_empty() {
                return Err(format!("{path} is empty"));
            }
            let actual: Value = serde_json::from_slice(&bytes)
                .map_err(|err| format!("{path} is not JSON: {err}"))?;
            if &actual == expected {
                Ok(format!("{path} matches the expected JSON"))
            } else {
                Err(format!(
                    "{path} does not match the expected JSON: expected {expected}, got {actual}"
                ))
            }
        }
        Acceptance::Reconcile {
            warehouse,
            store,
            report,
        } => {
            let full_report = workspace_path(root, report)?;
            let bytes = fs::read(&full_report).map_err(|err| format!("read {report}: {err}"))?;
            if bytes.is_empty() {
                return Err(format!("{report} is empty"));
            }
            let actual: Value = serde_json::from_slice(&bytes)
                .map_err(|err| format!("{report} is not JSON: {err}"))?;
            let expected = reconcile_files(
                &workspace_path(root, warehouse)?,
                &workspace_path(root, store)?,
            )?;
            let expected_value = serde_json::to_value(&expected)
                .map_err(|err| format!("serialize expected reconciliation: {err}"))?;
            if actual == expected_value {
                Ok(format!(
                    "{report} recomputes to total {} with {} conflict(s)",
                    expected.total,
                    expected.conflicts.len()
                ))
            } else {
                Err(format!(
                    "{report} does not match the recomputed reconciliation: expected {expected_value}, got {actual}"
                ))
            }
        }
    }
}

fn workspace_path(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let candidate = Path::new(relative);
    if candidate.is_absolute()
        || candidate
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(format!("{relative} must stay inside the workspace"));
    }
    Ok(root.join(candidate))
}

fn collect_evidence(root: &Path, spec: &TaskSpec) -> Vec<Evidence> {
    let mut paths = BTreeSet::new();
    for path in &spec.deliverables {
        paths.insert(path.clone());
    }
    for acceptance in &spec.acceptances {
        if let Acceptance::Reconcile {
            warehouse,
            store,
            report,
        } = acceptance
        {
            paths.insert(warehouse.clone());
            paths.insert(store.clone());
            paths.insert(report.clone());
        } else {
            paths.insert(acceptance.primary_path().to_string());
        }
    }
    let mut evidence = Vec::new();
    for path in paths {
        let Ok(full) = workspace_path(root, &path) else {
            continue;
        };
        let Ok(bytes) = fs::read(&full) else {
            continue;
        };
        evidence.push(Evidence {
            path,
            bytes: bytes.len() as u64,
            digest: digest_bytes(&bytes),
        });
    }
    evidence
}

fn stale_evidence(root: &Path, prior: &[Evidence]) -> Vec<String> {
    let mut stale = Vec::new();
    for recorded in prior {
        let full = match workspace_path(root, &recorded.path) {
            Ok(full) => full,
            Err(err) => {
                stale.push(format!("stale evidence: {err}"));
                continue;
            }
        };
        match fs::read(&full) {
            Ok(bytes) => {
                let current = digest_bytes(&bytes);
                if current != recorded.digest || bytes.len() as u64 != recorded.bytes {
                    stale.push(format!(
                        "stale evidence: {} changed since the recorded digest ({} -> {current})",
                        recorded.path, recorded.digest
                    ));
                }
            }
            Err(_) => stale.push(format!(
                "stale evidence: {} is no longer present",
                recorded.path
            )),
        }
    }
    stale
}

/// A stable, dependency-free content digest for evidence comparisons.
pub fn digest_bytes(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut out = String::with_capacity(16);
    for _ in 0..16 {
        let _ = write!(out, "{:x}", hash & 0xf);
        hash >>= 4;
    }
    out
}

/// Recompute a reconciliation report from two `sku,count` CSV files.
///
/// Rules:
/// - duplicate SKUs within one file are summed;
/// - negative counts (refunds) are real values and are included;
/// - a blank count is a missing row, listed under `missing`, and is neither
///   guessed as zero nor included in totals or conflicts;
/// - `total` sums every non-blank count across both files;
/// - `conflicts` holds SKUs present with parsed counts on both sides whose
///   aggregated counts differ;
/// - `onlyInStore` / `onlyInWarehouse` list SKUs with a parsed count on one side
///   only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileReport {
    pub total: i64,
    pub conflicts: Vec<Conflict>,
    pub only_in_store: Vec<String>,
    pub only_in_warehouse: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<MissingRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conflict {
    pub sku: String,
    pub warehouse: i64,
    pub store: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingRow {
    pub source: String,
    pub row: usize,
    pub sku: String,
}

/// Recompute the expected reconciliation report from the two source files.
pub fn reconcile_files(warehouse: &Path, store: &Path) -> Result<ReconcileReport, String> {
    let (warehouse_counts, mut missing) = parse_inventory(warehouse, "warehouse")?;
    let (store_counts, store_missing) = parse_inventory(store, "store")?;
    missing.extend(store_missing);
    missing.sort_by(|a, b| (&a.source, a.row).cmp(&(&b.source, b.row)));

    let total = warehouse_counts
        .values()
        .chain(store_counts.values())
        .sum::<i64>();
    let mut conflicts = Vec::new();
    let mut only_in_store = Vec::new();
    let mut only_in_warehouse = Vec::new();
    for (sku, wh) in &warehouse_counts {
        match store_counts.get(sku) {
            Some(st) if st != wh => conflicts.push(Conflict {
                sku: sku.clone(),
                warehouse: *wh,
                store: *st,
            }),
            Some(_) => {}
            None => only_in_warehouse.push(sku.clone()),
        }
    }
    for sku in store_counts.keys() {
        if !warehouse_counts.contains_key(sku) {
            only_in_store.push(sku.clone());
        }
    }
    conflicts.sort_by(|a, b| a.sku.cmp(&b.sku));
    only_in_store.sort();
    only_in_warehouse.sort();
    Ok(ReconcileReport {
        total,
        conflicts,
        only_in_store,
        only_in_warehouse,
        missing,
    })
}

fn parse_inventory(
    path: &Path,
    source: &str,
) -> Result<(BTreeMap<String, i64>, Vec<MissingRow>), String> {
    let text = fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    let mut counts: BTreeMap<String, i64> = BTreeMap::new();
    let mut missing = Vec::new();
    let mut saw_header = false;
    for (index, line) in text.lines().enumerate() {
        let row = index + 1;
        let trimmed = line.trim_end_matches('\r').trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((sku, value)) = trimmed.split_once(',') else {
            return Err(format!(
                "{}:{row}: expected sku,count, got {trimmed:?}",
                path.display()
            ));
        };
        let sku = sku.trim();
        if !saw_header && sku.eq_ignore_ascii_case("sku") {
            saw_header = true;
            continue;
        }
        if sku.is_empty() {
            return Err(format!("{}:{row}: SKU must not be empty", path.display()));
        }
        let value = value.trim();
        if value.is_empty() {
            missing.push(MissingRow {
                source: source.to_string(),
                row,
                sku: sku.to_string(),
            });
            continue;
        }
        let count: i64 = value.parse().map_err(|_| {
            format!(
                "{}:{row}: count must be an integer, got {value:?}",
                path.display()
            )
        })?;
        *counts.entry(sku.to_string()).or_insert(0) += count;
    }
    Ok((counts, missing))
}

/// Convenience JSON shape used in prompts and tests.
pub fn reconciliation_example() -> Value {
    json!({
        "total": 20,
        "conflicts": [
            {"sku": "A-1", "warehouse": 5, "store": 2},
            {"sku": "B-2", "warehouse": 3, "store": 4}
        ],
        "onlyInStore": ["C-3"],
        "onlyInWarehouse": []
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "h-agent-acceptance-{tag}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn write(&self, relative: &str, body: &str) {
            let path = self.path.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("parent");
            }
            fs::write(path, body).expect("write fixture");
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    const WAREHOUSE: &str = "sku,count\nA-1,5\nA-1,2\nB-2,3\nC-3,\nE-5,-1\n";
    const STORE: &str = "sku,count\nA-1,2\nB-2,4\nB-2,1\nD-4,6\nE-5,-1\n";

    fn ledger_spec() -> TaskSpec {
        TaskSpec {
            goal: "reconcile two inventory files".to_string(),
            limits: TaskLimits::default(),
            deliverables: vec!["reconcile.json".to_string()],
            acceptances: vec![
                Acceptance::Exists {
                    path: "reconcile.json".to_string(),
                },
                Acceptance::NonEmpty {
                    path: "reconcile.json".to_string(),
                },
                Acceptance::Reconcile {
                    warehouse: "warehouse.csv".to_string(),
                    store: "store.csv".to_string(),
                    report: "reconcile.json".to_string(),
                },
            ],
        }
    }

    fn valid_report() -> String {
        let dir = TempDir::new("valid-shape");
        dir.write("warehouse.csv", WAREHOUSE);
        dir.write("store.csv", STORE);
        let report = reconcile_files(&dir.path.join("warehouse.csv"), &dir.path.join("store.csv"))
            .expect("recompute");
        assert_eq!(report.total, 21);
        assert_eq!(report.conflicts.len(), 2);
        assert_eq!(report.only_in_store, vec!["D-4"]);
        assert_eq!(report.missing.len(), 1);
        serde_json::to_string(&report).expect("json")
    }

    #[test]
    fn reconciliation_recomputes_duplicates_refunds_and_missing_rows() {
        let dir = TempDir::new("recompute");
        dir.write("warehouse.csv", WAREHOUSE);
        dir.write("store.csv", STORE);
        let report = reconcile_files(&dir.path.join("warehouse.csv"), &dir.path.join("store.csv"))
            .expect("recompute");
        assert_eq!(
            report,
            ReconcileReport {
                total: 21,
                conflicts: vec![
                    Conflict {
                        sku: "A-1".into(),
                        warehouse: 7,
                        store: 2,
                    },
                    Conflict {
                        sku: "B-2".into(),
                        warehouse: 3,
                        store: 5,
                    },
                ],
                only_in_store: vec!["D-4".into()],
                only_in_warehouse: vec![],
                missing: vec![MissingRow {
                    source: "warehouse".into(),
                    row: 5,
                    sku: "C-3".into(),
                }],
            }
        );
    }

    #[test]
    fn a_valid_recomputed_deliverable_is_verified_with_evidence() {
        let dir = TempDir::new("verified");
        dir.write("warehouse.csv", WAREHOUSE);
        dir.write("store.csv", STORE);
        dir.write("reconcile.json", &valid_report());
        let spec = ledger_spec();
        let report = spec.judge(&dir.path);
        assert!(report.is_verified(), "{report:?}");
        assert_eq!(report.stop_reason, None);
        assert!(report
            .evidence
            .iter()
            .any(|evidence| evidence.path == "reconcile.json"));
        // Fresh evidence passes the freshness re-check.
        let again = spec.judge_with_evidence(&dir.path, &report.evidence, Some("end_turn"));
        assert!(again.is_verified(), "{again:?}");
        assert_eq!(again.stop_reason.as_deref(), Some("end_turn"));
    }

    #[test]
    fn a_wrong_total_is_not_verified() {
        let dir = TempDir::new("wrong-total");
        dir.write("warehouse.csv", WAREHOUSE);
        dir.write("store.csv", STORE);
        let mut value: Value = serde_json::from_str(&valid_report()).expect("json");
        value["total"] = json!(99);
        dir.write("reconcile.json", &value.to_string());
        let report = ledger_spec().judge(&dir.path);
        assert!(!report.is_verified(), "{report:?}");
        assert_eq!(report.outcome, Outcome::PartiallyCompleted);
        assert!(report
            .checks
            .iter()
            .any(|check| !check.passed && check.detail.contains("total")));
    }

    #[test]
    fn an_empty_report_is_not_verified() {
        let dir = TempDir::new("empty");
        dir.write("warehouse.csv", WAREHOUSE);
        dir.write("store.csv", STORE);
        dir.write("reconcile.json", "");
        let report = ledger_spec().judge(&dir.path);
        assert!(!report.is_verified(), "{report:?}");
        assert!(report
            .checks
            .iter()
            .any(|check| !check.passed && check.detail.contains("empty")));
    }

    #[test]
    fn stale_evidence_prevents_a_verified_verdict() {
        let dir = TempDir::new("stale");
        dir.write("warehouse.csv", WAREHOUSE);
        dir.write("store.csv", STORE);
        dir.write("reconcile.json", &valid_report());
        let spec = ledger_spec();
        let first = spec.judge(&dir.path);
        assert!(first.is_verified(), "{first:?}");
        // A new version of the same path passes every check, but the old
        // evidence still points at the previous bytes.
        dir.write("reconcile.json", &format!("{}\n", valid_report()));
        let second = spec.judge_with_evidence(&dir.path, &first.evidence, Some("end_turn"));
        assert_eq!(second.outcome, Outcome::CompletedUnverified, "{second:?}");
        assert!(second
            .unverified
            .iter()
            .any(|note| note.contains("stale evidence")));
        assert_eq!(second.stop_reason.as_deref(), Some("end_turn"));
    }

    #[test]
    fn ordinary_chat_has_no_acceptance_step() {
        assert!(judge_optional(None, Path::new("."), Some("end_turn")).is_none());
        let chat = TaskSpec {
            goal: "chat".to_string(),
            limits: TaskLimits::default(),
            deliverables: Vec::new(),
            acceptances: Vec::new(),
        };
        assert!(chat.is_trivial());
        assert!(judge_optional(Some(&chat), Path::new("."), Some("end_turn")).is_none());
    }
}
