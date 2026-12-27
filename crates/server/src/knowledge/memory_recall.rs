//! The lexical memory scorer and the "why was this recalled" explanation.
//!
//! Both the model-facing recall (`h-agent-cli/src/memory/memory_retriever.rs`)
//! and the panel's `GET /api/memory/explain` route rank entries with the
//! functions here. A second copy of the term rules would let the panel claim
//! an entry was recalled for a term that recall never looked at.
//!
//! What the explanation can honestly say is limited to what recall did: a
//! single scope/workspace was folded to its live entries, the list was ranked
//! by lexical term hits (or left newest-first without a query), and every
//! entry listed is current. It does not invent semantic scores: an embedding
//! retriever only participates in the model's explicit `memory` tool, and this
//! route is deliberately offline.

use std::path::Path;

use h_agent_protocol::{
    memory_order, MemoryEntry, MemoryExplain, MemoryExplainEntry, MemoryRecallReason,
};

use crate::memory_route::{self, Problem};
use crate::server::workspace_key;

/// Lexically rank `entries` in place by `query`.
///
/// The order is total: higher term score first, then newer `seq`. An empty
/// query (or one with no usable terms) leaves the order untouched.
pub fn rank(entries: &mut [MemoryEntry], query: &str) {
    let query = query.trim();
    if query.is_empty() {
        return;
    }
    let terms = terms(query);
    if terms.is_empty() {
        return;
    }
    entries.sort_by(|a, b| {
        score(&b.text, &terms)
            .cmp(&score(&a.text, &terms))
            .then_with(|| b.seq.cmp(&a.seq))
    });
}

/// One passage's lexical score against `terms`: the summed character length
/// of every term the text contains. Shared with the project knowledge index so
/// a hit's `matchedTerms` means the same thing in both tools.
pub fn score(text: &str, terms: &[String]) -> usize {
    let hay = text.to_lowercase();
    terms
        .iter()
        .filter(|term| !term.is_empty() && hay.contains(term.as_str()))
        .map(|term| term.chars().count().max(1))
        .sum()
}

/// The subset of `terms` that `text` contains, in the order `terms` is given.
pub fn matched_terms(text: &str, terms: &[String]) -> Vec<String> {
    let hay = text.to_lowercase();
    terms
        .iter()
        .filter(|term| !term.is_empty() && hay.contains(term.as_str()))
        .cloned()
        .collect()
}

/// Query terms: lower-cased Latin/number words plus overlapping CJK bigrams.
///
/// A Latin word is collected until a delimiter or CJK character ends it. The
/// earlier scorer flushed on every character, so `msvc` became the four
/// one-letter terms `m`, `s`, `v`, `c` and matched almost any English entry;
/// the `matched_terms` explanation is what made that visible.
pub fn terms(query: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut cjk = Vec::new();
    for ch in query.chars() {
        if is_cjk(ch) {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word).to_lowercase());
            }
            cjk.push(ch);
        } else if ch.is_alphanumeric() {
            push_cjk(&mut cjk, &mut out);
            word.push(ch);
        } else {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word).to_lowercase());
            }
            push_cjk(&mut cjk, &mut out);
        }
    }
    if !word.is_empty() {
        out.push(word.to_lowercase());
    }
    push_cjk(&mut cjk, &mut out);
    out.retain(|term| term.chars().count() >= 2 || term.is_ascii());
    out.sort();
    out.dedup();
    out
}

fn push_cjk(cjk: &mut Vec<char>, out: &mut Vec<String>) {
    if cjk.len() > 1 {
        for pair in cjk.windows(2) {
            out.push(pair.iter().collect());
        }
    } else if cjk.len() == 1 {
        out.push(cjk[0].to_string());
    }
    cjk.clear();
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
    )
}

/// Explain how one scope/workspace would be recalled for `query`.
pub fn explain(
    data_dir: &Path,
    scope: &str,
    workspace: &str,
    query: &str,
) -> Result<MemoryExplain, Problem> {
    let list = memory_route::report(data_dir, scope, workspace)?;
    let workspace = if scope == h_agent_protocol::memory_scope::GLOBAL {
        String::new()
    } else {
        workspace_key(workspace)
    };
    Ok(explain_entries(scope, &workspace, query, list.entries))
}

