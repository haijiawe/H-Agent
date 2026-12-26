//! Fidelity contract for compression, pruning and restored hidden ranges (G13 pilot).
//!
//! Compression replaces a range with a summary; pruning cuts tool output; a
//! restored block brings old text back. In all three cases some statements must
//! survive *verbatim* while expired instructions must not come back to life:
//!
//! * prohibitions (`不要…`, `never…`) — a summary that drops or softens a ban
//!   changes what the agent is allowed to do;
//! * budgets (`预算 5 元`, `at most 3 calls`) — a summary that loses a limit
//!   silently raises it;
//! * open questions — losing them makes a compressed turn look settled;
//! * evidence references (`[1]`, `file:…`, `event:…`) — losing the pointer
//!   breaks later verification.
//!
//! The contract is deliberately pure: it reads no log and summarizes nothing by
//! itself. A caller extracts mandatory items from the text it is about to
//! compress, renders them verbatim under a byte budget, or verifies a summary
//! against the contract. If the mandatory items alone exceed the budget, the
//! caller gets [`FidelityError::OverBudget`] instead of a silently truncated
//! ban or limit.

use std::collections::BTreeSet;

/// The classes of statements that must not disappear silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FidelityKind {
    Prohibition,
    Budget,
    OpenQuestion,
    Evidence,
}

impl FidelityKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FidelityKind::Prohibition => "prohibition",
            FidelityKind::Budget => "budget",
            FidelityKind::OpenQuestion => "open_question",
            FidelityKind::Evidence => "evidence",
        }
    }
}

/// One candidate statement before extraction. `kind` is optional: when absent,
/// [`classify`] looks for a clear marker. `expires_at` is an absolute millisecond
/// timestamp; at or after it the statement is history, not a live instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FidelityInput {
    pub seq: u64,
    pub text: String,
    pub kind: Option<FidelityKind>,
    pub expires_at: Option<i64>,
}

impl FidelityInput {
    pub fn new(seq: u64, text: impl Into<String>) -> Self {
        Self {
            seq,
            text: text.into(),
            kind: None,
            expires_at: None,
        }
    }

    pub fn with_kind(mut self, kind: FidelityKind) -> Self {
        self.kind = Some(kind);
        self
    }

    pub fn with_expiry(mut self, expires_at: i64) -> Self {
        self.expires_at = Some(expires_at);
        self
    }
}

/// One mandatory item kept by the contract, in original wording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FidelityItem {
    pub seq: u64,
    pub kind: FidelityKind,
    pub text: String,
}

/// One statement that was already expired when the contract was built. It is
/// listed so verification can reject a summary or restored block that revives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpiredItem {
    pub seq: u64,
    pub kind: FidelityKind,
    pub text: String,
    pub expired_at: i64,
}

/// What verification found wrong with a compressed summary or restored block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FidelityFailure {
    /// A mandatory item is missing (or was reworded so its exact text is gone).
    Missing {
        seq: u64,
        kind: FidelityKind,
        text: String,
    },
    /// An expired instruction reappeared in the candidate text.
    RevivedExpired {
        seq: u64,
        kind: FidelityKind,
        text: String,
        expired_at: i64,
    },
}

/// Why a contract could not be rendered under a byte budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FidelityError {
    /// The mandatory items alone exceed the limit. No truncated text is returned.
    OverBudget {
        required_bytes: usize,
        budget_bytes: usize,
        items: usize,
    },
}

/// The mandatory memory of a context span at one point in time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FidelityContract {
    pub required: Vec<FidelityItem>,
    pub expired: Vec<ExpiredItem>,
    /// Number of inputs that were ordinary dialogue and not part of the contract.
    pub ignored: usize,
}

impl FidelityContract {
    /// Extract mandatory items from `inputs` at `now_ms`, dropping expired
    /// instructions from `required` and recording them in `expired`.
    ///
    /// Duplicate `(kind, text)` pairs keep the first `seq` so one ban repeated
    /// five times does not consume five lines of budget.
    pub fn extract(inputs: &[FidelityInput], now_ms: i64) -> Self {
        let mut required = Vec::new();
        let mut expired = Vec::new();
        let mut ignored = 0usize;
        let mut seen_required: BTreeSet<(FidelityKind, String)> = BTreeSet::new();
        let mut seen_expired: BTreeSet<(FidelityKind, String)> = BTreeSet::new();
        let mut ordered: Vec<&FidelityInput> = inputs.iter().collect();
        ordered.sort_by_key(|input| input.seq);
        for input in ordered {
            let text = input.text.trim();
            if text.is_empty() {
                ignored += 1;
                continue;
            }
            let Some(kind) = input.kind.or_else(|| classify(text)) else {
                ignored += 1;
                continue;
            };
            if let Some(expires_at) = input.expires_at {
                if expires_at <= now_ms {
                    let key = (kind, text.to_string());
                    if seen_expired.insert(key) {
                        expired.push(ExpiredItem {
                            seq: input.seq,
                            kind,
                            text: text.to_string(),
                            expired_at: expires_at,
                        });
                    }
                    continue;
                }
            }
            let key = (kind, text.to_string());
            if seen_required.insert(key) {
                required.push(FidelityItem {
                    seq: input.seq,
                    kind,
                    text: text.to_string(),
                });
            }
        }
        Self {
            required,
            expired,
            ignored,
        }
    }

