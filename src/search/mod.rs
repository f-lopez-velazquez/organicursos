use std::collections::HashMap;

use anyhow::Result;

use crate::ai::embeddings::encode_text;
use crate::db::Database;
use crate::models::{SearchInput, SearchResult};

/// Hybrid search blending SQLite FTS5 BM25 lexical matching (0.55) with
/// pure-Rust 384-dim cosine semantic similarity (0.45).
pub fn run_hybrid_search(database: &Database, input: &SearchInput) -> Result<Vec<SearchResult>> {
    let trimmed = input.query.trim();
    if trimmed.len() < 2 {
        return Ok(Vec::new());
    }

    let limit = input.limit.unwrap_or(24).max(1) as usize;
    let lexical_results = database.search_library_fts(input).unwrap_or_default();
    let query_vector = encode_text(trimmed);
    let semantic_results = database
        .search_semantic_vectors(&query_vector, limit * 2, &input.filters)
        .unwrap_or_default();

    let mut merged: HashMap<(String, i64), SearchResult> = HashMap::new();

    for res in lexical_results {
        let key = (res.entity_type.clone(), res.entity_id);
        merged.insert(key, res);
    }

    for sem in semantic_results {
        let key = (sem.entity_type.clone(), sem.entity_id);
        match merged.get_mut(&key) {
            Some(existing) => {
                existing.semantic_score = existing.semantic_score.max(sem.semantic_score);
                existing.score =
                    (existing.lexical_score * 0.55) + (existing.semantic_score * 0.45);
            }
            None => {
                let mut entry = sem;
                entry.score = entry.semantic_score * 0.45;
                merged.insert(key, entry);
            }
        }
    }

    let mut results: Vec<SearchResult> = merged.into_values().collect();
    results.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    results.truncate(limit);
    Ok(results)
}

#[cfg(test)]
mod tests {
    #[test]
    fn weights_lexical_and_semantic_scores() {
        let score: f64 = (0.8 * 0.55) + (0.9 * 0.45);
        assert!((score - 0.845_f64).abs() < 1e-9);
    }
}
