//! Library indexing: scan -> detect courses -> build outlines -> persist -> prune -> sync.
//!
//! Design goals:
//! * Deterministic: the same folder tree always produces the same courses, sections and order
//!   on every machine (portable progress depends on it).
//! * Incremental: unchanged files (same size + mtime) are not re-hashed, re-probed or re-read.
//! * Safe: nothing is pruned unless the scan finished cleanly with the drive still connected.
//! * Responsive: slow work (hashing, ffprobe, text extraction) happens outside the database
//!   lock; every course is written in one short transaction.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{anyhow, Result};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;
use walkdir::WalkDir;

use crate::ai::run_local_intelligence_sync;
use crate::config::{
    is_archive_extension, is_audio_extension, is_document_extension, is_image_extension,
    is_subtitle_extension, is_supported_extension, is_video_extension,
    UNSUPPORTED_ARCHIVE_EXTENSIONS, VAULT_DIR_NAME,
};
use crate::db::Database;
use crate::indexing::artwork::refresh_course_covers;
use crate::indexing::kind::{classify_kind, episode_title, season_episode, KindSignals};
use crate::indexing::naming::{
    clean_course_title, clean_sibling_titles, clean_title, is_generic_title, is_placeholder_title,
};
use crate::indexing::ordering::{leading_number, prepare, sequence_number, sorted_indices, tier_of, Tier};
use crate::indexing::parser::{extract_text_resilient, TextExtractionStatus};
use crate::indexing::sidecar::{course_sidecar, lesson_sidecar, Sidecar};
use crate::indexing::text::{
    fold, is_collection_word, is_course_word, is_module_word, is_platform_name, is_section_word,
    parse_roman, words,
};
use crate::media::ffprobe::{probe_media, PROBE_VERSION};
use crate::media::tools::MediaToolchain;
use crate::models::{MediaInfo, MediaTags, ScanRules};
use crate::storage::volumes::is_mount_point;
use crate::sync::fingerprint::{fingerprint_file, FileFingerprint};
use crate::sync::{course_vault_file, sync_library_bidirectional};

#[derive(Debug, Clone, Default)]
pub struct IndexSummary {
    pub library_id: i64,
    pub courses_indexed: usize,
    /// How many of those are series (episodes in seasons) rather than courses.
    pub series_indexed: usize,
    pub lessons_indexed: usize,
    pub relinked_by_fingerprint: usize,
    pub restored_progress_lessons: usize,
    pub supported_files: usize,
    pub unsupported_files: usize,
    pub pruned_lessons: usize,
}

const SKIPPED_DIRS: &[&str] = &[
    "$recycle.bin",
    "system volume information",
    "lost+found",
    "node_modules",
    "__macosx",
    "recycler",
    "recycled",
    "found.000",
    "$windows.~bt",
    "$windows.~ws",
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
    "appdata",
    "msdownld.tmp",
];

// ---------------------------------------------------------------------------------------------
// Scan
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ScannedFile {
    abs: PathBuf,
    /// POSIX path relative to the library root.
    rel: String,
    /// Directory of the file relative to the library root ("" = root).
    dir: String,
    stem: String,
    ext: String,
    size: u64,
    modified: String,
}

impl ScannedFile {
    fn is_video(&self) -> bool {
        is_video_extension(&self.ext)
    }
    fn is_audio(&self) -> bool {
        is_audio_extension(&self.ext)
    }
    fn is_playable(&self) -> bool {
        self.is_video() || self.is_audio()
    }
}

#[derive(Default)]
struct Scan {
    files: Vec<ScannedFile>,
    unsupported_files: usize,
    unsupported_archives: usize,
    io_errors: usize,
}

fn should_skip_dir(name: &str) -> bool {
    if name.starts_with('.') || name == VAULT_DIR_NAME {
        return true;
    }
    let lower = name.to_lowercase();
    SKIPPED_DIRS.contains(&lower.as_str())
}

fn scan_library(root: &Path, mut on_progress: impl FnMut(usize)) -> Scan {
    let mut scan = Scan::default();
    let walker = WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            if entry.file_type().is_dir() {
                !should_skip_dir(&name)
            } else {
                // "._video.mp4" AppleDouble files, "~$doc.docx" lock files, hidden files.
                !(name.starts_with('.') || name.starts_with("~$"))
            }
        });

    let mut seen = 0usize;
    for entry in walker {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                let denied = err
                    .io_error()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied);
                if !denied {
                    scan.io_errors += 1;
                }
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        seen += 1;
        if seen % 50 == 0 {
            on_progress(seen);
        }

        let path = entry.path();
        let ext = path
            .extension()
            .map(|v| v.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !is_supported_extension(&ext) {
            scan.unsupported_files += 1;
            if UNSUPPORTED_ARCHIVE_EXTENSIONS.contains(&ext.as_str()) {
                scan.unsupported_archives += 1;
            }
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            scan.io_errors += 1;
            continue;
        };
        if metadata.len() == 0 {
            continue;
        }
        // ".ts" is both MPEG transport stream video and TypeScript source code (common in
        // programming courses): only real transport streams become lessons.
        if ext == "ts" && !looks_like_mpeg_ts(path) {
            scan.unsupported_files += 1;
            continue;
        }
        let modified = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs().to_string())
            .unwrap_or_else(|| "0".to_string());
        let rel = path
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if rel.is_empty() {
            continue;
        }
        let dir = rel.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        scan.files.push(ScannedFile {
            abs: path.to_path_buf(),
            rel,
            dir,
            stem,
            ext,
            size: metadata.len(),
            modified,
        });
    }
    scan
}

// ---------------------------------------------------------------------------------------------
// Folder tree + course detection
// ---------------------------------------------------------------------------------------------

#[derive(Default, Debug)]
struct DirNode {
    name: String,
    files: Vec<usize>,
    children: BTreeSet<String>,
    direct_playables: usize,
    total_playables: usize,
}

type Tree = HashMap<String, DirNode>;

fn parent_dir(dir: &str) -> Option<&str> {
    if dir.is_empty() {
        None
    } else {
        Some(dir.rsplit_once('/').map(|(p, _)| p).unwrap_or(""))
    }
}

fn dir_name(dir: &str) -> &str {
    dir.rsplit_once('/').map(|(_, n)| n).unwrap_or(dir)
}

fn build_tree(files: &[ScannedFile], root_name: &str) -> Tree {
    let mut tree: Tree = HashMap::new();
    tree.insert(
        String::new(),
        DirNode {
            name: root_name.to_string(),
            ..Default::default()
        },
    );
    for (index, file) in files.iter().enumerate() {
        // Make sure every ancestor exists and is linked to its parent.
        let mut current = file.dir.clone();
        loop {
            if !tree.contains_key(&current) {
                tree.insert(
                    current.clone(),
                    DirNode {
                        name: dir_name(&current).to_string(),
                        ..Default::default()
                    },
                );
            }
            let Some(parent) = parent_dir(&current).map(str::to_string) else {
                break;
            };
            tree.entry(parent.clone()).or_default().children.insert(current.clone());
            current = parent;
        }
        let node = tree.get_mut(&file.dir).expect("dir node");
        node.files.push(index);
        if file.is_playable() {
            node.direct_playables += 1;
            let mut current = Some(file.dir.as_str());
            while let Some(dir) = current {
                if let Some(n) = tree.get_mut(dir) {
                    n.total_playables += 1;
                }
                current = parent_dir(dir);
            }
        }
    }
    // The root keeps its real name even if `or_default` created it first.
    if let Some(root) = tree.get_mut("") {
        root.name = root_name.to_string();
    }
    tree
}

fn playable_children<'a>(tree: &'a Tree, dir: &str) -> Vec<&'a str> {
    tree.get(dir)
        .map(|node| {
            node.children
                .iter()
                .filter(|c| tree.get(*c).is_some_and(|n| n.total_playables > 0))
                .map(String::as_str)
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Default, Clone, Copy)]
struct NameHint {
    course: bool,
    collection: bool,
    module: bool,
}

fn decamel(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut prev: Option<char> = None;
    for c in name.chars() {
        if let Some(p) = prev {
            if p.is_lowercase() && c.is_uppercase() {
                out.push(' ');
            }
        }
        out.push(c);
        prev = Some(c);
    }
    out
}

