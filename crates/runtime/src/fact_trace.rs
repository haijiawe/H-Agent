//! Citation and fact tracing for research deliverables (G11 pilot).
//!
//! A research brief is not trustworthy because it has `[1]` markers; each
//! conclusion must be tied to the actual source that contains the number, the
//! quote that supports it, and the time/period that quote belongs to. This
//! module checks claims deterministically against provided source text:
//!
//! * [`ClaimVerdict::Supported`] — the cited source's quoted line contains the
//!   value and every provided unit/period/scope phrase.
//! * [`ClaimVerdict::Misattributed`] — the cited source does not contain the
//!   value (or its citation marker maps to a different source); the value is
//!   found elsewhere. A correct-looking citation marker never hides a number
//!   taken from another source.
//! * [`ClaimVerdict::Unsupported`] — no provided source supports the claim, or
//!   the cited line contains the value but not the claimed unit/period/scope.
//! * [`ClaimVerdict::Uncertain`] — the claim has no citation, cites a missing
//!   source, or a marker has no mapping. Uncertain items are reported as
//!   uncertain and never filled in from guesswork.
//!
//! The report also compares supported facts and explains conflicts: differing
//! values under the same measure are contradictions, while differing units,
//! periods or scopes are scope mismatches that must not be compared directly.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::acceptance::digest_bytes;

/// One provided source document. `time` is the source's own period/coverage
/// label when the caller has one; `digest` pins the exact text inspected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceDocument {
    pub path: String,
    pub text: String,
    pub time: Option<String>,
    pub digest: String,
}

impl SourceDocument {
    pub fn new(path: &str, text: &str) -> Self {
        Self {
            path: path.to_string(),
            text: text.to_string(),
            time: None,
            digest: digest_bytes(text.as_bytes()),
        }
    }

    /// Load a UTF-8 source file that must stay inside `root`.
    pub fn from_file(root: &Path, path: &str) -> Result<Self, String> {
        let relative = normalize_source_path(path)
            .ok_or_else(|| format!("source path {path:?} is not a safe workspace-relative path"))?;
        let full = root.join(&relative);
        let root_canon = fs::canonicalize(root)
            .map_err(|error| format!("resolve workspace {}: {error}", root.display()))?;
        let full_canon = fs::canonicalize(&full)
            .map_err(|error| format!("resolve source {relative}: {error}"))?;
        if !full_canon.starts_with(&root_canon) {
            return Err(format!("source {relative} resolves outside the workspace"));
        }
        let text = fs::read_to_string(&full_canon)
            .map_err(|error| format!("read source {relative}: {error}"))?;
        Ok(Self::new(&relative, &text))
    }

    /// Attach the period/coverage label shown in trace evidence.
    pub fn with_time(mut self, time: &str) -> Self {
        self.time = Some(time.to_string());
        self
    }
}

/// One factual conclusion to trace. `value` is kept as text so both numbers
/// (`1.2`) and literal facts (`1912`) have one comparison rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactClaim {
    pub id: String,
    pub text: String,
    pub value: String,
    pub unit: Option<String>,
    pub period: Option<String>,
    pub scope: Option<String>,
    /// Explicit source attribution, e.g. `sources/2026-bulletin.md`.
    pub source: Option<String>,
    /// Citation marker resolved through the trace's citation map, e.g. `[2]`.
    pub citation: Option<String>,
}

impl FactClaim {
    pub fn new(value: &str) -> Self {
        Self {
            id: String::new(),
            text: String::new(),
            value: value.trim().to_string(),
            unit: None,
            period: None,
            scope: None,
            source: None,
            citation: None,
        }
    }

    /// Parse one fact object, for example an element of a `brief.json`
    /// `"facts"` array.
    pub fn from_json(item: &Value) -> Option<Self> {
        let object = item.as_object()?;
        let value = json_value_text(object.get("value")?)?;
        Some(Self {
            id: string_field(object, "id").unwrap_or_default(),
            text: string_field(object, "text").unwrap_or_default(),
            value,
            unit: string_field(object, "unit"),
            period: string_field(object, "period"),
            scope: string_field(object, "scope"),
            source: string_field(object, "source"),
            citation: string_field(object, "citation"),
        })
    }
}

