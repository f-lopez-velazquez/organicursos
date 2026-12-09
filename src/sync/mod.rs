pub mod fingerprint;
pub mod saver;

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::{APP_VERSION, COURSE_VAULT_FILE, LIBRARY_VAULT_FILE, VAULT_DIR_NAME};
use crate::db::Database;
use crate::models::RelinkReport;
use crate::storage::volumes::{discover_portable_vaults_in_roots, discover_portable_vaults_on_system};

pub const VAULT_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultLastSession {
    pub course_rel_path: String,
    pub lesson_rel_path: String,
    pub content_fingerprint: Option<String>,
    pub course_title: Option<String>,
    pub lesson_title: Option<String>,
    pub current_time_seconds: i64,
    pub speed: f64,
    pub volume: f64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultNote {
    pub sync_uuid: String,
    pub timestamp_seconds: Option<i64>,
    pub body: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultBookmark {
    pub sync_uuid: String,
    pub timestamp_seconds: i64,
    pub label: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultLessonState {
    pub course_rel_path: String,
    pub lesson_rel_path: String,
    pub content_fingerprint: Option<String>,
    pub file_size_bytes: i64,
    pub title: String,
    pub duration_seconds: Option<i64>,
    pub current_time_seconds: i64,
    pub percent_complete: f64,
    pub playback_speed: f64,
    pub volume: f64,
    pub completed: bool,
    pub last_accessed_at: Option<String>,
    pub updated_at: String,
    #[serde(default)]
    pub bookmarks: Vec<VaultBookmark>,
    #[serde(default)]
    pub notes: Vec<VaultNote>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultCourseState {
    pub course_uuid: String,
    pub relative_to_library: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
    pub difficulty: Option<String>,
    pub is_favorite: bool,
    pub last_viewed_at: Option<String>,
    pub last_lesson_rel_path: Option<String>,
    pub last_lesson_fingerprint: Option<String>,
    pub updated_at: String,
    #[serde(default)]
    pub notes: Vec<VaultNote>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryPortableVault {
    pub schema_version: u32,
    pub app_version: String,
    pub library_uuid: String,
    pub library_name: String,
    pub last_os: String,
    pub last_arch: String,
    pub updated_at: String,
    pub last_session: Option<VaultLastSession>,
    #[serde(default)]
    pub courses: BTreeMap<String, VaultCourseState>,
    /// Keyed by normalized POSIX path relative to library root (e.g. "CursoRust/Modulo1/01.mp4").
    #[serde(default)]
    pub lessons: BTreeMap<String, VaultLessonState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoursePortableVault {
    pub schema_version: u32,
    pub app_version: String,
    pub course_uuid: String,
    pub course_title: String,
    pub last_os: String,
    pub updated_at: String,
    pub course: VaultCourseState,
    pub last_session: Option<VaultLastSession>,
    /// Keyed by POSIX path relative to course root.
    #[serde(default)]
    pub lessons: BTreeMap<String, VaultLessonState>,
}

pub fn library_vault_file(library_root: &Path) -> PathBuf {
    library_root.join(VAULT_DIR_NAME).join(LIBRARY_VAULT_FILE)
}

pub fn course_vault_file(course_root: &Path) -> PathBuf {
    course_root.join(VAULT_DIR_NAME).join(COURSE_VAULT_FILE)
}

pub fn has_library_vault(library_root: &Path) -> bool {
    library_vault_file(library_root).is_file() || course_vault_file(library_root).is_file()
}

pub fn read_library_vault(library_root: &Path) -> Result<Option<LibraryPortableVault>> {
    let path = library_vault_file(library_root);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("no se pudo leer el archivo portable {}", path.display()))?;
    let vault: LibraryPortableVault = serde_json::from_str(&raw)
        .with_context(|| format!("el archivo portable {} tiene JSON invalido", path.display()))?;
    Ok(Some(vault))
}

pub fn read_course_vault(course_root: &Path) -> Result<Option<CoursePortableVault>> {
    let path = course_vault_file(course_root);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("no se pudo leer el estado del curso {}", path.display()))?;
    let vault: CoursePortableVault = serde_json::from_str(&raw)
        .with_context(|| format!("el estado del curso {} tiene JSON invalido", path.display()))?;
    Ok(Some(vault))
}

/// Atomically writes JSON to `target` using temp file + fsync + rename.
/// Never leaves a half-written/corrupted JSON even if the USB drive is pulled out mid-write.
fn write_json_atomic<T: Serialize>(target: &Path, payload: &T) -> Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        ".{}.tmp-{}",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("vault"),
        Uuid::new_v4()
    );
    let tmp_path = target.with_file_name(tmp_name);
    let json = serde_json::to_vec_pretty(payload)?;

    {
        let mut file = File::create(&tmp_path)?;
        file.write_all(&json)?;
        let _ = file.sync_all();
    }

    #[cfg(windows)]
    {
        if target.exists() {
            let _ = fs::remove_file(target);
        }
    }

    fs::rename(&tmp_path, target).or_else(|err| {
        let _ = fs::remove_file(&tmp_path);
        Err(err)
    })?;
    Ok(())
}

/// Compares two ISO-8601 / SQLite timestamp strings and returns true if `candidate` is strictly newer than `current`.
pub fn is_timestamp_newer(candidate: Option<&str>, current: Option<&str>) -> bool {
    match (candidate.and_then(parse_any_timestamp), current.and_then(parse_any_timestamp)) {
        (Some(c), Some(cur)) => c > cur,
        (Some(_), None) => true,
        (None, Some(_)) => false,
        (None, None) => false,
    }
}

pub fn parse_any_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    // SQLite CURRENT_TIMESTAMP format: "YYYY-MM-DD HH:MM:SS"
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        return Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f") {
        return Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
    }
    None
}