fn name_hint(name: &str) -> NameHint {
    let ws = words(&decamel(name));
    let is_number = |w: &str| w.chars().all(|c| c.is_ascii_digit()) || parse_roman(w).is_some();
    let first_word = ws.iter().find(|w| !is_number(w));
    let module = match first_word {
        None => true, // "01", "IV"
        Some(w) => is_module_word(w) || is_section_word(w),
    };
    let mut course = false;
    for (i, w) in ws.iter().enumerate() {
        let followed_by_number = ws.get(i + 1).is_some_and(|n| is_number(n));
        if is_platform_name(w) {
            course = true;
        } else if is_course_word(w) {
            // "Tutorial 3" / "Taller 2" are parts of a course; "Curso 2" is still a course.
            let generic_part = matches!(w.as_str(), "tutorial" | "taller" | "workshop" | "seminario" | "seminar");
            if !(generic_part && followed_by_number) {
                course = true;
            }
        }
    }
    NameHint {
        course,
        collection: ws.iter().any(|w| is_collection_word(w)),
        module: module && !course,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderKind {
    Course,
    Collection,
}

struct Detection {
    /// (relative folder, loose) — a loose course only owns the files directly inside it.
    roots: Vec<(String, bool)>,
    /// Set when the library root itself had to be guessed.
    ambiguity: Option<&'static str>,
}

fn looks_like_course_with_modules(tree: &Tree, dir: &str) -> bool {
    let kids = playable_children(tree, dir);
    if kids.len() < 2 {
        return false;
    }
    let module_like = kids.iter().filter(|k| name_hint(dir_name(k)).module).count();
    let numbered = kids
        .iter()
        .filter(|k| sequence_number(dir_name(k)).is_some())
        .count();
    module_like * 2 > kids.len() || numbered * 10 >= kids.len() * 8
}

fn classify(
    tree: &Tree,
    dir: &str,
    library_root: &Path,
    rules: &ScanRules,
) -> (FolderKind, bool) {
    if rules.course_folders.iter().any(|f| f == dir) {
        return (FolderKind::Course, false);
    }
    if rules.collection_folders.iter().any(|f| f == dir) {
        return (FolderKind::Collection, false);
    }
    let abs = if dir.is_empty() {
        library_root.to_path_buf()
    } else {
        library_root.join(dir)
    };
    if course_vault_file(&abs).is_file() {
        return (FolderKind::Course, false);
    }
    let is_root = dir.is_empty();
    let node = &tree[dir];
    let kids = playable_children(tree, dir);
    let n = kids.len();
    if n == 0 {
        return (FolderKind::Course, false);
    }
    let hints: Vec<NameHint> = kids.iter().map(|k| name_hint(dir_name(k))).collect();
    let course_k = hints.iter().filter(|h| h.course).count();
    let collection_k = hints.iter().filter(|h| h.collection).count();
    let module_k = hints.iter().filter(|h| h.module).count();

    if course_k * 2 >= n {
        return (FolderKind::Collection, false);
    }
    if collection_k > 0 && collection_k * 2 >= n {
        return (FolderKind::Collection, false);
    }
    if module_k * 2 > n {
        return (FolderKind::Course, false);
    }
    let own = name_hint(&node.name);
    if own.collection {
        return (FolderKind::Collection, false);
    }
    if own.course {
        return (FolderKind::Course, false);
    }
    let deep_k = kids
        .iter()
        .filter(|k| looks_like_course_with_modules(tree, k))
        .count();
    if deep_k >= 2 && deep_k * 2 >= n {
        return (FolderKind::Collection, false);
    }
    if is_root && is_mount_point(library_root) {
        return (FolderKind::Collection, false);
    }
    let numbered_k = kids
        .iter()
        .filter(|k| sequence_number(dir_name(k)).is_some())
        .count();
    if n >= 2 && numbered_k * 10 >= n * 8 {
        return (FolderKind::Course, is_root);
    }
    if node.direct_playables > 0 {
        return (FolderKind::Course, is_root);
    }
    if is_root {
        (FolderKind::Collection, n >= 2)
    } else {
        (FolderKind::Course, false)
    }
}

fn detect_courses(tree: &Tree, library_root: &Path, rules: &ScanRules) -> Detection {
    let mut detection = Detection {
        roots: Vec::new(),
        ambiguity: None,
    };
    fn visit(
        tree: &Tree,
        dir: &str,
        depth: usize,
        library_root: &Path,
        rules: &ScanRules,
        out: &mut Detection,
    ) {
        let Some(node) = tree.get(dir) else {
            return;
        };
        if node.total_playables == 0 {
            return;
        }
        let (kind, guessed) = classify(tree, dir, library_root, rules);
        if dir.is_empty() && guessed {
            out.ambiguity = Some(match kind {
                FolderKind::Course => "course",
                FolderKind::Collection => "collection",
            });
        }
        if kind == FolderKind::Course || depth >= 6 {
            out.roots.push((dir.to_string(), false));
            return;
        }
        if node.direct_playables > 0 {
            out.roots.push((dir.to_string(), true));
        }
        for child in playable_children(tree, dir) {
            visit(tree, child, depth + 1, library_root, rules, out);
        }
    }
    visit(tree, "", 0, library_root, rules, &mut detection);
    detection
}

/// Deepest detected course root containing `dir` (files of collections without a loose
/// course are not part of any course).
fn owning_course<'a>(dir: &str, roots: &'a HashMap<String, bool>) -> Option<&'a str> {
    let mut current = Some(dir);
    while let Some(d) = current {
        if let Some((key, _)) = roots.get_key_value(d) {
            return Some(key.as_str());
        }
        current = parent_dir(d);
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Course outline
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct LessonPlan {
    file: usize,
    title: String,
    /// Folder holding only this lesson (its attachments belong to it).
    lesson_folder: Option<String>,
}

#[derive(Debug, Clone)]
struct SectionPlan {
    /// Relative to the course root ("." for the root itself).
    rel: String,
    title: String,
    lessons: Vec<LessonPlan>,
}

/// Relative path of `dir` inside the course folder `course` ("" when equal).
fn relative_to_course(course: &str, dir: &str) -> String {
    if course.is_empty() {
        dir.to_string()
    } else if dir == course {
        String::new()
    } else {
        dir.strip_prefix(course)
            .map(|r| r.trim_start_matches('/').to_string())
            .unwrap_or_else(|| dir.to_string())
    }
}

fn build_outline(files: &[ScannedFile], course_dir: &str, course_files: &[usize]) -> Vec<SectionPlan> {
    let has_videos = course_files.iter().any(|&i| files[i].is_video());
    let lesson_files: Vec<usize> = course_files
        .iter()
        .copied()
        .filter(|&i| if has_videos { files[i].is_video() } else { files[i].is_audio() })
        .collect();
    if lesson_files.is_empty() {
        return Vec::new();
    }

    // Local tree of folders (relative to the course) that contain lessons.
    #[derive(Default)]
    struct Local {
        lessons: Vec<usize>,
        children: BTreeSet<String>,
        total: usize,
    }
    let mut local: HashMap<String, Local> = HashMap::new();
    local.insert(String::new(), Local::default());
    for &i in &lesson_files {
        let rel = relative_to_course(course_dir, &files[i].dir);
        let mut current = rel.clone();
        loop {
            local.entry(current.clone()).or_default().total += 1;
            let Some(parent) = parent_dir(&current).map(str::to_string) else {
                break;
            };
            local.entry(parent.clone()).or_default().children.insert(current.clone());
            current = parent;
        }
        local.get_mut(&rel).expect("local dir").lessons.push(i);
    }

    // Lesson-per-folder layouts ("Lesson 1/video.mp4", "Lesson 2/video.mp4"): fold those
    // single-lesson leaf folders into their parent so they become lessons, not sections.
    let mut hoisted: HashMap<String, Vec<(usize, String)>> = HashMap::new(); // parent -> (file, folder)
    let mut dirs: Vec<String> = local.keys().cloned().collect();
    // Deepest folders first, deterministic order.
    dirs.sort_by(|a, b| b.matches('/').count().cmp(&a.matches('/').count()).then_with(|| a.cmp(b)));
    for dir in &dirs {
        let Some(node) = local.get(dir) else {
            continue;
        };
        let kids: Vec<String> = node.children.iter().cloned().collect();
        if kids.len() < 2 {
            continue;
        }
        let singles: Vec<String> = kids
            .iter()
            .filter(|k| {
                local[*k].lessons.len() == 1 && local[*k].children.is_empty() && !hoisted.contains_key(*k)
            })
            .cloned()
            .collect();
        if singles.len() >= 2 && singles.len() * 10 >= kids.len() * 6 {
            for single in singles {
                let file = local[&single].lessons[0];
                hoisted.entry(dir.clone()).or_default().push((file, single.clone()));
                local.get_mut(dir).expect("dir").children.remove(&single);
                local.remove(&single);
            }
        }
    }

    // Clean folder titles with sibling context, level by level.
    let mut folder_titles: HashMap<String, String> = HashMap::new();
    for node in local.values() {
        let kids: Vec<&String> = node.children.iter().collect();
        if kids.is_empty() {
            continue;
        }
        let names: Vec<&str> = kids.iter().map(|k| dir_name(k)).collect();
        for (kid, title) in kids.iter().zip(clean_sibling_titles(&names)) {
            folder_titles.insert((*kid).clone(), title);
        }
    }

    struct Walk<'a> {
        files: &'a [ScannedFile],
        local: &'a HashMap<String, Local>,
        hoisted: &'a HashMap<String, Vec<(usize, String)>>,
        folder_titles: &'a HashMap<String, String>,
        sections: Vec<SectionPlan>,
    }

    fn section_title(walk: &Walk<'_>, dir: &str) -> String {
        if dir.is_empty() {
            return "General".to_string();
        }
        let mut parts = Vec::new();
        let mut current = Some(dir);
        while let Some(d) = current {
            if d.is_empty() {
                break;
            }
            parts.push(
                walk.folder_titles
                    .get(d)
                    .cloned()
                    .unwrap_or_else(|| dir_name(d).to_string()),
            );
            current = parent_dir(d);
        }
        parts.reverse();
        parts.join(" · ")
    }

    fn lessons_for(walk: &Walk<'_>, dir: &str) -> Vec<LessonPlan> {
        let node = &walk.local[dir];
        // (sort name, file, lesson folder)
        let mut entries: Vec<(String, usize, Option<String>)> = node
            .lessons
            .iter()
            .map(|&i| (walk.files[i].stem.clone(), i, None))
            .collect();
        if let Some(extra) = walk.hoisted.get(dir) {
            for (file, folder) in extra {
                entries.push((dir_name(folder).to_string(), *file, Some(folder.clone())));
            }
        }
        let names: Vec<&str> = entries.iter().map(|e| e.0.as_str()).collect();
        let order = sorted_indices(&names);

        // Titles: plain files use their own names; lesson folders use the folder name unless
        // the file inside has a better, distinct one.
        let stems: Vec<&str> = order.iter().map(|&i| walk.files[entries[i].1].stem.as_str()).collect();
        let stem_titles = clean_sibling_titles(&stems);
        let folder_names: Vec<&str> = order.iter().map(|&i| entries[i].0.as_str()).collect();
        let folder_based = clean_sibling_titles(&folder_names);
        let hoisted_stems: Vec<String> = order
            .iter()
            .filter(|&&i| entries[i].2.is_some())
            .map(|&i| fold(&walk.files[entries[i].1].stem))
            .collect();
        let shared_inner_name = hoisted_stems.len() >= 2
            && hoisted_stems.iter().all(|s| s == &hoisted_stems[0]);

        order
            .iter()
            .enumerate()
            .map(|(pos, &i)| {
                let (_, file, folder) = &entries[i];
                let title = if folder.is_some()
                    && (is_generic_title(&stem_titles[pos]) || shared_inner_name)
                {
                    folder_based[pos].clone()
                } else {
                    stem_titles[pos].clone()
                };
                LessonPlan {
                    file: *file,
                    title,
                    lesson_folder: folder.clone(),
                }
            })
            .collect()
    }

    fn visit(walk: &mut Walk<'_>, dir: &str) {
        let lessons = lessons_for(walk, dir);
        let kids: Vec<String> = walk.local[dir].children.iter().cloned().collect();
        let kid_names: Vec<&str> = kids.iter().map(|k| dir_name(k)).collect();
        let kid_order = sorted_indices(&kid_names);

        // Root lessons that are only wrap-ups ("Conclusión", "Bonus") go after the modules.
        let trailing = !lessons.is_empty()
            && !kids.is_empty()
            && lessons.iter().all(|l| {
                matches!(tier_of(&prepare(&walk.files[l.file].stem)), Tier::Outro | Tier::Extra)
            });
        let own = (!lessons.is_empty()).then(|| SectionPlan {
            rel: if dir.is_empty() { ".".to_string() } else { dir.to_string() },
            title: section_title(walk, dir),
            lessons,
        });
        if !trailing {
            if let Some(section) = own.clone() {
                walk.sections.push(section);
            }
        }
        for index in kid_order {
            visit(walk, &kids[index]);
        }
        if trailing {
            if let Some(section) = own {
                walk.sections.push(section);
            }
        }
    }

    let mut walk = Walk {
        files,
        local: &local,
        hoisted: &hoisted,
        folder_titles: &folder_titles,
        sections: Vec::new(),
    };
    visit(&mut walk, "");

    // Generic names ("video.mp4", "VID_2023...") become "Clase N" with the course-wide number.
    let mut number = 0usize;
    for section in &mut walk.sections {
        for lesson in &mut section.lessons {
            number += 1;
            if is_placeholder_title(&lesson.title) {
                lesson.title = format!("Clase {number}");
            }
        }
    }
    walk.sections
}

// ---------------------------------------------------------------------------------------------
// Companion files (subtitles, documents...)
// ---------------------------------------------------------------------------------------------

const LANGUAGE_TAGS: &[&str] = &[
    "es", "en", "spa", "eng", "esp", "spanish", "english", "espanol", "ingles", "lat", "latino",
    "castellano", "forced", "sdh", "cc", "es-mx", "es-es", "en-us", "en-gb", "pt", "por", "fr", "de",
];

fn strip_language_suffix(stem: &str) -> String {
    let mut s = fold(stem);
    loop {
        let trimmed = s.trim_end_matches(|c: char| c == ')' || c == ']' || c == ' ');
        let Some(pos) = trimmed.rfind(['.', '_', '-', ' ', '(', '[']) else {
            return trimmed.to_string();
        };
        let tail = &trimmed[pos + 1..];
        if LANGUAGE_TAGS.contains(&tail) {
            s = trimmed[..pos].trim_end().to_string();
        } else {
            return trimmed.to_string();
        }
    }
}

struct LessonMatcher {
    by_dir_stem: HashMap<(String, String), i64>,
    by_lesson_folder: HashMap<String, i64>,
    by_dir: HashMap<String, Vec<(String, Option<u64>, i64)>>,
}

impl LessonMatcher {
    fn find(&self, file: &ScannedFile) -> Option<i64> {
        let stem = fold(&file.stem);
        if let Some(id) = self.by_dir_stem.get(&(file.dir.clone(), stem.clone())) {
            return Some(*id);
        }
        let base = strip_language_suffix(&file.stem);
        if let Some(id) = self.by_dir_stem.get(&(file.dir.clone(), base.clone())) {
            return Some(*id);
        }
        if let Some(id) = self.by_lesson_folder.get(&file.dir) {
            return Some(*id);
        }
        let candidates = self.by_dir.get(&file.dir)?;
        let prefixed: Vec<i64> = candidates
            .iter()
            .filter(|(lesson_stem, _, _)| lesson_stem.len() >= 4 && base.starts_with(lesson_stem.as_str()))
            .map(|(_, _, id)| *id)
            .collect();
        if prefixed.len() == 1 {
            return Some(prefixed[0]);
        }
        if is_subtitle_extension(&file.ext) {
            let number = leading_number(&base).map(|(v, _)| v[0]);
            if let Some(number) = number {
                let same: Vec<i64> = candidates
                    .iter()
                    .filter(|(_, n, _)| *n == Some(number))
                    .map(|(_, _, id)| *id)
                    .collect();
                if same.len() == 1 {
                    return Some(same[0]);
                }
            }
        }
        None
    }
}

fn looks_like_mpeg_ts(path: &Path) -> bool {
    use std::io::Read;
    let mut buffer = [0u8; 193];
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let read = file.read(&mut buffer).unwrap_or(0);
    if read == 0 {
        return false;
    }
    // 188-byte packets start with 0x47; BDAV (192-byte) packets carry it after a 4-byte stamp.
    (buffer[0] == 0x47 && (read <= 188 || buffer[188] == 0x47))
        || (read > 4 && buffer[4] == 0x47 && (read <= 192 || buffer[192] == 0x47))
}

fn asset_kind_for(ext: &str) -> &'static str {
    if is_document_extension(ext) {
        match ext {
            "pdf" => "pdf",
            "docx" | "doc" | "odt" | "rtf" => "docx",
            "html" | "htm" => "html",
            "pptx" | "ppt" | "odp" | "key" => "presentation",
            "xlsx" | "xls" | "ods" | "csv" => "spreadsheet",
            "epub" => "ebook",
            _ => "text",
        }
    } else if is_subtitle_extension(ext) {
        "subtitle"
    } else if is_audio_extension(ext) {
        "audio"
    } else if is_video_extension(ext) {
        "video"
    } else if is_archive_extension(ext) {
        "archive"
    } else if is_image_extension(ext) {
        "image"
    } else {
        "other"
    }
}

