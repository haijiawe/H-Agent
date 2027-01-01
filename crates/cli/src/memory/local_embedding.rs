//! Offline feature-hashing embeddings for `memory.embedding.endpoint = "local"`.
//!
//! This is deliberately not a neural model: it maps lowercased word tokens and
//! character bigrams/trigrams into a fixed-size signed vector. Exact spelling
//! matches score highest, while typos and inflections still overlap through
//! the n-gram features, giving an offline fuzzy-vector signal beside the exact
//! lexical scorer. No network, model files or randomness are involved; the
//! same text always produces the same vector on every machine.

/// Default vector width for the local hashing backend.
pub const LOCAL_DIMENSION: usize = 256;

const TOKEN_WEIGHT: f32 = 1.0;
const SHORT_TOKEN_WEIGHT: f32 = 0.5;
const GRAM_WEIGHT: f32 = 0.5;

/// Embed `text` into a deterministic L2-normalized vector of length `dimension`.
pub fn embed(text: &str, dimension: usize) -> Vec<f32> {
    let mut vector = vec![0.0f32; dimension];
    if dimension == 0 {
        return vector;
    }
    let normalized: String = text.chars().flat_map(char::to_lowercase).collect();
    let chars: Vec<char> = normalized.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        while index < chars.len() && !chars[index].is_alphanumeric() {
            index += 1;
        }
        let start = index;
        while index < chars.len() && chars[index].is_alphanumeric() {
            index += 1;
        }
        if start < index {
            add_token(&chars[start..index], &mut vector);
        }
    }
    let squared: f64 = vector.iter().map(|value| f64::from(*value).powi(2)).sum();
    if squared > 0.0 {
        let norm = squared.sqrt() as f32;
        for value in &mut vector {
            *value /= norm;
        }
    }
    vector
}

fn add_token(token: &[char], vector: &mut [f32]) {
    let text: String = token.iter().collect();
    let weight = if token.len() == 1 && token[0].is_ascii() {
        SHORT_TOKEN_WEIGHT
    } else {
        TOKEN_WEIGHT
    };
    add_feature(&format!("t:{text}"), weight, vector);
    for size in [2usize, 3] {
        if token.len() >= size {
            for window in token.windows(size) {
                let gram: String = window.iter().collect();
                add_feature(&format!("g{size}:{gram}"), GRAM_WEIGHT, vector);
            }
        }
    }
}

fn add_feature(feature: &str, weight: f32, vector: &mut [f32]) {
    let hash = fnv1a(feature.as_bytes());
    let bucket = (hash % vector.len() as u64) as usize;
    let sign = if hash & (1 << 63) == 0 { 1.0 } else { -1.0 };
    vector[bucket] += sign * weight;
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dot(left: &[f32], right: &[f32]) -> f32 {
        left.iter().zip(right).map(|(a, b)| a * b).sum()
    }

    #[test]
    fn typo_query_is_closer_to_the_related_fact_than_an_unrelated_one() {
        let related = embed("deploy on Fridays is forbidden", LOCAL_DIMENSION);
        let typo_query = embed("deploymnt friday", LOCAL_DIMENSION);
        let unrelated = embed("the build uses MSVC", LOCAL_DIMENSION);
        assert_eq!(related.len(), LOCAL_DIMENSION);
        assert!(
            dot(&related, &typo_query) > dot(&unrelated, &typo_query),
            "related={} unrelated={}",
            dot(&related, &typo_query),
            dot(&unrelated, &typo_query)
        );
        assert!(dot(&related, &related) > 0.99);
    }

    #[test]
    fn cjk_text_is_deterministic_and_normalized() {
        let first = embed("部署窗口是每周五下午", LOCAL_DIMENSION);
        let second = embed("部署窗口是每周五下午", LOCAL_DIMENSION);
        assert_eq!(first, second);
        let norm: f32 = first.iter().map(|value| value * value).sum();
        assert!((norm - 1.0).abs() < 0.001, "norm squared={norm}");
        let unrelated = embed("编译器使用 MSVC 构建", LOCAL_DIMENSION);
        let query = embed("周五部署窗口", LOCAL_DIMENSION);
        assert!(dot(&first, &query) > dot(&unrelated, &query));
    }

    #[test]
    fn empty_punctuation_and_zero_dimension_are_safe() {
        assert!(embed("", LOCAL_DIMENSION).iter().all(|value| *value == 0.0));
        assert!(embed(" ... --- ", LOCAL_DIMENSION)
            .iter()
            .all(|value| *value == 0.0));
        assert!(embed("anything", 0).is_empty());
    }
}