/// Merges two `LibraryPortableVault` objects cleanly (Latest-Write-Wins per lesson & course,
/// union-by-sync_uuid for notes and bookmarks).
pub fn merge_vaults(local: LibraryPortableVault, external: LibraryPortableVault) -> LibraryPortableVault {
    let mut merged = local;

    if is_timestamp_newer(Some(&external.updated_at), Some(&merged.updated_at)) {
        merged.updated_at = external.updated_at.clone();
    }

    // Merge last_session by latest updated_at
    match (&merged.last_session, &external.last_session) {
        (None, Some(ext_ls)) => merged.last_session = Some(ext_ls.clone()),
        (Some(loc_ls), Some(ext_ls)) => {
            if is_timestamp_newer(Some(&ext_ls.updated_at), Some(&loc_ls.updated_at)) {
                merged.last_session = Some(ext_ls.clone());
            }
        }
        _ => {}
    }

    // Merge courses
    for (key, ext_course) in external.courses {
        match merged.courses.get_mut(&key) {
            Some(loc_course) => {
                if is_timestamp_newer(Some(&ext_course.updated_at), Some(&loc_course.updated_at)) {
                    loc_course.is_favorite = ext_course.is_favorite;
                    if ext_course.category.is_some() {
                        loc_course.category = ext_course.category;
                    }
                    if ext_course.difficulty.is_some() {
                        loc_course.difficulty = ext_course.difficulty;
                    }
                    if ext_course.description.is_some() {
                        loc_course.description = ext_course.description;
                    }
                    loc_course.updated_at = ext_course.updated_at;
                }
                if is_timestamp_newer(
                    ext_course.last_viewed_at.as_deref(),
                    loc_course.last_viewed_at.as_deref(),
                ) {
                    loc_course.last_viewed_at = ext_course.last_viewed_at;
                    loc_course.last_lesson_rel_path = ext_course.last_lesson_rel_path;
                    loc_course.last_lesson_fingerprint = ext_course.last_lesson_fingerprint;
                }
                merge_notes(&mut loc_course.notes, ext_course.notes);
            }
            None => {
                merged.courses.insert(key, ext_course);
            }
        }
    }

    // Merge lessons
    for (key, ext_lesson) in external.lessons {
        match merged.lessons.get_mut(&key) {
            Some(loc_lesson) => {
                let ext_newer = is_timestamp_newer(
                    ext_lesson.last_accessed_at.as_deref().or(Some(&ext_lesson.updated_at)),
                    loc_lesson.last_accessed_at.as_deref().or(Some(&loc_lesson.updated_at)),
                );
                let loc_newer = is_timestamp_newer(
                    loc_lesson.last_accessed_at.as_deref().or(Some(&loc_lesson.updated_at)),
                    ext_lesson.last_accessed_at.as_deref().or(Some(&ext_lesson.updated_at)),
                );

                if ext_newer
                    || (!loc_newer
                        && (ext_lesson.current_time_seconds > loc_lesson.current_time_seconds
                            || (ext_lesson.completed && !loc_lesson.completed)))
                {
                    loc_lesson.current_time_seconds = ext_lesson.current_time_seconds;
                    loc_lesson.percent_complete = ext_lesson.percent_complete;
                    loc_lesson.playback_speed = ext_lesson.playback_speed;
                    loc_lesson.volume = ext_lesson.volume;
                    loc_lesson.completed = ext_lesson.completed;
                    loc_lesson.last_accessed_at = ext_lesson.last_accessed_at;
                    loc_lesson.updated_at = ext_lesson.updated_at;
                }
                if loc_lesson.content_fingerprint.is_none() {
                    loc_lesson.content_fingerprint = ext_lesson.content_fingerprint;
                }
                merge_notes(&mut loc_lesson.notes, ext_lesson.notes);
                merge_bookmarks(&mut loc_lesson.bookmarks, ext_lesson.bookmarks);
            }
            None => {
                merged.lessons.insert(key, ext_lesson);
            }
        }
    }

    merged
}

