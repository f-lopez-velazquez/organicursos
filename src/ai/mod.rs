pub mod embeddings;
pub mod insights;

use anyhow::Result;

use crate::ai::embeddings::{encode_text, vector_to_bytes, MODEL_NAME};
use crate::ai::insights::{build_course_insight, build_similarity_candidates};
use crate::db::Database;

#[derive(Debug, Clone, Default)]
pub struct LocalAiSyncSummary {
    pub embeddings_updated: usize,
    pub courses_analyzed: usize,
    pub similarities_updated: usize,
}

/// Runs 100% Pure-Rust offline semantic indexing + course classification + similarity detection.
/// Fast, low-memory, works on any OS and any machine with zero external models or JS workers.
pub fn run_local_intelligence_sync(database: &Database, force: bool) -> Result<LocalAiSyncSummary> {
    let settings = database.get_settings()?;
    if !force && (!settings.ai_processing_enabled || settings.low_resource_mode) {
        return Ok(LocalAiSyncSummary::default());
    }

    database.create_embedding_placeholders_for_search_documents()?;

    let mut embeddings_updated = 0usize;
    loop {
        let pending = database.list_pending_embeddings(128)?;
        if pending.is_empty() {
            break;
        }
        let batch: Vec<(i64, Option<i64>, String, String, String, Vec<u8>)> = pending
            .into_iter()
            .map(|doc| {
                let vector = encode_text(&doc.text);
                let excerpt: String = doc.text.chars().take(280).collect();
                (
                    doc.embedding_id,
                    doc.course_id,
                    doc.entity_type,
                    MODEL_NAME.to_string(),
                    excerpt,
                    vector_to_bytes(&vector),
                )
            })
            .collect();
        embeddings_updated += batch.len();
        database.store_embedding_blobs(&batch)?;
    }

    let pending_courses = database.list_pending_course_ai_documents(64)?;
    let insights: Vec<_> = pending_courses.iter().map(build_course_insight).collect();
    let courses_analyzed = insights.len();
    if !insights.is_empty() {
        database.upsert_course_insights(insights)?;
    }

    let all_courses = database.list_course_ai_documents()?;
    let similarities_updated = if all_courses.len() > 1 {
        let candidates = build_similarity_candidates(&all_courses, 4);
        let count = candidates.len();
        database.replace_similarity_candidates(candidates)?;
        count
    } else {
        0
    };

    Ok(LocalAiSyncSummary {
        embeddings_updated,
        courses_analyzed,
        similarities_updated,
    })
}
