pub mod repositories;

use std::path::PathBuf;

use anyhow::Result;
use parking_lot::Mutex;
use rusqlite::{Connection, OpenFlags};
use uuid::Uuid;

use crate::storage::AppPaths;

pub struct Database {
    pub paths: AppPaths,
    pub path: PathBuf,
    pub connection: Mutex<Connection>,
    pub vector_enabled: bool,
    pub portable_mode: bool,
}

impl Database {
    pub fn open(paths: AppPaths) -> Result<Self> {
        let path = paths.database_path.clone();
        let connection = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "synchronous", "FULL")?;
        connection.pragma_update(None, "busy_timeout", 5000)?;

        run_migrations(&connection)?;
        ensure_portable_upgrade_columns(&connection)?;
        backfill_missing_uuids(&connection)?;
        backfill_legacy_course_relative_paths(&connection)?;
        backfill_legacy_last_session(&connection)?;
        recover_incomplete_jobs(&connection)?;

        let portable_mode = paths.portable_mode;
        Ok(Self {
            paths,
            path,
            connection: Mutex::new(connection),
            vector_enabled: true, // Always enabled in pure Rust!
            portable_mode,
        })
    }
}

fn run_migrations(connection: &Connection) -> Result<()> {
    let migrations = [
        include_str!("../../migrations/0001_init.sql"),
        include_str!("../../migrations/0002_search.sql"),
        include_str!("../../migrations/0003_ai.sql"),
        include_str!("../../migrations/0004_settings.sql"),
    ];

    for migration in migrations {
        connection.execute_batch(migration)?;
    }
    Ok(())
}

/// Safely upgrades any legacy v0.1.0 `atlas-courses.db` database that predates portable sync columns.
fn ensure_portable_upgrade_columns(connection: &Connection) -> Result<()> {
    let alters = [
        ("libraries", "library_uuid", "ALTER TABLE libraries ADD COLUMN library_uuid TEXT"),
        ("libraries", "volume_label", "ALTER TABLE libraries ADD COLUMN volume_label TEXT"),
        ("libraries", "portable_sync_enabled", "ALTER TABLE libraries ADD COLUMN portable_sync_enabled INTEGER NOT NULL DEFAULT 1"),
        ("libraries", "last_synced_at", "ALTER TABLE libraries ADD COLUMN last_synced_at TEXT"),
        ("courses", "course_uuid", "ALTER TABLE courses ADD COLUMN course_uuid TEXT"),
        ("courses", "relative_to_library", "ALTER TABLE courses ADD COLUMN relative_to_library TEXT NOT NULL DEFAULT ''"),
        ("courses", "last_lesson_id", "ALTER TABLE courses ADD COLUMN last_lesson_id INTEGER"),
        ("courses", "custom_title", "ALTER TABLE courses ADD COLUMN custom_title TEXT"),
        ("courses", "cover_source", "ALTER TABLE courses ADD COLUMN cover_source TEXT"),
        ("courses", "kind", "ALTER TABLE courses ADD COLUMN kind TEXT NOT NULL DEFAULT 'course'"),
        ("lessons", "lesson_uuid", "ALTER TABLE lessons ADD COLUMN lesson_uuid TEXT"),
        ("lessons", "content_fingerprint", "ALTER TABLE lessons ADD COLUMN content_fingerprint TEXT"),
        ("lessons", "file_size_bytes", "ALTER TABLE lessons ADD COLUMN file_size_bytes INTEGER NOT NULL DEFAULT 0"),
        ("notes", "sync_uuid", "ALTER TABLE notes ADD COLUMN sync_uuid TEXT"),
        ("bookmarks", "sync_uuid", "ALTER TABLE bookmarks ADD COLUMN sync_uuid TEXT"),
    ];

    for (table, column, sql) in alters {
        if !column_exists(connection, table, column)? {
            connection.execute(sql, [])?;
        }
    }

    connection.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_lessons_fingerprint ON lessons(content_fingerprint);
         CREATE INDEX IF NOT EXISTS idx_libraries_uuid ON libraries(library_uuid);
         CREATE INDEX IF NOT EXISTS idx_notes_sync_uuid ON notes(sync_uuid);
         CREATE INDEX IF NOT EXISTS idx_bookmarks_sync_uuid ON bookmarks(sync_uuid);",
    )?;
    Ok(())
}