fn merge_notes(target: &mut Vec<VaultNote>, incoming: Vec<VaultNote>) {
    for note in incoming {
        if let Some(existing) = target.iter_mut().find(|n| n.sync_uuid == note.sync_uuid) {
            if is_timestamp_newer(Some(&note.updated_at), Some(&existing.updated_at)) {
                *existing = note;
            }
        } else {
            target.push(note);
        }
    }
}

fn merge_bookmarks(target: &mut Vec<VaultBookmark>, incoming: Vec<VaultBookmark>) {
    for bm in incoming {
        if !target.iter().any(|existing| {
            existing.sync_uuid == bm.sync_uuid
                || (existing.timestamp_seconds == bm.timestamp_seconds && existing.label == bm.label)
        }) {
            target.push(bm);
        }
    }
}

/// Persists a library's progress, notes, bookmarks, favorites, and last session onto the drive
/// itself (`.organicursos/state.json` AND per-course `.organicursos/course-state.json`).
/// Returns `Ok(true)` if written, `Ok(false)` if drive is unavailable or portable sync is disabled.
pub fn write_library_vault_to_disk(database: &Database, library_id: i64) -> Result<bool> {
    write_library_vault_for_courses(database, library_id, None)
}

/// Same as [`write_library_vault_to_disk`] but only rewrites the per-course vaults of
/// `only_courses` (the library-level `state.json` is always refreshed). Used by the progress
/// saver so a checkpoint while watching one course does not rewrite every course folder.
pub fn write_library_vault_for_courses(
    database: &Database,
    library_id: i64,
    only_courses: Option<&[i64]>,
) -> Result<bool> {
    let settings = database.get_settings()?;
    if !settings.portable_vault_sync_enabled {
        return Ok(false);
    }

    let Some((root_path, local_vault, course_roots)) =
        database.build_library_portable_vault(library_id)?
    else {
        return Ok(false);
    };

    let root = Path::new(&root_path);
    if crate::storage::availability::root_state(&root_path) == Some(false) || !root.is_dir() {
        return Ok(false);
    }

    let wanted_course_rels: Option<HashSet<String>> = match only_courses {
        Some(ids) => {
            let roots = database.list_course_roots_for_library(library_id)?;
            Some(
                roots
                    .into_iter()
                    .filter(|(course_id, _, _)| ids.contains(course_id))
                    .map(|(_, rel, _)| rel)
                    .collect(),
            )
        }
        None => None,
    };

    // Merge with any existing vault on the drive first so we never clobber updates from another PC
    let merged_vault = match read_library_vault(root) {
        Ok(Some(existing)) => merge_vaults(local_vault, existing),
        _ => local_vault,
    };

    // Write library-level vault atomically
    let library_file = library_vault_file(root);
    if let Err(err) = write_json_atomic(&library_file, &merged_vault) {
        tracing::warn!(
            "No se pudo escribir estado portable en {} (posible disco solo lectura): {}",
            library_file.display(),
            err
        );
        return Ok(false);
    }

    // Also write per-course portable vault inside each individual course directory!
    // That way even copying ONE course folder to a USB stick brings its progress, notes & bookmarks.
    for (course_rel, course_root_str) in course_roots {
        if let Some(wanted) = &wanted_course_rels {
            if !wanted.contains(&course_rel) {
                continue;
            }
        }
        let course_dir = Path::new(&course_root_str);
        if !course_dir.is_dir() || course_dir == root {
            continue;
        }
        if let Some(course_state) = merged_vault.courses.get(&course_rel) {
            let mut course_lessons = BTreeMap::new();
            for lesson in merged_vault.lessons.values() {
                if lesson.course_rel_path == course_rel {
                    course_lessons.insert(lesson.lesson_rel_path.clone(), lesson.clone());
                }
            }
            let course_last_session = merged_vault
                .last_session
                .as_ref()
                .filter(|ls| ls.course_rel_path == course_rel)
                .cloned()
                .or_else(|| {
                    course_lessons
                        .values()
                        .filter(|l| l.last_accessed_at.is_some())
                        .max_by(|a, b| a.last_accessed_at.cmp(&b.last_accessed_at))
                        .map(|l| VaultLastSession {
                            course_rel_path: course_rel.clone(),
                            lesson_rel_path: l.lesson_rel_path.clone(),
                            content_fingerprint: l.content_fingerprint.clone(),
                            course_title: Some(course_state.title.clone()),
                            lesson_title: Some(l.title.clone()),
                            current_time_seconds: l.current_time_seconds,
                            speed: l.playback_speed,
                            volume: l.volume,
                            updated_at: l
                                .last_accessed_at
                                .clone()
                                .unwrap_or_else(|| l.updated_at.clone()),
                        })
                });
            let course_vault = CoursePortableVault {
                schema_version: VAULT_SCHEMA_VERSION,
                app_version: APP_VERSION.to_string(),
                course_uuid: course_state.course_uuid.clone(),
                course_title: course_state.title.clone(),
                last_os: std::env::consts::OS.to_string(),
                updated_at: Utc::now().to_rfc3339(),
                course: course_state.clone(),
                last_session: course_last_session,
                lessons: course_lessons,
            };
            let _ = write_json_atomic(&course_vault_file(course_dir), &course_vault);
        }
    }

    let _ = database.mark_library_synced(library_id);
    Ok(true)
}

