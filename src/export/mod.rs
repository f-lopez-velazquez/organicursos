use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use uuid::Uuid;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

use crate::config::APP_VERSION;
use crate::db::Database;
use crate::models::StorageOverview;

const EXPORT_DATABASE_NAME: &str = "organicursos.db";
const LEGACY_EXPORT_DATABASE_NAME: &str = "atlas-courses.db";
const EXPORT_MANIFEST_NAME: &str = "manifest.json";
const AUTO_BACKUP_EXTENSION: &str = "organi";
const AUTO_BACKUP_LATEST_NAME: &str = "automatico-ultimo.organi";
const AUTO_BACKUP_ROTATION_PREFIX: &str = "automatico-";
const AUTO_BACKUP_ROTATION_LIMIT: usize = 8;
const AUTO_BACKUP_SNAPSHOT_INTERVAL_MINUTES: i64 = 60;

const APP_TABLES: &[&str] = &[
    "app_session",
    "embeddings_store",
    "course_similarity_candidates",
    "course_ai_metadata",
    "watch_history",
    "jobs",
    "cover_candidates",
    "embeddings",
    "search_documents",
    "course_tags",
    "tags",
    "bookmarks",
    "notes",
    "lesson_progress",
    "lesson_assets",
    "lessons",
    "course_sections",
    "courses",
    "libraries",
    "file_fingerprints",
    "app_settings",
];

static AUTO_BACKUP_MUTEX: Mutex<()> = Mutex::new(());

pub fn export_backup_package(database: &Database, destination_path: &Path) -> Result<u64> {
    if let Some(parent) = destination_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let snapshot_dir = database.paths.cache_dir.join("exports");
    fs::create_dir_all(&snapshot_dir)?;
    let snapshot_path = snapshot_dir.join(format!("snapshot-{}.db", Uuid::new_v4()));
    {
        let connection = database.connection.lock();
        connection.execute(
            "VACUUM INTO ?1",
            rusqlite::params![snapshot_path.to_string_lossy().to_string()],
        )?;
    }

    let file = File::create(destination_path)?;
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    writer.start_file(EXPORT_DATABASE_NAME, options)?;
    let mut db_file = File::open(&snapshot_path)?;
    std::io::copy(&mut db_file, &mut writer)?;

    let manifest = serde_json::json!({
        "product": "OrganiCursos",
        "version": APP_VERSION,
        "exportedAt": Utc::now().to_rfc3339(),
        "platform": std::env::consts::OS,
    });
    writer.start_file(EXPORT_MANIFEST_NAME, options)?;
    writer.write_all(manifest.to_string().as_bytes())?;

    if database.paths.covers_dir.exists() {
        add_directory_to_zip(&mut writer, &database.paths.covers_dir, "covers", options)?;
    }

    writer.finish()?;
    let _ = fs::remove_file(&snapshot_path);
    Ok(fs::metadata(destination_path)?.len())
}

pub fn import_backup_package(database: &Database, source_path: &Path) -> Result<u64> {
    let cache_dir = database.paths.cache_dir.join("imports");
    fs::create_dir_all(&cache_dir)?;
    let temp_dir = cache_dir.join(Uuid::new_v4().to_string());
    fs::create_dir_all(&temp_dir)?;

    let file = File::open(source_path)?;
    let mut archive = ZipArchive::new(file)?;
    let mut imported_db_path: Option<PathBuf> = None;
    let imported_covers_dir = temp_dir.join("covers");

    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        // Entries that would land outside the temporary folder (absolute paths, "..") are skipped.
        let Some(relative) = entry.name().ok().and_then(|raw| safe_entry_path(&raw)) else {
            continue;
        };
        let output_path = temp_dir.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&output_path)?;
            continue;
        }
        if let Some(parent) = output_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut output = File::create(&output_path)?;
        std::io::copy(&mut entry, &mut output)?;

        if relative == Path::new(EXPORT_DATABASE_NAME)
            || relative == Path::new(LEGACY_EXPORT_DATABASE_NAME)
        {
            imported_db_path = Some(output_path);
        }
    }

    let imported_db_path =
        imported_db_path.context("el paquete .organi no contiene organicursos.db")?;
    restore_database_from_file(database, &imported_db_path)?;

    if imported_covers_dir.exists() {
        if database.paths.covers_dir.exists() {
            let _ = fs::remove_dir_all(&database.paths.covers_dir);
        }
        copy_directory_recursive(&imported_covers_dir, &database.paths.covers_dir)?;
    }

    let bytes = fs::metadata(source_path)?.len();
    let _ = fs::remove_dir_all(&temp_dir);
    Ok(bytes)
}

