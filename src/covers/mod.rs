use std::fs;
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use uuid::Uuid;

use crate::db::Database;
use crate::models::{CoverCandidateRecord, RemoteCoverSuggestion};

pub fn import_local_cover(
    database: &Database,
    course_id: i64,
    source_path: &Path,
) -> Result<CoverCandidateRecord> {
    let extension = source_path
        .extension()
        .and_then(|v| v.to_str())
        .map(|v| v.to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "jpg" | "jpeg" | "png" | "webp"))
        .unwrap_or_else(|| "jpg".to_string());

    fs::create_dir_all(&database.paths.covers_dir)?;
    let target = database
        .paths
        .covers_dir
        .join(format!("course-{course_id}-{}.{extension}", Uuid::new_v4()));
    fs::copy(source_path, &target)?;

    database.insert_cover_candidate(
        course_id,
        "manual-local",
        Some(target.to_string_lossy().as_ref()),
        None,
        Some("Portada importada localmente"),
        Some(1.0),
        "approved",
    )
}

pub fn search_openverse_covers(
    course_title: &str,
    category: Option<&str>,
    tags: &[String],
) -> Result<Vec<RemoteCoverSuggestion>> {
    let mut parts = vec![course_title.to_string()];
    if let Some(cat) = category {
        parts.push(cat.to_string());
    }
    for tag in tags.iter().take(2) {
        parts.push(tag.clone());
    }
    let query = parts.join(" ");

    let client = reqwest::blocking::Client::builder()
        .user_agent("OrganiCursos/0.2")
        .timeout(Duration::from_secs(10))
        .build()?;

    let resp = client
        .get("https://api.openverse.org/v1/images/")
        .query(&[
            ("q", query.as_str()),
            ("page_size", "10"),
            ("license_type", "commercial"),
            ("mature", "false"),
        ])
        .send()?;

    if !resp.status().is_success() {
        anyhow::bail!("Openverse no respondio correctamente ({})", resp.status());
    }

    let payload: serde_json::Value = resp.json()?;
    let results = payload
        .get("results")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::new();
    for (index, item) in results.into_iter().enumerate() {
        let Some(id) = item.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(preview) = item.get("thumbnail").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(url) = item.get("url").and_then(|v| v.as_str()) else {
            continue;
        };
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty())
            .unwrap_or(course_title)
            .to_string();
        let creator = item.get("creator").and_then(|v| v.as_str());
        let license = item.get("license").and_then(|v| v.as_str());
        let attribution = match (creator, license) {
            (Some(c), Some(l)) => Some(format!("{c} - {l}")),
            (Some(c), None) => Some(c.to_string()),
            (None, Some(l)) => Some(l.to_string()),
            (None, None) => None,
        };
        out.push(RemoteCoverSuggestion {
            id: format!("openverse-{id}"),
            provider: "openverse".to_string(),
            title,
            preview_url: preview.to_string(),
            remote_url: url.to_string(),
            attribution,
            score: (1.0 - index as f64 * 0.04).max(0.5),
        });
        if out.len() >= 8 {
            break;
        }
    }

    Ok(out)
}

pub fn cache_remote_cover(
    database: &Database,
    course_id: i64,
    suggestion: &RemoteCoverSuggestion,
) -> Result<CoverCandidateRecord> {
    let client = reqwest::blocking::Client::builder()
        .user_agent("OrganiCursos/0.2")
        .timeout(Duration::from_secs(15))
        .build()?;
    let response = client.get(&suggestion.remote_url).send()?;
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("image/jpeg")
        .to_string();
    let bytes = response.bytes()?;

    let ext = if content_type.contains("png") {
        "png"
    } else if content_type.contains("webp") {
        "webp"
    } else {
        "jpg"
    };
    fs::create_dir_all(&database.paths.covers_dir)?;
    let target = database.paths.covers_dir.join(format!(
        "remote-{course_id}-{}.{ext}",
        Uuid::new_v4()
    ));
    fs::write(&target, &bytes)?;

    database.insert_cover_candidate(
        course_id,
        &suggestion.provider,
        Some(target.to_string_lossy().as_ref()),
        Some(&suggestion.remote_url),
        suggestion.attribution.as_deref(),
        Some(suggestion.score),
        "approved",
    )
}