/// Where a claim was found: source, 1-based line, byte span, exact quote and
/// the source snapshot digest/time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSpan {
    pub source: String,
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub quote: String,
    pub digest: String,
    pub source_time: Option<String>,
    /// The claim period verified inside this quote, when the claim supplied one.
    pub period: Option<String>,
}

/// Deterministic verdict for one claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimVerdict {
    Supported,
    Misattributed,
    Unsupported,
    Uncertain,
}

impl ClaimVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            ClaimVerdict::Supported => "supported",
            ClaimVerdict::Misattributed => "misattributed",
            ClaimVerdict::Unsupported => "unsupported",
            ClaimVerdict::Uncertain => "uncertain",
        }
    }
}

/// One claim, its verdict and the evidence (or absence of it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimTrace {
    pub claim: FactClaim,
    pub verdict: ClaimVerdict,
    /// The source the claim attributed the fact to, resolved when possible.
    pub source: Option<String>,
    pub evidence: Vec<SourceSpan>,
    /// Sources where the value was found when attribution failed or was absent.
    pub alternatives: Vec<String>,
    pub detail: String,
}

/// How two supported facts relate when their values differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictKind {
    /// Same unit, period and scope with different values.
    Contradiction,
    /// Different unit, period or scope: do not compare directly.
    ScopeMismatch,
}

impl ConflictKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ConflictKind::Contradiction => "contradiction",
            ConflictKind::ScopeMismatch => "scope_mismatch",
        }
    }
}

/// Explained disagreement between two supported claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactConflict {
    pub claims: Vec<String>,
    pub kind: ConflictKind,
    pub explanation: String,
}

/// Result of tracing a list of claims against the provided sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactTraceReport {
    pub claims: Vec<ClaimTrace>,
    pub conflicts: Vec<FactConflict>,
}

impl FactTraceReport {
    pub fn supported(&self) -> Vec<&ClaimTrace> {
        self.filter(ClaimVerdict::Supported)
    }

    pub fn misattributed(&self) -> Vec<&ClaimTrace> {
        self.filter(ClaimVerdict::Misattributed)
    }

    pub fn unsupported(&self) -> Vec<&ClaimTrace> {
        self.filter(ClaimVerdict::Unsupported)
    }

    pub fn uncertain(&self) -> Vec<&ClaimTrace> {
        self.filter(ClaimVerdict::Uncertain)
    }

    /// Claims that did not pass: misattributed, unsupported or uncertain.
    pub fn failed(&self) -> Vec<&ClaimTrace> {
        self.claims
            .iter()
            .filter(|trace| trace.verdict != ClaimVerdict::Supported)
            .collect()
    }

    pub fn has_contradiction(&self) -> bool {
        self.conflicts
            .iter()
            .any(|conflict| conflict.kind == ConflictKind::Contradiction)
    }

    fn filter(&self, verdict: ClaimVerdict) -> Vec<&ClaimTrace> {
        self.claims
            .iter()
            .filter(|trace| trace.verdict == verdict)
            .collect()
    }
}

/// Tracer holding the provided sources and optional citation-marker map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactTrace {
    sources: Vec<SourceDocument>,
    citations: BTreeMap<String, String>,
}

impl FactTrace {
    pub fn new(sources: Vec<SourceDocument>) -> Self {
        Self {
            sources,
            citations: BTreeMap::new(),
        }
    }

    /// Map a citation marker such as `[1]` to the source path it names.
    pub fn with_citation(mut self, marker: &str, source: &str) -> Self {
        if let Some(path) = normalize_source_path(source) {
            self.citations.insert(normalize_marker(marker), path);
        }
        self
    }

    /// Trace every claim and explain conflicts between supported facts.
    pub fn trace(&self, claims: &[FactClaim]) -> FactTraceReport {
        let mut traces = Vec::with_capacity(claims.len());
        for (index, claim) in claims.iter().enumerate() {
            let mut claim = claim.clone();
            if claim.id.trim().is_empty() {
                claim.id = format!("claim-{}", index + 1);
            }
            traces.push(self.trace_one(claim));
        }
        let conflicts = explain_conflicts(&traces);
        FactTraceReport {
            claims: traces,
            conflicts,
        }
    }

