//! How an explicit `memory` recall ranks the notebook.
//!
//! The default is the lexical scorer that shipped with the notebook: Latin
//! words plus CJK bigrams, no network, the same answer on every machine. An
//! operator who wants semantic recall can point `memory.embedding` at an
//! OpenAI-compatible `/embeddings` endpoint. When that section is configured,
//! the two rankings are fused with Reciprocal Rank Fusion (RRF): an entry that
//! both scorers place near the top outranks an entry only one of them found.
//! A failed embedding request falls back to lexical ranking instead of making
//! recall unavailable.
//!
//! The split matters for the same reason `docs/planning/agent-gaps.md` keeps the event
//! log as the only truth: a hidden vector store would be a second place where
//! "what the model was told" lives. The vectors here are a derived cache, never
//! an authority. Deleting them loses speed, not memory.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h_agent_config::Config;
use h_agent_net::{Client, ClientOptions};
use h_agent_protocol::MemoryEntry;
use serde_json::Value;

/// Rank one recall. `Err` is advisory: the caller falls back to lexical
/// ranking and records why, because a broken embedding endpoint must not make
/// the notebook unreadable.
pub trait Retriever: Send + Sync {
    fn rank(&self, entries: &mut [MemoryEntry], query: &str) -> Result<(), String>;
    fn label(&self) -> &'static str;
}

/// The offline default.
#[derive(Debug, Default)]
pub struct LexicalRetriever;

impl Retriever for LexicalRetriever {
    fn rank(&self, entries: &mut [MemoryEntry], query: &str) -> Result<(), String> {
        rank(entries, query);
        Ok(())
    }

    fn label(&self) -> &'static str {
        "lexical"
    }
}

/// Build the retriever named by the configuration.
///
/// A partially configured embedding section is a startup note, not a fatal
/// error: the notebook remains usable, and the note travels in the recall
/// result's `meta` so an operator can see why the query stayed lexical.
pub fn from_config(cfg: &Config) -> (Arc<dyn Retriever>, Option<String>) {
    let embedding = &cfg.memory.embedding;
    let endpoint_set = !embedding.endpoint.trim().is_empty();
    let model_set = !embedding.model.trim().is_empty();
    if endpoint_set != model_set {
        return (
            Arc::new(LexicalRetriever),
            Some("memory embedding disabled: both endpoint and model are required".to_string()),
        );
    }
    if !endpoint_set {
        return (Arc::new(LexicalRetriever), None);
    }
    match EmbeddingRetriever::new(cfg) {
        Ok(embedding) => (Arc::new(HybridRetriever { embedding }), None),
        Err(error) => (
            Arc::new(LexicalRetriever),
            Some(format!("memory embedding disabled: {error}")),
        ),
    }
}

/// Reciprocal Rank Fusion constant. 60 is the value from the original RRF
/// paper and a common default; it is a tunable product parameter, not a truth.
/// A larger `k` flattens the gap between the first and later ranks.
pub const RRF_K: f64 = 60.0;

/// How much the newest entry in the candidate set can gain over the oldest
/// when the two rankings disagree: `0.05` is at most +5%. It is a light
/// recency preference that leans on near-tied fused scores; it is not a
/// separate ranking signal and does not replace rank agreement.
pub const RECENCY_BOOST: f64 = 0.05;

/// Fuses the lexical and embedding rankings when `memory.embedding` is set.
///
/// RRF needs only the ranks from each list, never a comparable score:
/// `score(d) = Σ 1/(k + rank_i(d))`, multiplied by a small recency factor so
/// that when the two lists disagree, the newer entry wins the tie. The
/// embedding call is still the only network step; a failure is returned to
/// the caller, which falls back to pure lexical ranking.
pub struct HybridRetriever {
    embedding: EmbeddingRetriever,
}

impl Retriever for HybridRetriever {
    fn rank(&self, entries: &mut [MemoryEntry], query: &str) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut semantic = entries.to_vec();
        self.embedding.rank(&mut semantic, query)?;
        let mut lexical = entries.to_vec();
        rank(&mut lexical, query);
        let ordered = rrf_fuse(entries, &lexical, &semantic, RRF_K, RECENCY_BOOST);
        entries.clone_from_slice(&ordered);
        Ok(())
    }

    fn label(&self) -> &'static str {
        "hybrid-rrf"
    }
}