// ---------------------------------------------------------------------------------------------
// Incremental caches
// ---------------------------------------------------------------------------------------------

struct KnownFile {
    size: i64,
    modified: String,
    hash: Option<String>,
    key: String,
}

struct Known {
    files: HashMap<String, KnownFile>,
    media: HashMap<String, String>,
    processed_assets: HashSet<String>,
}

fn load_known(database: &Database) -> Result<Known> {
    let conn = database.connection.lock();
    let mut files = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT absolute_path, file_size_bytes, modified_at, partial_hash, fingerprint_key FROM file_fingerprints",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                KnownFile {
                    size: r.get(1)?,
                    modified: r.get(2)?,
                    hash: r.get(3)?,
                    key: r.get(4)?,
                },
            ))
        })?;
        for row in rows.flatten() {
            files.insert(row.0, row.1);
        }
    }
    let mut media = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT absolute_path, media_metadata_json FROM lessons WHERE media_metadata_json IS NOT NULL AND duration_seconds IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows.flatten() {
            media.insert(row.0, row.1);
        }
    }
    let mut processed_assets = HashSet::new();
    {
        let mut stmt = conn.prepare("SELECT absolute_path FROM lesson_assets")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in rows.flatten() {
            processed_assets.insert(row);
        }
    }
    Ok(Known {
        files,
        media,
        processed_assets,
    })
}

fn fingerprint_cached(file: &ScannedFile, known: &Known) -> Result<(FileFingerprint, bool)> {
    let abs = file.abs.to_string_lossy().to_string();
    if let Some(k) = known.files.get(&abs) {
        if k.size == file.size as i64 && k.modified == file.modified {
            if let Some(hash) = &k.hash {
                return Ok((
                    FileFingerprint {
                        file_size_bytes: file.size,
                        modified_at: file.modified.clone(),
                        content_hash: hash.clone(),
                        fingerprint_key: k.key.clone(),
                    },
                    true,
                ));
            }
        }
    }
    Ok((fingerprint_file(&file.abs)?, false))
}

// ---------------------------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------------------------

/// What an indexing run covers.
#[derive(Debug, Clone, Default)]
pub struct IndexScope {
    /// Only the course in this folder (relative to the library root, "" = the root itself).
    pub only_course: Option<String>,
    /// Redo cached analysis (ffprobe, generated covers) instead of trusting it.
    pub force: bool,
}

pub fn index_library(
    database: &Database,
    toolchain: &MediaToolchain,
    root_path: &str,
    job_id: &str,
) -> Result<IndexSummary> {
    index_library_scoped(database, toolchain, root_path, job_id, &IndexScope::default())
}

/// Analyses ONE course (or series) again, in place: its files are read again, titles, sections,
/// order, descriptions and cover are recomputed with the current logic. Lessons keep their
/// identity, so progress, notes, bookmarks and favourites stay exactly as they were. Nothing
/// else in the library is touched.
pub fn reindex_course(
    database: &Database,
    toolchain: &MediaToolchain,
    course_id: i64,
    job_id: &str,
) -> Result<IndexSummary> {
    let (library_root, course_key): (String, String) = {
        let conn = database.connection.lock();
        conn.query_row(
            "SELECT l.root_path, COALESCE(c.relative_to_library, '')
             FROM courses c JOIN libraries l ON l.id = c.library_id WHERE c.id = ?1",
            params![course_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| anyhow!("Este contenido ya no está en la biblioteca."))?
    };
    let scope = IndexScope { only_course: Some(course_key), force: true };
    index_library_scoped(database, toolchain, &library_root, job_id, &scope)
}

fn index_library_scoped(
    database: &Database,
    toolchain: &MediaToolchain,
    root_path: &str,
    job_id: &str,
    scope: &IndexScope,
) -> Result<IndexSummary> {
    database.set_job_running(job_id, Some("Buscando cursos..."))?;
    let library_root = PathBuf::from(root_path);
    let library_id = database.add_library(root_path)?;
    let mut rules = database.get_scan_rules(library_id).unwrap_or_default();

    let scan = scan_library(&library_root, |seen| {
        let progress = ((seen as f64 / 800.0) * 6.0).clamp(0.5, 6.0);
        let _ = database.set_job_progress(job_id, progress, Some(&format!("Revisando archivos... {seen}")));
    });
    let scan_ok = scan.io_errors == 0 && library_root.is_dir();

    let root_name = library_root
        .file_name()
        .map(|v| v.to_string_lossy().to_string())
        .unwrap_or_else(|| "Biblioteca".to_string());
    let tree = build_tree(&scan.files, &root_name);
    let detection = detect_courses(&tree, &library_root, &rules);
    if !rules.ambiguity_resolved && scope.only_course.is_none() {
        rules.ambiguous_root = detection.ambiguity.map(str::to_string);
        let _ = database.save_scan_rules(library_id, &rules);
    }

    let roots: HashMap<String, bool> = detection.roots.iter().cloned().collect();
    let mut files_by_course: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, file) in scan.files.iter().enumerate() {
        if let Some(course) = owning_course(&file.dir, &roots) {
            let loose = roots[course];
            if loose && file.dir != course {
                // A loose course only keeps direct files, plus documents of folders without videos.
                if tree.get(&file.dir).is_some_and(|n| n.total_playables > 0) {
                    continue;
                }
            }
            files_by_course.entry(course.to_string()).or_default().push(index);
        }
    }

    let mut course_dirs: Vec<String> = files_by_course
        .iter()
        .filter(|(_, idx)| idx.iter().any(|&i| scan.files[i].is_playable()))
        .map(|(dir, _)| dir.clone())
        .collect();
    let names: Vec<String> = course_dirs.clone();
    let order = sorted_indices(&names);
    course_dirs = order.into_iter().map(|i| names[i].clone()).collect();
    if let Some(only) = &scope.only_course {
        course_dirs.retain(|dir| dir == only);
        if course_dirs.is_empty() {
            // Renamed, moved or emptied: only a full analysis can tell what became of it.
            anyhow::bail!(
                "No se encontró este contenido en su carpeta. Si lo moviste o renombraste, analiza toda la biblioteca desde Ajustes."
            );
        }
    }

    let total_lessons: usize = course_dirs
        .iter()
        .map(|d| files_by_course[d].iter().filter(|&&i| scan.files[i].is_playable()).count())
        .sum::<usize>()
        .max(1);
    database.set_job_progress(
        job_id,
        7.0,
        Some(&format!(
            "{} curso(s) encontrados. Preparando clases...",
            course_dirs.len()
        )),
    )?;

    let known = load_known(database)?;
    let mut ctx = IndexContext {
        database,
        toolchain,
        scan: &scan,
        known: &known,
        library_root: &library_root,
        library_id,
        job_id,
        force: scope.force,
        processed_lessons: 0,
        total_lessons,
        lessons_indexed: 0,
        series_indexed: 0,
        relinked: 0,
        seen_lessons: HashSet::new(),
        seen_assets: HashSet::new(),
        seen_courses: HashSet::new(),
    };

    for (course_index, course_dir) in course_dirs.iter().enumerate() {
        let files = &files_by_course[course_dir];
        if let Err(err) = ctx.index_course(course_dir, files, course_index, course_dirs.len()) {
            tracing::warn!("No se pudo indexar el curso {course_dir}: {err:#}");
        }
    }

    let mut pruned = 0;
    // A single-course run only cleans up that course.
    let only_course_id = scope.only_course.as_ref().and_then(|_| ctx.seen_courses.iter().next().copied());
    let prune_allowed = scope.only_course.is_none() || only_course_id.is_some();
    if scan_ok && library_root.is_dir() && prune_allowed {
        pruned = prune_library(
            database,
            library_id,
            only_course_id,
            &ctx.seen_lessons,
            &ctx.seen_assets,
            &ctx.seen_courses,
        )
        .unwrap_or(0);
    }

    database.set_job_progress(job_id, 86.0, Some("Recuperando tu avance guardado en la unidad..."))?;
    let restored_progress_lessons = sync_library_bidirectional(database, library_id).unwrap_or(0);

    database.set_job_progress(job_id, 89.0, Some("Preparando portadas..."))?;
    let course_ids: Vec<i64> = ctx.seen_courses.iter().copied().collect();
    let _ = refresh_course_covers(database, toolchain, &course_ids, scope.force, |done, total| {
        let progress = 89.0 + (done as f64 / total.max(1) as f64) * 8.0;
        let _ = database.set_job_progress(job_id, progress, Some("Preparando portadas..."));
    });

    database.set_job_progress(job_id, 97.0, Some("Actualizando búsqueda..."))?;
    let _ = run_local_intelligence_sync(database, false);

    let courses_indexed = ctx.seen_courses.len();
    let series_indexed = ctx.series_indexed;
    let lessons_indexed = ctx.lessons_indexed;
    let relinked_by_fingerprint = ctx.relinked;

    let mut parts = vec![format!(
        "{courses_indexed} curso(s) y {lessons_indexed} clase(s) listos."
    )];
    if restored_progress_lessons > 0 {
        parts.push(format!("Se recuperó el avance de {restored_progress_lessons} clase(s)."));
    }
    if relinked_by_fingerprint > 0 {
        parts.push(format!(
            "{relinked_by_fingerprint} archivo(s) renombrados conservaron su avance."
        ));
    }
    if scan.unsupported_archives > 0 {
        parts.push(format!(
            "{} archivo(s) comprimidos (RAR/7Z) no se pueden abrir directamente.",
            scan.unsupported_archives
        ));
    }
    database.set_job_finished(job_id, "completed", Some(&parts.join(" ")), None)?;

    Ok(IndexSummary {
        library_id,
        courses_indexed,
        series_indexed,
        lessons_indexed,
        relinked_by_fingerprint,
        restored_progress_lessons,
        supported_files: scan.files.len(),
        unsupported_files: scan.unsupported_files,
        pruned_lessons: pruned,
    })
}

