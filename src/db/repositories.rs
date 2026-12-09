use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{anyhow, Result};
use chrono::{Duration, Utc};
use rusqlite::{
    params, params_from_iter, types::Value as SqlValue, Connection, OptionalExtension, Row,
};
use serde_json::Value;
use uuid::Uuid;

use crate::ai::embeddings::{bytes_to_vector, cosine_similarity, MODEL_NAME};
use crate::config::{APP_VERSION, PRODUCT_IDENTIFIER, PRODUCT_NAME};
use crate::indexing::pathing::{join_posix_relative, sanitize_display_name};
use crate::license::{
    parse_timestamp, public_key_configured, token_last4, verify_license_token, LicenseClaims,
};
use crate::media::tools::MediaToolchain;
use crate::models::{
    AppSettingsPayload, BookmarkMutationInput, BookmarkRecord, CourseCard, CourseDetail,
    CourseInsightWriteInput, CourseSection, CourseSimilarityRecord, CoverCandidateRecord,
    DashboardSnapshot, DashboardStats, JobRecord, LastSessionRecord, LessonAssetRecord,
    LessonPlayerPayload, LessonSummary, LibraryRecord, LibraryStartupAuditRecord,
    LicenseStatePayload, MediaInfo, NoteMutationInput, NoteRecord, OperationalProfilePayload,
    PendingCourseAiDocument, SaveProgressInput, SearchInput, SearchResult,
    SimilarityCandidateInput, TagSuggestion,
};
use crate::storage::availability;
use crate::storage::volumes::volume_label_for_path;
use crate::sync::{
    has_library_vault, is_timestamp_newer, read_library_vault, CoursePortableVault,
    LibraryPortableVault, VaultBookmark, VaultCourseState, VaultLastSession, VaultLessonState,
    VaultNote, VAULT_SCHEMA_VERSION,
};

use super::Database;

#[derive(Debug, Clone)]
pub struct PendingEmbeddingRow {
    pub embedding_id: i64,
    pub entity_type: String,
    pub entity_id: i64,
    pub course_id: Option<i64>,
    pub text: String,
}

impl Database {
    pub fn add_library(&self, root_path: &str) -> Result<i64> {
        ensure_directory_available(root_path)?;
        let path = Path::new(root_path);
        let canonical = normalize_canonical_path(root_path);
        let name = path
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "Biblioteca".to_string());
        let volume_label = volume_label_for_path(path);

        // Adopt existing portable UUID from the drive if a vault already lives there!
        let existing_vault_uuid = read_library_vault(path)
            .ok()
            .flatten()
            .map(|v| v.library_uuid);
        let library_uuid = existing_vault_uuid.unwrap_or_else(|| Uuid::new_v4().to_string());

        let connection = self.connection.lock();

        // If this exact library_uuid already exists (e.g. drive moved from D:\ to E:\), relink it!
        let existing_by_uuid: Option<i64> = connection
            .query_row(
                "SELECT id FROM libraries WHERE library_uuid = ?1",
                params![library_uuid],
                |row| row.get(0),
            )
            .optional()?;

        if let Some(lib_id) = existing_by_uuid {
            drop(connection);
            self.relink_library_root(lib_id, root_path, volume_label.as_deref())?;
            return Ok(lib_id);
        }

