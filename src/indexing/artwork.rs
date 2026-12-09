//! Course covers and lesson thumbnails.
//!
//! Cover priority (best first):
//! 1. Chosen by the user in the app (`cover_source = 'user'`), never replaced automatically.
//! 2. `.organicursos/cover.(jpg|png|webp)` inside the course (travels with the drive).
//! 3. An image shipped with the course ("cover.jpg", "portada.png", the only image at the root...).
//! 4. Cover art embedded in the first videos/audios (`attached_pic`).
//! 5. The decisive frame of the first videos (see `media::framepick`): sharp, well exposed,
//!    colourful, without black bars and typical of the content. Taken from early lessons only,
//!    so a series never gives away its story.
//!
//! The chosen picture is always copied (downscaled) into the local cache so the library keeps
//! its covers when the drive is disconnected.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use image::imageops::FilterType;
use rusqlite::{params, OptionalExtension};

use crate::config::VAULT_DIR_NAME;
use crate::db::Database;
use crate::indexing::text::{fold, words};
use crate::media::ffmpeg::extract_attached_picture;
use crate::media::framepick::{self, PickPlan, FRAMEPICK_VERSION};
use crate::media::tools::MediaToolchain;
use crate::models::MediaInfo;

const COVER_WIDTH: u32 = 960;
const THUMB_WIDTH: u32 = 480;
/// Frames are read a bit larger than the final picture: black bars are cut off afterwards.
const COVER_GRAB_WIDTH: u32 = 1280;
const THUMB_GRAB_WIDTH: u32 = 640;

struct CourseArtInput {
    id: i64,
    uuid: String,
    title: String,
    root: PathBuf,
    cover_path: Option<String>,
    cover_source: Option<String>,
    images: Vec<(String, String)>, // (absolute, relative to course)
    lessons: Vec<(String, Option<String>, Option<String>)>, // (absolute, media json, content hash)
}