fn column_exists(connection: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name.eq_ignore_ascii_case(column) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn backfill_missing_uuids(connection: &Connection) -> Result<()> {
    let tables = [
        ("libraries", "library_uuid"),
        ("courses", "course_uuid"),
        ("lessons", "lesson_uuid"),
        ("notes", "sync_uuid"),
        ("bookmarks", "sync_uuid"),
    ];
    for (table, col) in tables {
        let ids: Vec<i64> = {
            let mut stmt = connection
                .prepare(&format!("SELECT id FROM {table} WHERE {col} IS NULL OR trim({col}) = ''"))?;
            let rows = stmt.query_map([], |row| row.get::<_, i64>(0))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        for id in ids {
            let uuid = Uuid::new_v4().to_string();
            connection.execute(
                &format!("UPDATE {table} SET {col} = ?2 WHERE id = ?1"),
                rusqlite::params![id, uuid],
            )?;
        }
    }
    Ok(())
}

/// Populates `courses.relative_to_library` for legacy v0.1.0 courses so external-drive
/// relinking works immediately on first launch without requiring a full reindex.
fn backfill_legacy_course_relative_paths(connection: &Connection) -> Result<()> {
    let rows: Vec<(i64, String, String)> = {
        let mut stmt = connection.prepare(
            "SELECT c.id, c.root_path, l.root_path
             FROM courses c
             JOIN libraries l ON l.id = c.library_id
             WHERE COALESCE(trim(c.relative_to_library), '') = ''",
        )?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        mapped.collect::<std::result::Result<Vec<_>, _>>()?
    };
    for (course_id, course_root, lib_root) in rows {
        let c_norm = course_root.replace('\\', "/").trim_end_matches('/').to_string();
        let l_norm = lib_root.replace('\\', "/").trim_end_matches('/').to_string();
        let rel = if let Some(rest) = c_norm.strip_prefix(&l_norm) {
            rest.trim_start_matches('/').to_string()
        } else {
            String::new()
        };
        if !rel.is_empty() {
            let _ = connection.execute(
                "UPDATE courses SET relative_to_library = ?2 WHERE id = ?1",
                rusqlite::params![course_id, rel],
            );
        }
    }
    Ok(())
}

/// Seeds `app_session` from the latest `lesson_progress` row when upgrading from a v0.1.0 DB
/// so the user immediately sees their last watched chapter upon first launch.
fn backfill_legacy_last_session(connection: &Connection) -> Result<()> {
    let exists: i64 = connection.query_row("SELECT COUNT(*) FROM app_session", [], |r| r.get(0))?;
    if exists > 0 {
        return Ok(());
    }
    let latest: Option<(i64, i64, String, String, String, Option<String>, i64, f64, f64, String)> =
        connection
            .query_row(
                "SELECT l.id, c.id, COALESCE(lib.library_uuid, ''), COALESCE(c.relative_to_library, ''),
                        l.relative_path, l.content_fingerprint,
                        lp.current_time_seconds, lp.playback_speed, lp.volume,
                        COALESCE(lp.last_accessed_at, lp.updated_at, CURRENT_TIMESTAMP)
                 FROM lesson_progress lp
                 JOIN lessons l ON l.id = lp.lesson_id
                 JOIN courses c ON c.id = l.course_id
                 JOIN libraries lib ON lib.id = c.library_id
                 WHERE lp.current_time_seconds > 0 OR lp.completed = 1
                 ORDER BY COALESCE(lp.last_accessed_at, lp.updated_at) DESC
                 LIMIT 1",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                        r.get(9)?,
                    ))
                },
            )
            .ok();

    if let Some((
        lesson_id,
        course_id,
        lib_uuid,
        course_rel,
        lesson_rel,
        fp,
        sec,
        speed,
        vol,
        ts,
    )) = latest
    {
        let _ = connection.execute(
            "INSERT OR REPLACE INTO app_session
             (id, lesson_id, course_id, library_uuid, course_rel_path, lesson_rel_path,
              content_fingerprint, current_time_seconds, playback_speed, volume, updated_at)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            rusqlite::params![
                lesson_id, course_id, lib_uuid, course_rel, lesson_rel, fp, sec, speed, vol, ts
            ],
        );
    }
    Ok(())
}

fn recover_incomplete_jobs(connection: &Connection) -> Result<()> {
    connection.execute(
        "UPDATE jobs
         SET status = 'cancelled',
             message = CASE
               WHEN status = 'running' THEN 'Proceso interrumpido en una sesion anterior'
               ELSE 'Trabajo pendiente reiniciado en una nueva sesion'
             END,
             finished_at = CURRENT_TIMESTAMP
         WHERE status IN ('queued', 'running')",
        [],
    )?;
    Ok(())
}