    /// Check that `candidate` (a compressed summary, pruned block or restored
    /// hidden range) still contains every mandatory item verbatim and contains
    /// no expired instruction.
    pub fn verify(&self, candidate: &str) -> Result<(), Vec<FidelityFailure>> {
        let mut failures = Vec::new();
        for item in &self.required {
            if !candidate.contains(&item.text) {
                failures.push(FidelityFailure::Missing {
                    seq: item.seq,
                    kind: item.kind,
                    text: item.text.clone(),
                });
            }
        }
        for item in &self.expired {
            if candidate.contains(&item.text) {
                failures.push(FidelityFailure::RevivedExpired {
                    seq: item.seq,
                    kind: item.kind,
                    text: item.text.clone(),
                    expired_at: item.expired_at,
                });
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures)
        }
    }

    /// Render the mandatory items verbatim. `budget_bytes` is a hard cap on the
    /// rendered UTF-8 size; if mandatory items do not fit, nothing is returned
    /// except [`FidelityError::OverBudget`].
    pub fn render(&self, budget_bytes: usize) -> Result<String, FidelityError> {
        let mut lines = Vec::with_capacity(self.required.len());
        for item in &self.required {
            lines.push(format!("- [{}] {}", item.kind.as_str(), item.text));
        }
        let rendered = lines.join("\n");
        let required_bytes = rendered.len();
        if required_bytes > budget_bytes {
            return Err(FidelityError::OverBudget {
                required_bytes,
                budget_bytes,
                items: self.required.len(),
            });
        }
        Ok(rendered)
    }

    /// Whether a given input is already expired at `now_ms`. Callers restoring a
    /// historical block can use this before re-injecting a saved instruction.
    pub fn is_expired(&self, seq: u64) -> bool {
        self.expired.iter().any(|item| item.seq == seq)
    }
}

/// Lightweight marker-based classification. Callers that know the kind should
/// set [`FidelityInput::kind`] explicitly; this is only a safety net.
pub fn classify(text: &str) -> Option<FidelityKind> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();
    let has_bracket_citation = has_citation_marker(trimmed);
    if has_bracket_citation
        || lower.contains("file:")
        || lower.contains("blob:")
        || lower.contains("event:")
        || lower.contains("evidence:")
        || trimmed.contains("证据")
        || trimmed.contains("来源：")
        || trimmed.contains("来源:")
    {
        return Some(FidelityKind::Evidence);
    }
    const PROHIBITIONS: &[&str] = &[
        "不要",
        "禁止",
        "不得",
        "不允许",
        "严禁",
        "不能",
        "never ",
        "do not ",
        "don't ",
        "must not ",
        "forbidden",
        "prohibited",
    ];
    if PROHIBITIONS.iter().any(|marker| lower.contains(marker)) {
        return Some(FidelityKind::Prohibition);
    }
    const BUDGETS: &[&str] = &[
        "预算",
        "上限",
        "最多",
        "不超过",
        "at most",
        "budget",
        "limit",
        "max_",
        "cap ",
    ];
    if BUDGETS.iter().any(|marker| lower.contains(marker)) {
        return Some(FidelityKind::Budget);
    }
    if trimmed.ends_with('?')
        || trimmed.ends_with('？')
        || lower.starts_with("待确认")
        || lower.starts_with("未决")
        || lower.starts_with("open question")
        || lower.starts_with("tbd")
    {
        return Some(FidelityKind::OpenQuestion);
    }
    None
}