/// The pure half of [`explain`]: take the live entries recall would see and
/// label every one with its rank and reasons.
pub fn explain_entries(
    scope: &str,
    workspace: &str,
    query: &str,
    mut entries: Vec<MemoryEntry>,
) -> MemoryExplain {
    let terms = terms(query.trim());
    let ranked = !terms.is_empty();
    if ranked {
        entries.sort_by(|a, b| {
            score(&b.text, &terms)
                .cmp(&score(&a.text, &terms))
                .then_with(|| b.seq.cmp(&a.seq))
        });
    } else {
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.seq));
    }
    let items = entries
        .into_iter()
        .enumerate()
        .map(|(index, entry)| {
            let mut reasons = vec![MemoryRecallReason::Current, MemoryRecallReason::Scope];
            let (matched, score) = if ranked {
                let matched = matched_terms(&entry.text, &terms);
                if matched.is_empty() {
                    reasons.push(MemoryRecallReason::NoQueryMatch);
                } else {
                    reasons.push(MemoryRecallReason::QueryMatch);
                }
                let score = self::score(&entry.text, &terms) as u64;
                (matched, score)
            } else {
                reasons.push(MemoryRecallReason::NewestFirst);
                (Vec::new(), 0)
            };
            MemoryExplainEntry {
                entry,
                rank: index as u64 + 1,
                score,
                matched_terms: matched,
                reasons,
            }
        })
        .collect();
    MemoryExplain {
        scope: scope.to_string(),
        workspace: workspace.to_string(),
        query: query.trim().to_string(),
        order: if ranked {
            memory_order::RELEVANCE.to_string()
        } else {
            memory_order::NEWEST_FIRST.to_string()
        },
        entries: items,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, seq: u64, text: &str) -> MemoryEntry {
        MemoryEntry {
            v: 1,
            seq,
            id: id.to_string(),
            ts: seq as i64,
            scope: "project".to_string(),
            workspace: "/w".to_string(),
            text: text.to_string(),
            supersedes: None,
            source_session: None,
            confidence: None,
            expires_at: None,
            kind: None,
        }
    }

    #[test]
    fn terms_keep_latin_words_whole_and_split_cjk_into_bigrams() {
        assert_eq!(terms("MSVC build"), vec!["build", "msvc"]);
        let mixed = terms("跑 tsc 测试");
        assert!(mixed.contains(&"tsc".to_string()), "{mixed:?}");
        assert!(mixed.contains(&"测试".to_string()), "{mixed:?}");
        assert!(!mixed.contains(&"t".to_string()), "{mixed:?}");
        // Single CJK characters carry too little signal to be a term.
        assert!(terms("中").is_empty());
    }

    #[test]
    fn lexical_ranking_prefers_the_matching_fact() {
        let mut entries = vec![
            entry("a", 1, "the build uses MSVC"),
            entry("b", 2, "deploy on Fridays is forbidden"),
        ];
        rank(&mut entries, "which compiler for the build?");
        assert_eq!(entries[0].id, "a");
    }

    #[test]
    fn explain_names_the_matched_terms_and_buries_non_matches_below() {
        let explained = explain_entries(
            "project",
            "/w",
            "  MSVC build  ",
            vec![
                entry("late", 3, "deploy on Fridays is forbidden"),
                entry("hit", 1, "the build uses MSVC"),
            ],
        );
        assert_eq!(explained.order, memory_order::RELEVANCE);
        assert_eq!(explained.query, "MSVC build");
        assert_eq!(explained.scope, "project");
        assert_eq!(explained.workspace, "/w");
        let first = &explained.entries[0];
        assert_eq!(first.entry.id, "hit");
        assert_eq!(first.rank, 1);
        assert_eq!(first.matched_terms, vec!["build", "msvc"]);
        assert!(first.score > 0);
        assert!(first.reasons.contains(&MemoryRecallReason::Current));
        assert!(first.reasons.contains(&MemoryRecallReason::Scope));
        assert!(first.reasons.contains(&MemoryRecallReason::QueryMatch));

        let second = &explained.entries[1];
        assert_eq!(second.entry.id, "late");
        assert_eq!(second.rank, 2);
        assert_eq!(second.score, 0);
        assert!(second.matched_terms.is_empty());
        assert!(second.reasons.contains(&MemoryRecallReason::NoQueryMatch));
    }

    #[test]
    fn explain_without_a_query_is_newest_first_and_says_so() {
        let explained = explain_entries(
            "global",
            "",
            "   ",
            vec![entry("old", 1, "older"), entry("new", 2, "newer")],
        );
        assert_eq!(explained.order, memory_order::NEWEST_FIRST);
        let ids: Vec<&str> = explained
            .entries
            .iter()
            .map(|item| item.entry.id.as_str())
            .collect();
        assert_eq!(ids, vec!["new", "old"]);
        assert_eq!(explained.entries[0].rank, 1);
        assert_eq!(explained.entries[1].rank, 2);
        assert!(explained.entries[0]
            .reasons
            .contains(&MemoryRecallReason::NewestFirst));
        assert_eq!(explained.entries[0].score, 0);
        assert!(explained.entries[0].matched_terms.is_empty());
    }
}
