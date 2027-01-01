//! How an explicit `memory` recall ranks the notebook.
//!
//! The default is the lexical scorer that shipped with the notebook: Latin
//! words plus CJK bigrams, no network, the same answer on every machine. An
//! operator who wants vector recall can set `memory.embedding.endpoint` to
//! `local` (built-in offline feature-hashing vectors, no network or model
//! files) or point it at an OpenAI-compatible `/embeddings` endpoint. When that
//! section is configured, the two rankings are fused with Reciprocal Rank
//! Fusion (RRF): an entry that both scorers place near the top outranks an
//! entry only one of them found. A failed remote embedding request falls back
//! to lexical ranking instead of making recall unavailable. Vector ranking
//! stays exact cosine below 96 candidates (including the default 64 window) and
//! switches to the deterministic multi-table LSH index in `memory_ann` above it.
//!
//! The split matters for the same reason `docs/planning/agent-gaps.md` keeps the event
//! log as the only truth: a hidden vector store would be a second place where
//! "what the model was told" lives. The vectors here are a derived cache, never
//! an authority. Deleting them loses speed, not memory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h_agent_config::Config;
use h_agent_net::{Client, ClientOptions};
use h_agent_protocol::MemoryEntry;
use serde_json::Value;

use crate::local_embedding::{embed as local_embed, LOCAL_DIMENSION};
use crate::memory_ann::{AnnIndex, ANN_MIN_CANDIDATES};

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
    from_config_with_dir(cfg, None)
}

/// Like [`from_config`], but also keeps a bounded derived vector cache under
/// `<data_dir>/memory/embeddings.json`. The file is only a cache: a missing,
/// corrupt or unwritable file degrades to re-embedding, never to a failed
/// recall or a second source of truth for memory text.
pub fn from_config_with_dir(
    cfg: &Config,
    data_dir: Option<&Path>,
) -> (Arc<dyn Retriever>, Option<String>) {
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
    let disk = data_dir.map(|dir| dir.join("memory").join("embeddings.json"));
    let local = is_local_endpoint(&embedding.endpoint);
    match EmbeddingRetriever::new(cfg, disk) {
        Ok(embedding) => (
            Arc::new(HybridRetriever {
                embedding,
                label: if local {
                    "hybrid-rrf-local"
                } else {
                    "hybrid-rrf"
                },
            }),
            None,
        ),
        Err(error) => (
            Arc::new(LexicalRetriever),
            Some(format!("memory embedding disabled: {error}")),
        ),
    }
}

/// The reserved endpoint that selects the built-in offline hashing vectors.
pub const LOCAL_EMBEDDING_ENDPOINT: &str = "local";

fn is_local_endpoint(endpoint: &str) -> bool {
    endpoint
        .trim()
        .eq_ignore_ascii_case(LOCAL_EMBEDDING_ENDPOINT)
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
    label: &'static str,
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
        self.label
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
    /// True when `endpoint` is the reserved `local` backend: vectors come from
    /// the deterministic hashing embedder and no HTTP client is ever used.
    local: bool,
    /// Within one process, the same entry text is not embedded twice. The cache
    /// is bounded and clear-on-overflow rather than an LRU: recall is not hot
    /// enough to justify a second data structure, and a cleared cache is still
    /// correct.
    cache: Mutex<HashMap<String, Vec<f32>>>,
    /// Optional derived on-disk copy of `cache` (hashed model+text -> vector).
    disk: Option<PathBuf>,
}

const DEFAULT_MAX_ENTRIES: usize = 64;
const MAX_ENTRIES: usize = 512;
const DEFAULT_TIMEOUT_SECS: u64 = 20;
const CACHE_LIMIT: usize = 4096;
/// Cap for the derived disk cache so a long-lived notebook cannot grow it
/// without bound; an over-cap write is skipped, not treated as an error.
const DISK_CACHE_MAX_BYTES: usize = 16 << 20;