/// Imports and merges any portable vaults found inside `library_root` (both `.organicursos/state.json`
/// and any per-course `.organicursos/course-state.json` files) into SQLite.
/// Returns the number of lessons whose progress/state was restored or updated.
pub fn sync_from_disk_vault(database: &Database, library_id: i64) -> Result<usize> {
    let Some(library_root_str) = database.get_library_root_path_opt(library_id)? else {
        return Ok(0);
    };
    let library_root = Path::new(&library_root_str);
    if !library_root.is_dir() {
        return Ok(0);
    }

    let mut restored_lessons = 0usize;

    if let Ok(Some(vault)) = read_library_vault(library_root) {
        // Adopt the library_uuid from the drive so all machines share the exact same stable UUID!
        let _ = database.update_library_uuid(library_id, &vault.library_uuid);
        restored_lessons += database.apply_library_portable_vault(library_id, &vault)?;
    }

    // Also inspect individual course folders for `.organicursos/course-state.json`
    // (covers the case where the user copied a single course from another PC/USB!)
    let courses = database.list_course_roots_for_library(library_id)?;
    for (course_id, course_rel, course_root_str) in courses {
        let course_root = Path::new(&course_root_str);
        if let Ok(Some(course_vault)) = read_course_vault(course_root) {
            restored_lessons +=
                database.apply_course_portable_vault(library_id, course_id, &course_rel, &course_vault)?;
        }
    }

    // Also check if library_root itself is a single course folder with course-state.json
    if let Ok(Some(course_vault)) = read_course_vault(library_root) {
        if let Some((course_id, course_rel)) = database.find_course_by_root(library_id, &library_root_str)? {
            restored_lessons +=
                database.apply_course_portable_vault(library_id, course_id, &course_rel, &course_vault)?;
        }
    }

    Ok(restored_lessons)
}