pub fn create_automatic_backup(database: &Database) -> Result<(PathBuf, u64)> {
    let _guard = AUTO_BACKUP_MUTEX.lock();
    let backup_dir = &database.paths.backups_dir;
    fs::create_dir_all(backup_dir)?;

    let latest_path = backup_dir.join(AUTO_BACKUP_LATEST_NAME);
    let bytes_written = export_backup_package(database, &latest_path)?;

    if should_create_snapshot(backup_dir)? {
        let snapshot_name = format!(
            "{}{}.{}",
            AUTO_BACKUP_ROTATION_PREFIX,
            Utc::now().format("%Y%m%d-%H%M%S"),
            AUTO_BACKUP_EXTENSION
        );
        let snapshot_path = backup_dir.join(snapshot_name);
        let _ = fs::copy(&latest_path, &snapshot_path);
        trim_snapshot_history(backup_dir)?;
    }

    Ok((latest_path, bytes_written))
}

pub fn compute_storage_overview(database: &Database) -> Result<StorageOverview> {
    fs::create_dir_all(&database.paths.backups_dir)?;
    let latest_backup = latest_backup_info(&database.paths.backups_dir)?;

    Ok(StorageOverview {
        database_bytes: fs::metadata(&database.path).map(|v| v.len()).unwrap_or(0),
        thumbnail_cache_bytes: directory_size(&database.paths.thumbnails_dir)?,
        imported_cover_bytes: directory_size(&database.paths.covers_dir)?,
        app_data_dir: database.paths.data_dir.to_string_lossy().to_string(),
        cache_dir: database.paths.cache_dir.to_string_lossy().to_string(),
        backup_dir: database.paths.backups_dir.to_string_lossy().to_string(),
        latest_backup_path: latest_backup
            .as_ref()
            .map(|v| v.path.to_string_lossy().to_string()),
        latest_backup_at: latest_backup.as_ref().map(|v| v.modified_at.to_rfc3339()),
        latest_backup_bytes: latest_backup.as_ref().map(|v| v.bytes).unwrap_or(0),
        backup_count: list_backup_packages(&database.paths.backups_dir)?.len() as u64,
    })
}

pub fn clear_thumbnail_cache(database: &Database) -> Result<u64> {
    let dir = &database.paths.thumbnails_dir;
    let bytes = directory_size(dir)?;
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    fs::create_dir_all(dir)?;
    Ok(bytes)
}

pub fn reset_to_factory(database: &Database) -> Result<()> {
    {
        let connection = database.connection.lock();
        let transaction = connection.unchecked_transaction()?;
        transaction.execute_batch("PRAGMA foreign_keys = OFF;")?;
        transaction.execute_batch("DELETE FROM search_documents_fts;")?;
        for table in APP_TABLES {
            let _ = transaction.execute(&format!("DELETE FROM {table}"), []);
        }
        transaction.execute_batch(include_str!("../../migrations/0004_settings.sql"))?;
        transaction.execute_batch(
            "INSERT INTO search_documents_fts(search_documents_fts) VALUES('rebuild');
             PRAGMA foreign_keys = ON;",
        )?;
        transaction.commit()?;
    }

    for dir in [
        &database.paths.covers_dir,
        &database.paths.thumbnails_dir,
        &database.paths.backups_dir,
    ] {
        if dir.exists() {
            let _ = fs::remove_dir_all(dir);
        }
        fs::create_dir_all(dir)?;
    }
    Ok(())
}

fn restore_database_from_file(database: &Database, source_path: &Path) -> Result<()> {
    let connection = database.connection.lock();
    let escaped = source_path.to_string_lossy().replace('\'', "''");
    connection.execute_batch(&format!("ATTACH DATABASE '{escaped}' AS incoming"))?;

    let result = (|| -> Result<()> {
        let transaction = connection.unchecked_transaction()?;
        transaction.execute_batch("PRAGMA foreign_keys = OFF;")?;
        transaction.execute_batch("DELETE FROM search_documents_fts;")?;

        for table in APP_TABLES {
            let _ = transaction.execute(&format!("DELETE FROM main.{table}"), []);
        }

        // Copy common columns between incoming and main tables (supports legacy v0.1.0 backups too!)
        for table in APP_TABLES.iter().rev() {
            let incoming_cols = table_columns(&transaction, "incoming", table)?;
            if incoming_cols.is_empty() {
                continue;
            }
            let main_cols = table_columns(&transaction, "main", table)?;
            let common: Vec<String> = incoming_cols
                .into_iter()
                .filter(|c| main_cols.iter().any(|m| m.eq_ignore_ascii_case(c)))
                .collect();
            if common.is_empty() {
                continue;
            }
            let cols_sql = common.join(", ");
            transaction.execute(
                &format!("INSERT INTO main.{table} ({cols_sql}) SELECT {cols_sql} FROM incoming.{table}"),
                [],
            )?;
        }

        transaction.execute_batch(
            "INSERT INTO search_documents_fts(search_documents_fts) VALUES('rebuild');
             PRAGMA foreign_keys = ON;",
        )?;
        transaction.commit()?;
        Ok(())
    })();

    let _ = connection.execute_batch("DETACH DATABASE incoming");
    result
}