impl EmbeddingRetriever {
    fn new(cfg: &Config, disk: Option<PathBuf>) -> Result<Self, String> {
        let embedding = &cfg.memory.embedding;
        let endpoint = embedding.endpoint.trim().to_string();
        let model = embedding.model.trim().to_string();
        if endpoint.is_empty() || model.is_empty() {
            return Err("both endpoint and model are required".to_string());
        }
        let local = is_local_endpoint(&endpoint);
        let api_key = if local || embedding.api_key_env.trim().is_empty() {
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
        let cache = disk.as_deref().map(load_disk_cache).unwrap_or_default();
        Ok(Self {
            client: Arc::new(client),
            endpoint,
            model,
            api_key,
            max_entries,
            local,
            cache: Mutex::new(cache),
            disk,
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
            let vectors: Vec<Vec<f32>> = if self.local {
                missing
                    .iter()
                    .map(|text| local_embed(text, LOCAL_DIMENSION))
                    .collect()
            } else {
                self.request(&missing)?
            };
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
            if let Some(path) = self.disk.as_deref() {
                save_disk_cache(path, &cache);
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
        for (index, entry) in head.iter().enumerate() {
            let vector = vectors
                .get(index + 1)
                .ok_or_else(|| format!("embedding response is missing entry {}", entry.id))?;
            if vector.len() != query_vector.len() {
                return Err(format!(
                    "embedding dimensions differ: {} vs {}",
                    query_vector.len(),
                    vector.len()
                ));
            }
        }
        let mut ranked_indices = Vec::with_capacity(head.len());
        let mut scored: Vec<(usize, f32)> = Vec::with_capacity(head.len());
        if head.len() >= ANN_MIN_CANDIDATES {
            let entry_vectors = &vectors[1..];
            let index = AnnIndex::build(entry_vectors);
            let candidates = index.candidates(query_vector);
            let mut seen = vec![false; head.len()];
            for position in candidates {
                if seen[position] {
                    continue;
                }
                seen[position] = true;
                scored.push((position, cosine(query_vector, &entry_vectors[position])?));
            }
            scored.sort_by(|left, right| {
                right
                    .1
                    .partial_cmp(&left.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| head[right.0].seq.cmp(&head[left.0].seq))
            });
            ranked_indices.extend(scored.iter().map(|(position, _)| *position));
            ranked_indices.extend(
                (0..head.len())
                    .filter(|position| !seen[*position])
                    .collect::<Vec<_>>(),
            );
        } else {
            for index in 0..head.len() {
                scored.push((index, cosine(query_vector, &vectors[index + 1])?));
            }
            scored.sort_by(|left, right| {
                right
                    .1
                    .partial_cmp(&left.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| head[right.0].seq.cmp(&head[left.0].seq))
            });
            ranked_indices.extend(scored.iter().map(|(index, _)| *index));
        }
        let mut ordered = Vec::with_capacity(entries.len());
        ordered.extend(ranked_indices.iter().map(|index| head[*index].clone()));
        ordered.extend_from_slice(&entries[..split]);
        entries.clone_from_slice(&ordered);
        Ok(())
    }

    fn label(&self) -> &'static str {
        "embedding"
    }
}

fn cache_key(model: &str, text: &str) -> String {
    // FNV-1a over model + NUL + text: stable across processes and releases,
    // fixed-size on disk, and never stores the memory text in the cache file.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in model.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash ^= 0;
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn load_disk_cache(path: &Path) -> HashMap<String, Vec<f32>> {
    let Ok(metadata) = std::fs::metadata(path) else {
        return HashMap::new();
    };
    if metadata.len() > DISK_CACHE_MAX_BYTES as u64 {
        return HashMap::new();
    }
    let Ok(contents) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let mut cache = HashMap::new();
    for line in contents.lines().take(CACHE_LIMIT) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(key) = value.get("key").and_then(Value::as_str) else {
            continue;
        };
        if key.len() != 16 || !key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        let Some(values) = value.get("vector").and_then(Value::as_array) else {
            continue;
        };
        let mut vector = Vec::with_capacity(values.len());
        let mut valid = true;
        for item in values {
            let Some(number) = item.as_f64() else {
                valid = false;
                break;
            };
            vector.push(number as f32);
        }
        if valid && !vector.is_empty() {
            cache.insert(key.to_string(), vector);
        }
    }
    cache
}

fn save_disk_cache(path: &Path, cache: &HashMap<String, Vec<f32>>) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let mut body = String::new();
    for (key, vector) in cache {
        let Ok(line) = serde_json::to_string(&serde_json::json!({
            "key": key,
            "vector": vector,
        })) else {
            continue;
        };
        if body.len().saturating_add(line.len() + 1) > DISK_CACHE_MAX_BYTES {
            return;
        }
        body.push_str(&line);
        body.push('\n');
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let temp = path.with_extension(format!("json.tmp-{}-{stamp}", std::process::id()));
    if std::fs::write(&temp, body).is_err() {
        let _ = std::fs::remove_file(&temp);
        return;
    }
    #[cfg(windows)]
    {
        let _ = std::fs::remove_file(path);
    }
    if std::fs::rename(&temp, path).is_err() {
        let _ = std::fs::remove_file(&temp);
    }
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
/// network call. The scorer lives in `h-agent-server::memory_recall` so the
/// panel's "why recall" explanation ranks with exactly the same terms.
pub use h_agent_server::memory_recall::rank;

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
    fn large_candidate_sets_use_the_ann_path_and_keep_the_exact_match_first() {
        let mut cfg = Config::defaults();
        cfg.memory.embedding.endpoint = "local".to_string();
        cfg.memory.embedding.model = "local-hash-v1".to_string();
        cfg.memory.embedding.api_key_env.clear();
        cfg.memory.embedding.max_entries = 200;
        let retriever = EmbeddingRetriever::new(&cfg, None).expect("local retriever");
        let mut entries = Vec::new();
        for seq in 1..=160u64 {
            if seq == 40 {
                entries.push(entry("target", seq, "deploy on Fridays is forbidden"));
            } else {
                entries.push(entry(
                    &format!("filler-{seq}"),
                    seq,
                    &format!("filler fact number {seq} about topic {seq}"),
                ));
            }
        }
        assert!(entries.len() >= ANN_MIN_CANDIDATES);
        retriever
            .rank(&mut entries, "deploy on Fridays is forbidden")
            .expect("ANN local rank");
        assert_eq!(entries[0].id, "target");
    }

    #[test]
    fn an_absent_embedding_section_stays_lexical() {
        let (retriever, note) = from_config(&Config::defaults());
        assert_eq!(retriever.label(), "lexical");
        assert!(note.is_none());
    }

    #[test]
    fn local_endpoint_embeds_offline_and_ranks_typos_by_cosine() {
        let mut cfg = Config::defaults();
        cfg.memory.embedding.endpoint = "local".to_string();
        cfg.memory.embedding.model = "local-hash-v1".to_string();
        cfg.memory.embedding.api_key_env = format!(
            "H_AGENT_TEST_MISSING_KEY_LOCAL_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        );
        let (retriever, note) = from_config(&cfg);
        assert_eq!(retriever.label(), "hybrid-rrf-local");
        assert!(note.is_none(), "{note:?}");

        let embedding = EmbeddingRetriever::new(&cfg, None).expect("local retriever");
        let mut entries = vec![
            entry("unrelated", 1, "the build uses MSVC"),
            entry("related", 2, "deploy on Fridays is forbidden"),
        ];
        embedding
            .rank(&mut entries, "deploymnt friday")
            .expect("local embedding rank");
        assert_eq!(entries[0].id, "related");
    }

    #[test]
    fn local_embedding_caches_vectors_on_disk_without_storing_text() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "h-agent-local-embedding-{}-{stamp}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let mut cfg = Config::defaults();
        cfg.memory.embedding.endpoint = "LOCAL".to_string();
        cfg.memory.embedding.model = "local-hash-v1".to_string();
        cfg.memory.embedding.api_key_env.clear();
        let (retriever, note) = from_config_with_dir(&cfg, Some(&dir));
        assert_eq!(retriever.label(), "hybrid-rrf-local");
        assert!(note.is_none(), "{note:?}");
        let mut entries = vec![
            entry("a", 1, "the build uses MSVC"),
            entry("b", 2, "deploy on Fridays is forbidden"),
        ];
        retriever
            .rank(&mut entries, "which compiler for the build?")
            .expect("local hybrid rank");
        let cache_path = dir.join("memory").join("embeddings.json");
        let cache_text = std::fs::read_to_string(&cache_path).expect("cache written");
        assert!(
            !cache_text.contains("deploy on Fridays"),
            "derived cache must not store memory text"
        );
        let (reloaded, _) = from_config_with_dir(&cfg, Some(&dir));
        let mut again = vec![entry("b", 2, "deploy on Fridays is forbidden")];
        reloaded.rank(&mut again, "friday").expect("reloaded rank");
        let _ = std::fs::remove_dir_all(&dir);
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
        let retriever = EmbeddingRetriever::new(&cfg, None).expect("retriever");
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

    #[test]
    fn embedding_cache_persists_and_reuses_vectors_across_queries_and_retrievers() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let seen = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
        let seen_requests = Arc::clone(&seen);
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 1024];
                let body_start = loop {
                    let read = stream.read(&mut chunk).expect("read");
                    assert!(read > 0, "client closed before sending a request");
                    buffer.extend_from_slice(&chunk[..read]);
                    if let Some(position) =
                        buffer.windows(4).position(|window| window == b"\r\n\r\n")
                    {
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
                    assert!(read > 0, "client closed before sending the body");
                    buffer.extend_from_slice(&chunk[..read]);
                }
                let request: Value =
                    serde_json::from_slice(&buffer[body_start..body_start + length])
                        .expect("request json");
                let inputs: Vec<String> = request["input"]
                    .as_array()
                    .expect("input array")
                    .iter()
                    .map(|value| value.as_str().expect("string input").to_string())
                    .collect();
                seen_requests.lock().expect("seen").push(inputs.clone());
                let data: Vec<Value> = inputs
                    .iter()
                    .enumerate()
                    .map(|(index, text)| {
                        let vector = if text.contains("alpha") || text.starts_with('q') {
                            vec![1.0, 0.0]
                        } else {
                            vec![0.0, 1.0]
                        };
                        serde_json::json!({"index": index, "embedding": vector})
                    })
                    .collect();
                let response_body =
                    serde_json::to_string(&serde_json::json!({"data": data})).expect("response");
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                );
                stream.write_all(response.as_bytes()).expect("write");
            }
        });

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "h-agent-embedding-cache-{}-{stamp}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");

        let mut cfg = Config::defaults();
        cfg.memory.embedding.endpoint = format!("http://{address}/v1/embeddings");
        cfg.memory.embedding.model = "test-embedding".to_string();
        cfg.memory.embedding.api_key_env.clear();
        let (retriever, note) = from_config_with_dir(&cfg, Some(&dir));
        assert_eq!(retriever.label(), "hybrid-rrf");
        assert!(note.is_none(), "{note:?}");

        let mut first = vec![entry("a", 1, "alpha fact"), entry("b", 2, "beta fact")];
        retriever.rank(&mut first, "q1").expect("first recall");
        let mut second = vec![
            entry("a", 1, "alpha fact"),
            entry("b", 2, "beta fact"),
            entry("c", 3, "gamma fact"),
        ];
        retriever.rank(&mut second, "q2").expect("second recall");

        let cache_path = dir.join("memory").join("embeddings.json");
        assert!(cache_path.is_file(), "cache file written");
        let cache_text = std::fs::read_to_string(&cache_path).expect("cache text");
        assert!(
            !cache_text.contains("alpha fact"),
            "the derived cache must not store memory text"
        );

        let (reloaded, _) = from_config_with_dir(&cfg, Some(&dir));
        let mut third = vec![entry("a", 1, "alpha fact"), entry("b", 2, "beta fact")];
        reloaded.rank(&mut third, "q3").expect("third recall");
        server.join().expect("server");

        let requests = seen.lock().expect("seen");
        assert_eq!(requests.len(), 3);
        assert_eq!(
            requests[0].len(),
            3,
            "first recall embeds query + 2 entries"
        );
        assert_eq!(
            requests[1].len(),
            2,
            "second recall embeds only the new query + new entry"
        );
        assert_eq!(requests[2], vec!["q3".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_disk_vector_cache_is_ignored() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "h-agent-embedding-corrupt-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("embeddings.json");
        std::fs::write(
            &path,
            "not json\n{\"key\":\"zz\",\"vector\":[1.0]}\n{\"key\":\"0123456789abcdef\",\"vector\":[0.5,1.0]}\n",
        )
        .expect("write");
        let loaded = load_disk_cache(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.get("0123456789abcdef"), Some(&vec![0.5, 1.0]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