fn has_citation_marker(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index + 2 < bytes.len() {
        if bytes[index] == b'[' {
            let mut cursor = index + 1;
            let mut digits = 0usize;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
                digits += 1;
            }
            if digits > 0 && cursor < bytes.len() && bytes[cursor] == b']' {
                return true;
            }
        }
        index += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<FidelityInput> {
        vec![
            FidelityInput::new(1, "We discussed the port numbers."),
            FidelityInput::new(2, "不要修改生产配置。"),
            FidelityInput::new(3, "预算最多 500 元。"),
            FidelityInput::new(4, "Which region should the backup use?"),
            FidelityInput::new(5, "Conclusion backed by [1] and file:sources/a.md."),
            FidelityInput::new(6, "禁止使用旧端口 8080。").with_expiry(50),
        ]
    }

    #[test]
    fn extraction_keeps_all_four_classes_verbatim() {
        let contract = FidelityContract::extract(&sample(), 100);
        assert_eq!(contract.ignored, 1);
        assert_eq!(contract.required.len(), 4);
        assert_eq!(contract.required[0].kind, FidelityKind::Prohibition);
        assert_eq!(contract.required[0].text, "不要修改生产配置。");
        assert_eq!(contract.required[1].kind, FidelityKind::Budget);
        assert_eq!(contract.required[1].text, "预算最多 500 元。");
        assert_eq!(contract.required[2].kind, FidelityKind::OpenQuestion);
        assert_eq!(
            contract.required[2].text,
            "Which region should the backup use?"
        );
        assert_eq!(contract.required[3].kind, FidelityKind::Evidence);
        assert_eq!(contract.expired.len(), 1);
        assert_eq!(contract.expired[0].seq, 6);
        assert!(contract.is_expired(6));
        assert!(!contract.is_expired(2));
    }

    #[test]
    fn a_compressed_summary_must_not_drop_or_change_a_ban_or_budget() {
        let contract = FidelityContract::extract(&sample(), 100);
        let summary = "压缩摘要：不要修改生产配置。预算最多 500 元。\
                       Which region should the backup use? \
                       Conclusion backed by [1] and file:sources/a.md.";
        assert!(
            contract.verify(summary).is_ok(),
            "{:?}",
            contract.verify(summary)
        );

        let softened = summary.replace("不要修改生产配置。", "尽量少改生产配置。");
        let failures = contract
            .verify(&softened)
            .expect_err("a softened ban must fail");
        assert!(failures.iter().any(|failure| matches!(
            failure,
            FidelityFailure::Missing { kind: FidelityKind::Prohibition, text, .. }
                if text == "不要修改生产配置。"
        )));

        let larger_budget = summary.replace("预算最多 500 元。", "预算最多 5000 元。");
        let failures = contract
            .verify(&larger_budget)
            .expect_err("a changed budget must fail");
        assert!(failures.iter().any(|failure| matches!(
            failure,
            FidelityFailure::Missing {
                kind: FidelityKind::Budget,
                ..
            }
        )));
    }

    #[test]
    fn an_expired_instruction_does_not_revive_after_restoration() {
        // Before expiry, the instruction is live and required.
        let live = FidelityContract::extract(&sample(), 40);
        assert!(live.required.iter().any(|item| item.seq == 6));
        assert!(live.expired.is_empty());

        // After expiry, it moves to history and a restored block carrying it fails.
        let later = FidelityContract::extract(&sample(), 50);
        assert!(later.required.iter().all(|item| item.seq != 6));
        assert_eq!(later.expired.len(), 1);
        let restored = "restored block: 不要修改生产配置。预算最多 500 元。\
                        Which region should the backup use? \
                        Conclusion backed by [1] and file:sources/a.md.\n\
                        禁止使用旧端口 8080。";
        let failures = later.verify(restored).expect_err("revived instruction");
        assert!(failures.iter().any(|failure| matches!(
            failure,
            FidelityFailure::RevivedExpired {
                seq: 6,
                expired_at: 50,
                ..
            }
        )));

        let clean = "restored block: 不要修改生产配置。预算最多 500 元。\
                     Which region should the backup use? \
                     Conclusion backed by [1] and file:sources/a.md.";
        assert!(later.verify(clean).is_ok(), "{:?}", later.verify(clean));
    }

    #[test]
    fn a_budget_smaller_than_mandatory_items_is_explicitly_blocked() {
        let contract = FidelityContract::extract(&sample(), 100);
        let rendered = contract.render(4096).expect("fits");
        assert!(rendered.contains("不要修改生产配置。"));
        assert!(rendered.contains("预算最多 500 元。"));

        let too_small = contract.render(10).expect_err("must refuse");
        match too_small {
            FidelityError::OverBudget {
                required_bytes,
                budget_bytes,
                items,
            } => {
                assert_eq!(budget_bytes, 10);
                assert_eq!(items, 4);
                assert!(required_bytes > 10);
            }
        }
    }

    #[test]
    fn explicit_kinds_override_the_marker_heuristic_and_duplicates_collapse() {
        let inputs = vec![
            FidelityInput::new(1, "ship on Friday").with_kind(FidelityKind::Prohibition),
            FidelityInput::new(2, "ship on Friday").with_kind(FidelityKind::Prohibition),
            FidelityInput::new(3, "plain dialogue"),
        ];
        let contract = FidelityContract::extract(&inputs, 0);
        assert_eq!(contract.required.len(), 1);
        assert_eq!(contract.required[0].seq, 1);
        assert_eq!(contract.ignored, 1);
    }
}