fn load_inputs(database: &Database, course_id: i64) -> Result<Option<CourseArtInput>> {
    let conn = database.connection.lock();
    let base: Option<(String, String, String, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT COALESCE(course_uuid, ''), title, root_path, cover_path, cover_source FROM courses WHERE id = ?1",
            params![course_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let Some((uuid, title, root, cover_path, cover_source)) = base else {
        return Ok(None);
    };
    let images = {
        let mut stmt = conn.prepare(
            "SELECT absolute_path, relative_path FROM lesson_assets WHERE course_id = ?1 AND asset_kind = 'image'",
        )?;
        let rows = stmt.query_map(params![course_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    let lessons = {
        let mut stmt = conn.prepare(
            "SELECT absolute_path, media_metadata_json, content_fingerprint FROM lessons
             WHERE course_id = ?1 ORDER BY position ASC LIMIT 8",
        )?;
        let rows = stmt.query_map(params![course_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    Ok(Some(CourseArtInput {
        id: course_id,
        uuid,
        title,
        root: PathBuf::from(root),
        cover_path,
        cover_source,
        images,
        lessons,
    }))
}

/// Picks and caches the best cover for each course. With `force` the automatic choice starts
/// over (a cover chosen by the user is never touched). `progress(done, total)` is called after each.
pub fn refresh_course_covers(
    database: &Database,
    toolchain: &MediaToolchain,
    course_ids: &[i64],
    force: bool,
    mut progress: impl FnMut(usize, usize),
) -> Result<()> {
    for (index, course_id) in course_ids.iter().enumerate() {
        if let Ok(Some(input)) = load_inputs(database, *course_id) {
            if let Some((path, source)) = choose_cover(database, toolchain, &input, force) {
                let changed = input.cover_path.as_deref() != Some(path.as_str())
                    || input.cover_source.as_deref() != Some(source);
                if changed {
                    let conn = database.connection.lock();
                    let _ = conn.execute(
                        "UPDATE courses SET cover_path = ?2, cover_source = ?3, updated_at = CURRENT_TIMESTAMP WHERE id = ?1",
                        params![input.id, path, source],
                    );
                }
            }
        }
        progress(index + 1, course_ids.len());
    }
    Ok(())
}

fn choose_cover(
    database: &Database,
    toolchain: &MediaToolchain,
    input: &CourseArtInput,
    force: bool,
) -> Option<(String, &'static str)> {
    if input.cover_source.as_deref() == Some("user") {
        if let Some(path) = &input.cover_path {
            if Path::new(path).is_file() {
                return Some((path.clone(), "user"));
            }
        }
    }
    let covers_dir = &database.paths.covers_dir;
    let course_available = input.root.is_dir();

    if course_available {
        for ext in ["jpg", "jpeg", "png", "webp"] {
            let portable = input.root.join(VAULT_DIR_NAME).join(format!("cover.{ext}"));
            if portable.is_file() {
                if let Some(cached) = cache_image(&portable, covers_dir, &input.uuid) {
                    return Some((cached, "portable"));
                }
            }
        }
        if let Some(best) = best_folder_image(input) {
            if let Some(cached) = cache_image(Path::new(&best), covers_dir, &input.uuid) {
                return Some((cached, "folder"));
            }
        }
    }

    // Keep a previous automatic choice while the drive is away.
    if !course_available {
        if let (Some(path), Some(source)) = (&input.cover_path, &input.cover_source) {
            if Path::new(path).is_file() {
                let source: &'static str = match source.as_str() {
                    "portable" => "portable",
                    "folder" => "folder",
                    "embedded" => "embedded",
                    _ => "generated",
                };
                return Some((path.clone(), source));
            }
        }
        return None;
    }

    for (absolute, media_json, hash) in input.lessons.iter().take(4) {
        let media: Option<MediaInfo> = media_json.as_deref().and_then(|raw| serde_json::from_str(raw).ok());
        let Some(stream) = media.as_ref().and_then(|m| m.cover_stream) else {
            continue;
        };
        let key = hash.clone().unwrap_or_else(|| input.uuid.clone());
        let target = covers_dir.join(format!("{key}-embedded.jpg"));
        if target.is_file() || extract_attached_picture(toolchain, Path::new(absolute), stream, &target).is_ok() {
            return Some((target.to_string_lossy().to_string(), "embedded"));
        }
    }

    generated_cover(database, toolchain, input, force).map(|p| (p, "generated"))
}

/// Downscales `source` into the cover cache. The cache name depends on the source path, size
/// and mtime, so an unchanged picture is never processed twice.
fn cache_image(source: &Path, covers_dir: &Path, course_uuid: &str) -> Option<String> {
    let meta = source.metadata().ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = blake3::hash(format!("{}:{}:{}", source.to_string_lossy(), meta.len(), modified).as_bytes())
        .to_hex()
        .to_string();
    let target = covers_dir.join(format!("{course_uuid}-{}.jpg", &key[..16]));
    if target.is_file() {
        return Some(target.to_string_lossy().to_string());
    }
    let image = image::open(source).ok()?;
    let image = if image.width() > COVER_WIDTH {
        image.resize(COVER_WIDTH, COVER_WIDTH * 4, FilterType::Lanczos3)
    } else {
        image
    };
    std::fs::create_dir_all(covers_dir).ok()?;
    image.to_rgb8().save(&target).ok()?;
    Some(target.to_string_lossy().to_string())
}

const COVER_WORDS: &[&str] = &[
    "cover", "portada", "caratula", "folder", "poster", "front", "artwork", "thumbnail", "thumb",
    "banner", "cartel", "miniatura", "keyart", "logo", "header", "hero", "course", "curso",
];

fn best_folder_image(input: &CourseArtInput) -> Option<String> {
    let root_images = input.images.iter().filter(|(_, rel)| !rel.contains('/')).count();
    let title_words: Vec<String> = words(&input.title).into_iter().filter(|w| w.len() > 3).collect();
    let mut best: Option<(i32, String)> = None;

    for (absolute, relative) in &input.images {
        let depth = relative.matches('/').count();
        let stem = Path::new(relative)
            .file_stem()
            .map(|s| fold(&s.to_string_lossy()))
            .unwrap_or_default();
        let stem_words = words(&stem);
        let mut score: i32 = 0;
        if stem_words.iter().any(|w| COVER_WORDS[..13].contains(&w.as_str())) {
            score += if COVER_WORDS[..13].contains(&stem.as_str()) { 100 } else { 75 };
        } else if stem_words.iter().any(|w| COVER_WORDS.contains(&w.as_str())) {
            score += 40;
        }
        if !title_words.is_empty() && title_words.iter().filter(|w| stem_words.contains(w)).count() * 2 >= title_words.len() {
            score += 45;
        }
        if score == 0 {
            if depth == 0 && root_images == 1 {
                score = 35; // the only picture next to the lessons is almost always the cover
            } else {
                continue;
            }
        }
        score -= match depth {
            0 => 0,
            1 => {
                let parent = fold(relative.split('/').next().unwrap_or(""));
                if ["img", "imgs", "images", "imagenes", "cover", "covers", "portada", "assets", "art"]
                    .contains(&parent.as_str())
                {
                    5
                } else {
                    20
                }
            }
            _ => 45,
        };
        let Ok((w, h)) = image::image_dimensions(absolute) else {
            continue;
        };
        let (min_side, aspect) = (w.min(h), w as f32 / h.max(1) as f32);
        if min_side < 150 || !(0.45..=2.6).contains(&aspect) {
            continue;
        }
        score += (min_side / 40).min(25) as i32;
        if score >= 30 && best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, absolute.clone()));
        }
    }
    best.map(|(_, path)| path)
}

/// A video that can stand for the course on its cover.
struct CoverSource {
    path: PathBuf,
    duration: f64,
    /// Stable identity of the file's content (changes when the file does).
    key: String,
}

/// Up to three videos among the first lessons — the first, one in the middle and the last of
/// them — so the cover reflects the content without giving away what comes later.
fn cover_sources(input: &CourseArtInput) -> Vec<CoverSource> {
    let videos: Vec<CoverSource> = input
        .lessons
        .iter()
        .filter_map(|(absolute, media_json, hash)| {
            let media: Option<MediaInfo> = media_json.as_deref().and_then(|raw| serde_json::from_str(raw).ok());
            // Audio has no picture to show; unknown media is worth a try.
            if media.as_ref().is_some_and(|m| m.video_codec.is_none() && m.width.is_none() && m.video_stream.is_none()) {
                return None;
            }
            if !Path::new(absolute).is_file() {
                return None;
            }
            Some(CoverSource {
                path: PathBuf::from(absolute),
                duration: media.as_ref().and_then(|m| m.duration_seconds).unwrap_or(0).max(0) as f64,
                key: hash.clone().unwrap_or_else(|| blake3::hash(absolute.as_bytes()).to_hex().to_string()),
            })
        })
        .collect();
    let last = videos.len().saturating_sub(1);
    let mut picks = vec![0, last / 2, last];
    picks.dedup();
    picks.sort_unstable();
    picks.dedup();
    let mut videos: Vec<Option<CoverSource>> = videos.into_iter().map(Some).collect();
    picks
        .into_iter()
        .filter_map(|index| videos.get_mut(index).and_then(Option::take))
        .collect()
}

/// Scales a picture down to `width` (never up).
fn fit_width(image: image::RgbImage, width: u32) -> image::RgbImage {
    if image.width() <= width {
        return image;
    }
    let height = (f64::from(image.height()) * f64::from(width) / f64::from(image.width())).round().max(1.0) as u32;
    image::imageops::resize(&image, width, height, FilterType::Lanczos3)
}

/// Deletes the generated covers of `owner` that are not `keep` (older picking logic or files).
fn remove_stale_generated(covers_dir: &Path, owner: &str, keep: &Path) {
    let prefix = format!("{owner}-gen");
    let Ok(entries) = std::fs::read_dir(covers_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let stale = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".jpg"));
        if stale && path != keep {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The decisive frame of the first videos. It is cached under a name made of the picking logic
/// version and the files it came from, so an unchanged course never repeats the work and a
/// better picker (or different files) produces a new one. `force` repeats the pick regardless.
fn generated_cover(database: &Database, toolchain: &MediaToolchain, input: &CourseArtInput, force: bool) -> Option<String> {
    toolchain.ffmpeg.as_ref()?;
    let sources = cover_sources(input);
    if sources.is_empty() {
        return None;
    }
    let covers_dir = &database.paths.covers_dir;
    let owner = if input.uuid.is_empty() { format!("c{}", input.id) } else { input.uuid.clone() };
    let fingerprint = {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&FRAMEPICK_VERSION.to_le_bytes());
        for source in &sources {
            hasher.update(source.key.as_bytes());
            hasher.update(b"|");
        }
        hasher.finalize().to_hex().to_string()
    };
    let target = covers_dir.join(format!("{owner}-gen{FRAMEPICK_VERSION}-{}.jpg", &fingerprint[..12]));
    if target.is_file() && !force {
        return Some(target.to_string_lossy().to_string());
    }
    let videos: Vec<(PathBuf, f64)> = sources.iter().map(|s| (s.path.clone(), s.duration)).collect();
    let plan = PickPlan {
        // A single video (a film, a standalone class) needs more candidates than a series does.
        per_video: if videos.len() == 1 { 6 } else { 3 },
        width: COVER_GRAB_WIDTH,
        budget: Duration::from_secs(25),
    };
    let frame = fit_width(framepick::best_frame(toolchain, &videos, &plan)?, COVER_WIDTH);
    framepick::save_jpeg(&frame, &target, 88).ok()?;
    remove_stale_generated(covers_dir, &owner, &target);
    Some(target.to_string_lossy().to_string())
}

/// Thumbnail for one lesson (cached by content hash). Returns the local path.
pub fn ensure_lesson_thumbnail(
    database: &Database,
    toolchain: &MediaToolchain,
    lesson_id: i64,
) -> Option<PathBuf> {
    let row: Option<(String, Option<String>, Option<String>, Option<i64>)> = {
        let conn = database.connection.lock();
        conn.query_row(
            "SELECT absolute_path, content_fingerprint, media_metadata_json, duration_seconds FROM lessons WHERE id = ?1",
            params![lesson_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .ok()
        .flatten()
    };
    let (absolute, hash, media_json, duration) = row?;
    let media: Option<MediaInfo> = media_json.as_deref().and_then(|raw| serde_json::from_str(raw).ok());
    let key = hash.unwrap_or_else(|| blake3::hash(absolute.as_bytes()).to_hex().to_string());
    let target = database.paths.thumbnails_dir.join(format!("{key}-t{FRAMEPICK_VERSION}.jpg"));
    if !target.is_file() {
        if !Path::new(&absolute).is_file() {
            return None;
        }
        if let Some(stream) = media.as_ref().and_then(|m| m.cover_stream) {
            if media.as_ref().is_some_and(|m| m.video_stream.is_none()) {
                extract_attached_picture(toolchain, Path::new(&absolute), stream, &target).ok()?;
            }
        }
        if !target.is_file() {
            let duration = duration.or_else(|| media.as_ref().and_then(|m| m.duration_seconds)).unwrap_or(0).max(0) as f64;
            let plan = PickPlan { per_video: 3, width: THUMB_GRAB_WIDTH, budget: Duration::from_secs(12) };
            let frame = framepick::best_frame(toolchain, &[(PathBuf::from(&absolute), duration)], &plan)?;
            framepick::save_jpeg(&fit_width(frame, THUMB_WIDTH), &target, 85).ok()?;
        }
    }
    let path = target.to_string_lossy().to_string();
    let conn = database.connection.lock();
    let _ = conn.execute(
        "UPDATE lesson_assets SET thumbnail_path = ?2 WHERE lesson_id = ?1 AND asset_kind IN ('video', 'audio')",
        params![lesson_id, path],
    );
    Some(target)
}

/// Sets a picture chosen by the user as the course cover (copied into the cache and also
/// saved next to the course so other computers get it).
pub fn set_user_cover(database: &Database, course_id: i64, source: &Path) -> Result<String> {
    let (uuid, root): (String, String) = {
        let conn = database.connection.lock();
        conn.query_row(
            "SELECT COALESCE(course_uuid, ''), root_path FROM courses WHERE id = ?1",
            params![course_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?
    };
    let cached = cache_image(source, &database.paths.covers_dir, &uuid)
        .ok_or_else(|| anyhow::anyhow!("No se pudo leer la imagen"))?;
    let vault_dir = Path::new(&root).join(VAULT_DIR_NAME);
    if Path::new(&root).is_dir() && std::fs::create_dir_all(&vault_dir).is_ok() {
        let _ = std::fs::copy(&cached, vault_dir.join("cover.jpg"));
    }
    let conn = database.connection.lock();
    conn.execute(
        "UPDATE courses SET cover_path = ?2, cover_source = 'user', updated_at = CURRENT_TIMESTAMP WHERE id = ?1",
        params![course_id, cached],
    )?;
    Ok(cached)
}

/// Uses the exact frame of `video` at `at_seconds` (what the person is looking at in the player)
/// as the course cover. Black bars are cut off. Like any chosen cover, it is kept.
pub fn set_cover_from_frame(
    database: &Database,
    toolchain: &MediaToolchain,
    course_id: i64,
    video: &Path,
    at_seconds: f64,
) -> Result<String> {
    let frame = framepick::frame_at(toolchain, video, at_seconds, COVER_GRAB_WIDTH)
        .ok_or_else(|| anyhow::anyhow!("No se pudo leer ese fotograma"))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging = database.paths.covers_dir.join(format!(".pick-{}-{nanos}.jpg", std::process::id()));
    framepick::save_jpeg(&fit_width(frame, COVER_WIDTH), &staging, 92)?;
    let result = set_user_cover(database, course_id, &staging);
    let _ = std::fs::remove_file(&staging);
    result
}

/// Gives up the cover the person chose: the copy saved next to the content goes away and the
/// app picks one by itself again. Needs the content to be reachable, or the saved copy would
/// come back the next time the drive is connected.
pub fn clear_user_cover(database: &Database, toolchain: &MediaToolchain, course_id: i64) -> Result<()> {
    let root: String = {
        let conn = database.connection.lock();
        conn.query_row("SELECT root_path FROM courses WHERE id = ?1", params![course_id], |r| r.get(0))?
    };
    if !Path::new(&root).is_dir() {
        anyhow::bail!("Conecta la unidad para volver a la portada automática.");
    }
    let saved = Path::new(&root).join(VAULT_DIR_NAME).join("cover.jpg");
    if saved.exists() {
        std::fs::remove_file(&saved)?;
    }
    {
        let conn = database.connection.lock();
        conn.execute(
            "UPDATE courses SET cover_path = NULL, cover_source = NULL, updated_at = CURRENT_TIMESTAMP WHERE id = ?1",
            params![course_id],
        )?;
    }
    refresh_course_covers(database, toolchain, &[course_id], true, |_, _| {})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::AppPaths;

    fn database(dir: &Path) -> Database {
        Database::open(AppPaths::from_custom_root(dir).unwrap()).unwrap()
    }

    fn ffmpeg_toolchain() -> Option<MediaToolchain> {
        let toolchain = MediaToolchain::discover();
        toolchain.ffmpeg.is_some().then_some(toolchain)
    }

    /// A short test-pattern clip with a key frame every second.
    fn make_clip(toolchain: &MediaToolchain, path: &Path, source: &str, filter: Option<&str>) -> bool {
        let Some(ffmpeg) = toolchain.ffmpeg.as_ref() else {
            return false;
        };
        let mut command = std::process::Command::new(ffmpeg);
        command.args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", source]);
        if let Some(filter) = filter {
            command.args(["-vf", filter]);
        }
        command.args(["-g", "25", "-pix_fmt", "yuv420p"]).arg(path);
        command.status().is_ok_and(|status| status.success())
    }

    fn input(root: &Path, lessons: Vec<(String, Option<String>, Option<String>)>) -> CourseArtInput {
        CourseArtInput {
            id: 7,
            uuid: "course-uuid".into(),
            title: "Mi serie".into(),
            root: root.to_path_buf(),
            cover_path: None,
            cover_source: None,
            images: Vec::new(),
            lessons,
        }
    }

    fn lesson(path: &Path, key: &str) -> (String, Option<String>, Option<String>) {
        (path.to_string_lossy().to_string(), None, Some(key.to_string()))
    }

    fn write_jpeg(path: &Path, shade: u8) {
        image::RgbImage::from_pixel(64, 48, image::Rgb([shade, shade, shade])).save(path).unwrap();
    }

    #[test]
    fn the_generated_cover_is_cached_forced_and_replaced() {
        let Some(toolchain) = ffmpeg_toolchain() else {
            eprintln!("sin ffmpeg: prueba omitida");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let database = database(dir.path());
        let videos = dir.path().join("videos");
        std::fs::create_dir_all(&videos).unwrap();
        let (a, b) = (videos.join("a.mp4"), videos.join("b.mp4"));
        if !make_clip(&toolchain, &a, "testsrc2=s=480x360:r=25:d=30", Some("pad=640:360:80:0:black"))
            || !make_clip(&toolchain, &b, "testsrc2=s=640x360:r=25:d=30", None)
        {
            eprintln!("ffmpeg no pudo crear los videos de prueba: omitida");
            return;
        }
        let covers = database.paths.covers_dir.clone();
        let mut course = input(&videos, vec![lesson(&a, "key-a"), lesson(&b, "key-b")]);

        let first = generated_cover(&database, &toolchain, &course, false).expect("a generated cover");
        let first_path = PathBuf::from(&first);
        assert!(first_path.starts_with(&covers));
        assert!(first.contains(&format!("course-uuid-gen{FRAMEPICK_VERSION}-")), "{first}");
        let picture = image::open(&first_path).unwrap();
        assert!(picture.width() <= COVER_WIDTH && picture.width() >= 200, "{}", picture.width());

        // Unchanged files and logic: the cached picture is reused, not made again.
        write_jpeg(&first_path, 200);
        let sentinel = std::fs::read(&first_path).unwrap();
        assert_eq!(generated_cover(&database, &toolchain, &course, false).as_deref(), Some(first.as_str()));
        assert_eq!(std::fs::read(&first_path).unwrap(), sentinel, "it must not be regenerated");

        // Forcing starts over under the same name.
        assert_eq!(generated_cover(&database, &toolchain, &course, true).as_deref(), Some(first.as_str()));
        assert_ne!(std::fs::read(&first_path).unwrap(), sentinel, "force makes a new pick");

        // Different files give a new cover and the old automatic ones go away; others stay.
        let old_logic = covers.join("course-uuid-gen1-0123456789ab.jpg");
        let user_cache = covers.join("course-uuid-aaaabbbbccccdddd.jpg");
        let other_course = covers.join("other-uuid-gen2-0123456789ab.jpg");
        for path in [&old_logic, &user_cache, &other_course] {
            write_jpeg(path, 90);
        }
        course.lessons[1] = lesson(&b, "key-b-changed");
        let second = generated_cover(&database, &toolchain, &course, false).expect("a new cover");
        assert_ne!(second, first);
        assert!(Path::new(&second).is_file());
        assert!(!first_path.exists() && !old_logic.exists(), "stale generated covers are removed");
        assert!(user_cache.is_file() && other_course.is_file(), "nothing else is touched");
    }

    #[test]
    fn only_a_few_early_videos_are_used_and_audio_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let mut lessons = Vec::new();
        for n in 0..8 {
            let path = dir.path().join(format!("{n}.mkv"));
            std::fs::write(&path, b"x").unwrap();
            lessons.push(lesson(&path, &format!("k{n}")));
        }
        let course = input(dir.path(), lessons);
        let keys: Vec<String> = cover_sources(&course).into_iter().map(|s| s.key).collect();
        assert_eq!(keys, vec!["k0", "k3", "k7"]);

        // Audio-only lessons have no picture.
        let audio = r#"{"durationSeconds":60,"videoCodec":null,"width":null,"hasAudio":true}"#;
        let mut lessons = Vec::new();
        for n in 0..3 {
            let path = dir.path().join(format!("{n}.mkv"));
            lessons.push((path.to_string_lossy().to_string(), Some(audio.to_string()), Some(format!("k{n}"))));
        }
        assert!(cover_sources(&input(dir.path(), lessons)).is_empty());

        // One video: just that one.
        let single = input(dir.path(), vec![lesson(&dir.path().join("0.mkv"), "only")]);
        assert_eq!(cover_sources(&single).len(), 1);
        // Missing files are skipped.
        let missing = input(dir.path(), vec![lesson(&dir.path().join("gone.mkv"), "gone")]);
        assert!(cover_sources(&missing).is_empty());
    }

    #[test]
    fn the_users_cover_is_never_replaced_even_when_forced() {
        let dir = tempfile::tempdir().unwrap();
        let database = database(dir.path());
        let mine = dir.path().join("mine.jpg");
        write_jpeg(&mine, 120);
        let mut course = input(dir.path(), Vec::new());
        course.cover_path = Some(mine.to_string_lossy().to_string());
        course.cover_source = Some("user".into());
        for force in [false, true] {
            assert_eq!(
                choose_cover(&database, &MediaToolchain::discover(), &course, force),
                Some((mine.to_string_lossy().to_string(), "user"))
            );
        }
    }

    #[test]
    fn automatic_covers_are_kept_while_the_drive_is_away() {
        let dir = tempfile::tempdir().unwrap();
        let database = database(dir.path());
        let previous = dir.path().join("previous.jpg");
        write_jpeg(&previous, 70);
        let mut course = input(&dir.path().join("not-connected"), Vec::new());
        course.cover_path = Some(previous.to_string_lossy().to_string());
        course.cover_source = Some("generated".into());
        let chosen = choose_cover(&database, &MediaToolchain::discover(), &course, true);
        assert_eq!(chosen, Some((previous.to_string_lossy().to_string(), "generated")));
        // Nothing to keep and nothing to read: no cover.
        course.cover_path = None;
        assert_eq!(choose_cover(&database, &MediaToolchain::discover(), &course, false), None);
    }

    #[test]
    fn a_picture_shipped_with_the_course_beats_a_generated_frame() {
        let dir = tempfile::tempdir().unwrap();
        let database = database(dir.path());
        let root = dir.path().join("course");
        std::fs::create_dir_all(&root).unwrap();
        let poster = root.join("poster.jpg");
        image::RgbImage::from_pixel(400, 600, image::Rgb([30, 90, 160])).save(&poster).unwrap();
        let mut course = input(&root, Vec::new());
        course.images = vec![(poster.to_string_lossy().to_string(), "poster.jpg".into())];
        let (path, source) = choose_cover(&database, &MediaToolchain::discover(), &course, false).expect("a cover");
        assert_eq!(source, "folder");
        assert!(Path::new(&path).starts_with(&database.paths.covers_dir));

        // The portable copy next to the content wins over the loose picture.
        let vault = root.join(VAULT_DIR_NAME);
        std::fs::create_dir_all(&vault).unwrap();
        image::RgbImage::from_pixel(500, 300, image::Rgb([200, 40, 40])).save(vault.join("cover.png")).unwrap();
        let (_, source) = choose_cover(&database, &MediaToolchain::discover(), &course, false).expect("a cover");
        assert_eq!(source, "portable");
    }

    fn add_course(database: &Database, root: &Path) -> i64 {
        std::fs::create_dir_all(root).unwrap();
        let library = database.add_library(&root.to_string_lossy()).unwrap();
        let conn = database.connection.lock();
        conn.execute(
            "INSERT INTO courses(library_id, course_uuid, relative_to_library, root_path, canonical_root_path, title)
             VALUES (?1, 'course-uuid', '', ?2, ?2, 'Mi curso')",
            params![library, root.to_string_lossy()],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    #[test]
    fn a_cover_chosen_by_the_person_is_kept_and_can_be_given_up() {
        let dir = tempfile::tempdir().unwrap();
        let database = database(dir.path());
        let root = dir.path().join("library/Mi curso");
        let course = add_course(&database, &root);
        let toolchain = MediaToolchain::discover();

        let mine = dir.path().join("mi-imagen.png");
        image::RgbImage::from_pixel(1600, 900, image::Rgb([20, 120, 200])).save(&mine).unwrap();
        let cached = set_user_cover(&database, course, &mine).unwrap();
        assert!(Path::new(&cached).starts_with(&database.paths.covers_dir));
        assert!(image::image_dimensions(&cached).unwrap().0 <= COVER_WIDTH, "stored downscaled");
        let saved = root.join(VAULT_DIR_NAME).join("cover.jpg");
        assert!(saved.is_file(), "a copy travels with the content");
        let card = database.list_courses().unwrap().remove(0);
        assert!(card.custom_cover);
        assert_eq!(card.cover_path.as_deref(), Some(cached.as_str()));

        // Re-analysing, even forced, leaves it alone.
        refresh_course_covers(&database, &toolchain, &[course], true, |_, _| {}).unwrap();
        let card = database.list_courses().unwrap().remove(0);
        assert!(card.custom_cover && card.cover_path.as_deref() == Some(cached.as_str()));

        // Giving it up needs the content reachable...
        std::fs::rename(&root, dir.path().join("away")).unwrap();
        assert!(clear_user_cover(&database, &toolchain, course).is_err());
        assert!(database.list_courses().unwrap().remove(0).custom_cover, "nothing changed");
        std::fs::rename(dir.path().join("away"), &root).unwrap();

        // ...and then removes both the choice and the saved copy.
        clear_user_cover(&database, &toolchain, course).unwrap();
        assert!(!saved.exists());
        let card = database.list_courses().unwrap().remove(0);
        assert!(!card.custom_cover);
        assert_eq!(card.cover_path, None, "no videos to take a frame from in this test");
    }

    #[test]
    fn the_frame_being_watched_can_be_the_cover() {
        let Some(toolchain) = ffmpeg_toolchain() else {
            eprintln!("sin ffmpeg: prueba omitida");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let database = database(dir.path());
        let root = dir.path().join("library/Mi curso");
        let course = add_course(&database, &root);
        let clip = root.join("clase.mp4");
        if !make_clip(&toolchain, &clip, "testsrc2=s=480x360:r=25:d=6", Some("pad=640:360:80:0:black")) {
            eprintln!("ffmpeg no pudo crear el video de prueba: omitida");
            return;
        }
        let cached = set_cover_from_frame(&database, &toolchain, course, &clip, 3.0).unwrap();
        let picture = image::open(&cached).unwrap();
        let aspect = picture.width() as f32 / picture.height() as f32;
        assert!((aspect - 4.0 / 3.0).abs() < 0.03, "the 4:3 picture without its bars, not 16:9: {aspect}");
        assert!(database.list_courses().unwrap().remove(0).custom_cover);
        assert!(root.join(VAULT_DIR_NAME).join("cover.jpg").is_file());
        let leftovers = std::fs::read_dir(&database.paths.covers_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".pick-"))
            .count();
        assert_eq!(leftovers, 0, "the staging picture is removed");
        assert!(set_cover_from_frame(&database, &toolchain, course, &root.join("missing.mp4"), 1.0).is_err());
    }
}