/// Full bidirectional sync for one library: pull from drive -> merge -> write back merged state.
pub fn sync_library_bidirectional(database: &Database, library_id: i64) -> Result<usize> {
    let restored = sync_from_disk_vault(database, library_id)?;
    let _ = write_library_vault_to_disk(database, library_id);
    Ok(restored)
}

/// Scans mounted external/removable drives (or `custom_scan_roots` for testing),
/// automatically relinks any disconnected libraries whose drive letter or mount point changed,
/// syncs portable vaults bidirectionally, and returns newly discovered external vaults!
pub fn reconcile_external_drives(
    database: &Database,
    custom_scan_roots: Option<&[PathBuf]>,
) -> Result<RelinkReport> {
    let mut report = RelinkReport::default();

    let mut discovered = match custom_scan_roots {
        Some(roots) => discover_portable_vaults_in_roots(roots),
        None => discover_portable_vaults_on_system(&[]),
    };

    let libraries = database.list_libraries()?;

    // 1. Try to auto-relink disconnected libraries by matching `library_uuid` or folder name
    for lib in libraries.iter().filter(|l| !l.is_available) {
        let matched = discovered
            .iter()
            .find(|v| !v.is_course_only && v.library_uuid == lib.library_uuid)
            .or_else(|| {
                discovered.iter().find(|v| {
                    v.library_name.eq_ignore_ascii_case(&lib.name)
                        && !libraries
                            .iter()
                            .any(|other| same_normalized_path(&other.root_path, &v.root_path))
                })
            });

        if let Some(vault) = matched {
            let old_path = lib.root_path.clone();
            let new_path = vault.root_path.clone();
            if database
                .relink_library_root(lib.id, &new_path, Some(&vault.volume_label))
                .is_ok()
            {
                report
                    .relinked_libraries
                    .push((lib.name.clone(), old_path, new_path));
                if let Ok(restored) = sync_library_bidirectional(database, lib.id) {
                    report.synced_libraries += 1;
                    report.restored_lessons += restored;
                }
            }
        }
    }

    // 2. Sync all currently available libraries with their on-drive vaults
    let updated_libraries = database.list_libraries()?;
    for lib in updated_libraries.iter().filter(|l| l.is_available) {
        if has_library_vault(Path::new(&lib.root_path)) {
            if let Ok(restored) = sync_library_bidirectional(database, lib.id) {
                report.synced_libraries += 1;
                report.restored_lessons += restored;
            }
        } else {
            // Seed the on-drive vault if it didn't exist yet
            let _ = write_library_vault_to_disk(database, lib.id);
        }
    }

    // 3. Annotate discovered vaults (registered vs new portable libraries from another machine!)
    for vault in &mut discovered {
        if let Some(existing) = updated_libraries.iter().find(|l| {
            same_normalized_path(&l.root_path, &vault.root_path)
                || (!vault.is_course_only && l.library_uuid == vault.library_uuid)
        }) {
            vault.already_registered = existing.is_available;
            if !existing.is_available {
                vault.matches_disconnected_library_id = Some(existing.id);
            }
        }
    }

    report.discovered_new_vaults = discovered
        .into_iter()
        .filter(|v| !v.already_registered)
        .collect();

    Ok(report)
}

fn same_normalized_path(a: &str, b: &str) -> bool {
    let na = a.replace('\\', "/").trim_end_matches('/').to_string();
    let nb = b.replace('\\', "/").trim_end_matches('/').to_string();
    if cfg!(target_os = "windows") {
        na.eq_ignore_ascii_case(&nb)
    } else {
        na == nb
    }
}