struct IndexContext<'a> {
    database: &'a Database,
    toolchain: &'a MediaToolchain,
    scan: &'a Scan,
    known: &'a Known,
    library_root: &'a Path,
    library_id: i64,
    job_id: &'a str,
    /// Do not trust cached analysis (single-course re-analysis).
    force: bool,
    processed_lessons: usize,
    total_lessons: usize,
    lessons_indexed: usize,
    series_indexed: usize,
    relinked: usize,
    seen_lessons: HashSet<i64>,
    seen_assets: HashSet<String>,
    seen_courses: HashSet<i64>,
}

struct PreparedLesson {
    plan: LessonPlan,
    section_index: usize,
    fingerprint: FileFingerprint,
    media: MediaInfo,
}

struct PreparedAsset {
    file: usize,
    fingerprint: FileFingerprint,
    text: Option<String>,
    unchanged: bool,
}

impl IndexContext<'_> {
    fn report(&self, message: &str) {
        let progress = 7.0 + (self.processed_lessons as f64 / self.total_lessons as f64) * 78.0;
        let _ = self.database.set_job_progress(self.job_id, progress, Some(message));
    }

    fn index_course(
        &mut self,
        course_dir: &str,
        course_files: &[usize],
        course_index: usize,
        course_total: usize,
    ) -> Result<()> {
        let files = &self.scan.files;
        let course_root = if course_dir.is_empty() {
            self.library_root.to_path_buf()
        } else {
            self.library_root.join(course_dir)
        };
        let folder_name = course_root
            .file_name()
            .map(|v| v.to_string_lossy().to_string())
            .unwrap_or_else(|| "Curso".to_string());
        let mut course_title = clean_course_title(&folder_name);
        let mut outline = build_outline(files, course_dir, course_files);
        if outline.is_empty() {
            return Ok(());
        }
        split_into_seasons(&mut outline, files);
        self.report(&format!("Preparando {course_title} ({}/{course_total})", course_index + 1));

        // 1. Fingerprints + media info for lessons (slow part, outside the database lock).
        let mut prepared: Vec<PreparedLesson> = Vec::new();
        for (section_index, section) in outline.iter().enumerate() {
            for plan in &section.lessons {
                let file = &files[plan.file];
                let (fingerprint, unchanged) = match fingerprint_cached(file, self.known) {
                    Ok(v) => v,
                    Err(err) => {
                        tracing::warn!("Sin acceso a {}: {err}", file.abs.display());
                        continue;
                    }
                };
                let abs = file.abs.to_string_lossy().to_string();
                let cached_media = if unchanged && !self.force {
                    self.known
                        .media
                        .get(&abs)
                        .and_then(|raw| serde_json::from_str::<MediaInfo>(raw).ok())
                } else {
                    None
                };
                prepared.push(PreparedLesson {
                    plan: plan.clone(),
                    section_index,
                    fingerprint,
                    media: cached_media.unwrap_or_default(),
                });
            }
        }
        self.probe_missing(&mut prepared, &course_title);

        // What the folder and its files say about themselves: series or course, real episode
        // titles, synopsis. Everything here is optional: a plain folder of videos is fine.
        let course_info = course_root.is_dir().then(|| course_sidecar(&course_root)).flatten();
        let kind = {
            let stems: Vec<&str> = prepared.iter().map(|p| files[p.plan.file].stem.as_str()).collect();
            let section_titles: Vec<&str> = outline.iter().map(|s| s.title.as_str()).collect();
            let tagged_as_series = prepared
                .iter()
                .filter(|p| p.media.tags.show.is_some() || (p.media.tags.season.is_some() && p.media.tags.episode.is_some()))
                .count();
            classify_kind(&KindSignals {
                stems,
                section_titles,
                tagged_as_series,
                declared_series: course_info.as_ref().is_some_and(|c| c.series),
            })
        };
        apply_embedded_titles(&mut prepared, files, &course_title, kind == "series");
        if kind == "series" {
            for lesson in &mut prepared {
                if let Some(number) = lesson.plan.title.strip_prefix("Clase ").filter(|n| n.chars().all(|c| c.is_ascii_digit())) {
                    lesson.plan.title = format!("Episodio {number}");
                }
            }
        }
        // A series' own name (from its .nfo) beats a folder name full of release tags.
        if let Some(title) = course_info.as_ref().and_then(|c| c.title.clone()).filter(|t| t.chars().count() <= 120) {
            if kind == "series" || course_info.as_ref().is_some_and(|c| c.series) {
                course_title = title;
            }
        }

        // 2. Companion files.
        let lesson_files: HashSet<usize> = prepared.iter().map(|p| p.plan.file).collect();
        let mut assets: Vec<PreparedAsset> = Vec::new();
        for &index in course_files {
            if lesson_files.contains(&index) {
                continue;
            }
            let file = &files[index];
            let Ok((fingerprint, unchanged)) = fingerprint_cached(file, self.known) else {
                continue;
            };
            let abs = file.abs.to_string_lossy().to_string();
            let already = unchanged && self.known.processed_assets.contains(&abs);
            let wants_text = is_document_extension(&file.ext) || is_subtitle_extension(&file.ext);
            let text = if wants_text && !already {
                match extract_text_resilient(&file.abs) {
                    TextExtractionStatus::Extracted(value) => value,
                    _ => None,
                }
            } else {
                None
            };
            assets.push(PreparedAsset {
                file: index,
                fingerprint,
                text,
                unchanged: already,
            });
        }

        // 3. One short transaction for the whole course.
        let conn = self.database.connection.lock();
        let tx = conn.unchecked_transaction()?;
        let course_id = upsert_course(&tx, self.library_id, &course_root, course_dir, &course_title)?;
        self.seen_courses.insert(course_id);
        tx.execute("UPDATE courses SET kind = ?2 WHERE id = ?1", params![course_id, kind])?;
        if kind == "series" {
            self.series_indexed += 1;
        }
        if let Some(info) = &course_info {
            if let Some(description) = &info.description {
                tx.execute("UPDATE courses SET description = ?2 WHERE id = ?1", params![course_id, description])?;
            }
            if let Some(genre) = info.genres.first() {
                tx.execute(
                    "UPDATE courses SET category = ?2 WHERE id = ?1 AND COALESCE(category, '') = ''",
                    params![course_id, genre],
                )?;
            }
        }

        let mut section_ids = Vec::new();
        for (position, section) in outline.iter().enumerate() {
            section_ids.push(upsert_section(&tx, course_id, &section.title, &section.rel, position as i64)?);
        }

        let mut matcher = LessonMatcher {
            by_dir_stem: HashMap::new(),
            by_lesson_folder: HashMap::new(),
            by_dir: HashMap::new(),
        };
        for (position, lesson) in prepared.iter().enumerate() {
            let file = &files[lesson.plan.file];
            let relative = relative_to_course(course_dir, &file.rel);
            let abs = file.abs.to_string_lossy().to_string();
            upsert_fingerprint(&tx, &file.abs, &file.ext, &lesson.fingerprint)?;
            let (lesson_id, relinked) = upsert_lesson_with_relink(
                &tx,
                course_id,
                section_ids[lesson.section_index],
                &lesson.plan.title,
                &file.stem,
                &relative,
                &abs,
                &lesson.fingerprint,
                position as i64,
                &lesson.media,
            )?;
            if relinked {
                self.relinked += 1;
            }
            self.seen_lessons.insert(lesson_id);
            self.seen_assets.insert(abs.clone());
            upsert_asset(
                &tx,
                Some(lesson_id),
                Some(course_id),
                if file.is_video() { "video" } else { "audio" },
                &lesson.plan.title,
                &abs,
                &relative,
                &file.ext,
                lesson.fingerprint.file_size_bytes as i64,
                serde_json::to_value(&lesson.media).ok(),
                None,
                None,
            )?;
            let section_title = &outline[lesson.section_index].title;
            upsert_search_document(
                &tx,
                "lesson",
                lesson_id,
                Some(course_id),
                Some(lesson_id),
                &lesson.plan.title,
                &format!(
                    "{} {section_title} {course_title} {}",
                    lesson.plan.title,
                    lesson.media.tags.description.as_deref().unwrap_or("")
                ),
                "lesson-title",
                &lesson.fingerprint.content_hash,
            )?;

            matcher
                .by_dir_stem
                .insert((file.dir.clone(), fold(&file.stem)), lesson_id);
            if let Some(folder) = &lesson.plan.lesson_folder {
                let folder_rel = if course_dir.is_empty() {
                    folder.clone()
                } else {
                    format!("{course_dir}/{folder}")
                };
                matcher.by_lesson_folder.insert(folder_rel, lesson_id);
            }
            matcher.by_dir.entry(file.dir.clone()).or_default().push((
                fold(&file.stem),
                leading_number(&fold(&file.stem)).map(|(v, _)| v[0]),
                lesson_id,
            ));
            self.lessons_indexed += 1;
        }

        for asset in &assets {
            let file = &files[asset.file];
            let abs = file.abs.to_string_lossy().to_string();
            let relative = relative_to_course(course_dir, &file.rel);
            let lesson_id = matcher.find(file);
            let kind = asset_kind_for(&file.ext);
            let title = crate::indexing::naming::clean_title(&file.stem);
            upsert_fingerprint(&tx, &file.abs, &file.ext, &asset.fingerprint)?;
            let asset_id = upsert_asset(
                &tx,
                lesson_id,
                Some(course_id),
                kind,
                if title.is_empty() { &file.stem } else { &title },
                &abs,
                &relative,
                &file.ext,
                asset.fingerprint.file_size_bytes as i64,
                None,
                asset.text.clone(),
                None,
            )?;
            self.seen_assets.insert(abs);
            if asset.unchanged {
                continue;
            }
            if let Some(text) = &asset.text {
                let entity_type = if lesson_id.is_some() && kind == "subtitle" { "lesson" } else { "asset" };
                upsert_search_document(
                    &tx,
                    entity_type,
                    lesson_id.filter(|_| kind == "subtitle").unwrap_or(asset_id),
                    Some(course_id),
                    lesson_id,
                    &title,
                    text,
                    kind,
                    &asset.fingerprint.content_hash,
                )?;
                if kind == "subtitle" {
                    if let Some(lesson_id) = lesson_id {
                        tx.execute(
                            "UPDATE lessons SET subtitles_text = ?2, updated_at = CURRENT_TIMESTAMP WHERE id = ?1",
                            params![lesson_id, text],
                        )?;
                    }
                }
            }
        }
        tx.commit()?;
        drop(conn);

        refresh_course_aggregates(self.database, course_id)?;
        Ok(())
    }

    /// Runs ffprobe for lessons without cached media info, a few at a time.
    fn probe_missing(&mut self, prepared: &mut [PreparedLesson], course_title: &str) {
        let pending: Vec<usize> = prepared
            .iter()
            .enumerate()
            .filter(|(_, p)| p.media.duration_seconds.is_none() || p.media.probe_version < PROBE_VERSION)
            .map(|(i, _)| i)
            .collect();
        let already = prepared.len() - pending.len();
        self.processed_lessons += already;
        if pending.is_empty() || self.toolchain.ffprobe.is_none() {
            self.processed_lessons += pending.len();
            self.finish_probe(prepared, &pending, course_title);
            return;
        }

        let paths: Vec<(usize, PathBuf)> = pending
            .iter()
            .map(|&i| (i, self.scan.files[prepared[i].plan.file].abs.clone()))
            .collect();
        let done = AtomicUsize::new(0);
        let next = AtomicUsize::new(0);
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(1, 4);
        let toolchain = self.toolchain;
        let results: Vec<(usize, MediaInfo)> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    let paths = &paths;
                    let done = &done;
                    let next = &next;
                    scope.spawn(move || {
                        let mut out = Vec::new();
                        loop {
                            let slot = next.fetch_add(1, AtomicOrdering::SeqCst);
                            let Some((index, path)) = paths.get(slot) else {
                                break;
                            };
                            if let Ok(info) = probe_media(toolchain, path) {
                                out.push((*index, info));
                            }
                            done.fetch_add(1, AtomicOrdering::SeqCst);
                        }
                        out
                    })
                })
                .collect();
            let mut last = usize::MAX;
            loop {
                let finished = done.load(AtomicOrdering::SeqCst);
                if finished != last {
                    last = finished;
                    let progress = 7.0
                        + ((self.processed_lessons + finished) as f64 / self.total_lessons as f64) * 78.0;
                    let _ = self.database.set_job_progress(
                        self.job_id,
                        progress,
                        Some(&format!("Analizando videos de {course_title} ({finished}/{})", paths.len())),
                    );
                }
                if finished >= paths.len() || handles.iter().all(|h| h.is_finished()) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(120));
            }
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        });
        self.processed_lessons += paths.len();
        for (index, info) in results {
            prepared[index].media = info;
        }
        self.finish_probe(prepared, &pending, course_title);
    }

    /// Fills what ffprobe could not say and adds what the companion files of each lesson say.
    fn finish_probe(&self, prepared: &mut [PreparedLesson], pending: &[usize], course_title: &str) {
        for &i in pending {
            let file = &self.scan.files[prepared[i].plan.file];
            prepared[i].media.container.get_or_insert(file.ext.clone());
            prepared[i].media.has_audio.get_or_insert(true);
            if let Some(side) = lesson_sidecar(&file.abs) {
                merge_sidecar_into_tags(&mut prepared[i].media.tags, side, course_title);
            }
        }
    }
}