        connection.execute(
            "INSERT INTO libraries(library_uuid, name, root_path, canonical_root_path, volume_label)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(root_path) DO UPDATE SET
               volume_label = COALESCE(excluded.volume_label, libraries.volume_label),
               updated_at = CURRENT_TIMESTAMP",
            params![library_uuid, name, root_path, canonical, volume_label],
        )?;
        let id: i64 = connection.query_row(
            "SELECT id FROM libraries WHERE root_path = ?1",
            params![root_path],
            |row| row.get(0),
        )?;
        Ok(id)
    }

    pub fn get_scan_rules(&self, library_id: i64) -> Result<crate::models::ScanRules> {
        let connection = self.connection.lock();
        let raw: Option<String> = connection
            .query_row(
                "SELECT scan_rules_json FROM libraries WHERE id = ?1",
                params![library_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw
            .and_then(|r| serde_json::from_str(&r).ok())
            .unwrap_or_default())
    }

    pub fn save_scan_rules(&self, library_id: i64, rules: &crate::models::ScanRules) -> Result<()> {
        let connection = self.connection.lock();
        connection.execute(
            "UPDATE libraries SET scan_rules_json = ?2 WHERE id = ?1",
            params![library_id, serde_json::to_string(rules)?],
        )?;
        Ok(())
    }

    pub fn update_library_uuid(&self, library_id: i64, library_uuid: &str) -> Result<()> {
        let connection = self.connection.lock();
        connection.execute(
            "UPDATE libraries SET library_uuid = ?2, updated_at = CURRENT_TIMESTAMP WHERE id = ?1",
            params![library_id, library_uuid],
        )?;
        Ok(())
    }

    pub fn mark_library_synced(&self, library_id: i64) -> Result<()> {
        let connection = self.connection.lock();
        connection.execute(
            "UPDATE libraries SET last_synced_at = CURRENT_TIMESTAMP WHERE id = ?1",
            params![library_id],
        )?;
        Ok(())
    }

    /// Atomically remaps a library and EVERY course, lesson, and asset inside it when an external
    /// drive or USB stick is mounted under a new drive letter or mount path (cross-OS safe!).
    pub fn relink_library_root(
        &self,
        library_id: i64,
        new_root_path: &str,
        new_volume_label: Option<&str>,
    ) -> Result<()> {
        ensure_directory_available(new_root_path)?;
        let new_root = Path::new(new_root_path);
        let new_canonical = normalize_canonical_path(new_root_path);

        let connection = self.connection.lock();
        let tx = connection.unchecked_transaction()?;

        let old_root_str: String = tx.query_row(
            "SELECT root_path FROM libraries WHERE id = ?1",
            params![library_id],
            |row| row.get(0),
        )?;
        let old_canonical = normalize_canonical_path(&old_root_str);

        tx.execute(
            "UPDATE libraries
             SET root_path = ?2,
                 canonical_root_path = ?3,
                 volume_label = COALESCE(?4, volume_label),
                 updated_at = CURRENT_TIMESTAMP
             WHERE id = ?1",
            params![library_id, new_root_path, new_canonical, new_volume_label],
        )?;

        // Remap courses belonging to this library
        let course_rows: Vec<(i64, String, String, Option<String>)> = {
            let mut stmt = tx.prepare(
                "SELECT id, relative_to_library, root_path, cover_path FROM courses WHERE library_id = ?1",
            )?;
            let rows = stmt.query_map(params![library_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };

        for (course_id, rel_to_lib, old_course_root, old_cover_path) in course_rows {
            let old_course_canonical = normalize_canonical_path(&old_course_root);
            let effective_rel = if !rel_to_lib.is_empty() {
                rel_to_lib
            } else {
                derive_relative_after_prefix(&old_course_root, &old_canonical)
            };
            let new_course_root = join_posix_relative(new_root, &effective_rel);
            let new_course_root_str = new_course_root.to_string_lossy().to_string();
            let new_course_canonical = normalize_canonical_path(&new_course_root_str);

            let new_cover_path = old_cover_path.map(|old_cov| {
                let cov_rel = derive_relative_after_prefix(&old_cov, &old_course_canonical);
                if !cov_rel.is_empty() {
                    join_posix_relative(&new_course_root, &cov_rel)
                        .to_string_lossy()
                        .to_string()
                } else {
                    old_cov
                }
            });

            tx.execute(
                "UPDATE courses
                 SET root_path = ?2,
                     canonical_root_path = ?3,
                     relative_to_library = ?4,
                     cover_path = ?5,
                     updated_at = CURRENT_TIMESTAMP
                 WHERE id = ?1",
                params![
                    course_id,
                    new_course_root_str,
                    new_course_canonical,
                    effective_rel,
                    new_cover_path
                ],
            )?;

            // Remap lessons for this course (subtitles live in `lesson_assets` and are remapped below)
            let lesson_rows: Vec<(i64, String)> = {
                let mut stmt =
                    tx.prepare("SELECT id, relative_path FROM lessons WHERE course_id = ?1")?;
                let rows = stmt.query_map(params![course_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
                rows.collect::<std::result::Result<Vec<_>, _>>()?
            };
            for (lesson_id, rel_path) in lesson_rows {
                let new_abs = join_posix_relative(&new_course_root, &rel_path)
                    .to_string_lossy()
                    .to_string();
                let _ = tx.execute(
                    "UPDATE lessons
                     SET absolute_path = ?2,
                         updated_at = CURRENT_TIMESTAMP
                     WHERE id = ?1",
                    params![lesson_id, new_abs],
                );
            }

            // Remap assets for this course
            let asset_rows: Vec<(i64, String)> = {
                let mut stmt = tx.prepare(
                    "SELECT id, relative_path FROM lesson_assets WHERE course_id = ?1",
                )?;
                let rows =
                    stmt.query_map(params![course_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
                rows.collect::<std::result::Result<Vec<_>, _>>()?
            };
            for (asset_id, rel_path) in asset_rows {
                let new_abs = join_posix_relative(&new_course_root, &rel_path)
                    .to_string_lossy()
                    .to_string();
                let _ = tx.execute(
                    "UPDATE lesson_assets SET absolute_path = ?2, updated_at = CURRENT_TIMESTAMP WHERE id = ?1",
                    params![asset_id, new_abs],
                );
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Records the drive label a library currently lives on (`None` for internal disks).
    pub fn set_library_volume_label(&self, library_id: i64, label: Option<&str>) -> Result<()> {
        let connection = self.connection.lock();
        connection.execute(
            "UPDATE libraries SET volume_label = ?2 WHERE id = ?1",
            params![library_id, label],
        )?;
        Ok(())
    }

    pub fn remove_library(&self, library_id: i64) -> Result<()> {
        let connection = self.connection.lock();
        connection.execute("DELETE FROM libraries WHERE id = ?1", params![library_id])?;
        Ok(())
    }

    pub fn list_libraries(&self) -> Result<Vec<LibraryRecord>> {
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT id, COALESCE(library_uuid, ''), name, root_path, volume_label,
                    COALESCE(portable_sync_enabled, 1), is_offline_only, last_synced_at,
                    created_at, updated_at
             FROM libraries
             ORDER BY updated_at DESC, name ASC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(LibraryRecord {
                id: row.get(0)?,
                library_uuid: row.get(1)?,
                name: row.get(2)?,
                root_path: row.get(3)?,
                volume_label: row.get(4)?,
                portable_sync_enabled: row.get::<_, i64>(5)? == 1,
                is_offline_only: row.get::<_, i64>(6)? == 1,
                is_available: false,
                has_portable_vault: false,
                availability_message: None,
                last_synced_at: row.get(7)?,
                created_at: row.get(8)?,
                updated_at: row.get(9)?,
            })
        })?;
        let mut libraries = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        for library in &mut libraries {
            let (is_available, availability_message) =
                describe_directory_availability(&library.root_path);
            library.is_available = is_available;
            library.has_portable_vault =
                is_available && has_library_vault(Path::new(&library.root_path));
            library.availability_message = availability_message;
        }
        Ok(libraries)
    }

    pub fn get_library_root_path(&self, library_id: i64) -> Result<String> {
        let connection = self.connection.lock();
        let root_path = connection.query_row(
            "SELECT root_path FROM libraries WHERE id = ?1",
            params![library_id],
            |row| row.get(0),
        )?;
        Ok(root_path)
    }

    pub fn get_library_root_path_opt(&self, library_id: i64) -> Result<Option<String>> {
        let connection = self.connection.lock();
        Ok(connection
            .query_row(
                "SELECT root_path FROM libraries WHERE id = ?1",
                params![library_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn get_library_id_for_lesson(&self, lesson_id: i64) -> Result<Option<i64>> {
        let connection = self.connection.lock();
        Ok(connection
            .query_row(
                "SELECT c.library_id
                 FROM lessons l
                 INNER JOIN courses c ON c.id = l.course_id
                 WHERE l.id = ?1",
                params![lesson_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// A few lesson paths relative to the library root, used to recognise a library whose drive
    /// came back under a different mount point.
    pub fn sample_library_lesson_paths(&self, library_id: i64, limit: i64) -> Result<Vec<String>> {
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT COALESCE(c.relative_to_library, ''), l.relative_path
             FROM lessons l
             INNER JOIN courses c ON c.id = l.course_id
             WHERE c.library_id = ?1
             ORDER BY l.id ASC
             LIMIT ?2",
        )?;
        let rows = statement.query_map(params![library_id, limit], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (course_rel, lesson_rel) = row?;
            let course_rel = course_rel.trim_matches('/');
            out.push(if course_rel.is_empty() {
                lesson_rel
            } else {
                format!("{course_rel}/{lesson_rel}")
            });
        }
        Ok(out)
    }

    /// (library_id, course_id) of a lesson.
    pub fn lesson_location(&self, lesson_id: i64) -> Result<Option<(i64, i64)>> {
        let connection = self.connection.lock();
        Ok(connection
            .query_row(
                "SELECT c.library_id, c.id
                 FROM lessons l
                 INNER JOIN courses c ON c.id = l.course_id
                 WHERE l.id = ?1",
                params![lesson_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    pub fn get_library_id_for_course(&self, course_id: i64) -> Result<Option<i64>> {
        let connection = self.connection.lock();
        Ok(connection
            .query_row(
                "SELECT library_id FROM courses WHERE id = ?1",
                params![course_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn list_course_roots_for_library(&self, library_id: i64) -> Result<Vec<(i64, String, String)>> {
        let connection = self.connection.lock();
        let mut stmt = connection.prepare(
            "SELECT id, COALESCE(relative_to_library, ''), root_path
             FROM courses WHERE library_id = ?1",
        )?;
        let rows = stmt.query_map(params![library_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn find_course_by_root(
        &self,
        library_id: i64,
        root_path: &str,
    ) -> Result<Option<(i64, String)>> {
        let connection = self.connection.lock();
        Ok(connection
            .query_row(
                "SELECT id, COALESCE(relative_to_library, '')
                 FROM courses WHERE library_id = ?1 AND root_path = ?2",
                params![library_id, root_path],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub fn get_all_library_root_paths(&self) -> Result<Vec<(i64, String)>> {
        let connection = self.connection.lock();
        let mut statement = connection
            .prepare("SELECT id, root_path FROM libraries ORDER BY updated_at DESC, id DESC")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn list_courses(&self) -> Result<Vec<CourseCard>> {
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT c.id, c.library_id, COALESCE(c.course_uuid, ''), COALESCE(c.relative_to_library, ''),
                    c.root_path, c.title, c.subtitle,
                    COALESCE(
                      c.cover_path,
                      (
                        SELECT la.thumbnail_path
                        FROM lessons l
                        INNER JOIN lesson_assets la
                          ON la.lesson_id = l.id
                         AND la.asset_kind = 'video'
                         AND la.thumbnail_path IS NOT NULL
                        WHERE l.course_id = c.id
                        ORDER BY l.position ASC, la.id ASC
                        LIMIT 1
                      )
                    ) AS cover_path,
                    COALESCE(c.category, cam.inferred_category) AS category,
                    COALESCE(c.difficulty, cam.inferred_difficulty) AS difficulty,
                    cam.inferred_title, cam.inferred_category, cam.inferred_difficulty,
                    cam.suggested_description, cam.inference_confidence,
                    c.lesson_count, c.total_duration_seconds,
                    COALESCE(lp.progress_percent, 0) AS progress_percent,
                    c.last_lesson_id, c.last_viewed_at, c.is_favorite, COALESCE(c.kind, 'course'),
                    COALESCE(c.cover_source = 'user', 0)
             FROM courses c
             LEFT JOIN course_ai_metadata cam ON cam.course_id = c.id
             LEFT JOIN (
               SELECT course_id, AVG(COALESCE(lp.percent_complete, 0)) AS progress_percent
               FROM lessons l
               LEFT JOIN lesson_progress lp ON lp.lesson_id = l.id
               GROUP BY course_id
             ) lp ON lp.course_id = c.id
             ORDER BY COALESCE(c.last_viewed_at, c.updated_at) DESC, c.title ASC",
        )?;

        let rows = statement.query_map([], map_course_card)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get_course_detail(&self, course_id: i64) -> Result<CourseDetail> {
        let card = {
            let connection = self.connection.lock();
            connection.query_row(
                "SELECT c.id, c.library_id, COALESCE(c.course_uuid, ''), COALESCE(c.relative_to_library, ''),
                        c.root_path, c.title, c.subtitle,
                        COALESCE(
                          c.cover_path,
                          (
                            SELECT la.thumbnail_path
                            FROM lessons l
                            INNER JOIN lesson_assets la
                              ON la.lesson_id = l.id
                             AND la.asset_kind = 'video'
                             AND la.thumbnail_path IS NOT NULL
                            WHERE l.course_id = c.id
                            ORDER BY l.position ASC, la.id ASC
                            LIMIT 1
                          )
                        ) AS cover_path,
                        COALESCE(c.category, cam.inferred_category) AS category,
                        COALESCE(c.difficulty, cam.inferred_difficulty) AS difficulty,
                        cam.inferred_title, cam.inferred_category, cam.inferred_difficulty,
                        cam.suggested_description, cam.inference_confidence,
                        c.lesson_count, c.total_duration_seconds,
                        COALESCE(lp.progress_percent, 0) AS progress_percent,
                        c.last_lesson_id, c.last_viewed_at, c.is_favorite, COALESCE(c.kind, 'course'),
                    COALESCE(c.cover_source = 'user', 0)
                 FROM courses c
                 LEFT JOIN course_ai_metadata cam ON cam.course_id = c.id
                 LEFT JOIN (
                   SELECT course_id, AVG(COALESCE(lp.percent_complete, 0)) AS progress_percent
                   FROM lessons l
                   LEFT JOIN lesson_progress lp ON lp.lesson_id = l.id
                   GROUP BY course_id
                 ) lp ON lp.course_id = c.id
                 WHERE c.id = ?1",
                params![course_id],
                map_course_card,
            )?
        };

        let (description, tags, ai_tags, similar_courses) = {
            let connection = self.connection.lock();
            let description: Option<String> = connection
                .query_row(
                    "SELECT description FROM courses WHERE id = ?1",
                    params![course_id],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();

            let tags = {
                let mut statement = connection.prepare(
                    "SELECT t.name
                     FROM course_tags ct
                     INNER JOIN tags t ON t.id = ct.tag_id
                     WHERE ct.course_id = ?1
                     ORDER BY t.name ASC",
                )?;
                let rows = statement
                    .query_map(params![course_id], |row| row.get::<_, String>(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                rows
            };

            let ai_tags = {
                let mut statement = connection.prepare(
                    "SELECT t.name, ct.confidence, ct.source
                     FROM course_tags ct
                     INNER JOIN tags t ON t.id = ct.tag_id
                     WHERE ct.course_id = ?1
                     ORDER BY COALESCE(ct.confidence, 0) DESC, t.name ASC",
                )?;
                let rows = statement
                    .query_map(params![course_id], map_tag_suggestion)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                rows
            };

            let similar_courses = {
                let mut statement = connection.prepare(
                    "SELECT ?1 AS current_course_id,
                            CASE WHEN sc.course_id = ?1 THEN sc.related_course_id ELSE sc.course_id END AS related_course_id,
                            sc.similarity, sc.relation_kind, sc.status, sc.evidence_json,
                            rc.id, rc.library_id, COALESCE(rc.course_uuid, ''), COALESCE(rc.relative_to_library, ''),
                            rc.root_path, rc.title, rc.subtitle, rc.cover_path,
                            COALESCE(rc.category, rcam.inferred_category) AS category,
                            COALESCE(rc.difficulty, rcam.inferred_difficulty) AS difficulty,
                            rcam.inferred_title, rcam.inferred_category, rcam.inferred_difficulty,
                            rcam.suggested_description, rcam.inference_confidence,
                            rc.lesson_count, rc.total_duration_seconds,
                            COALESCE(rp.progress_percent, 0) AS progress_percent,
                            rc.last_lesson_id, rc.last_viewed_at, rc.is_favorite, COALESCE(rc.kind, 'course'),
                            COALESCE(rc.cover_source = 'user', 0)
                     FROM course_similarity_candidates sc
                     INNER JOIN courses rc ON rc.id = CASE
                        WHEN sc.course_id = ?1 THEN sc.related_course_id
                        ELSE sc.course_id
                     END
                     LEFT JOIN course_ai_metadata rcam ON rcam.course_id = rc.id
                     LEFT JOIN (
                        SELECT course_id, AVG(COALESCE(lp.percent_complete, 0)) AS progress_percent
                        FROM lessons l
                        LEFT JOIN lesson_progress lp ON lp.lesson_id = l.id
                        GROUP BY course_id
                     ) rp ON rp.course_id = rc.id
                     WHERE sc.course_id = ?1 OR sc.related_course_id = ?1
                     ORDER BY sc.similarity DESC
                     LIMIT 6",
                )?;
                let rows = statement
                    .query_map(params![course_id], map_course_similarity)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                rows
            };

            (description, tags, ai_tags, similar_courses)
        };

        let sections = self.list_sections_for_course(course_id)?;
        let assets = self.list_assets_for_course(course_id)?;
        let notes = self.list_notes_for_course(course_id)?;

        Ok(CourseDetail {
            card,
            description,
            tags,
            ai_tags,
            similar_courses,
            sections,
            assets,
            notes,
        })
    }

    pub fn get_lesson_player_payload(&self, lesson_id: i64) -> Result<LessonPlayerPayload> {
        let lesson = self.get_lesson(lesson_id)?;
        let connection = self.connection.lock();

        let notes = {
            let mut statement = connection.prepare(
                "SELECT id, COALESCE(sync_uuid, ''), course_id, lesson_id, timestamp_seconds, body, created_at, updated_at
                 FROM notes
                 WHERE lesson_id = ?1
                 ORDER BY COALESCE(timestamp_seconds, 0), created_at",
            )?;
            let rows = statement
                .query_map(params![lesson_id], map_note)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };

        let bookmarks = {
            let mut statement = connection.prepare(
                "SELECT id, COALESCE(sync_uuid, ''), lesson_id, timestamp_seconds, label, created_at
                 FROM bookmarks
                 WHERE lesson_id = ?1
                 ORDER BY timestamp_seconds ASC",
            )?;
            let rows = statement
                .query_map(params![lesson_id], map_bookmark)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };

        let assets = {
            let mut statement = connection.prepare(
                "SELECT id, lesson_id, course_id, asset_kind, title, absolute_path, relative_path,
                        extension, file_size_bytes, extracted_text, thumbnail_path
                 FROM lesson_assets
                 WHERE lesson_id = ?1
                 ORDER BY CASE asset_kind
                    WHEN 'subtitle' THEN 0
                    WHEN 'pdf' THEN 1
                    WHEN 'docx' THEN 2
                    WHEN 'text' THEN 3
                    WHEN 'archive' THEN 4
                    ELSE 5
                 END, title ASC",
            )?;
            let rows = statement
                .query_map(params![lesson_id], map_lesson_asset)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };

        let (course_title, section_title): (String, Option<String>) = connection.query_row(
            "SELECT c.title, s.title
             FROM lessons l
             INNER JOIN courses c ON c.id = l.course_id
             LEFT JOIN course_sections s ON s.id = l.section_id
             WHERE l.id = ?1",
            params![lesson_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        let completion_threshold_percent: i64 = connection
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = 'completionThresholdPercent'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .and_then(|raw| serde_json::from_str::<i64>(&raw).ok())
            .unwrap_or(92);

        let next_lesson_id = connection
            .query_row(
                "SELECT id FROM lessons WHERE course_id = ?1 AND position > (
                    SELECT position FROM lessons WHERE id = ?2
                 ) ORDER BY position ASC LIMIT 1",
                params![lesson.course_id, lesson_id],
                |row| row.get(0),
            )
            .optional()?;

        let previous_lesson_id = connection
            .query_row(
                "SELECT id FROM lessons WHERE course_id = ?1 AND position < (
                    SELECT position FROM lessons WHERE id = ?2
                 ) ORDER BY position DESC LIMIT 1",
                params![lesson.course_id, lesson_id],
                |row| row.get(0),
            )
            .optional()?;

        let persisted_summary: Option<String> = connection
            .query_row(
                "SELECT summary FROM lessons WHERE id = ?1",
                params![lesson_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();

        let lesson_text: Option<String> = connection
            .query_row(
                "SELECT COALESCE(NULLIF(trim(transcript_text), ''), NULLIF(trim(subtitles_text), ''))
                 FROM lessons
                 WHERE id = ?1",
                params![lesson_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten()
            .or_else(|| {
                connection
                    .query_row(
                        "SELECT group_concat(extracted_text, char(10))
                         FROM lesson_assets
                         WHERE lesson_id = ?1
                           AND extracted_text IS NOT NULL
                           AND length(trim(extracted_text)) > 0",
                        params![lesson_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten()
                    .flatten()
            });

        let lesson_summary = persisted_summary.or_else(|| {
            build_lesson_summary(
                &lesson.title,
                section_title.as_deref(),
                lesson_text.as_deref(),
                &assets,
            )
        });
        let lesson_transcript_preview = lesson_text.as_deref().and_then(build_text_preview);
        let lesson_highlights = build_text_highlights(lesson_text.as_deref(), &assets);

        Ok(LessonPlayerPayload {
            lesson,
            notes,
            bookmarks,
            assets,
            lesson_summary,
            lesson_transcript_preview,
            lesson_highlights,
            next_lesson_id,
            previous_lesson_id,
            course_title,
            section_title,
            completion_threshold_percent,
            playback_diagnostics: None,
        })
    }

    pub fn save_progress(&self, payload: SaveProgressInput) -> Result<()> {
        let now_rfc3339 = Utc::now().to_rfc3339();
        let connection = self.connection.lock();

        let lesson_meta: Option<(i64, Option<i64>, String, Option<String>, String, String)> =
            connection
                .query_row(
                    "SELECT l.course_id, l.duration_seconds, l.relative_path, l.content_fingerprint,
                            COALESCE(c.relative_to_library, ''), COALESCE(lib.library_uuid, '')
                     FROM lessons l
                     INNER JOIN courses c ON c.id = l.course_id
                     INNER JOIN libraries lib ON lib.id = c.library_id
                     WHERE l.id = ?1",
                    params![payload.lesson_id],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                        ))
                    },
                )
                .optional()?;

        let Some((course_id, duration, lesson_rel, fingerprint, course_rel, library_uuid)) =
            lesson_meta
        else {
            return Err(anyhow!("La clase solicitada no existe en la base local."));
        };

        let percent = if payload.completed {
            100.0
        } else {
            duration
                .filter(|value| *value > 0)
                .map(|value| {
                    (payload.current_time_seconds as f64 / value as f64 * 100.0).clamp(0.0, 100.0)
                })
                .unwrap_or(0.0)
        };

        let threshold_percent: i64 = connection
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = 'completionThresholdPercent'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .and_then(|raw| serde_json::from_str::<i64>(&raw).ok())
            .unwrap_or(92);
        // Completion is sticky: re-watching a finished lesson keeps it finished (and keeps the
        // course progress from going backwards). Only `set_lesson_completed` can clear it.
        let previously_completed: bool = connection
            .query_row(
                "SELECT completed FROM lesson_progress WHERE lesson_id = ?1",
                params![payload.lesson_id],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .map(|value| value == 1)
            .unwrap_or(false);
        let completed =
            payload.completed || previously_completed || percent >= threshold_percent as f64;
        let percent = if completed { 100.0 } else { percent };

        connection.execute(
            "INSERT INTO lesson_progress(
                lesson_id, current_time_seconds, percent_complete, playback_speed, volume,
                completed, last_accessed_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
             ON CONFLICT(lesson_id) DO UPDATE SET
                current_time_seconds = excluded.current_time_seconds,
                percent_complete = excluded.percent_complete,
                playback_speed = excluded.playback_speed,
                volume = excluded.volume,
                completed = excluded.completed,
                last_accessed_at = excluded.last_accessed_at,
                updated_at = excluded.updated_at",
            params![
                payload.lesson_id,
                payload.current_time_seconds,
                percent,
                payload.speed,
                payload.volume,
                completed,
                now_rfc3339,
            ],
        )?;

        connection.execute(
            "UPDATE courses
             SET last_viewed_at = ?2,
                 last_lesson_id = ?3,
                 updated_at = ?2
             WHERE id = ?1",
            params![course_id, now_rfc3339, payload.lesson_id],
        )?;

        // Record global last watched session so we can ALWAYS restore the exact last chapter!
        connection.execute(
            "INSERT INTO app_session(
                id, lesson_id, course_id, library_uuid, course_rel_path, lesson_rel_path,
                content_fingerprint, current_time_seconds, playback_speed, volume, updated_at
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
                lesson_id = excluded.lesson_id,
                course_id = excluded.course_id,
                library_uuid = excluded.library_uuid,
                course_rel_path = excluded.course_rel_path,
                lesson_rel_path = excluded.lesson_rel_path,
                content_fingerprint = excluded.content_fingerprint,
                current_time_seconds = excluded.current_time_seconds,
                playback_speed = excluded.playback_speed,
                volume = excluded.volume,
                updated_at = excluded.updated_at",
            params![
                payload.lesson_id,
                course_id,
                library_uuid,
                course_rel,
                lesson_rel,
                fingerprint,
                payload.current_time_seconds,
                payload.speed,
                payload.volume,
                now_rfc3339,
            ],
        )?;

        if payload.capture_watch_history {
            connection.execute(
                "INSERT INTO watch_history(lesson_id, watched_from_seconds, watched_to_seconds, session_ended_at, device_name)
                 VALUES (?1, 0, ?2, ?3, ?4)",
                params![
                    payload.lesson_id,
                    payload.current_time_seconds,
                    now_rfc3339,
                    std::env::consts::OS,
                ],
            )?;
        }

        Ok(())
    }

    /// Returns the absolute latest chapter watched across ALL libraries and synced external drives.
    pub fn get_last_session(&self) -> Result<Option<LastSessionRecord>> {
        let connection = self.connection.lock();

        // First try the dedicated `app_session` table
        let session_row: Option<LastSessionRecord> = connection
            .query_row(
                "SELECT s.lesson_id, s.course_id, s.library_uuid, c.title, l.title,
                        s.course_rel_path, s.lesson_rel_path, s.content_fingerprint,
                        COALESCE(lp.current_time_seconds, s.current_time_seconds),
                        l.duration_seconds,
                        COALESCE(lp.percent_complete, 0),
                        COALESCE(lp.playback_speed, s.playback_speed),
                        COALESCE(lp.volume, s.volume),
                        l.absolute_path,
                        s.updated_at
                 FROM app_session s
                 LEFT JOIN lessons l ON l.id = s.lesson_id
                 LEFT JOIN courses c ON c.id = COALESCE(l.course_id, s.course_id)
                 LEFT JOIN lesson_progress lp ON lp.lesson_id = l.id
                 WHERE s.id = 1",
                [],
                |row| {
                    let abs_path: Option<String> = row.get(13)?;
                    let is_available = abs_path
                        .as_deref()
                        .map(availability::file_available)
                        .unwrap_or(false);
                    Ok(LastSessionRecord {
                        lesson_id: row.get(0)?,
                        course_id: row.get(1)?,
                        library_uuid: row.get(2)?,
                        course_title: row.get(3)?,
                        lesson_title: row.get(4)?,
                        course_rel_path: row.get(5)?,
                        lesson_rel_path: row.get(6)?,
                        content_fingerprint: row.get(7)?,
                        current_time_seconds: row.get(8)?,
                        duration_seconds: row.get(9)?,
                        progress_percent: row.get(10)?,
                        speed: row.get(11)?,
                        volume: row.get(12)?,
                        is_available,
                        updated_at: row.get(14)?,
                    })
                },
            )
            .optional()?;

        if let Some(record) = session_row {
            if record.lesson_id.is_some() {
                return Ok(Some(record));
            }
        }

        // Fallback to the most recently accessed lesson in `lesson_progress`
        let fallback = connection
            .query_row(
                "SELECT l.id, l.course_id, lib.library_uuid, c.title, l.title,
                        c.relative_to_library, l.relative_path, l.content_fingerprint,
                        lp.current_time_seconds, l.duration_seconds, lp.percent_complete,
                        lp.playback_speed, lp.volume, l.absolute_path,
                        COALESCE(lp.last_accessed_at, lp.updated_at)
                 FROM lesson_progress lp
                 INNER JOIN lessons l ON l.id = lp.lesson_id
                 INNER JOIN courses c ON c.id = l.course_id
                 INNER JOIN libraries lib ON lib.id = c.library_id
                 ORDER BY COALESCE(lp.last_accessed_at, lp.updated_at) DESC
                 LIMIT 1",
                [],
                |row| {
                    let abs_path: String = row.get(13)?;
                    Ok(LastSessionRecord {
                        lesson_id: Some(row.get(0)?),
                        course_id: Some(row.get(1)?),
                        library_uuid: row.get(2)?,
                        course_title: Some(row.get(3)?),
                        lesson_title: Some(row.get(4)?),
                        course_rel_path: row.get(5)?,
                        lesson_rel_path: Some(row.get(6)?),
                        content_fingerprint: row.get(7)?,
                        current_time_seconds: row.get(8)?,
                        duration_seconds: row.get(9)?,
                        progress_percent: row.get(10)?,
                        speed: row.get(11)?,
                        volume: row.get(12)?,
                        is_available: availability::file_available(&abs_path),
                        updated_at: row.get(14)?,
                    })
                },
            )
            .optional()?;

        Ok(fallback)
    }

    pub fn build_library_portable_vault(
        &self,
        library_id: i64,
    ) -> Result<Option<(String, LibraryPortableVault, Vec<(String, String)>)>> {
        let connection = self.connection.lock();
        let lib_row: Option<(String, String, String)> = connection
            .query_row(
                "SELECT COALESCE(library_uuid, ''), name, root_path FROM libraries WHERE id = ?1",
                params![library_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        let Some((library_uuid, library_name, root_path)) = lib_row else {
            return Ok(None);
        };

        let mut courses_map = BTreeMap::new();
        let mut course_roots = Vec::new();
        let mut course_rel_by_id = BTreeMap::new();
        let mut course_title_by_id = BTreeMap::new();

        {
            let mut stmt = connection.prepare(
                "SELECT id, COALESCE(course_uuid, ''), COALESCE(relative_to_library, ''), root_path,
                        title, subtitle, description, category, difficulty, is_favorite,
                        last_viewed_at, last_lesson_id, updated_at
                 FROM courses
                 WHERE library_id = ?1",
            )?;
            let rows = stmt.query_map(params![library_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, i64>(9)? == 1,
                    r.get::<_, Option<String>>(10)?,
                    r.get::<_, Option<i64>>(11)?,
                    r.get::<_, String>(12)?,
                ))
            })?;

            for row in rows {
                let (
                    cid,
                    cuuid,
                    crel,
                    croot,
                    title,
                    subtitle,
                    description,
                    category,
                    difficulty,
                    is_favorite,
                    last_viewed_at,
                    last_lesson_id,
                    updated_at,
                ) = row?;

                let (last_lesson_rel_path, last_lesson_fingerprint) = if let Some(lid) = last_lesson_id {
                    connection
                        .query_row(
                            "SELECT relative_path, content_fingerprint FROM lessons WHERE id = ?1",
                            params![lid],
                            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
                        )
                        .optional()?
                        .map(|(rp, fp)| (Some(rp), fp))
                        .unwrap_or((None, None))
                } else {
                    (None, None)
                };

                let course_notes = load_vault_notes_for_course(&connection, cid)?;
                course_rel_by_id.insert(cid, crel.clone());
                course_title_by_id.insert(cid, title.clone());
                course_roots.push((crel.clone(), croot));

                courses_map.insert(
                    crel.clone(),
                    VaultCourseState {
                        course_uuid: cuuid,
                        relative_to_library: crel,
                        title,
                        subtitle,
                        description,
                        category,
                        difficulty,
                        is_favorite,
                        last_viewed_at,
                        last_lesson_rel_path,
                        last_lesson_fingerprint,
                        updated_at,
                        notes: course_notes,
                    },
                );
            }
        }

        let mut lessons_map = BTreeMap::new();
        let mut latest_session: Option<VaultLastSession> = None;

        {
            let mut stmt = connection.prepare(
                "SELECT l.id, l.course_id, l.relative_path, l.content_fingerprint, l.file_size_bytes,
                        l.title, l.duration_seconds,
                        COALESCE(lp.current_time_seconds, 0), COALESCE(lp.percent_complete, 0),
                        COALESCE(lp.playback_speed, 1.0), COALESCE(lp.volume, 1.0),
                        COALESCE(lp.completed, 0), lp.last_accessed_at,
                        COALESCE(lp.updated_at, l.updated_at)
                 FROM lessons l
                 INNER JOIN courses c ON c.id = l.course_id
                 LEFT JOIN lesson_progress lp ON lp.lesson_id = l.id
                 WHERE c.library_id = ?1",
            )?;
            let rows = stmt.query_map(params![library_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                    r.get::<_, i64>(7)?,
                    r.get::<_, f64>(8)?,
                    r.get::<_, f64>(9)?,
                    r.get::<_, f64>(10)?,
                    r.get::<_, i64>(11)? == 1,
                    r.get::<_, Option<String>>(12)?,
                    r.get::<_, String>(13)?,
                ))
            })?;

            for row in rows {
                let (
                    lid,
                    cid,
                    lesson_rel,
                    fp,
                    size_bytes,
                    title,
                    duration,
                    current_time,
                    percent,
                    speed,
                    volume,
                    completed,
                    last_accessed,
                    updated_at,
                ) = row?;

                let bookmarks = load_vault_bookmarks_for_lesson(&connection, lid)?;
                let notes = load_vault_notes_for_lesson(&connection, lid)?;

                // Only include lessons that have progress, notes, bookmarks, or fingerprint metadata
                let has_user_data =
                    current_time > 0 || completed || !bookmarks.is_empty() || !notes.is_empty() || last_accessed.is_some();
                if !has_user_data {
                    continue;
                }

                let course_rel = course_rel_by_id.get(&cid).cloned().unwrap_or_default();
                let key = if course_rel.is_empty() {
                    lesson_rel.clone()
                } else {
                    format!("{course_rel}/{lesson_rel}")
                };

                if let Some(accessed) = &last_accessed {
                    let is_newer = match &latest_session {
                        None => true,
                        Some(existing) => is_timestamp_newer(Some(accessed), Some(&existing.updated_at)),
                    };
                    if is_newer {
                        latest_session = Some(VaultLastSession {
                            course_rel_path: course_rel.clone(),
                            lesson_rel_path: lesson_rel.clone(),
                            content_fingerprint: fp.clone(),
                            course_title: course_title_by_id.get(&cid).cloned(),
                            lesson_title: Some(title.clone()),
                            current_time_seconds: current_time,
                            speed,
                            volume,
                            updated_at: accessed.clone(),
                        });
                    }
                }

                lessons_map.insert(
                    key,
                    VaultLessonState {
                        course_rel_path: course_rel,
                        lesson_rel_path: lesson_rel,
                        content_fingerprint: fp,
                        file_size_bytes: size_bytes,
                        title,
                        duration_seconds: duration,
                        current_time_seconds: current_time,
                        percent_complete: percent,
                        playback_speed: speed,
                        volume,
                        completed,
                        last_accessed_at: last_accessed,
                        updated_at,
                        bookmarks,
                        notes,
                    },
                );
            }
        }

        let vault = LibraryPortableVault {
            schema_version: VAULT_SCHEMA_VERSION,
            app_version: APP_VERSION.to_string(),
            library_uuid,
            library_name,
            last_os: std::env::consts::OS.to_string(),
            last_arch: std::env::consts::ARCH.to_string(),
            updated_at: Utc::now().to_rfc3339(),
            last_session: latest_session,
            courses: courses_map,
            lessons: lessons_map,
        };

        Ok(Some((root_path, vault, course_roots)))
    }

    /// Merges a `LibraryPortableVault` loaded from an external drive into SQLite.
    /// Matches lessons by POSIX relative path OR cross-OS content fingerprint!
    pub fn apply_library_portable_vault(
        &self,
        library_id: i64,
        vault: &LibraryPortableVault,
    ) -> Result<usize> {
        let connection = self.connection.lock();
        let tx = connection.unchecked_transaction()?;
        let mut restored_lessons = 0usize;

        // 1. Merge course metadata, favorites, and course-level notes
        for course_state in vault.courses.values() {
            let course_id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM courses
                     WHERE library_id = ?1
                       AND (relative_to_library = ?2 OR course_uuid = ?3)
                     LIMIT 1",
                    params![
                        library_id,
                        course_state.relative_to_library,
                        course_state.course_uuid
                    ],
                    |r| r.get(0),
                )
                .optional()?;

            if let Some(cid) = course_id {
                let local_updated: Option<String> = tx
                    .query_row(
                        "SELECT updated_at FROM courses WHERE id = ?1",
                        params![cid],
                        |r| r.get(0),
                    )
                    .optional()?;
                if is_timestamp_newer(Some(&course_state.updated_at), local_updated.as_deref()) {
                    tx.execute(
                        "UPDATE courses
                         SET is_favorite = ?2,
                             category = COALESCE(category, ?3),
                             difficulty = COALESCE(difficulty, ?4),
                             description = COALESCE(description, ?5),
                             last_viewed_at = COALESCE(?6, last_viewed_at)
                         WHERE id = ?1",
                        params![
                            cid,
                            course_state.is_favorite,
                            course_state.category,
                            course_state.difficulty,
                            course_state.description,
                            course_state.last_viewed_at,
                        ],
                    )?;
                } else if course_state.is_favorite {
                    tx.execute(
                        "UPDATE courses SET is_favorite = 1 WHERE id = ?1",
                        params![cid],
                    )?;
                }

                for note in &course_state.notes {
                    upsert_vault_note(&tx, Some(cid), None, note)?;
                }
            }
        }

        // 2. Merge lesson progress, notes, and bookmarks (match by relative path OR content fingerprint!)
        for lesson_state in vault.lessons.values() {
            let matched_lesson = find_lesson_for_vault_entry(
                &tx,
                library_id,
                &lesson_state.course_rel_path,
                &lesson_state.lesson_rel_path,
                lesson_state.content_fingerprint.as_deref(),
            )?;

            if let Some((lesson_id, course_id)) = matched_lesson {
                if merge_vault_lesson_progress(&tx, lesson_id, course_id, lesson_state)? {
                    restored_lessons += 1;
                }
                for note in &lesson_state.notes {
                    upsert_vault_note(&tx, Some(course_id), Some(lesson_id), note)?;
                }
                for bm in &lesson_state.bookmarks {
                    upsert_vault_bookmark(&tx, lesson_id, bm)?;
                }
            }
        }

        // 3. Merge global `last_session` if the drive's last session is newer!
        if let Some(ls) = &vault.last_session {
            apply_vault_last_session(&tx, library_id, &vault.library_uuid, ls)?;
        }

        tx.commit()?;
        Ok(restored_lessons)
    }

    pub fn apply_course_portable_vault(
        &self,
        library_id: i64,
        course_id: i64,
        course_rel: &str,
        vault: &CoursePortableVault,
    ) -> Result<usize> {
        let connection = self.connection.lock();
        let tx = connection.unchecked_transaction()?;
        let mut restored = 0usize;

        if vault.course.is_favorite {
            tx.execute(
                "UPDATE courses SET is_favorite = 1 WHERE id = ?1",
                params![course_id],
            )?;
        }
        for note in &vault.course.notes {
            upsert_vault_note(&tx, Some(course_id), None, note)?;
        }

        for lesson_state in vault.lessons.values() {
            let matched = find_lesson_in_course_for_vault(
                &tx,
                course_id,
                &lesson_state.lesson_rel_path,
                lesson_state.content_fingerprint.as_deref(),
            )?;
            if let Some(lesson_id) = matched {
                if merge_vault_lesson_progress(&tx, lesson_id, course_id, lesson_state)? {
                    restored += 1;
                }
                for note in &lesson_state.notes {
                    upsert_vault_note(&tx, Some(course_id), Some(lesson_id), note)?;
                }
                for bm in &lesson_state.bookmarks {
                    upsert_vault_bookmark(&tx, lesson_id, bm)?;
                }
            }
        }

        if let Some(ls) = &vault.last_session {
            let mut adjusted = ls.clone();
            adjusted.course_rel_path = course_rel.to_string();
            let lib_uuid: String = tx
                .query_row(
                    "SELECT COALESCE(library_uuid, '') FROM libraries WHERE id = ?1",
                    params![library_id],
                    |r| r.get(0),
                )
                .unwrap_or_default();
            apply_vault_last_session(&tx, library_id, &lib_uuid, &adjusted)?;
        }

        tx.commit()?;
        Ok(restored)
    }

    pub fn audit_libraries(&self) -> Result<Vec<LibraryStartupAuditRecord>> {
        let libraries = self.list_libraries()?;
        let connection = self.connection.lock();
        let mut audits = Vec::with_capacity(libraries.len());

        for library in libraries {
            let course_count = connection.query_row(
                "SELECT COUNT(*) FROM courses WHERE library_id = ?1",
                params![library.id],
                |row| row.get::<_, i64>(0),
            )?;
            let lesson_count = connection.query_row(
                "SELECT COUNT(*)
                 FROM lessons l
                 INNER JOIN courses c ON c.id = l.course_id
                 WHERE c.library_id = ?1",
                params![library.id],
                |row| row.get::<_, i64>(0),
            )?;

            let course_roots: Vec<String> = {
                let mut stmt =
                    connection.prepare("SELECT root_path FROM courses WHERE library_id = ?1")?;
                let rows = stmt.query_map(params![library.id], |row| row.get(0))?;
                rows.collect::<std::result::Result<Vec<_>, _>>()?
            };
            let lesson_paths: Vec<String> = {
                let mut stmt = connection.prepare(
                    "SELECT l.absolute_path
                     FROM lessons l
                     INNER JOIN courses c ON c.id = l.course_id
                     WHERE c.library_id = ?1",
                )?;
                let rows = stmt.query_map(params![library.id], |row| row.get(0))?;
                rows.collect::<std::result::Result<Vec<_>, _>>()?
            };

            let missing_course_roots = course_roots
                .iter()
                .filter(|root_path| !Path::new(root_path).is_dir())
                .count() as i64;
            let missing_lesson_files = lesson_paths
                .iter()
                .filter(|absolute_path| !Path::new(absolute_path).is_file())
                .count() as i64;
            let needs_reindex =
                !library.is_available || missing_course_roots > 0 || missing_lesson_files > 0;
            let message = if !library.is_available {
                library.availability_message.clone().unwrap_or_else(|| {
                    "La biblioteca esta desconectada. Al reconectar tu disco o memoria USB se revinculara automaticamente."
                        .to_string()
                })
            } else if course_count == 0 {
                "La biblioteca esta disponible, pero aun no tiene cursos indexados.".to_string()
            } else if needs_reindex {
                format!(
                    "Se detectaron {missing_course_roots} carpetas y {missing_lesson_files} archivos faltantes. Puedes reindexar para sincronizar."
                )
            } else {
                "La biblioteca coincide con el disco y esta sincronizada.".to_string()
            };

            audits.push(LibraryStartupAuditRecord {
                library_id: library.id,
                library_name: library.name,
                root_path: library.root_path,
                is_available: library.is_available,
                course_count,
                lesson_count,
                missing_course_roots,
                missing_lesson_files,
                needs_reindex,
                message,
            });
        }

        Ok(audits)
    }

    pub fn get_dashboard_snapshot(&self) -> Result<DashboardSnapshot> {
        let last_session = self.get_last_session()?;
        let continue_watching = {
            let connection = self.connection.lock();
            let mut statement = connection.prepare(
                "SELECT l.id, l.course_id, l.section_id, COALESCE(l.lesson_uuid, ''), l.title, c.title,
                        l.relative_path, l.absolute_path, l.content_fingerprint, l.file_size_bytes,
                        l.duration_seconds, l.media_metadata_json,
                        COALESCE(lp.current_time_seconds, 0), COALESCE(lp.percent_complete, 0),
                        COALESCE(lp.playback_speed, 1.0), COALESCE(lp.volume, 1.0), lp.last_accessed_at, COALESCE(lp.completed, 0),
                        (SELECT absolute_path FROM lesson_assets WHERE lesson_id = l.id AND asset_kind = 'subtitle' LIMIT 1),
                        (SELECT thumbnail_path FROM lesson_assets WHERE lesson_id = l.id AND asset_kind = 'video' LIMIT 1)
                 FROM lessons l
                 INNER JOIN courses c ON c.id = l.course_id
                 INNER JOIN lesson_progress lp ON lp.lesson_id = l.id
                 WHERE lp.completed = 0
                 ORDER BY lp.last_accessed_at DESC
                 LIMIT 8",
            )?;
            let rows = statement
                .query_map([], map_lesson_summary)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };

        let recently_viewed = {
            let connection = self.connection.lock();
            let mut statement = connection.prepare(
                "SELECT l.id, l.course_id, l.section_id, COALESCE(l.lesson_uuid, ''), l.title, c.title,
                        l.relative_path, l.absolute_path, l.content_fingerprint, l.file_size_bytes,
                        l.duration_seconds, l.media_metadata_json,
                        COALESCE(lp.current_time_seconds, 0), COALESCE(lp.percent_complete, 0),
                        COALESCE(lp.playback_speed, 1.0), COALESCE(lp.volume, 1.0), lp.last_accessed_at, COALESCE(lp.completed, 0),
                        (SELECT absolute_path FROM lesson_assets WHERE lesson_id = l.id AND asset_kind = 'subtitle' LIMIT 1),
                        (SELECT thumbnail_path FROM lesson_assets WHERE lesson_id = l.id AND asset_kind = 'video' LIMIT 1)
                 FROM lessons l
                 INNER JOIN courses c ON c.id = l.course_id
                 INNER JOIN lesson_progress lp ON lp.lesson_id = l.id
                 ORDER BY lp.last_accessed_at DESC
                 LIMIT 8",
            )?;
            let rows = statement
                .query_map([], map_lesson_summary)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };

        let recently_added = {
            let connection = self.connection.lock();
            let mut statement = connection.prepare(
                "SELECT l.id, l.course_id, l.section_id, COALESCE(l.lesson_uuid, ''), l.title, c.title,
                        l.relative_path, l.absolute_path, l.content_fingerprint, l.file_size_bytes,
                        l.duration_seconds, l.media_metadata_json,
                        COALESCE(lp.current_time_seconds, 0), COALESCE(lp.percent_complete, 0),
                        COALESCE(lp.playback_speed, 1.0), COALESCE(lp.volume, 1.0), lp.last_accessed_at, COALESCE(lp.completed, 0),
                        (SELECT absolute_path FROM lesson_assets WHERE lesson_id = l.id AND asset_kind = 'subtitle' LIMIT 1),
                        (SELECT thumbnail_path FROM lesson_assets WHERE lesson_id = l.id AND asset_kind = 'video' LIMIT 1)
                 FROM lessons l
                 INNER JOIN courses c ON c.id = l.course_id
                 LEFT JOIN lesson_progress lp ON lp.lesson_id = l.id
                 ORDER BY l.created_at DESC
                 LIMIT 8",
            )?;
            let rows = statement
                .query_map([], map_lesson_summary)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };

        let all_courses = self.list_courses()?;
        let recent_courses = all_courses.iter().take(6).cloned().collect();
        let favorite_courses = all_courses
            .into_iter()
            .filter(|course| course.is_favorite)
            .take(6)
            .collect();
        let libraries = self.list_libraries()?;
        let available_libraries = libraries.iter().filter(|l| l.is_available).count() as i64;

        let connection = self.connection.lock();
        let stats = DashboardStats {
            courses: connection.query_row("SELECT COUNT(*) FROM courses", [], |row| row.get(0))?,
            lessons: connection.query_row("SELECT COUNT(*) FROM lessons", [], |row| row.get(0))?,
            hours_watched: connection.query_row(
                "SELECT COALESCE(CAST(SUM(watched_to_seconds) / 3600 AS INTEGER), 0) FROM watch_history",
                [],
                |row| row.get(0),
            )?,
            active_libraries: libraries.len() as i64,
            available_libraries,
        };

        Ok(DashboardSnapshot {
            last_session,
            continue_watching,
            recent_courses,
            recently_viewed,
            recently_added,
            favorite_courses,
            stats,
        })
    }

    pub fn search_library_fts(&self, input: &SearchInput) -> Result<Vec<SearchResult>> {
        let fts_query = sanitize_fts_query(&input.query);
        if fts_query.is_empty() {
            return Ok(Vec::new());
        }
        let connection = self.connection.lock();
        let limit = input.limit.unwrap_or(24);
        let mut sql = String::from(
            "SELECT d.entity_type, d.entity_id, d.title,
                    snippet(search_documents_fts, 1, '[', ']', ' ... ', 18) AS snippet,
                    bm25(search_documents_fts) AS lexical_score,
                    d.course_id, d.lesson_id
             FROM search_documents_fts
             INNER JOIN search_documents d ON d.id = search_documents_fts.rowid
             LEFT JOIN courses c ON c.id = d.course_id
             LEFT JOIN course_ai_metadata cam ON cam.course_id = c.id
             LEFT JOIN lessons l ON l.id = d.lesson_id
             LEFT JOIN lesson_progress lp ON lp.lesson_id = l.id
             LEFT JOIN lesson_assets la ON la.id = CASE WHEN d.entity_type = 'asset' THEN d.entity_id ELSE NULL END
             WHERE search_documents_fts MATCH ?",
        );
        let mut query_params = vec![SqlValue::Text(fts_query)];

        if !input.filters.category.is_empty() {
            sql.push_str(" AND COALESCE(c.category, cam.inferred_category) = ?");
            query_params.push(SqlValue::Text(input.filters.category.clone()));
        }
        if !input.filters.difficulty.is_empty() {
            sql.push_str(" AND COALESCE(c.difficulty, cam.inferred_difficulty) = ?");
            query_params.push(SqlValue::Text(input.filters.difficulty.clone()));
        }
        if input.filters.favorite_only {
            sql.push_str(" AND c.is_favorite = 1");
        }
        if let Some(et) = input
            .filters
            .entity_type
            .as_deref()
            .filter(|v| !v.is_empty())
        {
            sql.push_str(" AND d.entity_type = ?");
            query_params.push(SqlValue::Text(et.to_string()));
        }
        if !input.filters.file_type.is_empty() {
            sql.push_str(" AND (la.asset_kind = ? OR d.source_kind = ?)");
            query_params.push(SqlValue::Text(input.filters.file_type.clone()));
            query_params.push(SqlValue::Text(input.filters.file_type.clone()));
        }
        if let Some(ps) = input.filters.progress_state.as_deref() {
            match ps {
                "new" => sql.push_str(" AND COALESCE(lp.percent_complete, 0) = 0"),
                "in_progress" => sql.push_str(
                    " AND COALESCE(lp.percent_complete, 0) > 0 AND COALESCE(lp.completed, 0) = 0",
                ),
                "completed" => sql.push_str(" AND COALESCE(lp.completed, 0) = 1"),
                _ => {}
            }
        }

        sql.push_str(" ORDER BY bm25(search_documents_fts) LIMIT ?");
        query_params.push(SqlValue::Integer(limit));

        let mut statement = connection.prepare(&sql)?;
        let rows = statement.query_map(params_from_iter(query_params), |row| {
            let bm25: f64 = row.get(4)?;
            // FTS5 bm25 returns negative values (more negative = better match)
            let normalized = 1.0 / (1.0 + (-bm25).exp().recip());
            let score = normalized.clamp(0.05, 0.99);
            Ok(SearchResult {
                entity_type: row.get(0)?,
                entity_id: row.get(1)?,
                title: row.get(2)?,
                snippet: row.get(3)?,
                score,
                lexical_score: score,
                semantic_score: 0.0,
                course_id: row.get(5)?,
                lesson_id: row.get(6)?,
            })
        })?;

        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn search_semantic_vectors(
        &self,
        query_vector: &[f32],
        limit: usize,
        filters: &crate::models::SearchFilters,
    ) -> Result<Vec<SearchResult>> {
        let connection = self.connection.lock();
        let mut sql = String::from(
            "SELECT sd.entity_type, sd.entity_id, sd.title, substr(COALESCE(es.excerpt, sd.body), 1, 240),
                    es.vector_blob, sd.course_id, sd.lesson_id
             FROM embeddings_store es
             INNER JOIN embeddings e ON e.id = es.embedding_id
             INNER JOIN search_documents sd ON sd.entity_type = e.entity_type AND sd.entity_id = e.entity_id
             LEFT JOIN courses c ON c.id = sd.course_id
             LEFT JOIN course_ai_metadata cam ON cam.course_id = c.id
             LEFT JOIN lessons l ON l.id = sd.lesson_id
             LEFT JOIN lesson_progress lp ON lp.lesson_id = l.id
             WHERE 1 = 1",
        );
        let mut query_params: Vec<SqlValue> = Vec::new();

        if !filters.category.is_empty() {
            sql.push_str(" AND COALESCE(c.category, cam.inferred_category) = ?");
            query_params.push(SqlValue::Text(filters.category.clone()));
        }
        if !filters.difficulty.is_empty() {
            sql.push_str(" AND COALESCE(c.difficulty, cam.inferred_difficulty) = ?");
            query_params.push(SqlValue::Text(filters.difficulty.clone()));
        }
        if filters.favorite_only {
            sql.push_str(" AND c.is_favorite = 1");
        }
        if let Some(et) = filters.entity_type.as_deref().filter(|v| !v.is_empty()) {
            sql.push_str(" AND sd.entity_type = ?");
            query_params.push(SqlValue::Text(et.to_string()));
        }
        if let Some(ps) = filters.progress_state.as_deref() {
            match ps {
                "new" => sql.push_str(" AND COALESCE(lp.percent_complete, 0) = 0"),
                "in_progress" => sql.push_str(
                    " AND COALESCE(lp.percent_complete, 0) > 0 AND COALESCE(lp.completed, 0) = 0",
                ),
                "completed" => sql.push_str(" AND COALESCE(lp.completed, 0) = 1"),
                _ => {}
            }
        }

        let mut stmt = connection.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(query_params), |row| {
            let blob: Vec<u8> = row.get(4)?;
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                blob,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, Option<i64>>(6)?,
            ))
        })?;

        let mut scored = Vec::new();
        for row in rows {
            let (entity_type, entity_id, title, snippet, blob, course_id, lesson_id) = row?;
            let vec = bytes_to_vector(&blob);
            let sim = cosine_similarity(query_vector, &vec);
            if sim > 0.12 {
                scored.push(SearchResult {
                    entity_type,
                    entity_id,
                    title,
                    snippet,
                    score: sim,
                    lexical_score: 0.0,
                    semantic_score: sim,
                    course_id,
                    lesson_id,
                });
            }
        }

        scored.sort_by(|a, b| {
            b.semantic_score
                .partial_cmp(&a.semantic_score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        scored.truncate(limit);
        Ok(scored)
    }

    pub fn create_or_update_note(&self, input: NoteMutationInput) -> Result<NoteRecord> {
        let now = Utc::now().to_rfc3339();
        let connection = self.connection.lock();
        let note_id = if let Some(note_id) = input.note_id {
            connection.execute(
                "UPDATE notes
                 SET body = ?2, timestamp_seconds = ?3, updated_at = ?4
                 WHERE id = ?1",
                params![note_id, input.body, input.timestamp_seconds, now],
            )?;
            note_id
        } else {
            let sync_uuid = Uuid::new_v4().to_string();
            connection.execute(
                "INSERT INTO notes(sync_uuid, course_id, lesson_id, timestamp_seconds, body, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                params![
                    sync_uuid,
                    input.course_id,
                    input.lesson_id,
                    input.timestamp_seconds,
                    input.body,
                    now,
                ],
            )?;
            connection.last_insert_rowid()
        };

        // Also index note into search_documents for FTS + semantic search
        let body_hash = blake3::hash(input.body.as_bytes()).to_hex().to_string();
        let _ = connection.execute(
            "INSERT INTO search_documents(entity_type, entity_id, course_id, lesson_id, title, body, source_kind, content_hash)
             VALUES ('note', ?1, ?2, ?3, 'Nota personal', ?4, 'user-note', ?5)
             ON CONFLICT(entity_type, entity_id, source_kind) DO UPDATE SET
               body = excluded.body,
               content_hash = excluded.content_hash,
               updated_at = CURRENT_TIMESTAMP",
            params![note_id, input.course_id, input.lesson_id, input.body, body_hash],
        );

        connection
            .query_row(
                "SELECT id, COALESCE(sync_uuid, ''), course_id, lesson_id, timestamp_seconds, body, created_at, updated_at
                 FROM notes WHERE id = ?1",
                params![note_id],
                map_note,
            )
            .map_err(Into::into)
    }

    /// Where a search hit on a material points to on disk.
    pub fn asset_path(&self, asset_id: i64) -> Result<Option<String>> {
        let connection = self.connection.lock();
        Ok(connection
            .query_row(
                "SELECT absolute_path FROM lesson_assets WHERE id = ?1",
                params![asset_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?)
    }

    /// (lesson_id, timestamp) of a note, to jump straight to the moment it refers to.
    pub fn note_anchor(&self, note_id: i64) -> Result<Option<(Option<i64>, Option<i64>)>> {
        let connection = self.connection.lock();
        Ok(connection
            .query_row(
                "SELECT lesson_id, timestamp_seconds FROM notes WHERE id = ?1",
                params![note_id],
                |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?)),
            )
            .optional()?)
    }

    pub fn delete_note(&self, note_id: i64) -> Result<()> {
        let connection = self.connection.lock();
        connection.execute("DELETE FROM notes WHERE id = ?1", params![note_id])?;
        let _ = connection.execute(
            "DELETE FROM search_documents WHERE entity_type = 'note' AND entity_id = ?1",
            params![note_id],
        );
        Ok(())
    }

    pub fn create_bookmark(&self, input: BookmarkMutationInput) -> Result<BookmarkRecord> {
        let sync_uuid = Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();
        let connection = self.connection.lock();
        connection.execute(
            "INSERT INTO bookmarks(sync_uuid, lesson_id, timestamp_seconds, label, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                sync_uuid,
                input.lesson_id,
                input.timestamp_seconds,
                input.label,
                now
            ],
        )?;
        let bookmark_id = connection.last_insert_rowid();
        connection
            .query_row(
                "SELECT id, COALESCE(sync_uuid, ''), lesson_id, timestamp_seconds, label, created_at
                 FROM bookmarks WHERE id = ?1",
                params![bookmark_id],
                map_bookmark,
            )
            .map_err(Into::into)
    }

    pub fn delete_bookmark(&self, bookmark_id: i64) -> Result<()> {
        let connection = self.connection.lock();
        connection.execute("DELETE FROM bookmarks WHERE id = ?1", params![bookmark_id])?;
        Ok(())
    }

    pub fn toggle_course_favorite(&self, course_id: i64, is_favorite: bool) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let connection = self.connection.lock();
        connection.execute(
            "UPDATE courses SET is_favorite = ?2, updated_at = ?3 WHERE id = ?1",
            params![course_id, is_favorite, now],
        )?;
        Ok(())
    }

    /// Explicit "mark as watched / not watched" for one lesson.
    pub fn set_lesson_completed(&self, lesson_id: i64, completed: bool) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let connection = self.connection.lock();
        set_lesson_completed_on(&connection, lesson_id, completed, &now)?;
        Ok(())
    }

    /// Marks every lesson of a course as watched / not watched in one transaction.
    pub fn set_course_completed(&self, course_id: i64, completed: bool) -> Result<usize> {
        let now = Utc::now().to_rfc3339();
        let connection = self.connection.lock();
        let tx = connection.unchecked_transaction()?;
        let ids: Vec<i64> = {
            let mut statement = tx.prepare("SELECT id FROM lessons WHERE course_id = ?1")?;
            let rows = statement
                .query_map(params![course_id], |row| row.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };
        for id in &ids {
            set_lesson_completed_on(&tx, *id, completed, &now)?;
        }
        tx.execute(
            "UPDATE courses SET updated_at = ?2 WHERE id = ?1",
            params![course_id, now],
        )?;
        tx.commit()?;
        Ok(ids.len())
    }

    /// Renames a course. An empty title restores the automatic one (derived from the folder).
    /// The custom title survives re-indexing.
    pub fn rename_course(&self, course_id: i64, title: &str) -> Result<String> {
        let now = Utc::now().to_rfc3339();
        let trimmed = title.trim();
        let connection = self.connection.lock();
        if trimmed.is_empty() {
            let root: String = connection.query_row(
                "SELECT root_path FROM courses WHERE id = ?1",
                params![course_id],
                |row| row.get(0),
            )?;
            let folder = Path::new(&root)
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            let automatic = crate::indexing::naming::clean_course_title(&folder);
            connection.execute(
                "UPDATE courses SET custom_title = NULL, title = ?2, updated_at = ?3 WHERE id = ?1",
                params![course_id, automatic, now],
            )?;
            return Ok(automatic);
        }
        connection.execute(
            "UPDATE courses SET custom_title = ?2, title = ?2, updated_at = ?3 WHERE id = ?1",
            params![course_id, trimmed, now],
        )?;
        Ok(trimmed.to_string())
    }

    /// Where "Continue" should take the user inside a course: the lesson last opened while it is
    /// unfinished, otherwise the first unfinished lesson after it (wrapping to the start), and
    /// the first lesson when everything is finished. Returns (lesson_id, saved_position).
    pub fn course_resume_target(&self, course_id: i64) -> Result<Option<(i64, i64)>> {
        let connection = self.connection.lock();
        let last_lesson_id: Option<i64> = connection
            .query_row(
                "SELECT last_lesson_id FROM courses WHERE id = ?1",
                params![course_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let mut statement = connection.prepare(
            "SELECT l.id, COALESCE(lp.current_time_seconds, 0), COALESCE(lp.completed, 0)
             FROM lessons l
             LEFT JOIN lesson_progress lp ON lp.lesson_id = l.id
             WHERE l.course_id = ?1
             ORDER BY l.position ASC, l.id ASC",
        )?;
        let lessons: Vec<(i64, i64, bool)> = statement
            .query_map(params![course_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? == 1))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if lessons.is_empty() {
            return Ok(None);
        }
        let start_index = last_lesson_id
            .and_then(|id| lessons.iter().position(|(lesson_id, _, _)| *lesson_id == id));
        if let Some(index) = start_index {
            let (id, position, completed) = lessons[index];
            if !completed {
                return Ok(Some((id, position)));
            }
            let after = lessons[index + 1..]
                .iter()
                .chain(lessons[..index].iter())
                .find(|(_, _, completed)| !completed);
            if let Some((id, position, _)) = after {
                return Ok(Some((*id, *position)));
            }
            return Ok(Some((lessons[0].0, 0)));
        }
        if let Some((id, position, _)) = lessons.iter().find(|(_, _, completed)| !completed) {
            return Ok(Some((*id, *position)));
        }
        Ok(Some((lessons[0].0, 0)))
    }

    /// Ordered lesson ids of a course (playback order).
    pub fn course_lesson_order(&self, course_id: i64) -> Result<Vec<i64>> {
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT id FROM lessons WHERE course_id = ?1 ORDER BY position ASC, id ASC",
        )?;
        let rows = statement
            .query_map(params![course_id], |row| row.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_cover_candidates(&self, course_id: i64) -> Result<Vec<CoverCandidateRecord>> {
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT id, course_id, source, local_path, remote_url, attribution, score, status, selected_at
             FROM cover_candidates
             WHERE course_id = ?1
             ORDER BY CASE status WHEN 'selected' THEN 0 WHEN 'approved' THEN 1 ELSE 2 END,
                      COALESCE(score, 0) DESC, created_at DESC",
        )?;
        let rows = statement.query_map(params![course_id], map_cover_candidate)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn insert_cover_candidate(
        &self,
        course_id: i64,
        source: &str,
        local_path: Option<&str>,
        remote_url: Option<&str>,
        attribution: Option<&str>,
        score: Option<f64>,
        status: &str,
    ) -> Result<CoverCandidateRecord> {
        let connection = self.connection.lock();
        connection.execute(
            "INSERT INTO cover_candidates(course_id, source, local_path, remote_url, attribution, score, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![course_id, source, local_path, remote_url, attribution, score, status],
        )?;
        let candidate_id = connection.last_insert_rowid();
        connection
            .query_row(
                "SELECT id, course_id, source, local_path, remote_url, attribution, score, status, selected_at
                 FROM cover_candidates WHERE id = ?1",
                params![candidate_id],
                map_cover_candidate,
            )
            .map_err(Into::into)
    }

    pub fn select_cover_candidate(&self, candidate_id: i64) -> Result<Option<String>> {
        let connection = self.connection.lock();
        let target: Option<(i64, Option<String>)> = connection
            .query_row(
                "SELECT course_id, local_path FROM cover_candidates WHERE id = ?1",
                params![candidate_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        let Some((course_id, local_path)) = target else {
            return Ok(None);
        };

        connection.execute(
            "UPDATE cover_candidates
             SET status = CASE WHEN id = ?1 THEN 'selected' ELSE 'suggested' END,
                 selected_at = CASE WHEN id = ?1 THEN CURRENT_TIMESTAMP ELSE selected_at END
             WHERE course_id = ?2",
            params![candidate_id, course_id],
        )?;
        if let Some(path) = local_path.clone() {
            connection.execute(
                "UPDATE courses SET cover_path = ?2, updated_at = CURRENT_TIMESTAMP WHERE id = ?1",
                params![course_id, path],
            )?;
        }

        Ok(local_path)
    }

    pub fn list_jobs(&self) -> Result<Vec<JobRecord>> {
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT id, kind, status, target, message, progress, created_at, started_at, finished_at
             FROM jobs
             ORDER BY created_at DESC
             LIMIT 30",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(JobRecord {
                id: row.get(0)?,
                kind: row.get(1)?,
                status: row.get(2)?,
                target: row.get(3)?,
                message: row.get(4)?,
                progress: row.get(5)?,
                created_at: row.get(6)?,
                started_at: row.get(7)?,
                finished_at: row.get(8)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get_settings(&self) -> Result<AppSettingsPayload> {
        let connection = self.connection.lock();
        let defaults = AppSettingsPayload::default();
        let get_val = |key: &str| -> Result<Value> {
            let raw: Option<String> = connection
                .query_row(
                    "SELECT value_json FROM app_settings WHERE key = ?1",
                    params![key],
                    |row| row.get(0),
                )
                .optional()?;
            match raw {
                Some(v) => Ok(serde_json::from_str(&v).unwrap_or(Value::Null)),
                None => Ok(Value::Null),
            }
        };

        Ok(AppSettingsPayload {
            locale: get_val("locale")?
                .as_str()
                .unwrap_or(&defaults.locale)
                .to_string(),
            completion_threshold_percent: get_val("completionThresholdPercent")?
                .as_i64()
                .unwrap_or(defaults.completion_threshold_percent),
            internet_enrichment_enabled: get_val("internetEnrichmentEnabled")?
                .as_bool()
                .unwrap_or(defaults.internet_enrichment_enabled),
            offline_mode_enabled: get_val("offlineModeEnabled")?
                .as_bool()
                .unwrap_or(defaults.offline_mode_enabled),
            thumbnail_quality: get_val("thumbnailQuality")?
                .as_str()
                .unwrap_or(&defaults.thumbnail_quality)
                .to_string(),
            model_name: get_val("modelName")?
                .as_str()
                .unwrap_or(MODEL_NAME)
                .to_string(),
            cover_enrichment_provider: get_val("coverEnrichmentProvider")?
                .as_str()
                .unwrap_or(&defaults.cover_enrichment_provider)
                .to_string(),
            card_density: get_val("cardDensity")?
                .as_str()
                .unwrap_or(&defaults.card_density)
                .to_string(),
            reduced_motion: get_val("reducedMotion")?
                .as_bool()
                .unwrap_or(defaults.reduced_motion),
            ai_processing_enabled: get_val("aiProcessingEnabled")?
                .as_bool()
                .unwrap_or(defaults.ai_processing_enabled),
            low_resource_mode: get_val("lowResourceMode")?
                .as_bool()
                .unwrap_or(defaults.low_resource_mode),
            auto_restore_last_lesson: get_val("autoRestoreLastLesson")?
                .as_bool()
                .unwrap_or(defaults.auto_restore_last_lesson),
            portable_vault_sync_enabled: get_val("portableVaultSyncEnabled")?
                .as_bool()
                .unwrap_or(defaults.portable_vault_sync_enabled),
            auto_detect_external_drives: get_val("autoDetectExternalDrives")?
                .as_bool()
                .unwrap_or(defaults.auto_detect_external_drives),
            autoplay_next: get_val("autoplayNext")?
                .as_bool()
                .unwrap_or(defaults.autoplay_next),
            playback_speed: get_val("playbackSpeed")?
                .as_f64()
                .unwrap_or(defaults.playback_speed)
                .clamp(0.5, 3.0),
            playback_volume: get_val("playbackVolume")?
                .as_f64()
                .unwrap_or(defaults.playback_volume)
                .clamp(0.0, 1.0),
            subtitles_enabled: get_val("subtitlesEnabled")?
                .as_bool()
                .unwrap_or(defaults.subtitles_enabled),
            side_panel_open: get_val("sidePanelOpen")?
                .as_bool()
                .unwrap_or(defaults.side_panel_open),
            launch_count: get_val("launchCount")?
                .as_u64()
                .map(|v| v.min(u32::MAX as u64) as u32)
                .unwrap_or(defaults.launch_count),
            support_snoozed_until: get_val("supportSnoozedUntil")?
                .as_i64()
                .unwrap_or(defaults.support_snoozed_until),
            auto_audio_sync: get_val("autoAudioSync")?
                .as_bool()
                .unwrap_or(defaults.auto_audio_sync),
            audio_sync_trims: serde_json::from_value(get_val("audioSyncTrims")?)
                .unwrap_or_else(|_| defaults.audio_sync_trims.clone()),
        })
    }

    pub fn save_settings(&self, settings: &AppSettingsPayload) -> Result<()> {
        let connection = self.connection.lock();
        let pairs: Vec<(&str, Value)> = vec![
            ("locale", Value::String(settings.locale.clone())),
            (
                "completionThresholdPercent",
                Value::from(settings.completion_threshold_percent.clamp(70, 99)),
            ),
            (
                "internetEnrichmentEnabled",
                Value::from(settings.internet_enrichment_enabled),
            ),
            (
                "offlineModeEnabled",
                Value::from(settings.offline_mode_enabled),
            ),
            (
                "thumbnailQuality",
                Value::String(settings.thumbnail_quality.clone()),
            ),
            ("modelName", Value::String(settings.model_name.clone())),
            (
                "coverEnrichmentProvider",
                Value::String(settings.cover_enrichment_provider.clone()),
            ),
            ("cardDensity", Value::String(settings.card_density.clone())),
            ("reducedMotion", Value::from(settings.reduced_motion)),
            (
                "aiProcessingEnabled",
                Value::from(settings.ai_processing_enabled),
            ),
            ("lowResourceMode", Value::from(settings.low_resource_mode)),
            (
                "autoRestoreLastLesson",
                Value::from(settings.auto_restore_last_lesson),
            ),
            (
                "portableVaultSyncEnabled",
                Value::from(settings.portable_vault_sync_enabled),
            ),
            (
                "autoDetectExternalDrives",
                Value::from(settings.auto_detect_external_drives),
            ),
            ("autoplayNext", Value::from(settings.autoplay_next)),
            (
                "playbackSpeed",
                Value::from(settings.playback_speed.clamp(0.5, 3.0)),
            ),
            (
                "playbackVolume",
                Value::from(settings.playback_volume.clamp(0.0, 1.0)),
            ),
            ("subtitlesEnabled", Value::from(settings.subtitles_enabled)),
            ("sidePanelOpen", Value::from(settings.side_panel_open)),
            ("launchCount", Value::from(settings.launch_count)),
            ("supportSnoozedUntil", Value::from(settings.support_snoozed_until)),
            ("autoAudioSync", Value::from(settings.auto_audio_sync)),
            (
                "audioSyncTrims",
                serde_json::to_value(&settings.audio_sync_trims).unwrap_or(Value::Null),
            ),
        ];

        for (key, val) in pairs {
            upsert_setting_json(&connection, key, &val)?;
        }
        Ok(())
    }

    pub fn get_license_state(&self) -> Result<LicenseStatePayload> {
        let connection = self.connection.lock();
        let public_key_ready = public_key_configured();
        let trial_days = get_setting_json(&connection, "licenseTrialDays")?
            .and_then(|value| value.as_i64())
            .unwrap_or(14);

        let activated_at = get_setting_json(&connection, "licenseActivatedAt")?
            .and_then(|value| value.as_str().map(str::to_string));
        let activation_mode = get_setting_json(&connection, "licenseActivationMode")?
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_else(|| "community".to_string());
        let token_last4 = get_setting_json(&connection, "licenseTokenLast4")?
            .and_then(|value| value.as_str().map(str::to_string));
        let trial_started_at = get_setting_json(&connection, "trialStartedAt")?
            .and_then(|value| value.as_str().map(str::to_string));
        let trial_ends_at = get_setting_json(&connection, "trialEndsAt")?
            .and_then(|value| value.as_str().map(str::to_string));
        let now = Utc::now();

        if let Some(payload) = get_setting_json(&connection, "licensePayload")? {
            let claims: LicenseClaims = serde_json::from_value(payload)?;
            let not_before = claims
                .not_before
                .as_deref()
                .map(|value| parse_timestamp(value, "notBefore"))
                .transpose()?;
            let expires_at = claims
                .expires_at
                .as_deref()
                .map(|value| parse_timestamp(value, "expiresAt"))
                .transpose()?;
            let status = if not_before.is_some_and(|nb| now < nb) {
                "pending".to_string()
            } else if expires_at.is_some_and(|ex| now > ex) {
                "expired".to_string()
            } else {
                "active".to_string()
            };

            let grace_message = if status == "expired" {
                Some("La licencia expiro. La aplicacion sigue funcionando en modo local.".to_string())
            } else if status == "pending" {
                Some("La licencia aun no entra en vigencia.".to_string())
            } else {
                None
            };

            return Ok(LicenseStatePayload {
                edition: edition_label_from_tier(&claims.tier),
                status,
                activation_mode,
                license_id: Some(claims.license_id),
                licensed_to: Some(claims.licensed_to),
                email: Some(claims.email),
                company: claims.company,
                issued_at: Some(claims.issued_at),
                expires_at: claims.expires_at,
                activated_at,
                trial_started_at: trial_started_at.clone(),
                trial_ends_at: trial_ends_at.clone(),
                trial_days_remaining: None,
                grace_message,
                features: features_for_tier(&claims.tier, &claims.features),
                public_key_configured: public_key_ready,
                can_start_trial: trial_started_at.is_none(),
                token_last4,
            });
        }

        if let (Some(started_at), Some(ends_at)) = (trial_started_at.clone(), trial_ends_at.clone())
        {
            let ends_at_dt = parse_timestamp(&ends_at, "trialEndsAt")?;
            let status = if now <= ends_at_dt {
                "trial"
            } else {
                "community"
            };
            let trial_days_remaining = if now <= ends_at_dt {
                let remaining = ends_at_dt - now;
                Some((remaining.num_hours() / 24) + i64::from(remaining.num_hours() % 24 != 0))
            } else {
                Some(0)
            };

            return Ok(LicenseStatePayload {
                edition: if status == "trial" {
                    "Professional Trial".to_string()
                } else {
                    "Community".to_string()
                },
                status: status.to_string(),
                activation_mode: "trial".to_string(),
                license_id: None,
                licensed_to: None,
                email: None,
                company: None,
                issued_at: Some(started_at.clone()),
                expires_at: Some(ends_at.clone()),
                activated_at: Some(started_at.clone()),
                trial_started_at: Some(started_at),
                trial_ends_at: Some(ends_at),
                trial_days_remaining,
                grace_message: if status == "community" {
                    Some("La prueba profesional termino. Puedes seguir usando OrganiCursos en modo Community.".to_string())
                } else {
                    Some(format!(
                        "Prueba profesional activa por {trial_days} dias con operacion 100% local."
                    ))
                },
                features: features_for_tier("professional", &[]),
                public_key_configured: public_key_ready,
                can_start_trial: false,
                token_last4: None,
            });
        }

        Ok(LicenseStatePayload {
            edition: "Community".to_string(),
            status: "community".to_string(),
            activation_mode: "community".to_string(),
            license_id: None,
            licensed_to: None,
            email: None,
            company: None,
            issued_at: None,
            expires_at: None,
            activated_at: None,
            trial_started_at: None,
            trial_ends_at: None,
            trial_days_remaining: None,
            grace_message: Some(
                "Modo Community activo (software libre MIT). Todas las funciones locales y portables estan disponibles."
                    .to_string(),
            ),
            features: features_for_tier("community", &[]),
            public_key_configured: public_key_ready,
            can_start_trial: true,
            token_last4: None,
        })
    }

    pub fn activate_license_token(&self, token: &str) -> Result<LicenseStatePayload> {
        let claims = verify_license_token(token)?;
        let connection = self.connection.lock();
        let now = Utc::now().to_rfc3339();

        upsert_setting_json(&connection, "licensePayload", &serde_json::to_value(&claims)?)?;
        upsert_setting_json(&connection, "licenseActivatedAt", &Value::String(now))?;
        upsert_setting_json(
            &connection,
            "licenseActivationMode",
            &Value::String("signed-token".to_string()),
        )?;
        upsert_setting_json(
            &connection,
            "licenseTokenLast4",
            &Value::String(token_last4(token).unwrap_or_else(|| "0000".to_string())),
        )?;
        delete_setting(&connection, "trialStartedAt")?;
        delete_setting(&connection, "trialEndsAt")?;
        drop(connection);
        self.get_license_state()
    }

    pub fn clear_license_activation(&self) -> Result<LicenseStatePayload> {
        let connection = self.connection.lock();
        for key in [
            "licensePayload",
            "licenseActivatedAt",
            "licenseActivationMode",
            "licenseTokenLast4",
            "trialStartedAt",
            "trialEndsAt",
        ] {
            delete_setting(&connection, key)?;
        }
        drop(connection);
        self.get_license_state()
    }

    pub fn start_license_trial(&self) -> Result<LicenseStatePayload> {
        let connection = self.connection.lock();
        if get_setting_json(&connection, "licensePayload")?.is_some() {
            return Err(anyhow!("Ya existe una licencia firmada activa."));
        }
        if get_setting_json(&connection, "trialStartedAt")?.is_some() {
            return Err(anyhow!("La prueba profesional ya fue iniciada en este equipo."));
        }

        let trial_days = get_setting_json(&connection, "licenseTrialDays")?
            .and_then(|value| value.as_i64())
            .unwrap_or(14);
        let now = Utc::now();
        let ends_at = now + Duration::days(trial_days);

        upsert_setting_json(
            &connection,
            "trialStartedAt",
            &Value::String(now.to_rfc3339()),
        )?;
        upsert_setting_json(
            &connection,
            "trialEndsAt",
            &Value::String(ends_at.to_rfc3339()),
        )?;
        upsert_setting_json(
            &connection,
            "licenseActivationMode",
            &Value::String("trial".to_string()),
        )?;
        drop(connection);
        self.get_license_state()
    }

    pub fn get_operational_profile(&self, toolchain: &MediaToolchain) -> OperationalProfilePayload {
        OperationalProfilePayload {
            product_name: PRODUCT_NAME.to_string(),
            version: APP_VERSION.to_string(),
            identifier: PRODUCT_IDENTIFIER.to_string(),
            platform: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            app_data_dir: self.paths.data_dir.to_string_lossy().to_string(),
            cache_dir: self.paths.cache_dir.to_string_lossy().to_string(),
            database_path: self.path.to_string_lossy().to_string(),
            vector_enabled: self.vector_enabled,
            ffmpeg_available: toolchain.ffmpeg.is_some(),
            ffprobe_available: toolchain.ffprobe.is_some(),
            mpv_available: toolchain.mpv.is_some(),
            license_public_key_configured: public_key_configured(),
            portable_mode: self.portable_mode,
        }
    }

    pub fn create_embedding_placeholders_for_search_documents(&self) -> Result<()> {
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT c.id,
                    c.title,
                    trim(
                      COALESCE(c.subtitle || char(10), '') ||
                      COALESCE(c.description || char(10), '') ||
                      COALESCE((SELECT group_concat(s.title, char(10)) FROM course_sections s WHERE s.course_id = c.id), '') || char(10) ||
                      COALESCE((SELECT group_concat(l.title, char(10)) FROM lessons l WHERE l.course_id = c.id), '') || char(10) ||
                      COALESCE((SELECT group_concat(substr(a.extracted_text, 1, 360), char(10)) FROM lesson_assets a WHERE a.course_id = c.id AND a.extracted_text IS NOT NULL), '') || char(10) ||
                      COALESCE((SELECT group_concat(substr(l.subtitles_text, 1, 360), char(10)) FROM lessons l WHERE l.course_id = c.id AND l.subtitles_text IS NOT NULL), '')
                    ) AS body
             FROM courses c",
        )?;
        let course_rows: Vec<(i64, String, String)> = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        for (course_id, title, body) in course_rows {
            let content_hash = blake3::hash(format!("{title}\n{body}").as_bytes())
                .to_hex()
                .to_string();
            connection.execute(
                "INSERT INTO search_documents(entity_type, entity_id, course_id, lesson_id, title, body, source_kind, content_hash)
                 VALUES ('course', ?1, ?1, NULL, ?2, ?3, 'course-catalog', ?4)
                 ON CONFLICT(entity_type, entity_id, source_kind) DO UPDATE SET
                    title = excluded.title,
                    body = excluded.body,
                    content_hash = excluded.content_hash,
                    updated_at = CURRENT_TIMESTAMP",
                params![course_id, title, body, content_hash],
            )?;
        }

        connection.execute(
            "INSERT INTO embeddings(entity_type, entity_id, course_id, chunk_index, model_name, dimensions, content_hash)
             SELECT entity_type, entity_id, course_id, 0, ?1, 384, content_hash
             FROM search_documents
             ON CONFLICT(entity_type, entity_id, chunk_index, model_name) DO UPDATE SET
               content_hash = excluded.content_hash,
               updated_at = CURRENT_TIMESTAMP",
            params![MODEL_NAME],
        )?;
        Ok(())
    }

    pub fn list_pending_embeddings(&self, limit: i64) -> Result<Vec<PendingEmbeddingRow>> {
        let connection = self.connection.lock();
        let mut stmt = connection.prepare(
            "SELECT e.id, e.entity_type, e.entity_id, e.course_id,
                    sd.title || char(10) || sd.body AS text
             FROM embeddings e
             INNER JOIN search_documents sd
               ON sd.entity_type = e.entity_type AND sd.entity_id = e.entity_id
             LEFT JOIN embeddings_store es ON es.embedding_id = e.id
             WHERE e.model_name = ?1
               AND (es.embedding_id IS NULL OR es.updated_at < e.updated_at)
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![MODEL_NAME, limit], |row| {
            Ok(PendingEmbeddingRow {
                embedding_id: row.get(0)?,
                entity_type: row.get(1)?,
                entity_id: row.get(2)?,
                course_id: row.get(3)?,
                text: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn store_embedding_blobs(
        &self,
        batch: &[(i64, Option<i64>, String, String, String, Vec<u8>)],
    ) -> Result<()> {
        let connection = self.connection.lock();
        let tx = connection.unchecked_transaction()?;
        for (embedding_id, course_id, entity_type, model_name, excerpt, blob) in batch {
            tx.execute(
                "INSERT OR REPLACE INTO embeddings_store(
                    embedding_id, course_id, entity_type, model_name, vector_blob, excerpt, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, CURRENT_TIMESTAMP)",
                params![embedding_id, course_id, entity_type, model_name, blob, excerpt],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_pending_course_ai_documents(&self, limit: i64) -> Result<Vec<PendingCourseAiDocument>> {
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT c.id, c.title,
                    COALESCE(c.category, cam.inferred_category),
                    COALESCE(c.difficulty, cam.inferred_difficulty),
                    COALESCE(c.description, cam.suggested_description),
                    sd.content_hash,
                    trim(sd.title || char(10) || sd.body) AS text,
                    c.lesson_count, c.total_duration_seconds
             FROM courses c
             INNER JOIN search_documents sd
                ON sd.entity_type = 'course' AND sd.entity_id = c.id AND sd.source_kind = 'course-catalog'
             LEFT JOIN course_ai_metadata cam ON cam.course_id = c.id
             WHERE cam.course_id IS NULL
                OR cam.content_hash <> sd.content_hash
                OR cam.model_name <> ?1
             ORDER BY c.updated_at DESC
             LIMIT ?2",
        )?;
        let rows = statement.query_map(params![MODEL_NAME, limit], map_pending_course_ai_document)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn list_course_ai_documents(&self) -> Result<Vec<PendingCourseAiDocument>> {
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT c.id, c.title,
                    COALESCE(c.category, cam.inferred_category),
                    COALESCE(c.difficulty, cam.inferred_difficulty),
                    COALESCE(c.description, cam.suggested_description),
                    sd.content_hash,
                    trim(sd.title || char(10) || sd.body) AS text,
                    c.lesson_count, c.total_duration_seconds
             FROM courses c
             INNER JOIN search_documents sd
                ON sd.entity_type = 'course' AND sd.entity_id = c.id AND sd.source_kind = 'course-catalog'
             LEFT JOIN course_ai_metadata cam ON cam.course_id = c.id
             ORDER BY c.updated_at DESC",
        )?;
        let rows = statement.query_map([], map_pending_course_ai_document)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn upsert_course_insights(&self, insights: Vec<CourseInsightWriteInput>) -> Result<()> {
        let connection = self.connection.lock();
        let transaction = connection.unchecked_transaction()?;

        for insight in insights {
            transaction.execute(
                "INSERT INTO course_ai_metadata(
                    course_id, inferred_title, inferred_category, inferred_difficulty,
                    suggested_description, inference_confidence, model_name, content_hash, evidence_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(course_id) DO UPDATE SET
                    inferred_title = excluded.inferred_title,
                    inferred_category = excluded.inferred_category,
                    inferred_difficulty = excluded.inferred_difficulty,
                    suggested_description = excluded.suggested_description,
                    inference_confidence = excluded.inference_confidence,
                    model_name = excluded.model_name,
                    content_hash = excluded.content_hash,
                    evidence_json = excluded.evidence_json,
                    updated_at = CURRENT_TIMESTAMP",
                params![
                    insight.course_id,
                    insight.inferred_title,
                    insight.inferred_category,
                    insight.inferred_difficulty,
                    insight.suggested_description,
                    insight.inference_confidence,
                    insight.model_name,
                    insight.content_hash,
                    insight.evidence_json.map(|value| value.to_string()),
                ],
            )?;

            transaction.execute(
                "DELETE FROM course_tags WHERE course_id = ?1 AND source = 'ai'",
                params![insight.course_id],
            )?;

            for (tag_name, confidence) in insight.tags {
                transaction.execute(
                    "INSERT OR IGNORE INTO tags(name, kind) VALUES (?1, 'system')",
                    params![tag_name],
                )?;
                transaction.execute(
                    "INSERT INTO course_tags(course_id, tag_id, source, confidence)
                     VALUES (?1, (SELECT id FROM tags WHERE name = ?2), 'ai', ?3)
                     ON CONFLICT(course_id, tag_id) DO UPDATE SET
                        source = 'ai',
                        confidence = excluded.confidence",
                    params![insight.course_id, tag_name, confidence],
                )?;
            }
        }

        transaction.commit()?;
        Ok(())
    }

    pub fn replace_similarity_candidates(
        &self,
        candidates: Vec<SimilarityCandidateInput>,
    ) -> Result<()> {
        let connection = self.connection.lock();
        let transaction = connection.unchecked_transaction()?;
        transaction.execute(
            "DELETE FROM course_similarity_candidates WHERE status = 'suggested'",
            [],
        )?;

        for candidate in candidates {
            let left = candidate.course_id.min(candidate.related_course_id);
            let right = candidate.course_id.max(candidate.related_course_id);
            if left == right {
                continue;
            }
            transaction.execute(
                "INSERT INTO course_similarity_candidates(
                    course_id, related_course_id, similarity, relation_kind, status, evidence_json
                 ) VALUES (?1, ?2, ?3, ?4, 'suggested', ?5)
                 ON CONFLICT(course_id, related_course_id) DO UPDATE SET
                    similarity = excluded.similarity,
                    relation_kind = excluded.relation_kind,
                    status = 'suggested',
                    evidence_json = excluded.evidence_json,
                    updated_at = CURRENT_TIMESTAMP",
                params![
                    left,
                    right,
                    candidate.similarity,
                    candidate.relation_kind,
                    candidate.evidence,
                ],
            )?;
        }

        transaction.commit()?;
        Ok(())
    }

    pub fn queue_job(
        &self,
        id: &str,
        kind: &str,
        target: Option<&str>,
        payload_json: Option<&str>,
    ) -> Result<()> {
        let connection = self.connection.lock();
        connection.execute(
            "INSERT INTO jobs(id, kind, status, target, payload_json) VALUES (?1, ?2, 'queued', ?3, ?4)",
            params![id, kind, target, payload_json],
        )?;
        Ok(())
    }

    pub fn set_job_running(&self, id: &str, message: Option<&str>) -> Result<()> {
        let connection = self.connection.lock();
        connection.execute(
            "UPDATE jobs
             SET status = 'running',
                 message = ?2,
                 progress = CASE WHEN progress > 0 THEN progress ELSE 0 END,
                 started_at = CURRENT_TIMESTAMP
             WHERE id = ?1",
            params![id, message],
        )?;
        Ok(())
    }

    pub fn set_job_progress(&self, id: &str, progress: f64, message: Option<&str>) -> Result<()> {
        let connection = self.connection.lock();
        connection.execute(
            "UPDATE jobs
             SET status = 'running',
                 progress = ?2,
                 message = COALESCE(?3, message)
             WHERE id = ?1",
            params![id, progress.clamp(0.0, 100.0), message],
        )?;
        Ok(())
    }

    pub fn set_job_finished(
        &self,
        id: &str,
        status: &str,
        message: Option<&str>,
        error: Option<&str>,
    ) -> Result<()> {
        let connection = self.connection.lock();
        connection.execute(
            "UPDATE jobs
             SET status = ?2,
                 message = ?3,
                 error_text = ?4,
                 progress = CASE WHEN ?2 = 'completed' THEN 100 ELSE progress END,
                 finished_at = CURRENT_TIMESTAMP
             WHERE id = ?1",
            params![id, status, message, error],
        )?;
        Ok(())
    }

    fn list_sections_for_course(&self, course_id: i64) -> Result<Vec<CourseSection>> {
        let (section_rows, orphan_lessons) = {
            let connection = self.connection.lock();
            let mut statement = connection.prepare(
                "SELECT id, course_id, title, position
                 FROM course_sections
                 WHERE course_id = ?1
                 ORDER BY position ASC, title ASC",
            )?;

            let section_rows = statement
                .query_map(params![course_id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;

            let orphan_lessons = {
                let mut statement = connection.prepare(
                    "SELECT l.id, l.course_id, l.section_id, COALESCE(l.lesson_uuid, ''), l.title, c.title,
                            l.relative_path, l.absolute_path, l.content_fingerprint, l.file_size_bytes,
                            l.duration_seconds, l.media_metadata_json,
                            COALESCE(lp.current_time_seconds, 0), COALESCE(lp.percent_complete, 0),
                            COALESCE(lp.playback_speed, 1.0), COALESCE(lp.volume, 1.0), lp.last_accessed_at, COALESCE(lp.completed, 0),
                            (SELECT absolute_path FROM lesson_assets WHERE lesson_id = l.id AND asset_kind = 'subtitle' LIMIT 1),
                            (SELECT thumbnail_path FROM lesson_assets WHERE lesson_id = l.id AND asset_kind = 'video' LIMIT 1)
                     FROM lessons l
                     INNER JOIN courses c ON c.id = l.course_id
                     LEFT JOIN lesson_progress lp ON lp.lesson_id = l.id
                     WHERE l.course_id = ?1 AND l.section_id IS NULL
                     ORDER BY l.position ASC, l.title ASC",
                )?;
                let rows = statement
                    .query_map(params![course_id], map_lesson_summary)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                rows
            };

            (section_rows, orphan_lessons)
        };

        let mut sections = Vec::new();
        for (id, course_id, title, position) in section_rows {
            sections.push(CourseSection {
                id,
                course_id,
                title,
                position,
                lessons: self.list_lessons_for_section(id)?,
            });
        }

        if !orphan_lessons.is_empty() {
            sections.insert(
                0,
                CourseSection {
                    id: -course_id,
                    course_id,
                    title: "Contenido principal".to_string(),
                    position: -1,
                    lessons: orphan_lessons,
                },
            );
        }

        Ok(sections)
    }

    fn list_lessons_for_section(&self, section_id: i64) -> Result<Vec<LessonSummary>> {
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT l.id, l.course_id, l.section_id, COALESCE(l.lesson_uuid, ''), l.title, c.title,
                    l.relative_path, l.absolute_path, l.content_fingerprint, l.file_size_bytes,
                    l.duration_seconds, l.media_metadata_json,
                    COALESCE(lp.current_time_seconds, 0), COALESCE(lp.percent_complete, 0),
                    COALESCE(lp.playback_speed, 1.0), COALESCE(lp.volume, 1.0), lp.last_accessed_at, COALESCE(lp.completed, 0),
                    (SELECT absolute_path FROM lesson_assets WHERE lesson_id = l.id AND asset_kind = 'subtitle' LIMIT 1),
                    (SELECT thumbnail_path FROM lesson_assets WHERE lesson_id = l.id AND asset_kind = 'video' LIMIT 1)
             FROM lessons l
             INNER JOIN courses c ON c.id = l.course_id
             LEFT JOIN lesson_progress lp ON lp.lesson_id = l.id
             WHERE l.section_id = ?1
             ORDER BY l.position ASC, l.title ASC",
        )?;
        let rows = statement.query_map(params![section_id], map_lesson_summary)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    fn list_assets_for_course(&self, course_id: i64) -> Result<Vec<LessonAssetRecord>> {
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT a.id, a.lesson_id, a.course_id, a.asset_kind, a.title, a.absolute_path, a.relative_path,
                    a.extension, a.file_size_bytes, a.extracted_text, a.thumbnail_path
             FROM lesson_assets a
             WHERE a.course_id = ?1 AND a.asset_kind <> 'video'
             ORDER BY CASE a.asset_kind
                WHEN 'pdf' THEN 0
                WHEN 'docx' THEN 1
                WHEN 'text' THEN 2
                WHEN 'subtitle' THEN 3
                WHEN 'archive' THEN 4
                ELSE 5
             END, a.relative_path ASC, a.title ASC",
        )?;
        let rows = statement.query_map(params![course_id], map_lesson_asset)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get_lesson(&self, lesson_id: i64) -> Result<LessonSummary> {
        let connection = self.connection.lock();
        Ok(connection.query_row(
            "SELECT l.id, l.course_id, l.section_id, COALESCE(l.lesson_uuid, ''), l.title, c.title,
                    l.relative_path, l.absolute_path, l.content_fingerprint, l.file_size_bytes,
                    l.duration_seconds, l.media_metadata_json,
                    COALESCE(lp.current_time_seconds, 0), COALESCE(lp.percent_complete, 0),
                    COALESCE(lp.playback_speed, 1.0), COALESCE(lp.volume, 1.0), lp.last_accessed_at, COALESCE(lp.completed, 0),
                    (SELECT absolute_path FROM lesson_assets WHERE lesson_id = l.id AND asset_kind = 'subtitle' LIMIT 1),
                    (SELECT thumbnail_path FROM lesson_assets WHERE lesson_id = l.id AND asset_kind = 'video' LIMIT 1)
             FROM lessons l
             INNER JOIN courses c ON c.id = l.course_id
             LEFT JOIN lesson_progress lp ON lp.lesson_id = l.id
             WHERE l.id = ?1",
            params![lesson_id],
            map_lesson_summary,
        )?)
    }

    fn list_notes_for_course(&self, course_id: i64) -> Result<Vec<NoteRecord>> {
        let connection = self.connection.lock();
        let mut statement = connection.prepare(
            "SELECT id, COALESCE(sync_uuid, ''), course_id, lesson_id, timestamp_seconds, body, created_at, updated_at
             FROM notes
             WHERE course_id = ?1
             ORDER BY created_at DESC",
        )?;
        let rows = statement.query_map(params![course_id], map_note)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }
}

// --- Portable Vault SQL Helpers ---

fn load_vault_notes_for_course(conn: &Connection, course_id: i64) -> Result<Vec<VaultNote>> {
    let mut stmt = conn.prepare(
        "SELECT COALESCE(sync_uuid, ''), timestamp_seconds, body, created_at, updated_at
         FROM notes WHERE course_id = ?1 AND lesson_id IS NULL",
    )?;
    let rows = stmt.query_map(params![course_id], |r| {
        Ok(VaultNote {
            sync_uuid: r.get(0)?,
            timestamp_seconds: r.get(1)?,
            body: r.get(2)?,
            created_at: r.get(3)?,
            updated_at: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

fn load_vault_notes_for_lesson(conn: &Connection, lesson_id: i64) -> Result<Vec<VaultNote>> {
    let mut stmt = conn.prepare(
        "SELECT COALESCE(sync_uuid, ''), timestamp_seconds, body, created_at, updated_at
         FROM notes WHERE lesson_id = ?1",
    )?;
    let rows = stmt.query_map(params![lesson_id], |r| {
        Ok(VaultNote {
            sync_uuid: r.get(0)?,
            timestamp_seconds: r.get(1)?,
            body: r.get(2)?,
            created_at: r.get(3)?,
            updated_at: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

fn load_vault_bookmarks_for_lesson(conn: &Connection, lesson_id: i64) -> Result<Vec<VaultBookmark>> {
    let mut stmt = conn.prepare(
        "SELECT COALESCE(sync_uuid, ''), timestamp_seconds, label, created_at
         FROM bookmarks WHERE lesson_id = ?1",
    )?;
    let rows = stmt.query_map(params![lesson_id], |r| {
        Ok(VaultBookmark {
            sync_uuid: r.get(0)?,
            timestamp_seconds: r.get(1)?,
            label: r.get(2)?,
            created_at: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

fn find_lesson_for_vault_entry(
    tx: &rusqlite::Transaction<'_>,
    library_id: i64,
    course_rel: &str,
    lesson_rel: &str,
    fingerprint: Option<&str>,
) -> Result<Option<(i64, i64)>> {
    // 1. Exact POSIX relative path inside course
    let by_path: Option<(i64, i64)> = tx
        .query_row(
            "SELECT l.id, l.course_id
             FROM lessons l
             INNER JOIN courses c ON c.id = l.course_id
             WHERE c.library_id = ?1
               AND c.relative_to_library = ?2
               AND l.relative_path = ?3
             LIMIT 1",
            params![library_id, course_rel, lesson_rel],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if by_path.is_some() {
        return Ok(by_path);
    }

    // 2. Match by cross-OS content fingerprint (works even if the file was renamed or moved!)
    if let Some(fp) = fingerprint.filter(|v| !v.is_empty()) {
        let by_fp: Option<(i64, i64)> = tx
            .query_row(
                "SELECT l.id, l.course_id
                 FROM lessons l
                 INNER JOIN courses c ON c.id = l.course_id
                 WHERE c.library_id = ?1 AND l.content_fingerprint = ?2
                 LIMIT 1",
                params![library_id, fp],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if by_fp.is_some() {
            return Ok(by_fp);
        }
    }

    // 3. Fallback: match lesson_rel alone inside library (covers single-course root added directly)
    let by_rel: Option<(i64, i64)> = tx
        .query_row(
            "SELECT l.id, l.course_id
             FROM lessons l
             INNER JOIN courses c ON c.id = l.course_id
             WHERE c.library_id = ?1 AND l.relative_path = ?2
             LIMIT 1",
            params![library_id, lesson_rel],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(by_rel)
}

fn find_lesson_in_course_for_vault(
    tx: &rusqlite::Transaction<'_>,
    course_id: i64,
    lesson_rel: &str,
    fingerprint: Option<&str>,
) -> Result<Option<i64>> {
    let by_path: Option<i64> = tx
        .query_row(
            "SELECT id FROM lessons WHERE course_id = ?1 AND relative_path = ?2 LIMIT 1",
            params![course_id, lesson_rel],
            |r| r.get(0),
        )
        .optional()?;
    if by_path.is_some() {
        return Ok(by_path);
    }
    if let Some(fp) = fingerprint.filter(|v| !v.is_empty()) {
        let by_fp: Option<i64> = tx
            .query_row(
                "SELECT id FROM lessons WHERE course_id = ?1 AND content_fingerprint = ?2 LIMIT 1",
                params![course_id, fp],
                |r| r.get(0),
            )
            .optional()?;
        return Ok(by_fp);
    }
    Ok(None)
}

fn merge_vault_lesson_progress(
    tx: &rusqlite::Transaction<'_>,
    lesson_id: i64,
    course_id: i64,
    incoming: &VaultLessonState,
) -> Result<bool> {
    let existing: Option<(i64, bool, Option<String>, String)> = tx
        .query_row(
            "SELECT current_time_seconds, completed, last_accessed_at, updated_at
             FROM lesson_progress WHERE lesson_id = ?1",
            params![lesson_id],
            |r| Ok((r.get(0)?, r.get::<_, i64>(1)? == 1, r.get(2)?, r.get(3)?)),
        )
        .optional()?;

    let should_apply = match existing {
        None => incoming.current_time_seconds > 0 || incoming.completed || incoming.last_accessed_at.is_some(),
        Some((cur_time, cur_done, cur_accessed, cur_updated)) => {
            let inc_ts = incoming.last_accessed_at.as_deref().or(Some(&incoming.updated_at));
            let cur_ts = cur_accessed.as_deref().or(Some(&cur_updated));
            let inc_newer = is_timestamp_newer(inc_ts, cur_ts);
            let cur_newer = is_timestamp_newer(cur_ts, inc_ts);
            inc_newer
                || (!cur_newer
                    && (incoming.current_time_seconds > cur_time || (incoming.completed && !cur_done)))
        }
    };

    if !should_apply {
        return Ok(false);
    }

    let accessed = incoming
        .last_accessed_at
        .as_deref()
        .unwrap_or(&incoming.updated_at);

    tx.execute(
        "INSERT INTO lesson_progress(
            lesson_id, current_time_seconds, percent_complete, playback_speed, volume,
            completed, last_accessed_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(lesson_id) DO UPDATE SET
            current_time_seconds = excluded.current_time_seconds,
            percent_complete = excluded.percent_complete,
            playback_speed = excluded.playback_speed,
            volume = excluded.volume,
            completed = excluded.completed,
            last_accessed_at = excluded.last_accessed_at,
            updated_at = excluded.updated_at",
        params![
            lesson_id,
            incoming.current_time_seconds,
            incoming.percent_complete,
            incoming.playback_speed,
            incoming.volume,
            incoming.completed,
            accessed,
            incoming.updated_at,
        ],
    )?;

    let course_last: Option<String> = tx
        .query_row(
            "SELECT last_viewed_at FROM courses WHERE id = ?1",
            params![course_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if is_timestamp_newer(Some(accessed), course_last.as_deref()) {
        tx.execute(
            "UPDATE courses SET last_viewed_at = ?2, last_lesson_id = ?3 WHERE id = ?1",
            params![course_id, accessed, lesson_id],
        )?;
    }

    Ok(true)
}

fn upsert_vault_note(
    tx: &rusqlite::Transaction<'_>,
    course_id: Option<i64>,
    lesson_id: Option<i64>,
    note: &VaultNote,
) -> Result<()> {
    let existing: Option<(i64, String)> = tx
        .query_row(
            "SELECT id, updated_at FROM notes WHERE sync_uuid = ?1 LIMIT 1",
            params![note.sync_uuid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;

    match existing {
        Some((id, cur_updated)) => {
            if is_timestamp_newer(Some(&note.updated_at), Some(&cur_updated)) {
                tx.execute(
                    "UPDATE notes SET body = ?2, timestamp_seconds = ?3, updated_at = ?4 WHERE id = ?1",
                    params![id, note.body, note.timestamp_seconds, note.updated_at],
                )?;
            }
        }
        None => {
            tx.execute(
                "INSERT INTO notes(sync_uuid, course_id, lesson_id, timestamp_seconds, body, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    note.sync_uuid,
                    course_id,
                    lesson_id,
                    note.timestamp_seconds,
                    note.body,
                    note.created_at,
                    note.updated_at,
                ],
            )?;
        }
    }
    Ok(())
}

fn upsert_vault_bookmark(
    tx: &rusqlite::Transaction<'_>,
    lesson_id: i64,
    bm: &VaultBookmark,
) -> Result<()> {
    let exists: Option<i64> = tx
        .query_row(
            "SELECT id FROM bookmarks
             WHERE sync_uuid = ?1
                OR (lesson_id = ?2 AND timestamp_seconds = ?3 AND COALESCE(label, '') = COALESCE(?4, ''))
             LIMIT 1",
            params![bm.sync_uuid, lesson_id, bm.timestamp_seconds, bm.label],
            |r| r.get(0),
        )
        .optional()?;

    if exists.is_none() {
        tx.execute(
            "INSERT INTO bookmarks(sync_uuid, lesson_id, timestamp_seconds, label, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                bm.sync_uuid,
                lesson_id,
                bm.timestamp_seconds,
                bm.label,
                bm.created_at,
            ],
        )?;
    }
    Ok(())
}

fn apply_vault_last_session(
    tx: &rusqlite::Transaction<'_>,
    library_id: i64,
    library_uuid: &str,
    ls: &VaultLastSession,
) -> Result<()> {
    let current_updated: Option<String> = tx
        .query_row("SELECT updated_at FROM app_session WHERE id = 1", [], |r| {
            r.get(0)
        })
        .optional()?;

    if !is_timestamp_newer(Some(&ls.updated_at), current_updated.as_deref()) {
        return Ok(());
    }

    let matched = find_lesson_for_vault_entry(
        tx,
        library_id,
        &ls.course_rel_path,
        &ls.lesson_rel_path,
        ls.content_fingerprint.as_deref(),
    )?;

    if let Some((lesson_id, course_id)) = matched {
        tx.execute(
            "INSERT INTO app_session(
                id, lesson_id, course_id, library_uuid, course_rel_path, lesson_rel_path,
                content_fingerprint, current_time_seconds, playback_speed, volume, updated_at
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
                lesson_id = excluded.lesson_id,
                course_id = excluded.course_id,
                library_uuid = excluded.library_uuid,
                course_rel_path = excluded.course_rel_path,
                lesson_rel_path = excluded.lesson_rel_path,
                content_fingerprint = excluded.content_fingerprint,
                current_time_seconds = excluded.current_time_seconds,
                playback_speed = excluded.playback_speed,
                volume = excluded.volume,
                updated_at = excluded.updated_at",
            params![
                lesson_id,
                course_id,
                library_uuid,
                ls.course_rel_path,
                ls.lesson_rel_path,
                ls.content_fingerprint,
                ls.current_time_seconds,
                ls.speed,
                ls.volume,
                ls.updated_at,
            ],
        )?;
    }
    Ok(())
}

// --- Row Mappers & Utilities ---

fn normalize_canonical_path(path: &str) -> String {
    path.replace('\\', "/").trim_end_matches('/').to_string()
}

fn derive_relative_after_prefix(path: &str, prefix_canonical: &str) -> String {
    let norm = normalize_canonical_path(path);
    if let Some(rest) = norm.strip_prefix(prefix_canonical) {
        return rest.trim_start_matches('/').to_string();
    }
    // Case-insensitive fallback for Windows drive letters / NTFS / exFAT paths
    let norm_lower = norm.to_ascii_lowercase();
    let prefix_lower = prefix_canonical.to_ascii_lowercase();
    if norm_lower.starts_with(&prefix_lower) && norm.is_char_boundary(prefix_canonical.len()) {
        return norm[prefix_canonical.len()..]
            .trim_start_matches('/')
            .to_string();
    }
    String::new()
}

fn sanitize_fts_query(raw: &str) -> String {
    let tokens: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric())
        .filter(|tok| tok.len() >= 2)
        .map(|tok| format!("\"{}\"*", tok.replace('"', "")))
        .collect();
    tokens.join(" OR ")
}

fn map_course_card(row: &Row<'_>) -> rusqlite::Result<CourseCard> {
    let root_path: String = row.get(4)?;
    Ok(CourseCard {
        id: row.get(0)?,
        library_id: row.get(1)?,
        course_uuid: row.get(2)?,
        relative_to_library: row.get(3)?,
        is_available: availability::dir_available(&root_path),
        root_path,
        title: row.get(5)?,
        subtitle: row.get(6)?,
        cover_path: row.get(7)?,
        category: row.get(8)?,
        difficulty: row.get(9)?,
        inferred_title: row.get(10)?,
        inferred_category: row.get(11)?,
        inferred_difficulty: row.get(12)?,
        suggested_description: row.get(13)?,
        inference_confidence: row.get(14)?,
        lesson_count: row.get(15)?,
        total_duration_seconds: row.get(16)?,
        progress_percent: row.get(17)?,
        last_lesson_id: row.get(18)?,
        last_viewed_at: row.get(19)?,
        is_favorite: row.get::<_, i64>(20)? == 1,
        kind: row.get(21)?,
        custom_cover: row.get::<_, i64>(22)? == 1,
    })
}

fn map_tag_suggestion(row: &Row<'_>) -> rusqlite::Result<TagSuggestion> {
    Ok(TagSuggestion {
        name: row.get(0)?,
        confidence: row.get(1)?,
        source: row.get(2)?,
    })
}

fn map_course_similarity(row: &Row<'_>) -> rusqlite::Result<CourseSimilarityRecord> {
    let related_root: String = row.get(10)?;
    Ok(CourseSimilarityRecord {
        course_id: row.get(0)?,
        related_course_id: row.get(1)?,
        similarity: row.get(2)?,
        relation_kind: row.get(3)?,
        status: row.get(4)?,
        evidence: row.get(5)?,
        related_course: CourseCard {
            id: row.get(6)?,
            library_id: row.get(7)?,
            course_uuid: row.get(8)?,
            relative_to_library: row.get(9)?,
            is_available: availability::dir_available(&related_root),
            root_path: related_root,
            title: row.get(11)?,
            subtitle: row.get(12)?,
            cover_path: row.get(13)?,
            category: row.get(14)?,
            difficulty: row.get(15)?,
            inferred_title: row.get(16)?,
            inferred_category: row.get(17)?,
            inferred_difficulty: row.get(18)?,
            suggested_description: row.get(19)?,
            inference_confidence: row.get(20)?,
            lesson_count: row.get(21)?,
            total_duration_seconds: row.get(22)?,
            progress_percent: row.get(23)?,
            last_lesson_id: row.get(24)?,
            last_viewed_at: row.get(25)?,
            is_favorite: row.get::<_, i64>(26)? == 1,
            kind: row.get(27)?,
            custom_cover: row.get::<_, i64>(28)? == 1,
        },
    })
}

fn map_lesson_summary(row: &Row<'_>) -> rusqlite::Result<LessonSummary> {
    let absolute_path: String = row.get(7)?;
    let media_info = row
        .get::<_, Option<String>>(11)?
        .and_then(|raw| serde_json::from_str::<MediaInfo>(&raw).ok());
    Ok(LessonSummary {
        id: row.get(0)?,
        course_id: row.get(1)?,
        section_id: row.get(2)?,
        lesson_uuid: row.get(3)?,
        title: row.get(4)?,
        course_title: row.get(5)?,
        relative_path: row.get(6)?,
        is_available: availability::file_available(&absolute_path),
        absolute_path,
        content_fingerprint: row.get(8)?,
        file_size_bytes: row.get(9)?,
        duration_seconds: row.get(10)?,
        progress_seconds: row.get(12)?,
        progress_percent: row.get(13)?,
        speed: row.get(14)?,
        volume: row.get(15)?,
        last_viewed_at: row.get(16)?,
        completed: row.get::<_, i64>(17)? == 1,
        subtitle_path: row.get(18)?,
        thumbnail_path: row.get(19)?,
        media_info,
    })
}

fn map_lesson_asset(row: &Row<'_>) -> rusqlite::Result<LessonAssetRecord> {
    let extracted_text = row.get::<_, Option<String>>(9)?;
    let preview = extracted_text
        .clone()
        .map(|text| text.chars().take(180).collect::<String>());
    Ok(LessonAssetRecord {
        id: row.get(0)?,
        lesson_id: row.get(1)?,
        course_id: row.get(2)?,
        asset_kind: row.get(3)?,
        title: row.get(4)?,
        absolute_path: row.get(5)?,
        relative_path: row.get(6)?,
        extension: row.get(7)?,
        file_size_bytes: row.get(8)?,
        extracted_text_preview: preview,
        extracted_text,
        thumbnail_path: row.get(10)?,
    })
}

fn map_note(row: &Row<'_>) -> rusqlite::Result<NoteRecord> {
    Ok(NoteRecord {
        id: row.get(0)?,
        sync_uuid: row.get(1)?,
        course_id: row.get(2)?,
        lesson_id: row.get(3)?,
        timestamp_seconds: row.get(4)?,
        body: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn map_bookmark(row: &Row<'_>) -> rusqlite::Result<BookmarkRecord> {
    Ok(BookmarkRecord {
        id: row.get(0)?,
        sync_uuid: row.get(1)?,
        lesson_id: row.get(2)?,
        timestamp_seconds: row.get(3)?,
        label: row.get(4)?,
        created_at: row.get(5)?,
    })
}

fn map_cover_candidate(row: &Row<'_>) -> rusqlite::Result<CoverCandidateRecord> {
    Ok(CoverCandidateRecord {
        id: row.get(0)?,
        course_id: row.get(1)?,
        source: row.get(2)?,
        local_path: row.get(3)?,
        remote_url: row.get(4)?,
        attribution: row.get(5)?,
        score: row.get(6)?,
        status: row.get(7)?,
        selected_at: row.get(8)?,
    })
}

fn map_pending_course_ai_document(row: &Row<'_>) -> rusqlite::Result<PendingCourseAiDocument> {
    Ok(PendingCourseAiDocument {
        course_id: row.get(0)?,
        title: row.get(1)?,
        current_category: row.get(2)?,
        current_difficulty: row.get(3)?,
        existing_description: row.get(4)?,
        content_hash: row.get(5)?,
        text: row.get(6)?,
        lesson_count: row.get(7)?,
        total_duration_seconds: row.get(8)?,
    })
}

fn ensure_directory_available(path: &str) -> Result<()> {
    let value = Path::new(path);
    let metadata = value.metadata().map_err(|_| {
        anyhow!(
            "La carpeta seleccionada no esta disponible. Verifica que el disco externo o memoria siga conectado."
        )
    })?;
    if !metadata.is_dir() {
        return Err(anyhow!(
            "La ruta seleccionada no es una carpeta valida para biblioteca."
        ));
    }
    Ok(())
}

fn describe_directory_availability(path: &str) -> (bool, Option<String>) {
    if availability::root_state(path) == Some(false) {
        return (
            false,
            Some("Unidad desconectada. Conéctala y se reanudará sola.".to_string()),
        );
    }
    let value = Path::new(path);
    match value.metadata() {
        Ok(metadata) if metadata.is_dir() => (true, None),
        Ok(_) => (
            false,
            Some("La ruta existe, pero ya no es una carpeta valida.".to_string()),
        ),
        Err(_) => (
            false,
            Some(
                "Unidad desconectada o movida. Conéctala y se revinculará sola."
                    .to_string(),
            ),
        ),
    }
}

fn get_setting_json(connection: &Connection, key: &str) -> Result<Option<Value>> {
    let raw: Option<String> = connection
        .query_row(
            "SELECT value_json FROM app_settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?;
    match raw {
        Some(val) => Ok(Some(serde_json::from_str(&val)?)),
        None => Ok(None),
    }
}

fn upsert_setting_json(connection: &Connection, key: &str, value: &Value) -> Result<()> {
    connection.execute(
        "INSERT INTO app_settings(key, value_json, updated_at) VALUES (?1, ?2, CURRENT_TIMESTAMP)
         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = CURRENT_TIMESTAMP",
        params![key, serde_json::to_string(value)?],
    )?;
    Ok(())
}

fn delete_setting(connection: &Connection, key: &str) -> Result<()> {
    connection.execute("DELETE FROM app_settings WHERE key = ?1", params![key])?;
    Ok(())
}

fn edition_label_from_tier(tier: &str) -> String {
    match tier.to_ascii_lowercase().as_str() {
        "professional" | "pro" => "Professional".to_string(),
        "team" | "studio" => "Team".to_string(),
        "enterprise" => "Enterprise".to_string(),
        _ => "Community".to_string(),
    }
}

fn features_for_tier(tier: &str, explicit: &[String]) -> Vec<String> {
    if !explicit.is_empty() {
        return explicit.to_vec();
    }
    let mut base = vec![
        "Biblioteca local-first multiplataforma 100% Rust".to_string(),
        "Recuperacion portable en discos externos y memorias USB".to_string(),
        "Reproductor integrado con subtitulos y guardado automatico".to_string(),
        "Busqueda hibrida FTS5 + semantica local".to_string(),
        "Respaldos portables .organi".to_string(),
    ];
    if matches!(
        tier.to_ascii_lowercase().as_str(),
        "professional" | "pro" | "team" | "enterprise"
    ) {
        base.push("Uso comercial y soporte prioritario".to_string());
    }
    base
}

fn normalize_copy(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clamp_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect::<String>().trim().to_string()
}

fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn lower_sentence_start(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_lowercase(), chars.as_str()),
        None => String::new(),
    }
}

fn sentence_candidates(text: &str) -> Vec<String> {
    text.split(['.', '!', '?', '\n'])
        .map(normalize_copy)
        .filter(|chunk| chunk.len() >= 28)
        .collect()
}

fn build_text_preview(text: &str) -> Option<String> {
    let normalized = normalize_copy(text);
    if normalized.is_empty() {
        return None;
    }
    Some(clamp_chars(&normalized, 480))
}

fn build_text_highlights(text: Option<&str>, assets: &[LessonAssetRecord]) -> Vec<String> {
    if let Some(text) = text {
        let highlights: Vec<String> = sentence_candidates(text)
            .into_iter()
            .filter(|chunk| chunk.len() <= 180)
            .take(3)
            .collect();
        if !highlights.is_empty() {
            return highlights;
        }
    }
    assets
        .iter()
        .filter_map(|asset| {
            asset
                .extracted_text_preview
                .as_deref()
                .or(Some(asset.title.as_str()))
                .map(normalize_copy)
        })
        .filter(|chunk| !chunk.is_empty())
        .take(3)
        .collect()
}

fn build_lesson_summary(
    lesson_title: &str,
    section_title: Option<&str>,
    lesson_text: Option<&str>,
    assets: &[LessonAssetRecord],
) -> Option<String> {
    if let Some(text) = lesson_text {
        let mut seen = Vec::new();
        let candidates: Vec<String> = sentence_candidates(text)
            .into_iter()
            .filter(|chunk| chunk.len() >= 42)
            .filter(|chunk| {
                let lower = chunk.to_lowercase();
                if seen.contains(&lower) {
                    false
                } else {
                    seen.push(lower);
                    true
                }
            })
            .collect();
        if let Some(primary) = candidates.first() {
            let summary = if let Some(secondary) = candidates.get(1) {
                format!(
                    "Esta clase aborda {}. Despues profundiza en {}.",
                    lower_sentence_start(&clamp_chars(primary, 140)),
                    lower_sentence_start(&clamp_chars(secondary, 120))
                )
            } else {
                format!(
                    "Esta clase aborda {}.",
                    lower_sentence_start(&clamp_chars(primary, 170))
                )
            };
            let prefix = section_title
                .map(|s| format!("{}: ", sentence_case(&sanitize_display_name(s))))
                .unwrap_or_default();
            return Some(format!("{prefix}{summary}"));
        }
    }

    let support = assets
        .iter()
        .find_map(|a| a.extracted_text_preview.clone())
        .or_else(|| assets.first().map(|a| a.title.clone()))?;
    let prefix = section_title
        .map(|s| format!("{}: ", sentence_case(s)))
        .unwrap_or_default();
    Some(format!(
        "{prefix}Esta clase presenta {} y cuenta con material sobre {}.",
        lower_sentence_start(&clamp_chars(&normalize_copy(lesson_title), 120)),
        lower_sentence_start(&clamp_chars(&normalize_copy(&support), 120)),
    ))
}

fn set_lesson_completed_on(
    connection: &Connection,
    lesson_id: i64,
    completed: bool,
    now: &str,
) -> Result<()> {
    if completed {
        connection.execute(
            "INSERT INTO lesson_progress(
                lesson_id, current_time_seconds, percent_complete, playback_speed, volume,
                completed, last_accessed_at, updated_at
             ) VALUES (?1, 0, 100, 1.0, 1.0, 1, NULL, ?2)
             ON CONFLICT(lesson_id) DO UPDATE SET
                completed = 1,
                percent_complete = 100,
                updated_at = excluded.updated_at",
            params![lesson_id, now],
        )?;
    } else {
        connection.execute(
            "UPDATE lesson_progress
             SET completed = 0, percent_complete = 0, current_time_seconds = 0, updated_at = ?2
             WHERE lesson_id = ?1",
            params![lesson_id, now],
        )?;
    }
    Ok(())
}