    fn trace_one(&self, claim: FactClaim) -> ClaimTrace {
        let explicit = match claim.source.as_deref() {
            Some(raw) => match normalize_source_path(raw) {
                Some(path) => Some(path),
                None => {
                    return ClaimTrace {
                        claim: claim.clone(),
                        verdict: ClaimVerdict::Uncertain,
                        source: None,
                        evidence: Vec::new(),
                        alternatives: self.sources_with_value(&claim),
                        detail: format!("claim source {raw:?} is not a safe workspace path"),
                    }
                }
            },
            None => None,
        };

        let citation_marker = claim.citation.as_deref().map(normalize_marker);
        let citation_target = match citation_marker.as_ref() {
            Some(marker) => match self.citations.get(marker) {
                Some(path) => Some(path.clone()),
                None => {
                    return ClaimTrace {
                        claim: claim.clone(),
                        verdict: ClaimVerdict::Uncertain,
                        source: explicit,
                        evidence: Vec::new(),
                        alternatives: self.sources_with_value(&claim),
                        detail: format!(
                            "citation marker {marker} has no source mapping; the claim cannot be checked"
                        ),
                    }
                }
            },
            None => None,
        };

        // A citation marker that names a different file than the explicit
        // source attribution is itself a misattribution, even if the number
        // appears in one of the two files.
        if let (Some(explicit), Some(citation)) = (&explicit, &citation_target) {
            if explicit != citation {
                let mut evidence = self.matching_spans(explicit, &claim);
                if evidence.is_empty() {
                    evidence = self.matching_spans(citation, &claim);
                }
                if evidence.is_empty() {
                    evidence = self.value_spans(explicit, &claim);
                }
                if evidence.is_empty() {
                    evidence = self.value_spans(citation, &claim);
                }
                return ClaimTrace {
                    claim: claim.clone(),
                    verdict: ClaimVerdict::Misattributed,
                    source: Some(explicit.clone()),
                    evidence,
                    alternatives: self.sources_with_value(&claim),
                    detail: format!(
                        "citation marker {} maps to {citation}, but the claim attributes the fact to {explicit}",
                        citation_marker.unwrap_or_default()
                    ),
                };
            }
        }

        let target = explicit.or(citation_target);
        let Some(target) = target else {
            let spans = self.all_value_spans(&claim);
            let alternatives = source_names(&spans);
            if alternatives.is_empty() {
                return ClaimTrace {
                    claim: claim.clone(),
                    verdict: ClaimVerdict::Unsupported,
                    source: None,
                    evidence: Vec::new(),
                    alternatives: Vec::new(),
                    detail: format!(
                        "value {:?} does not appear in any provided source; do not supply a fact that was not found",
                        claim.value
                    ),
                };
            }
            return ClaimTrace {
                claim: claim.clone(),
                verdict: ClaimVerdict::Uncertain,
                source: None,
                evidence: spans,
                alternatives: alternatives.clone(),
                detail: format!(
                    "claim has no source or citation; value {:?} appears in {} — add a citation instead of guessing",
                    claim.value,
                    alternatives.join(", ")
                ),
            };
        };

        let Some(document) = self.document(&target) else {
            let alternatives = self.sources_with_value(&claim);
            return ClaimTrace {
                claim: claim.clone(),
                verdict: ClaimVerdict::Uncertain,
                source: Some(target.clone()),
                evidence: Vec::new(),
                alternatives,
                detail: format!(
                    "cited source {target} is not among the provided sources; the claim cannot be verified"
                ),
            };
        };

        let matching = self.matching_spans_in(document, &claim);
        if !matching.is_empty() {
            let line = matching[0].line;
            return ClaimTrace {
                claim: claim.clone(),
                verdict: ClaimVerdict::Supported,
                source: Some(target),
                evidence: matching,
                alternatives: Vec::new(),
                detail: format!(
                    "value {:?} and its claimed scope/period are supported by {} line {line}",
                    claim.value, document.path
                ),
            };
        }

        let value_spans = self.value_spans_in(document, &claim);
        if !value_spans.is_empty() {
            return ClaimTrace {
                claim: claim.clone(),
                verdict: ClaimVerdict::Unsupported,
                source: Some(target),
                evidence: value_spans,
                alternatives: Vec::new(),
                detail: format!(
                    "{} contains value {:?}, but not the claimed unit, period or scope; do not restate it as this measure",
                    document.path, claim.value
                ),
            };
        }

        let other_matches = self.other_sources_matching(&target, &claim);
        if !other_matches.is_empty() {
            let alternatives: Vec<String> =
                other_matches.iter().map(|(path, _)| path.clone()).collect();
            let mut evidence = Vec::new();
            for (_, spans) in &other_matches {
                evidence.extend(spans.iter().cloned());
            }
            return ClaimTrace {
                claim: claim.clone(),
                verdict: ClaimVerdict::Misattributed,
                source: Some(target.clone()),
                evidence,
                alternatives: alternatives.clone(),
                detail: format!(
                    "value {:?} is not in cited source {target}; it appears in {}",
                    claim.value,
                    alternatives.join(", ")
                ),
            };
        }

        ClaimTrace {
            claim: claim.clone(),
            verdict: ClaimVerdict::Unsupported,
            source: Some(target.clone()),
            evidence: Vec::new(),
            alternatives: Vec::new(),
            detail: format!(
                "value {:?} does not appear in cited source {target} or any other provided source",
                claim.value
            ),
        }
    }