/// Fills the gaps of what a file says about itself with what its companion files say.
fn merge_sidecar_into_tags(tags: &mut MediaTags, side: Sidecar, course_title: &str) {
    if tags.title.is_none() {
        tags.title = side.title.clone();
    }
    if tags.description.is_none() {
        tags.description = side.description.clone();
    }
    tags.season = tags.season.or(side.season);
    tags.episode = tags.episode.or(side.episode);
    tags.year = tags.year.or(side.year);
    if tags.genre.is_none() {
        tags.genre = side.genres.first().cloned();
    }
    if tags.artist.is_none() {
        tags.artist = side.author.clone();
    }
    if tags.show.is_none() && side.series {
        tags.show = Some(side.show.clone().unwrap_or_else(|| course_title.to_string()));
    }
}

/// Shows the title written inside a file (the episode's name) instead of the one made from its
/// file name when that says more: always for series (release-style names are poor), and for
/// courses only when the name is a placeholder such as "VID_2023". A title shared by several
/// files names the show, not the episode, and is ignored.
fn apply_embedded_titles(prepared: &mut [PreparedLesson], files: &[ScannedFile], course_title: &str, series: bool) {
    // What each file's own title says once the show's name and the episode code are removed.
    let titles: Vec<Option<String>> = prepared
        .iter()
        .map(|lesson| {
            let embedded = lesson.media.tags.title.as_deref()?;
            let show = lesson.media.tags.show.as_deref().unwrap_or("");
            let names: Vec<&str> = [course_title, show].into_iter().filter(|name| !name.trim().is_empty()).collect();
            episode_title(embedded, &files[lesson.plan.file].stem, &names)
        })
        .collect();
    let mut shared: HashMap<String, usize> = HashMap::new();
    for title in titles.iter().flatten() {
        *shared.entry(fold(title)).or_default() += 1;
    }
    for (lesson, title) in prepared.iter_mut().zip(titles) {
        let Some(title) = title else {
            continue;
        };
        if shared.get(&fold(&title)).copied().unwrap_or(0) > 1 {
            continue;
        }
        if series || is_generic_title(&lesson.plan.title) || is_placeholder_title(&lesson.plan.title) {
            let cleaned = clean_title(&title);
            lesson.plan.title = if cleaned.chars().any(char::is_alphabetic) { cleaned } else { title };
        }
    }
}

/// A series kept in one flat folder ("Show S01E01 … S04E20") is shown by season.
fn split_into_seasons(outline: &mut Vec<SectionPlan>, files: &[ScannedFile]) {
    if outline.len() != 1 {
        return;
    }
    let lessons = &outline[0].lessons;
    let seasons: Vec<Option<i64>> = lessons
        .iter()
        .map(|l| season_episode(&files[l.file].stem).map(|(season, _)| season))
        .collect();
    let known = seasons.iter().flatten().count();
    let distinct: BTreeSet<i64> = seasons.iter().flatten().copied().collect();
    if distinct.len() < 2 || known * 10 < lessons.len() * 8 {
        return;
    }
    // Only when the order already runs season after season (no season comes back later).
    let mut last = i64::MIN;
    for season in seasons.iter().flatten() {
        if *season < last {
            return;
        }
        last = *season;
    }
    let base = outline[0].rel.clone();
    let mut sections: Vec<SectionPlan> = Vec::new();
    let mut current: Option<i64> = None;
    for (lesson, season) in outline[0].lessons.drain(..).zip(seasons) {
        // Files whose name does not say stay with the season before them.
        let season = season.or(current).unwrap_or_else(|| *distinct.iter().next().expect("two seasons"));
        if current != Some(season) || sections.is_empty() {
            current = Some(season);
            sections.push(SectionPlan {
                rel: format!("{base}#temporada-{season}"),
                title: format!("Temporada {season}"),
                lessons: Vec::new(),
            });
        }
        sections.last_mut().expect("a section").lessons.push(lesson);
    }
    *outline = sections;
}

// ---------------------------------------------------------------------------------------------
// Persistence helpers (all run inside the per-course transaction)
// ---------------------------------------------------------------------------------------------

fn upsert_course(
    conn: &Connection,
    library_id: i64,
    course_root: &Path,
    course_key: &str,
    title: &str,
) -> Result<i64> {
    let root = course_root.to_string_lossy().to_string();
    let canonical = root.replace('\\', "/").trim_end_matches('/').to_string();

    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM courses WHERE library_id = ?1 AND relative_to_library = ?2 LIMIT 1",
            params![library_id, course_key],
            |r| r.get(0),
        )
        .optional()?
        .or(conn
            .query_row(
                "SELECT id FROM courses WHERE root_path = ?1 OR canonical_root_path = ?2 LIMIT 1",
                params![root, canonical],
                |r| r.get(0),
            )
            .optional()?);

    if let Some(id) = existing {
        conn.execute(
            "UPDATE courses
             SET library_id = ?2,
                 relative_to_library = ?3,
                 root_path = ?4,
                 canonical_root_path = ?5,
                 title = CASE WHEN COALESCE(custom_title, '') <> '' THEN custom_title ELSE ?6 END,
                 updated_at = CURRENT_TIMESTAMP
             WHERE id = ?1",
            params![id, library_id, course_key, root, canonical, title],
        )?;
        return Ok(id);
    }

    conn.execute(
        "INSERT INTO courses(library_id, course_uuid, relative_to_library, root_path, canonical_root_path, title)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![library_id, Uuid::new_v4().to_string(), course_key, root, canonical, title],
    )?;
    Ok(conn.last_insert_rowid())
}