fn rank_by_id(ordered: &[MemoryEntry]) -> HashMap<&str, usize> {
    ordered
        .iter()
        .enumerate()
        .map(|(position, entry)| (entry.id.as_str(), position + 1))
        .collect()
}

/// Fuse two full permutations of the same entries by rank.
///
/// `lexical` and `semantic` are the same entries in two orders. Each entry's
/// fused score is the sum of `1 / (k + rank)` over the lists that contain it,
/// times `1 + recency_boost * normalized_seq`. Ties fall back to the newer
/// entry and then to the id, so the order is total and deterministic.
fn rrf_fuse(
    original: &[MemoryEntry],
    lexical: &[MemoryEntry],
    semantic: &[MemoryEntry],
    k: f64,
    recency_boost: f64,
) -> Vec<MemoryEntry> {
    let lexical_rank = rank_by_id(lexical);
    let semantic_rank = rank_by_id(semantic);
    let min_seq = original.iter().map(|entry| entry.seq).min().unwrap_or(0);
    let max_seq = original.iter().map(|entry| entry.seq).max().unwrap_or(0);
    let span = max_seq.saturating_sub(min_seq) as f64;
    let mut scored: Vec<(f64, &MemoryEntry)> = original
        .iter()
        .map(|entry| {
            let mut score = 0.0;
            if let Some(rank) = lexical_rank.get(entry.id.as_str()) {
                score += 1.0 / (k + *rank as f64);
            }
            if let Some(rank) = semantic_rank.get(entry.id.as_str()) {
                score += 1.0 / (k + *rank as f64);
            }
            if span > 0.0 && recency_boost != 0.0 {
                let recency = entry.seq.saturating_sub(min_seq) as f64 / span;
                score *= 1.0 + recency_boost * recency;
            }
            (score, entry)
        })
        .collect();
    scored.sort_by(|left, right| {
        right
            .0
            .partial_cmp(&left.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| right.1.seq.cmp(&left.1.seq))
            .then_with(|| left.1.id.cmp(&right.1.id))
    });
    scored.into_iter().map(|(_, entry)| entry.clone()).collect()
}

/// One OpenAI-compatible embeddings endpoint.
///
/// The request shape is the common `{"model": ..., "input": [...]}` one; the
/// response is read from `data[].embedding`, honouring `data[].index`. This is
/// a wire contract, not a vendor choice: a local server, a gateway and a hosted
/// provider all expose it.
pub struct EmbeddingRetriever {
    client: Arc<Client>,
    endpoint: String,
    model: String,
    api_key: Option<String>,
    max_entries: usize,
    /// Within one process, the same entry text is not embedded twice. The cache
    /// is bounded and clear-on-overflow rather than an LRU: recall is not hot
    /// enough to justify a second data structure, and a cleared cache is still
    /// correct.
    cache: Mutex<HashMap<String, Vec<f32>>>,
}

const DEFAULT_MAX_ENTRIES: usize = 64;
const MAX_ENTRIES: usize = 512;
const DEFAULT_TIMEOUT_SECS: u64 = 20;
const CACHE_LIMIT: usize = 4096;