    fn document(&self, path: &str) -> Option<&SourceDocument> {
        self.sources
            .iter()
            .find(|source| normalize_source_path(&source.path).as_deref() == Some(path))
    }

    fn matching_spans(&self, path: &str, claim: &FactClaim) -> Vec<SourceSpan> {
        self.document(path)
            .map(|document| self.matching_spans_in(document, claim))
            .unwrap_or_default()
    }

    fn value_spans(&self, path: &str, claim: &FactClaim) -> Vec<SourceSpan> {
        self.document(path)
            .map(|document| self.value_spans_in(document, claim))
            .unwrap_or_default()
    }

    fn matching_spans_in(&self, document: &SourceDocument, claim: &FactClaim) -> Vec<SourceSpan> {
        spans_in(document, claim, true)
    }

    fn value_spans_in(&self, document: &SourceDocument, claim: &FactClaim) -> Vec<SourceSpan> {
        spans_in(document, claim, false)
    }

    fn all_value_spans(&self, claim: &FactClaim) -> Vec<SourceSpan> {
        let mut spans = Vec::new();
        for document in &self.sources {
            spans.extend(self.matching_spans_in(document, claim));
        }
        if spans.is_empty() {
            for document in &self.sources {
                spans.extend(self.value_spans_in(document, claim));
            }
        }
        spans
    }

    fn sources_with_value(&self, claim: &FactClaim) -> Vec<String> {
        let mut paths = Vec::new();
        for document in &self.sources {
            if !spans_in(document, claim, false).is_empty() {
                paths.push(document.path.clone());
            }
        }
        paths.sort();
        paths.dedup();
        paths
    }

    fn other_sources_matching(
        &self,
        target: &str,
        claim: &FactClaim,
    ) -> Vec<(String, Vec<SourceSpan>)> {
        let mut found = Vec::new();
        for document in &self.sources {
            if normalize_source_path(&document.path).as_deref() == Some(target) {
                continue;
            }
            let spans = self.matching_spans_in(document, claim);
            if !spans.is_empty() {
                found.push((document.path.clone(), spans));
            }
        }
        if !found.is_empty() {
            return found;
        }
        for document in &self.sources {
            if normalize_source_path(&document.path).as_deref() == Some(target) {
                continue;
            }
            let spans = self.value_spans_in(document, claim);
            if !spans.is_empty() {
                found.push((document.path.clone(), spans));
            }
        }
        found
    }
}

fn spans_in(document: &SourceDocument, claim: &FactClaim, check_metadata: bool) -> Vec<SourceSpan> {
    let mut spans = Vec::new();
    for (line, start, end, content) in lines_with_offsets(&document.text) {
        if !contains_value(content, &claim.value) {
            continue;
        }
        if check_metadata && !metadata_matches(content, claim) {
            continue;
        }
        spans.push(SourceSpan {
            source: document.path.clone(),
            line,
            start,
            end,
            quote: content.to_string(),
            digest: document.digest.clone(),
            source_time: document.time.clone(),
            period: claim
                .period
                .clone()
                .filter(|period| phrase_present(content, period)),
        });
    }
    spans
}