fn upsert_section(conn: &Connection, course_id: i64, title: &str, relative_path: &str, position: i64) -> Result<i64> {
    conn.execute(
        "INSERT INTO course_sections(course_id, title, normalized_title, relative_path, position)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(course_id, relative_path) DO UPDATE SET
            title = excluded.title,
            normalized_title = excluded.normalized_title,
            position = excluded.position,
            updated_at = CURRENT_TIMESTAMP",
        params![course_id, title, fold(title), relative_path, position],
    )?;
    Ok(conn.query_row(
        "SELECT id FROM course_sections WHERE course_id = ?1 AND relative_path = ?2",
        params![course_id, relative_path],
        |row| row.get(0),
    )?)
}

/// Inserts or updates a lesson while preserving progress/notes/bookmarks when the file was
/// renamed or moved (matched by absolute path, course-relative path or content fingerprint).
#[allow(clippy::too_many_arguments)]
fn upsert_lesson_with_relink(
    conn: &Connection,
    course_id: i64,
    section_id: i64,
    title: &str,
    file_stem: &str,
    relative_path: &str,
    absolute_path: &str,
    fingerprint: &FileFingerprint,
    position: i64,
    media: &MediaInfo,
) -> Result<(i64, bool)> {
    let media_json = serde_json::to_string(media)?;
    let duration = media.duration_seconds;
    let update = |id: i64| -> Result<()> {
        conn.execute(
            "UPDATE lessons
             SET course_id = ?2, section_id = ?3, title = ?4, clean_title = ?5, file_stem = ?6,
                 relative_path = ?7, absolute_path = ?8, content_fingerprint = ?9, file_size_bytes = ?10,
                 duration_seconds = COALESCE(?11, duration_seconds), media_metadata_json = ?12,
                 position = ?13, last_detected_at = CURRENT_TIMESTAMP, updated_at = CURRENT_TIMESTAMP
             WHERE id = ?1",
            params![
                id,
                course_id,
                section_id,
                title,
                fold(title),
                file_stem,
                relative_path,
                absolute_path,
                fingerprint.content_hash,
                fingerprint.file_size_bytes as i64,
                duration,
                media_json,
                position,
            ],
        )?;
        Ok(())
    };

    if let Some(id) = conn
        .query_row("SELECT id FROM lessons WHERE absolute_path = ?1", params![absolute_path], |r| r.get(0))
        .optional()?
    {
        update(id)?;
        return Ok((id, false));
    }

    if let Some(id) = conn
        .query_row(
            "SELECT id FROM lessons WHERE course_id = ?1 AND relative_path = ?2 LIMIT 1",
            params![course_id, relative_path],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        update(id)?;
        return Ok((id, true));
    }

    let candidates: Vec<(i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, absolute_path FROM lessons WHERE content_fingerprint = ?1 AND file_size_bytes = ?2",
        )?;
        let rows = stmt.query_map(
            params![fingerprint.content_hash, fingerprint.file_size_bytes as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    for (id, old_path) in candidates {
        if !Path::new(&old_path).is_file() {
            update(id)?;
            return Ok((id, true));
        }
    }

    conn.execute(
        "INSERT INTO lessons(
            course_id, section_id, lesson_uuid, title, clean_title, relative_path, absolute_path,
            file_stem, content_fingerprint, file_size_bytes, duration_seconds, media_metadata_json, position
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            course_id,
            section_id,
            Uuid::new_v4().to_string(),
            title,
            fold(title),
            relative_path,
            absolute_path,
            file_stem,
            fingerprint.content_hash,
            fingerprint.file_size_bytes as i64,
            duration,
            media_json,
            position,
        ],
    )?;
    Ok((conn.last_insert_rowid(), false))
}

#[allow(clippy::too_many_arguments)]
fn upsert_asset(
    conn: &Connection,
    lesson_id: Option<i64>,
    course_id: Option<i64>,
    asset_kind: &str,
    title: &str,
    absolute_path: &str,
    relative_path: &str,
    extension: &str,
    file_size_bytes: i64,
    metadata_json: Option<serde_json::Value>,
    extracted_text: Option<String>,
    thumbnail_path: Option<String>,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO lesson_assets(
            lesson_id, course_id, asset_kind, title, absolute_path, relative_path, extension,
            file_size_bytes, metadata_json, extracted_text, thumbnail_path
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(absolute_path) DO UPDATE SET
            lesson_id = excluded.lesson_id,
            course_id = excluded.course_id,
            asset_kind = excluded.asset_kind,
            title = excluded.title,
            relative_path = excluded.relative_path,
            file_size_bytes = excluded.file_size_bytes,
            metadata_json = COALESCE(excluded.metadata_json, lesson_assets.metadata_json),
            extracted_text = COALESCE(excluded.extracted_text, lesson_assets.extracted_text),
            thumbnail_path = COALESCE(excluded.thumbnail_path, lesson_assets.thumbnail_path),
            updated_at = CURRENT_TIMESTAMP",
        params![
            lesson_id,
            course_id,
            asset_kind,
            title,
            absolute_path,
            relative_path,
            extension,
            file_size_bytes,
            metadata_json.map(|v| v.to_string()),
            extracted_text,
            thumbnail_path,
        ],
    )?;
    Ok(conn.query_row(
        "SELECT id FROM lesson_assets WHERE absolute_path = ?1",
        params![absolute_path],
        |row| row.get(0),
    )?)
}

#[allow(clippy::too_many_arguments)]
fn upsert_search_document(
    conn: &Connection,
    entity_type: &str,
    entity_id: i64,
    course_id: Option<i64>,
    lesson_id: Option<i64>,
    title: &str,
    body: &str,
    source_kind: &str,
    content_hash: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO search_documents(entity_type, entity_id, course_id, lesson_id, title, body, source_kind, content_hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(entity_type, entity_id, source_kind) DO UPDATE SET
            title = excluded.title,
            body = excluded.body,
            course_id = excluded.course_id,
            lesson_id = excluded.lesson_id,
            content_hash = excluded.content_hash,
            updated_at = CURRENT_TIMESTAMP",
        params![entity_type, entity_id, course_id, lesson_id, title, body, source_kind, content_hash],
    )?;
    Ok(())
}

fn upsert_fingerprint(conn: &Connection, absolute_path: &Path, extension: &str, fp: &FileFingerprint) -> Result<()> {
    conn.execute(
        "INSERT INTO file_fingerprints(
            absolute_path, canonical_path, file_name, extension, file_size_bytes, modified_at,
            partial_hash, fingerprint_key, last_seen_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, CURRENT_TIMESTAMP)
         ON CONFLICT(absolute_path) DO UPDATE SET
            canonical_path = excluded.canonical_path,
            file_size_bytes = excluded.file_size_bytes,
            modified_at = excluded.modified_at,
            partial_hash = excluded.partial_hash,
            fingerprint_key = excluded.fingerprint_key,
            last_seen_at = CURRENT_TIMESTAMP,
            updated_at = CURRENT_TIMESTAMP,
            missing_since = NULL",
        params![
            absolute_path.to_string_lossy().to_string(),
            absolute_path.to_string_lossy().replace('\\', "/"),
            absolute_path
                .file_name()
                .map(|v| v.to_string_lossy().to_string())
                .unwrap_or_default(),
            extension,
            fp.file_size_bytes as i64,
            fp.modified_at,
            fp.content_hash,
            fp.fingerprint_key,
        ],
    )
    .or_else(|err| {
        // fingerprint_key is UNIQUE: a stale row for the same key under another path is replaced.
        if matches!(err, rusqlite::Error::SqliteFailure(_, _)) {
            conn.execute("DELETE FROM file_fingerprints WHERE fingerprint_key = ?1", params![fp.fingerprint_key])?;
            conn.execute(
                "INSERT OR REPLACE INTO file_fingerprints(
                    absolute_path, canonical_path, file_name, extension, file_size_bytes, modified_at,
                    partial_hash, fingerprint_key, last_seen_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, CURRENT_TIMESTAMP)",
                params![
                    absolute_path.to_string_lossy().to_string(),
                    absolute_path.to_string_lossy().replace('\\', "/"),
                    absolute_path
                        .file_name()
                        .map(|v| v.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    extension,
                    fp.file_size_bytes as i64,
                    fp.modified_at,
                    fp.content_hash,
                    fp.fingerprint_key,
                ],
            )
        } else {
            Err(err)
        }
    })?;
    Ok(())
}