fn table_columns(conn: &rusqlite::Connection, schema: &str, table: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA {schema}.table_info({table})"))?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// The relative path of an archive entry, or `None` when extracting it could leave the target
/// folder (absolute or drive-prefixed paths, `..`) or when it names nothing. Windows-style
/// separators written by other tools are accepted.
fn safe_entry_path(raw: &str) -> Option<PathBuf> {
    let normalized = raw.replace('\\', "/");
    let mut clean = PathBuf::new();
    for component in Path::new(&normalized).components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!clean.as_os_str().is_empty()).then_some(clean)
}

fn add_directory_to_zip(
    writer: &mut ZipWriter<File>,
    source_dir: &Path,
    prefix: &str,
    options: SimpleFileOptions,
) -> Result<()> {
    for entry in walkdir::WalkDir::new(source_dir)
        .into_iter()
        .filter_map(|entry| entry.ok())
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let relative = path.strip_prefix(source_dir)?;
        let zip_path = format!("{prefix}/{}", relative.to_string_lossy().replace('\\', "/"));
        writer.start_file(zip_path, options)?;
        let mut file = File::open(path)?;
        std::io::copy(&mut file, writer)?;
    }
    Ok(())
}

fn copy_directory_recursive(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in walkdir::WalkDir::new(from)
        .into_iter()
        .filter_map(|entry| entry.ok())
    {
        let source = entry.path();
        let relative = source.strip_prefix(from)?;
        let target = to.join(relative);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(source, &target)?;
        }
    }
    Ok(())
}

fn directory_size(path: &Path) -> Result<u64> {
    if !path.exists() {
        return Ok(0);
    }
    let mut total = 0_u64;
    for entry in walkdir::WalkDir::new(path)
        .into_iter()
        .filter_map(|entry| entry.ok())
    {
        if entry.file_type().is_file() {
            total = total.saturating_add(entry.metadata()?.len());
        }
    }
    Ok(total)
}

fn should_create_snapshot(backup_dir: &Path) -> Result<bool> {
    let latest = list_backup_packages(backup_dir)?
        .into_iter()
        .filter(|e| e.path.file_name().and_then(|v| v.to_str()) != Some(AUTO_BACKUP_LATEST_NAME))
        .max_by_key(|e| e.modified_at);
    let Some(latest) = latest else {
        return Ok(true);
    };
    Ok(Utc::now()
        .signed_duration_since(latest.modified_at)
        .num_minutes()
        >= AUTO_BACKUP_SNAPSHOT_INTERVAL_MINUTES)
}

fn trim_snapshot_history(backup_dir: &Path) -> Result<()> {
    let mut snapshots: Vec<_> = list_backup_packages(backup_dir)?
        .into_iter()
        .filter(|e| e.path.file_name().and_then(|v| v.to_str()) != Some(AUTO_BACKUP_LATEST_NAME))
        .collect();
    snapshots.sort_by_key(|e| e.modified_at);
    while snapshots.len() > AUTO_BACKUP_ROTATION_LIMIT {
        if let Some(entry) = snapshots.first() {
            let _ = fs::remove_file(&entry.path);
        }
        snapshots.remove(0);
    }
    Ok(())
}

fn latest_backup_info(backup_dir: &Path) -> Result<Option<BackupFileInfo>> {
    let mut packages = list_backup_packages(backup_dir)?;
    packages.sort_by_key(|e| e.modified_at);
    Ok(packages.pop())
}

fn list_backup_packages(backup_dir: &Path) -> Result<Vec<BackupFileInfo>> {
    if !backup_dir.exists() {
        return Ok(Vec::new());
    }
    let mut packages = Vec::new();
    for entry in fs::read_dir(backup_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|v| v.to_str())
            .map(|v| v.to_ascii_lowercase());
        if ext.as_deref() != Some(AUTO_BACKUP_EXTENSION) {
            continue;
        }
        let metadata = entry.metadata()?;
        let modified_at: DateTime<Utc> = metadata
            .modified()
            .map(DateTime::<Utc>::from)
            .unwrap_or_else(|_| Utc::now());
        packages.push(BackupFileInfo {
            path,
            modified_at,
            bytes: metadata.len(),
        });
    }
    Ok(packages)
}

struct BackupFileInfo {
    path: PathBuf,
    modified_at: DateTime<Utc>,
    bytes: u64,
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::safe_entry_path;

    #[test]
    fn archive_entries_stay_inside_the_target_folder() {
        assert_eq!(safe_entry_path("organicursos.db"), Some(PathBuf::from("organicursos.db")));
        assert_eq!(
            safe_entry_path("covers/a/b.jpg"),
            Some(PathBuf::from("covers").join("a").join("b.jpg"))
        );
        // Windows-style separators and a leading "./" are accepted.
        assert_eq!(
            safe_entry_path(".\\covers\\b.jpg"),
            Some(PathBuf::from("covers").join("b.jpg"))
        );
        // "a..b" is just a name, not a parent reference.
        assert_eq!(safe_entry_path("a..b.jpg"), Some(PathBuf::from("a..b.jpg")));

        for hostile in ["../x", "covers/../../x", "..\\x", "/etc/passwd", "\\\\server\\share", "", "./"] {
            assert_eq!(safe_entry_path(hostile), None, "{hostile:?}");
        }
    }
}