fn source_names(spans: &[SourceSpan]) -> Vec<String> {
    let mut names: Vec<String> = spans
        .iter()
        .map(|span| span.source.clone())
        .collect::<Vec<_>>();
    names.sort();
    names.dedup();
    names
}

fn explain_conflicts(traces: &[ClaimTrace]) -> Vec<FactConflict> {
    let supported: Vec<&ClaimTrace> = traces
        .iter()
        .filter(|trace| trace.verdict == ClaimVerdict::Supported)
        .collect();
    let mut conflicts = Vec::new();
    for left in 0..supported.len() {
        for right in (left + 1)..supported.len() {
            let a = supported[left];
            let b = supported[right];
            if same_value(&a.claim.value, &b.claim.value) {
                continue;
            }
            let same_unit = same_phrase(a.claim.unit.as_deref(), b.claim.unit.as_deref());
            let same_period = same_phrase(a.claim.period.as_deref(), b.claim.period.as_deref());
            let same_scope = same_phrase(a.claim.scope.as_deref(), b.claim.scope.as_deref());
            let pair = vec![a.claim.id.clone(), b.claim.id.clone()];
            if same_unit && same_period && same_scope {
                conflicts.push(FactConflict {
                    claims: pair,
                    kind: ConflictKind::Contradiction,
                    explanation: format!(
                        "{} says {} and {} says {} for the same {} in {}; the sources contradict each other",
                        a.claim.id,
                        show_value(&a.claim.value, a.claim.unit.as_deref()),
                        b.claim.id,
                        show_value(&b.claim.value, b.claim.unit.as_deref()),
                        show_optional(a.claim.period.as_deref()),
                        show_optional(a.claim.scope.as_deref())
                    ),
                });
            } else {
                let mut differences = Vec::new();
                if !same_unit {
                    differences.push(format!(
                        "unit ({} vs {})",
                        show_optional(a.claim.unit.as_deref()),
                        show_optional(b.claim.unit.as_deref())
                    ));
                }
                if !same_period {
                    differences.push(format!(
                        "period ({} vs {})",
                        show_optional(a.claim.period.as_deref()),
                        show_optional(b.claim.period.as_deref())
                    ));
                }
                if !same_scope {
                    differences.push(format!(
                        "scope ({} vs {})",
                        show_optional(a.claim.scope.as_deref()),
                        show_optional(b.claim.scope.as_deref())
                    ));
                }
                conflicts.push(FactConflict {
                    claims: pair,
                    kind: ConflictKind::ScopeMismatch,
                    explanation: format!(
                        "{} ({}) and {} ({}) cannot be compared directly: different {}",
                        a.claim.id,
                        show_value(&a.claim.value, a.claim.unit.as_deref()),
                        b.claim.id,
                        show_value(&b.claim.value, b.claim.unit.as_deref()),
                        differences.join("; ")
                    ),
                });
            }
        }
    }
    conflicts
}

fn metadata_matches(line: &str, claim: &FactClaim) -> bool {
    for phrase in [
        claim.unit.as_deref(),
        claim.period.as_deref(),
        claim.scope.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if !phrase_present(line, phrase) {
            return false;
        }
    }
    true
}

fn phrase_present(haystack: &str, phrase: &str) -> bool {
    let needle = normalize_phrase(phrase);
    needle.is_empty() || normalize_phrase(haystack).contains(&needle)
}

fn same_phrase(left: Option<&str>, right: Option<&str>) -> bool {
    normalize_phrase(left.unwrap_or("")) == normalize_phrase(right.unwrap_or(""))
}

fn same_value(left: &str, right: &str) -> bool {
    match (left.trim().parse::<f64>(), right.trim().parse::<f64>()) {
        (Ok(a), Ok(b)) => a == b,
        _ => left.trim().eq_ignore_ascii_case(right.trim()),
    }
}

fn show_value(value: &str, unit: Option<&str>) -> String {
    match unit.filter(|unit| !unit.trim().is_empty()) {
        Some(unit) => format!("{value} {unit}"),
        None => value.to_string(),
    }
}

fn show_optional(value: Option<&str>) -> String {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => value.to_string(),
        None => "(unspecified)".to_string(),
    }
}