impl EmbeddingRetriever {
    fn new(cfg: &Config) -> Result<Self, String> {
        let embedding = &cfg.memory.embedding;
        let endpoint = embedding.endpoint.trim().to_string();
        let model = embedding.model.trim().to_string();
        if endpoint.is_empty() || model.is_empty() {
            return Err("both endpoint and model are required".to_string());
        }
        let api_key = if embedding.api_key_env.trim().is_empty() {
            None
        } else {
            let name = embedding.api_key_env.trim();
            let value = std::env::var(name)
                .map_err(|_| format!("environment variable {name} is not set"))?;
            if value.trim().is_empty() {
                return Err(format!("environment variable {name} is empty"));
            }
            Some(value)
        };
        let timeout = Duration::from_secs(if embedding.timeout_secs == 0 {
            DEFAULT_TIMEOUT_SECS
        } else {
            embedding.timeout_secs.clamp(1, 300)
        });
        let client = Client::new(ClientOptions {
            timeout,
            max_bytes: 64 << 20,
            ca_file: cfg.ca_file.as_ref().map(PathBuf::from),
            ..ClientOptions::default()
        })
        .map_err(|error| format!("client: {}", error.message()))?;
        let max_entries = if embedding.max_entries == 0 {
            DEFAULT_MAX_ENTRIES
        } else {
            embedding.max_entries.min(MAX_ENTRIES)
        };
        Ok(Self {
            client: Arc::new(client),
            endpoint,
            model,
            api_key,
            max_entries,
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// Embed every text once, reusing the in-process cache. The returned order
    /// matches `texts`.
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut slots: Vec<Option<Vec<f32>>> = Vec::with_capacity(texts.len());
        let mut missing: Vec<String> = Vec::new();
        let mut missing_at: Vec<usize> = Vec::new();
        for (index, text) in texts.iter().enumerate() {
            let key = cache_key(&self.model, text);
            match cache.get(&key) {
                Some(vector) => slots.push(Some(vector.clone())),
                None => {
                    slots.push(None);
                    missing.push(text.clone());
                    missing_at.push(index);
                }
            }
        }
        if !missing.is_empty() {
            let vectors = self.request(&missing)?;
            if vectors.len() != missing.len() {
                return Err(format!(
                    "embedding response had {} vectors for {} inputs",
                    vectors.len(),
                    missing.len()
                ));
            }
            if cache.len().saturating_add(vectors.len()) > CACHE_LIMIT {
                cache.clear();
            }
            for (slot, vector) in missing_at.into_iter().zip(vectors) {
                cache.insert(cache_key(&self.model, &texts[slot]), vector.clone());
                slots[slot] = Some(vector);
            }
        }
        slots
            .into_iter()
            .map(|slot| slot.ok_or_else(|| "embedding response left an input unscored".to_string()))
            .collect()
    }

    fn request(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let payload = serde_json::json!({
            "model": self.model,
            "input": texts,
        });
        let body =
            serde_json::to_vec(&payload).map_err(|error| format!("embedding request: {error}"))?;
        let mut headers = Vec::new();
        if let Some(key) = &self.api_key {
            headers.push(("Authorization".to_string(), format!("Bearer {key}")));
        }
        let response = self
            .client
            .post_json_with_headers(&self.endpoint, &headers, &body)
            .map_err(|error| format!("embedding request: {}", error.message()))?;
        if !response.is_success() {
            let snippet: String = response.text().chars().take(400).collect();
            let suffix = if snippet.trim().is_empty() {
                String::new()
            } else {
                format!(": {snippet}")
            };
            return Err(format!(
                "embedding endpoint: {}{suffix}",
                response.error_summary()
            ));
        }
        let value: Value = serde_json::from_slice(&response.body)
            .map_err(|error| format!("embedding response is not JSON: {error}"))?;
        parse_embeddings(&value, texts.len())
    }
}

impl Retriever for EmbeddingRetriever {
    fn rank(&self, entries: &mut [MemoryEntry], query: &str) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        // Bound the spend. Older entries keep their original order after the
        // scored head; a recall is still complete, only the ranking is bounded.
        let split = entries.len().saturating_sub(self.max_entries);
        let head: Vec<MemoryEntry> = entries[split..].to_vec();
        let mut inputs = Vec::with_capacity(head.len() + 1);
        inputs.push(query.to_string());
        inputs.extend(head.iter().map(|entry| entry.text.clone()));
        let vectors = self.embed(&inputs)?;
        let query_vector = vectors
            .first()
            .ok_or_else(|| "embedding response is missing the query vector".to_string())?;
        let mut scored = Vec::with_capacity(head.len());
        for (index, entry) in head.iter().enumerate() {
            let vector = vectors
                .get(index + 1)
                .ok_or_else(|| format!("embedding response is missing entry {}", entry.id))?;
            scored.push((index, cosine(query_vector, vector)?));
        }
        scored.sort_by(|left, right| {
            right
                .1
                .partial_cmp(&left.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| head[right.0].seq.cmp(&head[left.0].seq))
        });
        let mut ordered = Vec::with_capacity(entries.len());
        ordered.extend(scored.iter().map(|(index, _)| head[*index].clone()));
        ordered.extend_from_slice(&entries[..split]);
        entries.clone_from_slice(&ordered);
        Ok(())
    }

    fn label(&self) -> &'static str {
        "embedding"
    }
}

fn cache_key(model: &str, text: &str) -> String {
    format!("{model}\u{0}{text}")
}

