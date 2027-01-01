//! Deterministic multi-table LSH index for the memory vector ranking.
//!
//! The default recall window is small (64 newest entries), where an exact
//! cosine scan is already cheap. Operators who raise `memory.embedding.maxEntries`
//! get a bounded approximate path instead: each vector is signed-random-projected
//! into eight 8-bit tables, and a query only exact-scores vectors sharing a
//! bucket with it. Unvisited entries keep their original order after the
//! scored candidates, so the full permutation contract of the retriever stays
//! intact. All hyperplanes come from a fixed SplitMix64 seed: the same vectors
//! always produce the same buckets and candidates across machines and releases.

use std::collections::HashMap;

/// Candidate count below which the retriever keeps the exact cosine scan.
pub const ANN_MIN_CANDIDATES: usize = 96;

const LSH_TABLES: usize = 8;
const LSH_BITS: usize = 8;
const HYPERPLANE_TERMS: usize = 8;
const LSH_SEED: u64 = 0x4841_4745_4e54_414e;

/// A built index over the current head of the recall window. The index is a
/// derived, read-only acceleration structure; it is rebuilt from the vectors
/// already loaded for the request and never persisted.
pub struct AnnIndex {
    dim: usize,
    len: usize,
    tables: Vec<Table>,
}

struct Table {
    projections: Vec<Vec<(usize, f32)>>,
    buckets: HashMap<u16, Vec<usize>>,
}

impl AnnIndex {
    /// Build over entry vectors (the query is not part of the index). Mixed or
    /// empty dimensions yield an empty index whose `candidates` returns every
    /// index, which lets the caller surface the dimension error on exact cosine.
    pub fn build(vectors: &[Vec<f32>]) -> Self {
        let dim = vectors.first().map(Vec::len).unwrap_or(0);
        let len = vectors.len();
        if dim == 0 || len == 0 || vectors.iter().any(|vector| vector.len() != dim) {
            return Self {
                dim: 0,
                len,
                tables: Vec::new(),
            };
        }
        let mut rng = SplitMix64::new(LSH_SEED);
        let mut tables = Vec::with_capacity(LSH_TABLES);
        for _ in 0..LSH_TABLES {
            let mut projections = Vec::with_capacity(LSH_BITS);
            for _ in 0..LSH_BITS {
                let mut coords: Vec<(usize, f32)> = Vec::with_capacity(HYPERPLANE_TERMS);
                while coords.len() < HYPERPLANE_TERMS.min(dim) {
                    let index = (rng.next() % dim as u64) as usize;
                    if coords.iter().any(|(known, _)| *known == index) {
                        continue;
                    }
                    let sign = if rng.next() & 1 == 0 { 1.0 } else { -1.0 };
                    coords.push((index, sign));
                }
                projections.push(coords);
            }
            tables.push(Table {
                projections,
                buckets: HashMap::new(),
            });
        }
        for (index, vector) in vectors.iter().enumerate() {
            if vector.iter().all(|value| *value == 0.0) {
                continue;
            }
            for table in &mut tables {
                let signature = signature(&table.projections, vector);
                table.buckets.entry(signature).or_default().push(index);
            }
        }
        Self { dim, len, tables }
    }

    /// Indices sharing at least one bucket with `query`, sorted ascending.
    /// Returns every index when the query matches no bucket or is all zeros,
    /// so a miss degrades to the exact path instead of returning nothing.
    pub fn candidates(&self, query: &[f32]) -> Vec<usize> {
        if self.dim == 0
            || self.len == 0
            || self.tables.is_empty()
            || query.len() != self.dim
            || query.iter().all(|value| *value == 0.0)
        {
            return (0..self.len).collect();
        }
        let mut seen = vec![false; self.len];
        let mut candidates = Vec::new();
        for table in &self.tables {
            let signature = signature(&table.projections, query);
            if let Some(bucket) = table.buckets.get(&signature) {
                for &index in bucket {
                    if !seen[index] {
                        seen[index] = true;
                        candidates.push(index);
                    }
                }
            }
        }
        if candidates.is_empty() {
            return (0..self.len).collect();
        }
        candidates.sort_unstable();
        candidates
    }
}

fn signature(projections: &[Vec<(usize, f32)>], vector: &[f32]) -> u16 {
    let mut signature = 0u16;
    for (bit, coords) in projections.iter().enumerate() {
        let sum: f32 = coords
            .iter()
            .map(|(index, weight)| weight * vector[*index])
            .sum();
        if sum >= 0.0 {
            signature |= 1 << bit;
        }
    }
    signature
}

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cluster_vectors(count: usize, clusters: usize, dim: usize) -> Vec<Vec<f32>> {
        let mut vectors = Vec::with_capacity(count);
        for index in 0..count {
            let cluster = index % clusters;
            let mut vector = vec![0.0f32; dim];
            vector[cluster] = 1.0;
            // Deterministic low-amplitude noise keeps clusters distinct.
            let mut noise = SplitMix64::new((index as u64 + 1) * 17);
            for (position, value) in vector.iter_mut().enumerate() {
                if position != cluster {
                    *value = ((noise.next() % 1000) as f32 / 1000.0 - 0.5) * 0.02;
                }
            }
            vectors.push(vector);
        }
        vectors
    }

    #[test]
    fn exact_match_is_always_a_candidate_and_the_index_is_deterministic() {
        let vectors = cluster_vectors(192, 8, 32);
        let first = AnnIndex::build(&vectors);
        let second = AnnIndex::build(&vectors);
        let query = vectors[77].clone();
        let candidates = first.candidates(&query);
        assert!(candidates.contains(&77));
        assert_eq!(candidates, second.candidates(&query));
        assert!(candidates.len() < vectors.len(), "LSH should prune buckets");
        assert!(candidates.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn zero_query_mismatched_dimension_and_empty_index_fall_back_to_all() {
        let vectors = cluster_vectors(12, 2, 8);
        let index = AnnIndex::build(&vectors);
        assert_eq!(index.candidates(&[0.0; 8]), (0..12).collect::<Vec<_>>());
        assert_eq!(index.candidates(&[1.0, 0.0]), (0..12).collect::<Vec<_>>());
        let empty = AnnIndex::build(&[]);
        assert!(empty.candidates(&[1.0]).is_empty());
        let mixed = vec![vec![1.0, 0.0], vec![1.0]];
        assert_eq!(AnnIndex::build(&mixed).candidates(&[1.0, 0.0]), vec![0, 1]);
    }
}