fn refresh_course_aggregates(database: &Database, course_id: i64) -> Result<()> {
    let conn = database.connection.lock();
    conn.execute(
        "UPDATE courses
         SET lesson_count = (SELECT COUNT(*) FROM lessons WHERE course_id = ?1),
             total_duration_seconds = (SELECT COALESCE(SUM(duration_seconds), 0) FROM lessons WHERE course_id = ?1),
             updated_at = CURRENT_TIMESTAMP
         WHERE id = ?1",
        params![course_id],
    )?;
    let (title, body): (String, String) = conn.query_row(
        "SELECT c.title,
                trim(
                  COALESCE(c.subtitle || char(10), '') ||
                  COALESCE(c.description || char(10), '') ||
                  COALESCE((SELECT group_concat(s.title, char(10)) FROM course_sections s WHERE s.course_id = c.id), '') || char(10) ||
                  COALESCE((SELECT group_concat(l.title, char(10)) FROM lessons l WHERE l.course_id = c.id), '') || char(10) ||
                  COALESCE((SELECT group_concat(substr(a.extracted_text, 1, 360), char(10)) FROM lesson_assets a WHERE a.course_id = c.id AND a.extracted_text IS NOT NULL), '')
                )
         FROM courses c WHERE c.id = ?1",
        params![course_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let hash = blake3::hash(format!("{title}\n{body}").as_bytes()).to_hex().to_string();
    upsert_search_document(&conn, "course", course_id, Some(course_id), None, &title, &body, "course-catalog", &hash)?;
    Ok(())
}

/// Removes lessons, materials, sections and courses whose files are gone from a library that
/// was just scanned completely. Progress stays in the portable vault on the drive, so a file
/// that comes back later recovers it.
fn prune_library(
    database: &Database,
    library_id: i64,
    only_course: Option<i64>,
    seen_lessons: &HashSet<i64>,
    seen_assets: &HashSet<String>,
    seen_courses: &HashSet<i64>,
) -> Result<usize> {
    let conn = database.connection.lock();
    let tx = conn.unchecked_transaction()?;

    let lessons: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT l.id, l.absolute_path FROM lessons l
             JOIN courses c ON c.id = l.course_id
             WHERE c.library_id = ?1 AND (?2 IS NULL OR c.id = ?2)",
        )?;
        let rows = stmt.query_map(params![library_id, only_course], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    let mut pruned = 0;
    for (id, path) in lessons {
        if !seen_lessons.contains(&id) && !Path::new(&path).is_file() {
            tx.execute("DELETE FROM lessons WHERE id = ?1", params![id])?;
            pruned += 1;
        }
    }

    let assets: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT a.id, a.absolute_path FROM lesson_assets a
             JOIN courses c ON c.id = a.course_id
             WHERE c.library_id = ?1 AND (?2 IS NULL OR c.id = ?2)",
        )?;
        let rows = stmt.query_map(params![library_id, only_course], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    for (id, path) in assets {
        if !seen_assets.contains(&path) && !Path::new(&path).is_file() {
            tx.execute("DELETE FROM lesson_assets WHERE id = ?1", params![id])?;
        }
    }

    tx.execute(
        "DELETE FROM course_sections
         WHERE course_id IN (SELECT id FROM courses WHERE library_id = ?1 AND (?2 IS NULL OR id = ?2))
           AND NOT EXISTS (SELECT 1 FROM lessons l WHERE l.section_id = course_sections.id)",
        params![library_id, only_course],
    )?;

    let courses: Vec<i64> = {
        let mut stmt = tx.prepare("SELECT id FROM courses WHERE library_id = ?1 AND (?2 IS NULL OR id = ?2)")?;
        let rows = stmt.query_map(params![library_id, only_course], |r| r.get(0))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    for id in courses {
        if seen_courses.contains(&id) {
            continue;
        }
        let remaining: i64 = tx.query_row("SELECT COUNT(*) FROM lessons WHERE course_id = ?1", params![id], |r| r.get(0))?;
        if remaining == 0 {
            tx.execute("UPDATE app_session SET course_id = NULL WHERE course_id = ?1", params![id])?;
            tx.execute("DELETE FROM courses WHERE id = ?1", params![id])?;
        }
    }
    tx.commit()?;
    Ok(pruned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(rel: &str) -> ScannedFile {
        let dir = rel.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
        let name = rel.rsplit('/').next().unwrap();
        let (stem, ext) = name.rsplit_once('.').unwrap();
        ScannedFile {
            abs: PathBuf::from("/lib").join(rel),
            rel: rel.to_string(),
            dir,
            stem: stem.to_string(),
            ext: ext.to_lowercase(),
            size: 1,
            modified: "0".into(),
        }
    }

    fn detect(root_name: &str, rels: &[&str]) -> Vec<String> {
        let files: Vec<ScannedFile> = rels.iter().map(|r| file(r)).collect();
        let tree = build_tree(&files, root_name);
        let mut roots: Vec<String> = detect_courses(&tree, Path::new("/nonexistent-lib"), &ScanRules::default())
            .roots
            .into_iter()
            .map(|(r, _)| r)
            .collect();
        roots.sort();
        roots
    }

    #[test]
    fn single_course_folder_is_not_split_into_modules() {
        let roots = detect(
            "Rust Avanzado",
            &["Modulo 1 - Intro/01.mp4", "Modulo 1 - Intro/02.mp4", "Modulo 2 - Datos/01.mp4"],
        );
        assert_eq!(roots, vec![""]);
        let roots = detect(
            "Python",
            &["1. Getting Started/a.mp4", "2. Basics/b.mp4", "3. Functions/c.mp4"],
        );
        assert_eq!(roots, vec![""]);
    }

    #[test]
    fn libraries_and_nested_collections() {
        let roots = detect(
            "MisCursos",
            &[
                "Curso Rust/Modulo 1/a.mp4",
                "Curso Rust/Modulo 2/b.mp4",
                "Curso Go/intro.mp4",
                "Programación/Curso Python/Unidad 1/a.mp4",
                "Programación/Curso Python/Unidad 2/b.mp4",
                "Programación/Bootcamp Web/Semana 1/a.mp4",
            ],
        );
        assert_eq!(
            roots,
            vec!["Curso Go", "Curso Rust", "Programación/Bootcamp Web", "Programación/Curso Python"]
        );
    }

    #[test]
    fn outline_orders_sections_and_hoists_lesson_folders() {
        let rels = [
            "Curso/Conclusion.mp4",
            "Curso/Modulo 10 - Deploy/1 - Docker.mp4",
            "Curso/Modulo 2 - Datos/Lesson 2/video.mp4",
            "Curso/Modulo 2 - Datos/Lesson 1/video.mp4",
            "Curso/Modulo 2 - Datos/Lesson 10/video.mp4",
            "Curso/Modulo 1 - Intro/10-final.mp4",
            "Curso/Modulo 1 - Intro/2-tipos.mp4",
            "Curso/Modulo 1 - Intro/1-bienvenida.mp4",
        ];
        let files: Vec<ScannedFile> = rels.iter().map(|r| file(r)).collect();
        let all: Vec<usize> = (0..files.len()).collect();
        let outline = build_outline(&files, "Curso", &all);
        let titles: Vec<&str> = outline.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, vec!["Intro", "Datos", "Deploy", "General"]);
        let first: Vec<&str> = outline[0].lessons.iter().map(|l| l.title.as_str()).collect();
        assert_eq!(first, vec!["Bienvenida", "Tipos", "Final"]);
        let second: Vec<&str> = outline[1].lessons.iter().map(|l| l.title.as_str()).collect();
        assert_eq!(second, vec!["Lesson 1", "Lesson 2", "Lesson 10"]);
        assert_eq!(outline[1].rel, "Modulo 2 - Datos");
    }

    #[test]
    fn subtitles_match_with_language_suffix() {
        assert_eq!(strip_language_suffix("01 Intro.es"), "01 intro");
        assert_eq!(strip_language_suffix("01 Intro_spa"), "01 intro");
        assert_eq!(strip_language_suffix("01 Intro (Spanish)"), "01 intro");
        assert_eq!(strip_language_suffix("Variables"), "variables");
    }

    // ── Series, descriptions and titles from inside the files ────────────────────────────────

    fn prepared(files: &mut Vec<ScannedFile>, rel: &str, title: &str, embedded: Option<&str>) -> PreparedLesson {
        files.push(file(rel));
        let mut media = MediaInfo::default();
        media.tags.title = embedded.map(str::to_string);
        PreparedLesson {
            plan: LessonPlan { file: files.len() - 1, title: title.to_string(), lesson_folder: None },
            section_index: 0,
            fingerprint: FileFingerprint {
                file_size_bytes: 1,
                modified_at: "0".into(),
                content_hash: "hash".into(),
                fingerprint_key: "key".into(),
            },
            media,
        }
    }

    #[test]
    fn series_episodes_show_the_name_written_inside_the_file() {
        let mut files = Vec::new();
        let mut lessons = vec![
            prepared(&mut files, "Dragon Ball/Dragon Ball - S01E01.mkv", "Dragon Ball - S01E01", Some("Dragon Ball - S01E01 - Bulma y Son Goku.mkv")),
            prepared(&mut files, "Dragon Ball/Dragon Ball - S01E02.mkv", "Dragon Ball - S01E02", Some("Dragon Ball - S01E02 - El Maestro Roshi.mkv")),
            // Nothing of its own inside: keeps what the file name says.
            prepared(&mut files, "Dragon Ball/Dragon Ball - S01E03.mkv", "Dragon Ball - S01E03", None),
            prepared(&mut files, "Dragon Ball/Dragon Ball - S01E04.mkv", "Dragon Ball - S01E04", Some("Dragon Ball")),
        ];
        apply_embedded_titles(&mut lessons, &files, "Dragon Ball - Episodios", true);
        let titles: Vec<&str> = lessons.iter().map(|l| l.plan.title.as_str()).collect();
        assert_eq!(
            titles,
            vec!["Bulma y Son Goku", "El Maestro Roshi", "Dragon Ball - S01E03", "Dragon Ball - S01E04"]
        );
    }

    #[test]
    fn a_title_shared_by_many_files_is_the_show_not_the_episode() {
        let mut files = Vec::new();
        let mut lessons = vec![
            prepared(&mut files, "S/S - S01E01.mkv", "S - S01E01", Some("La gran aventura")),
            prepared(&mut files, "S/S - S01E02.mkv", "S - S01E02", Some("La gran aventura")),
            prepared(&mut files, "S/S - S01E03.mkv", "S - S01E03", Some("Una sola vez")),
        ];
        apply_embedded_titles(&mut lessons, &files, "S", true);
        let titles: Vec<&str> = lessons.iter().map(|l| l.plan.title.as_str()).collect();
        assert_eq!(titles, vec!["S - S01E01", "S - S01E02", "Una sola vez"]);
    }

    #[test]
    fn courses_only_take_inner_titles_for_placeholder_names() {
        let mut files = Vec::new();
        let mut lessons = vec![
            prepared(&mut files, "C/01 Variables.mp4", "Variables", Some("Otro nombre distinto")),
            prepared(&mut files, "C/VID_20230115_101500.mp4", "VID 20230115 101500", Some("Instalando el entorno")),
        ];
        apply_embedded_titles(&mut lessons, &files, "Curso", false);
        assert_eq!(lessons[0].plan.title, "Variables", "a good file name is not replaced in a course");
        assert_eq!(lessons[1].plan.title, "Instalando el entorno", "a camera name is");
    }

    fn lesson_plans(files: &mut Vec<ScannedFile>, rels: &[&str]) -> Vec<LessonPlan> {
        rels.iter()
            .map(|rel| {
                files.push(file(rel));
                LessonPlan { file: files.len() - 1, title: rel.to_string(), lesson_folder: None }
            })
            .collect()
    }

    #[test]
    fn a_flat_series_folder_is_split_into_seasons() {
        let mut files = Vec::new();
        let lessons = lesson_plans(
            &mut files,
            &["Show/Show S01E01.mkv", "Show/Show S01E02.mkv", "Show/Show S02E01.mkv", "Show/Show S02E02.mkv", "Show/Show S02E03.mkv"],
        );
        let mut outline = vec![SectionPlan { rel: String::new(), title: "General".into(), lessons }];
        split_into_seasons(&mut outline, &files);
        let shape: Vec<(String, usize)> = outline.iter().map(|s| (s.title.clone(), s.lessons.len())).collect();
        assert_eq!(shape, vec![("Temporada 1".to_string(), 2), ("Temporada 2".to_string(), 3)]);
        assert_ne!(outline[0].rel, outline[1].rel, "sections need distinct identities");
    }

    #[test]
    fn seasons_are_not_invented() {
        let make = |rels: &[&str]| {
            let mut files = Vec::new();
            let lessons = lesson_plans(&mut files, rels);
            let mut outline = vec![SectionPlan { rel: String::new(), title: "General".into(), lessons }];
            split_into_seasons(&mut outline, &files);
            outline.len()
        };
        // One season only.
        assert_eq!(make(&["S/S S01E01.mkv", "S/S S01E02.mkv"]), 1);
        // The order does not run season after season: leave it alone.
        assert_eq!(make(&["S/S S01E01.mkv", "S/S S02E01.mkv", "S/S S01E02.mkv"]), 1);
        // Most files do not say which season they belong to.
        assert_eq!(make(&["S/a.mkv", "S/b.mkv", "S/c.mkv", "S/S S01E01.mkv", "S/S S02E01.mkv"]), 1);
        // Already organised in folders.
        let mut files = Vec::new();
        let first = lesson_plans(&mut files, &["S/T1/S S01E01.mkv"]);
        let second = lesson_plans(&mut files, &["S/T2/S S02E01.mkv"]);
        let mut outline = vec![
            SectionPlan { rel: "T1".into(), title: "T1".into(), lessons: first },
            SectionPlan { rel: "T2".into(), title: "T2".into(), lessons: second },
        ];
        split_into_seasons(&mut outline, &files);
        assert_eq!(outline.len(), 2);
        assert_eq!(outline[0].title, "T1");
    }

    #[test]
    fn companion_files_only_fill_what_the_media_does_not_say() {
        let mut tags = MediaTags { title: Some("Titulo del archivo".into()), ..Default::default() };
        let side = Sidecar {
            title: Some("Titulo del nfo".into()),
            description: Some("Sinopsis del nfo".into()),
            genres: vec!["Animación".into(), "Aventura".into()],
            year: Some(1986),
            season: Some(1),
            episode: Some(3),
            show: None,
            author: Some("Akira".into()),
            series: true,
        };
        merge_sidecar_into_tags(&mut tags, side, "Mi Serie");
        assert_eq!(tags.title.as_deref(), Some("Titulo del archivo"), "what the file says wins");
        assert_eq!(tags.description.as_deref(), Some("Sinopsis del nfo"));
        assert_eq!((tags.season, tags.episode, tags.year), (Some(1), Some(3), Some(1986)));
        assert_eq!(tags.genre.as_deref(), Some("Animación"));
        assert_eq!(tags.artist.as_deref(), Some("Akira"));
        assert_eq!(tags.show.as_deref(), Some("Mi Serie"), "a series companion without a name uses the folder's");

        // Existing values are never overwritten.
        let mut tags = MediaTags { description: Some("Propia".into()), season: Some(2), show: Some("Otra".into()), ..Default::default() };
        let side = Sidecar { description: Some("Ajena".into()), season: Some(9), show: Some("Nombre".into()), series: true, ..Default::default() };
        merge_sidecar_into_tags(&mut tags, side, "Mi Serie");
        assert_eq!(tags.description.as_deref(), Some("Propia"));
        assert_eq!(tags.season, Some(2));
        assert_eq!(tags.show.as_deref(), Some("Otra"));
    }

    // ── Whole runs, with real (tiny) media ───────────────────────────────────────────────────

    fn toolchain_with_ffmpeg() -> Option<MediaToolchain> {
        let toolchain = MediaToolchain::discover();
        (toolchain.ffmpeg.is_some() && toolchain.ffprobe.is_some()).then_some(toolchain)
    }

    /// A two-second clip. Every clip differs in its bytes (the creation time), because identical
    /// files are, rightly, taken for a renamed one.
    fn make_clip(toolchain: &MediaToolchain, path: &Path, tags: &[(&str, &str)]) {
        static CLIPS: AtomicUsize = AtomicUsize::new(0);
        let n = CLIPS.fetch_add(1, AtomicOrdering::SeqCst);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut command = std::process::Command::new(toolchain.ffmpeg.as_ref().unwrap());
        command.args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=160x120:r=10:d=2"]);
        command.arg("-metadata").arg(format!("creation_time=2020-01-01T00:{:02}:{:02}Z", (n / 60) % 60, n % 60));
        for (key, value) in tags {
            command.arg("-metadata").arg(format!("{key}={value}"));
        }
        command.args(["-pix_fmt", "yuv420p"]).arg(path);
        assert!(command.status().unwrap().success(), "ffmpeg could not make {}", path.display());
    }

    fn run_index(database: &Database, toolchain: &MediaToolchain, root: &str, job: &str) -> IndexSummary {
        database.queue_job(job, "index_library", Some(root), None).unwrap();
        index_library(database, toolchain, root, job).unwrap()
    }

    fn run_reindex(database: &Database, toolchain: &MediaToolchain, course_id: i64, job: &str) -> IndexSummary {
        database.queue_job(job, "index_course", None, None).unwrap();
        reindex_course(database, toolchain, course_id, job).unwrap()
    }

    fn course_named(database: &Database, folder: &str) -> crate::models::CourseCard {
        database
            .list_courses()
            .unwrap()
            .into_iter()
            .find(|c| c.root_path.ends_with(folder))
            .unwrap_or_else(|| panic!("no course in {folder}"))
    }

    fn lesson_titles(database: &Database, course_id: i64) -> Vec<(String, Vec<String>)> {
        database
            .get_course_detail(course_id)
            .unwrap()
            .sections
            .into_iter()
            .map(|s| (s.title, s.lessons.into_iter().map(|l| l.title).collect()))
            .collect()
    }

    #[test]
    fn reindexing_one_content_keeps_progress_and_leaves_the_rest_alone() {
        let Some(toolchain) = toolchain_with_ffmpeg() else {
            eprintln!("sin ffmpeg/ffprobe: prueba omitida");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let database = Database::open(crate::storage::AppPaths::from_custom_root(&dir.path().join("app")).unwrap()).unwrap();
        let library = dir.path().join("library");
        let root = library.to_string_lossy().to_string();
        let show = library.join("Dragon Show");
        let rust = library.join("Curso Rust");

        // A series in one flat folder, tagged the way a muxing tool does.
        for (name, title, description) in [
            ("S01E01", "Dragon Show - S01E01 - Bulma y Son Goku.mkv", "Bulma busca las esferas."),
            ("S01E02", "Dragon Show - S01E02 - El Maestro Roshi.mkv", ""),
            ("S02E01", "Dragon Show - S02E01 - Un nuevo comienzo.mkv", ""),
            ("S02E02", "Dragon Show - S02E02 - La batalla.mkv", ""),
        ] {
            let mut tags = vec![("title", title)];
            if !description.is_empty() {
                tags.push(("description", description));
            }
            make_clip(&toolchain, &show.join(format!("Dragon Show - {name}.mkv")), &tags);
        }
        for name in ["01 Introduccion", "02 Variables", "03 Funciones"] {
            make_clip(&toolchain, &rust.join(format!("{name}.mp4")), &[]);
        }

        run_index(&database, &toolchain, &root, "job-index");
        let series = course_named(&database, "Dragon Show");
        let course = course_named(&database, "Curso Rust");
        assert!(series.is_series(), "kind: {}", series.kind);
        assert!(!course.is_series());
        assert_eq!(
            lesson_titles(&database, series.id),
            vec![
                ("Temporada 1".to_string(), vec!["Bulma y Son Goku".to_string(), "El Maestro Roshi".to_string()]),
                ("Temporada 2".to_string(), vec!["Un nuevo comienzo".to_string(), "La batalla".to_string()]),
            ]
        );
        let detail = database.get_course_detail(series.id).unwrap();
        let first = &detail.sections[0].lessons[0];
        let described = first.media_info.as_ref().and_then(|m| m.tags.description.clone());
        assert_eq!(described.as_deref(), Some("Bulma busca las esferas."), "descriptions come from the file");

        // The viewer's progress.
        let second = detail.sections[0].lessons[1].clone();
        database
            .save_progress(crate::models::SaveProgressInput {
                lesson_id: first.id,
                current_time_seconds: 1,
                speed: 1.25,
                volume: 0.8,
                completed: false,
                capture_watch_history: false,
            })
            .unwrap();
        database.set_lesson_completed(second.id, true).unwrap();

        // The folders change: a new episode in the series; the course loses a lesson and gains one.
        make_clip(
            &toolchain,
            &show.join("Dragon Show - S01E03.mkv"),
            &[("title", "Dragon Show - S01E03 - La Esfera de 4 Estrellas.mkv")],
        );
        make_clip(&toolchain, &rust.join("04 Ownership.mp4"), &[]);
        std::fs::remove_file(rust.join("03 Funciones.mp4")).unwrap();

        // Re-analysing the series updates the series only.
        let summary = run_reindex(&database, &toolchain, series.id, "job-series");
        assert_eq!(summary.courses_indexed, 1);
        let reindexed = lesson_titles(&database, series.id);
        assert_eq!(reindexed[0].1, vec!["Bulma y Son Goku", "El Maestro Roshi", "La Esfera de 4 Estrellas"]);
        let detail = database.get_course_detail(series.id).unwrap();
        let (kept_first, kept_second) = (&detail.sections[0].lessons[0], &detail.sections[0].lessons[1]);
        assert_eq!((kept_first.id, kept_second.id), (first.id, second.id), "lessons keep their identity");
        assert_eq!(kept_first.progress_seconds, 1);
        assert!((kept_first.speed - 1.25).abs() < 1e-6);
        assert!(kept_second.completed);
        let described = kept_first.media_info.as_ref().and_then(|m| m.tags.description.clone());
        assert_eq!(described.as_deref(), Some("Bulma busca las esferas."));
        let card = course_named(&database, "Dragon Show");
        let cover = card.cover_path.as_deref().expect("the series has a cover");
        assert!(Path::new(cover).is_file(), "{cover}");

        // The other course was not touched: it still shows what it had, even the lesson whose
        // file is gone, and does not know about the new file yet.
        let untouched: Vec<String> = lesson_titles(&database, course.id).into_iter().flat_map(|(_, l)| l).collect();
        assert_eq!(untouched.len(), 3, "{untouched:?}");
        assert!(untouched.iter().any(|t| t.contains("Funciones")), "{untouched:?}");
        assert!(!untouched.iter().any(|t| t.contains("Ownership")), "{untouched:?}");

        // Re-analysing that one brings it up to date and removes what is gone.
        let summary = run_reindex(&database, &toolchain, course.id, "job-course");
        assert_eq!(summary.pruned_lessons, 1);
        let updated: Vec<String> = lesson_titles(&database, course.id).into_iter().flat_map(|(_, l)| l).collect();
        assert_eq!(updated.len(), 3, "{updated:?}");
        assert!(updated.iter().any(|t| t.contains("Ownership")) && !updated.iter().any(|t| t.contains("Funciones")), "{updated:?}");

        // A content that is no longer where it was is reported, not guessed at.
        std::fs::remove_dir_all(&rust).unwrap();
        database.queue_job("job-gone", "index_course", None, None).unwrap();
        let error = reindex_course(&database, &toolchain, course.id, "job-gone").unwrap_err().to_string();
        assert!(error.contains("No se encontró"), "{error}");
    }
}