fn parse_embeddings(value: &Value, expected: usize) -> Result<Vec<Vec<f32>>, String> {
    let data = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| "embedding response has no data array".to_string())?;
    if data.len() != expected {
        return Err(format!(
            "embedding response has {} vectors for {expected} inputs",
            data.len()
        ));
    }
    let mut out = vec![Vec::new(); expected];
    for (position, item) in data.iter().enumerate() {
        let index = item
            .get("index")
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(position);
        if index >= expected {
            return Err(format!(
                "embedding response index {index} is outside 0..{expected}"
            ));
        }
        let values = item
            .get("embedding")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("embedding response item {position} has no embedding"))?;
        let mut vector = Vec::with_capacity(values.len());
        for value in values {
            let number = value
                .as_f64()
                .ok_or_else(|| format!("embedding response item {position} is not numeric"))?;
            vector.push(number as f32);
        }
        if vector.is_empty() {
            return Err(format!("embedding response item {position} is empty"));
        }
        out[index] = vector;
    }
    if let Some(missing) = out.iter().position(Vec::is_empty) {
        return Err(format!("embedding response is missing index {missing}"));
    }
    Ok(out)
}

fn cosine(left: &[f32], right: &[f32]) -> Result<f32, String> {
    if left.len() != right.len() {
        return Err(format!(
            "embedding dimensions differ: {} vs {}",
            left.len(),
            right.len()
        ));
    }
    let mut dot = 0.0f64;
    let mut left_norm = 0.0f64;
    let mut right_norm = 0.0f64;
    for (a, b) in left.iter().zip(right) {
        let a = f64::from(*a);
        let b = f64::from(*b);
        dot += a * b;
        left_norm += a * a;
        right_norm += b * b;
    }
    if left_norm == 0.0 || right_norm == 0.0 {
        return Ok(0.0);
    }
    Ok((dot / (left_norm.sqrt() * right_norm.sqrt())) as f32)
}

/// The historical lexical rank. Kept public because the system-prompt composer
/// still uses it: that path runs before every request and must not make a
/// network call.
pub fn rank(entries: &mut [MemoryEntry], query: &str) {
    let q = query.trim();
    if q.is_empty() {
        return;
    }
    let terms = terms(q);
    if terms.is_empty() {
        return;
    }
    entries.sort_by(|a, b| {
        score(&b.text, &terms)
            .cmp(&score(&a.text, &terms))
            .then_with(|| b.seq.cmp(&a.seq))
    });
}

fn score(text: &str, terms: &[String]) -> usize {
    let hay = text.to_lowercase();
    terms
        .iter()
        .filter(|term| !term.is_empty() && hay.contains(term.as_str()))
        .map(|term| term.chars().count().max(1))
        .sum()
}