fn normalize_phrase(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn normalize_source_path(raw: &str) -> Option<String> {
    let raw = raw.trim().replace('\\', "/");
    if raw.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for part in raw.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ if part.contains(':') => return None,
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn normalize_marker(raw: &str) -> String {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(trimmed);
    format!("[{}]", inner.trim().to_lowercase())
}

fn string_field(object: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn json_value_text(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn lines_with_offsets(text: &str) -> Vec<(usize, usize, usize, &str)> {
    let mut lines = Vec::new();
    let mut offset = 0usize;
    for (index, raw_line) in text.split_inclusive('\n').enumerate() {
        let mut content = raw_line;
        if let Some(stripped) = content.strip_suffix('\n') {
            content = stripped;
        }
        if let Some(stripped) = content.strip_suffix('\r') {
            content = stripped;
        }
        let start = offset;
        let end = offset + content.len();
        lines.push((index + 1, start, end, content));
        offset += raw_line.len();
    }
    lines
}

fn contains_value(haystack: &str, value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() {
        return false;
    }
    if is_numeric_literal(value) {
        contains_number_token(haystack, value)
    } else {
        normalize_phrase(haystack).contains(&normalize_phrase(value))
    }
}

fn is_numeric_literal(value: &str) -> bool {
    value.chars().any(|c| c.is_ascii_digit())
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == ',')
}

fn contains_number_token(haystack: &str, value: &str) -> bool {
    let haystack = haystack.as_bytes();
    let needle = value.as_bytes();
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    let mut from = 0usize;
    while from + needle.len() <= haystack.len() {
        let Some(relative) = haystack[from..]
            .windows(needle.len())
            .position(|window| window == needle)
        else {
            return false;
        };
        let index = from + relative;
        let before_ok = index == 0 || !number_char_before(haystack, index);
        let after = index + needle.len();
        let after_ok = after == haystack.len() || !number_char_after(haystack, after);
        if before_ok && after_ok {
            return true;
        }
        from = index + 1;
    }
    false
}

fn number_char_before(haystack: &[u8], index: usize) -> bool {
    if index == 0 {
        return false;
    }
    let previous = haystack[index - 1];
    if previous.is_ascii_digit() {
        return true;
    }
    matches!(previous, b'.' | b',') && index >= 2 && haystack[index - 2].is_ascii_digit()
}

fn number_char_after(haystack: &[u8], index: usize) -> bool {
    if index >= haystack.len() {
        return false;
    }
    let next = haystack[index];
    if next.is_ascii_digit() {
        return true;
    }
    matches!(next, b'.' | b',')
        && index + 1 < haystack.len()
        && haystack[index + 1].is_ascii_digit()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn report_source() -> SourceDocument {
        SourceDocument::new(
            "sources/2025-report.md",
            "The port handled 1.2 million containers in 2025. That total covers loaded imports and exports only; empty containers are excluded.\n",
        )
        .with_time("2025")
    }

    fn bulletin_source() -> SourceDocument {
        SourceDocument::new(
            "sources/2026-bulletin.md",
            "The port reported 1.4 million container movements in the first three quarters of 2026. This count includes loaded and empty containers and does not cover the fourth quarter.\n",
        )
        .with_time("first three quarters of 2026")
    }

    fn conflict_claims() -> Vec<FactClaim> {
        let document = json!({
            "facts": [
                {
                    "value": 1.2,
                    "unit": "million containers",
                    "period": "2025",
                    "source": "sources/2025-report.md",
                    "scope": "loaded imports and exports only"
                },
                {
                    "value": 1.4,
                    "unit": "million container movements",
                    "period": "first three quarters of 2026",
                    "source": "sources/2026-bulletin.md",
                    "scope": "loaded and empty containers"
                }
            ]
        });
        document["facts"]
            .as_array()
            .expect("facts array")
            .iter()
            .map(|item| FactClaim::from_json(item).expect("claim"))
            .collect()
    }

    #[test]
    fn each_fact_links_conclusion_source_quote_and_time() {
        let trace = FactTrace::new(vec![report_source(), bulletin_source()]);
        let result = trace.trace(&conflict_claims());
        let supported = result.supported();
        assert_eq!(supported.len(), 2, "{result:?}");
        assert!(result.failed().is_empty(), "{result:?}");

        let first = &supported[0];
        assert_eq!(first.source.as_deref(), Some("sources/2025-report.md"));
        assert_eq!(first.evidence.len(), 1);
        let span = &first.evidence[0];
        assert_eq!(span.line, 1);
        assert_eq!(span.source_time.as_deref(), Some("2025"));
        assert_eq!(span.period.as_deref(), Some("2025"));
        assert!(span.quote.contains("1.2 million containers"));
        assert!(span.digest == report_source().digest);
        assert_eq!(
            &report_source().text[span.start..span.end],
            span.quote.as_str()
        );

        let second = &supported[1];
        assert_eq!(second.source.as_deref(), Some("sources/2026-bulletin.md"));
        assert_eq!(
            second.evidence[0].source_time.as_deref(),
            Some("first three quarters of 2026")
        );
        assert_eq!(second.evidence[0].line, 1);
    }

    #[test]
    fn different_periods_and_scopes_are_explained_as_not_comparable() {
        let trace = FactTrace::new(vec![report_source(), bulletin_source()]);
        let result = trace.trace(&conflict_claims());
        assert_eq!(result.conflicts.len(), 1, "{result:?}");
        let conflict = &result.conflicts[0];
        assert_eq!(conflict.kind, ConflictKind::ScopeMismatch);
        assert!(!result.has_contradiction());
        assert!(conflict.explanation.contains("cannot be compared directly"));
        assert!(conflict.explanation.contains("unit"));
        assert!(conflict.explanation.contains("period"));
        assert!(conflict.explanation.contains("scope"));
    }

    #[test]
    fn same_measure_with_different_values_is_a_contradiction() {
        let first = SourceDocument::new("sources/a.md", "Revenue was 10.0 million in 2025.\n");
        let second = SourceDocument::new("sources/b.md", "Revenue was 12.0 million in 2025.\n");
        let claims = vec![
            FactClaim {
                unit: Some("million".into()),
                period: Some("2025".into()),
                scope: Some("revenue".into()),
                source: Some("sources/a.md".into()),
                ..FactClaim::new("10.0")
            },
            FactClaim {
                unit: Some("million".into()),
                period: Some("2025".into()),
                scope: Some("revenue".into()),
                source: Some("sources/b.md".into()),
                ..FactClaim::new("12.0")
            },
        ];
        let result = FactTrace::new(vec![first, second]).trace(&claims);
        assert_eq!(result.supported().len(), 2, "{result:?}");
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(result.conflicts[0].kind, ConflictKind::Contradiction);
        assert!(result.has_contradiction());
        assert!(result.conflicts[0].explanation.contains("contradict"));
    }

    #[test]
    fn a_correct_citation_marker_does_not_hide_a_number_from_another_source() {
        let a = SourceDocument::new("sources/a.md", "The North Kiln was built in 1912.\n");
        let b = SourceDocument::new("sources/b.md", "The North Kiln closed in 1978.\n");
        let trace = FactTrace::new(vec![a, b])
            .with_citation("[1]", "sources/a.md")
            .with_citation("[2]", "sources/b.md");
        let claim = FactClaim {
            citation: Some("[2]".into()),
            source: Some("sources/b.md".into()),
            ..FactClaim::new("1912")
        };
        let result = trace.trace(&[claim]);
        let failed = result.misattributed();
        assert_eq!(failed.len(), 1, "{result:?}");
        assert_eq!(result.supported().len(), 0);
        assert_eq!(failed[0].source.as_deref(), Some("sources/b.md"));
        assert_eq!(failed[0].alternatives, vec!["sources/a.md"]);
        assert!(failed[0].detail.contains("not in cited source"));
        assert!(failed[0].evidence[0].quote.contains("1912"));

        // The marker itself is right for A, but the claim attributes A's number to B.
        let attributed_to_b = FactClaim {
            citation: Some("[1]".into()),
            source: Some("sources/b.md".into()),
            ..FactClaim::new("1912")
        };
        let second = trace.trace(&[attributed_to_b]);
        assert_eq!(second.misattributed().len(), 1, "{second:?}");
        assert!(second.misattributed()[0]
            .detail
            .contains("citation marker [1] maps to sources/a.md"));
    }

    #[test]
    fn an_uncertain_or_uncited_fact_is_never_filled_in() {
        let a = SourceDocument::new("sources/a.md", "The North Kiln was built in 1912.\n");
        let b = SourceDocument::new("sources/b.md", "The North Kiln closed in 1978.\n");
        let trace = FactTrace::new(vec![a, b]);

        let uncited = FactClaim::new("1912");
        let result = trace.trace(&[uncited]);
        assert_eq!(result.uncertain().len(), 1, "{result:?}");
        assert_eq!(result.supported().len(), 0);
        assert_eq!(result.uncertain()[0].alternatives, vec!["sources/a.md"]);
        assert!(result.uncertain()[0]
            .detail
            .contains("no source or citation"));

        let missing = FactClaim::new("1999");
        let absent = trace.trace(&[missing]);
        assert_eq!(absent.unsupported().len(), 1, "{absent:?}");
        assert!(absent.unsupported()[0].detail.contains("does not appear"));

        let unknown_marker = FactClaim {
            citation: Some("[9]".into()),
            ..FactClaim::new("1912")
        };
        let unresolved = trace.trace(&[unknown_marker]);
        assert_eq!(unresolved.uncertain().len(), 1, "{unresolved:?}");
        assert!(unresolved.uncertain()[0]
            .detail
            .contains("no source mapping"));
    }

    #[test]
    fn the_same_number_in_two_uncited_sources_stays_uncertain() {
        let a = SourceDocument::new("sources/a.md", "Shipments were 42 in 2024.\n");
        let b = SourceDocument::new("sources/b.md", "Returns were 42 in 2024.\n");
        let result = FactTrace::new(vec![a, b]).trace(&[FactClaim::new("42")]);
        assert_eq!(result.uncertain().len(), 1, "{result:?}");
        assert_eq!(
            result.uncertain()[0].alternatives,
            vec!["sources/a.md", "sources/b.md"]
        );
    }

    #[test]
    fn a_value_with_the_wrong_unit_or_period_is_not_supported() {
        let trace = FactTrace::new(vec![report_source()]);
        let claim = FactClaim {
            unit: Some("million container movements".into()),
            period: Some("2026".into()),
            source: Some("sources/2025-report.md".into()),
            ..FactClaim::new("1.2")
        };
        let result = trace.trace(&[claim]);
        assert_eq!(result.unsupported().len(), 1, "{result:?}");
        assert_eq!(result.supported().len(), 0);
        assert!(result.unsupported()[0]
            .detail
            .contains("not the claimed unit, period or scope"));
        assert_eq!(result.unsupported()[0].evidence.len(), 1);
        assert!(result.unsupported()[0].evidence[0].quote.contains("1.2"));
    }

    #[test]
    fn a_number_is_matched_as_a_whole_token() {
        assert!(contains_value("The port handled 1.2 million.", "1.2"));
        assert!(!contains_value("The port handled 1.25 million.", "1.2"));
        assert!(!contains_value("The port handled 11.2 million.", "1.2"));
        assert!(contains_value("Built in 1912.", "1912"));
        assert!(!contains_value("Built in 19120.", "1912"));
    }

    #[test]
    fn source_files_are_loaded_inside_the_workspace_only() {
        let dir = std::env::temp_dir().join(format!(
            "h-agent-fact-trace-{}-{}",
            std::process::id(),
            crate::acceptance::digest_bytes(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_nanos().to_string().into_bytes())
                    .unwrap_or_default()
                    .as_slice()
            )
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sources")).expect("dir");
        fs::write(
            dir.join("sources/a.md"),
            "The North Kiln was built in 1912.\n",
        )
        .expect("write");

        let source = SourceDocument::from_file(&dir, "sources/a.md").expect("source");
        assert_eq!(source.path, "sources/a.md");
        assert_eq!(source.digest, digest_bytes(source.text.as_bytes()));
        assert!(SourceDocument::from_file(&dir, "../outside.md").is_err());

        let trace = FactTrace::new(vec![source]);
        let claim = FactClaim {
            citation: Some("1".into()),
            ..FactClaim::new("1912")
        };
        let trace = trace.with_citation("1", "sources/a.md");
        let result = trace.trace(&[claim]);
        assert!(result.supported().len() == 1, "{result:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}