fn terms(query: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut cjk = Vec::new();
    let flush = |word: &mut String, out: &mut Vec<String>| {
        if !word.is_empty() {
            out.push(std::mem::take(word).to_lowercase());
        }
    };
    for ch in query.chars() {
        if ch.is_alphanumeric() && !is_cjk(ch) {
            flush(&mut word, &mut out);
            word.push(ch);
        } else if is_cjk(ch) {
            flush(&mut word, &mut out);
            cjk.push(ch);
        } else {
            flush(&mut word, &mut out);
            if cjk.len() > 1 {
                for pair in cjk.windows(2) {
                    out.push(pair.iter().collect());
                }
            }
            cjk.clear();
        }
    }
    flush(&mut word, &mut out);
    if cjk.len() > 1 {
        for pair in cjk.windows(2) {
            out.push(pair.iter().collect());
        }
    } else if cjk.len() == 1 {
        out.push(cjk[0].to_string());
    }
    out.retain(|term| term.chars().count() >= 2 || term.is_ascii());
    out.sort();
    out.dedup();
    out
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
    fn lexical_ranking_prefers_the_matching_fact() {
        let mut entries = vec![
            entry("a", 1, "the build uses MSVC"),
            entry("b", 2, "deploy on Fridays is forbidden"),
        ];
        rank(&mut entries, "which compiler for the build?");
        assert_eq!(entries[0].id, "a");
    }

    #[test]
    fn parse_embeddings_honours_index_and_rejects_missing_vectors() {
        let value = json!({
            "data": [
                {"index": 1, "embedding": [0.0, 1.0]},
                {"index": 0, "embedding": [1.0, 0.0]}
            ]
        });
        let vectors = parse_embeddings(&value, 2).expect("two vectors");
        assert_eq!(vectors[0], vec![1.0, 0.0]);
        assert_eq!(vectors[1], vec![0.0, 1.0]);

        let missing = json!({"data": [{"index": 0, "embedding": [1.0]}]});
        assert!(parse_embeddings(&missing, 2).is_err());
    }

    #[test]
    fn cosine_rejects_dimension_mismatch_and_scores_zero_for_empty_vectors() {
        assert!(cosine(&[1.0, 0.0], &[1.0]).is_err());
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]).expect("zero"), 0.0);
        let score = cosine(&[1.0, 0.0], &[1.0, 0.0]).expect("same direction");
        assert!((score - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn rrf_fusion_prefers_entries_both_rankings_agree_on() {
        // A and B each win one list and sit last in the other; C, D and E sit
        // in the middle of both. With k = 60 the consensus entry wins:
        // 2/62 = 0.032258 > 1/61 + 1/65 = 0.031778 for A or B.
        let entries = vec![
            entry("A", 1, "a"),
            entry("C", 2, "c"),
            entry("D", 3, "d"),
            entry("E", 4, "e"),
            entry("B", 5, "b"),
        ];
        let lexical = vec![
            entries[0].clone(), // A
            entries[1].clone(), // C
            entries[2].clone(), // D
            entries[3].clone(), // E
            entries[4].clone(), // B
        ];
        let semantic = vec![
            entries[4].clone(), // B
            entries[1].clone(), // C
            entries[2].clone(), // D
            entries[3].clone(), // E
            entries[0].clone(), // A
        ];
        let fused = rrf_fuse(&entries, &lexical, &semantic, RRF_K, 0.0);
        let ids: Vec<&str> = fused.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["C", "B", "A", "D", "E"],
            "the consensus entry wins; A and B tie and the newer B comes first"
        );
    }

    #[test]
    fn recency_boost_reorders_but_cannot_lift_the_oldest_bottom_ranked_entry() {
        let entries = vec![
            entry("A", 1, "a"),
            entry("C", 2, "c"),
            entry("D", 3, "d"),
            entry("E", 4, "e"),
            entry("B", 5, "b"),
        ];
        let lexical = vec![
            entries[0].clone(),
            entries[1].clone(),
            entries[2].clone(),
            entries[3].clone(),
            entries[4].clone(),
        ];
        let semantic = vec![
            entries[4].clone(),
            entries[1].clone(),
            entries[2].clone(),
            entries[3].clone(),
            entries[0].clone(),
        ];
        // With the default 5% boost the newest near-tied entry (B, seq 5) wins,
        // C falls to second, and the oldest entry (A) stays last.
        let fused = rrf_fuse(&entries, &lexical, &semantic, RRF_K, RECENCY_BOOST);
        let ids: Vec<&str> = fused.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, vec!["B", "C", "D", "E", "A"]);
    }

    #[test]
    fn configured_embedding_uses_the_hybrid_retriever_and_falls_back_on_error() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            let body_start = loop {
                let read = stream.read(&mut chunk).expect("read");
                assert!(read > 0, "the client closed before sending a request");
                buffer.extend_from_slice(&chunk[..read]);
                if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                    break position + 4;
                }
            };
            let head = String::from_utf8_lossy(&buffer[..body_start]).to_string();
            let length = head
                .lines()
                .find_map(|line| {
                    let lower = line.to_ascii_lowercase();
                    lower
                        .strip_prefix("content-length:")
                        .and_then(|value| value.trim().parse::<usize>().ok())
                })
                .expect("content-length");
            while buffer.len() < body_start + length {
                let read = stream.read(&mut chunk).expect("read body");
                assert!(read > 0, "the client closed before sending the body");
                buffer.extend_from_slice(&chunk[..read]);
            }
            let response_body = r#"{"data":[{"index":0,"embedding":[1.0,0.0]},{"index":1,"embedding":[0.0,1.0]},{"index":2,"embedding":[1.0,0.0]}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            stream.write_all(response.as_bytes()).expect("write");
        });

        let mut cfg = Config::defaults();
        cfg.memory.embedding.endpoint = format!("http://{address}/v1/embeddings");
        cfg.memory.embedding.model = "test-embedding".to_string();
        cfg.memory.embedding.api_key_env.clear();
        let (retriever, note) = from_config(&cfg);
        assert_eq!(retriever.label(), "hybrid-rrf");
        assert!(note.is_none(), "{note:?}");
        let mut entries = vec![
            entry("lexical-winner", 1, "the build uses MSVC"),
            entry("semantic-winner", 2, "deploy on Fridays is forbidden"),
        ];
        retriever
            .rank(&mut entries, "compiler")
            .expect("hybrid rank");
        assert_eq!(entries[0].id, "semantic-winner");
        server.join().expect("server");

        // A dead endpoint is still an error from the hybrid path; the tool
        // layer turns it into the lexical fallback and records why.
        let mut broken = Config::defaults();
        broken.memory.embedding.endpoint = "http://127.0.0.1:9/v1/embeddings".to_string();
        broken.memory.embedding.model = "test-embedding".to_string();
        broken.memory.embedding.api_key_env.clear();
        broken.memory.embedding.timeout_secs = 2;
        let (retriever, _) = from_config(&broken);
        assert_eq!(retriever.label(), "hybrid-rrf");
        let mut entries = vec![entry("a", 1, "the build uses MSVC")];
        assert!(retriever.rank(&mut entries, "compiler").is_err());
    }

    #[test]
    fn an_absent_embedding_section_stays_lexical() {
        let (retriever, note) = from_config(&Config::defaults());
        assert_eq!(retriever.label(), "lexical");
        assert!(note.is_none());
    }

    #[test]
    fn a_half_configured_embedding_section_stays_lexical_with_a_note() {
        let mut cfg = Config::defaults();
        cfg.memory.embedding.endpoint = "http://127.0.0.1:9/v1/embeddings".to_string();
        let (retriever, note) = from_config(&cfg);
        assert_eq!(retriever.label(), "lexical");
        assert!(note.expect("a note").contains("both endpoint and model"));
    }

    #[test]
    fn a_missing_key_falls_back_to_lexical_with_a_note() {
        let mut cfg = Config::defaults();
        cfg.memory.embedding.endpoint = "http://127.0.0.1:9/v1/embeddings".to_string();
        cfg.memory.embedding.model = "test-embedding".to_string();
        cfg.memory.embedding.api_key_env = format!(
            "H_AGENT_TEST_MISSING_KEY_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        );
        let (retriever, note) = from_config(&cfg);
        assert_eq!(retriever.label(), "lexical");
        assert!(note.expect("a note").contains("is not set"));
    }

    #[test]
    fn embedding_retriever_posts_the_batch_and_ranks_by_cosine() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            let body_start = loop {
                let read = stream.read(&mut chunk).expect("read");
                assert!(read > 0, "the client closed before sending a request");
                buffer.extend_from_slice(&chunk[..read]);
                if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                    break position + 4;
                }
            };
            let head = String::from_utf8_lossy(&buffer[..body_start]).to_string();
            let length = head
                .lines()
                .find_map(|line| {
                    let lower = line.to_ascii_lowercase();
                    lower
                        .strip_prefix("content-length:")
                        .and_then(|value| value.trim().parse::<usize>().ok())
                })
                .expect("content-length");
            while buffer.len() < body_start + length {
                let read = stream.read(&mut chunk).expect("read body");
                assert!(read > 0, "the client closed before sending the body");
                buffer.extend_from_slice(&chunk[..read]);
            }
            let body = String::from_utf8_lossy(&buffer[body_start..body_start + length]);
            assert!(body.contains("\"model\":\"test-embedding\""), "{body}");
            assert!(body.contains("\"the build uses MSVC\""), "{body}");
            let response_body = r#"{"data":[{"index":0,"embedding":[1.0,0.0]},{"index":1,"embedding":[0.0,1.0]},{"index":2,"embedding":[1.0,0.0]}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            stream.write_all(response.as_bytes()).expect("write");
        });

        let mut cfg = Config::defaults();
        cfg.memory.embedding.endpoint = format!("http://{address}/v1/embeddings");
        cfg.memory.embedding.model = "test-embedding".to_string();
        cfg.memory.embedding.api_key_env.clear();
        let retriever = EmbeddingRetriever::new(&cfg).expect("retriever");
        let mut entries = vec![
            entry("lexical-winner", 1, "the build uses MSVC"),
            entry("semantic-winner", 2, "deploy on Fridays is forbidden"),
        ];
        retriever
            .rank(&mut entries, "compiler")
            .expect("embedding rank");
        assert_eq!(entries[0].id, "semantic-winner");
        server.join().expect("server");
    }
}
