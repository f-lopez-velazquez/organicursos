use std::path::Path;

use anyhow::{Context, Result};

use crate::media::tools::{command_no_window, MediaToolchain};
use crate::models::{MediaInfo, MediaTags};

/// Version of what is read from each file. Raise it when `parse_probe` learns something new:
/// lessons analysed with an older version are analysed again the next time their library is.
pub const PROBE_VERSION: u32 = 2;

pub fn probe_media(toolchain: &MediaToolchain, absolute_path: &Path) -> Result<MediaInfo> {
    let Some(ffprobe) = toolchain.ffprobe.as_ref() else {
        anyhow::bail!("ffprobe no esta disponible en este equipo");
    };

    let output = command_no_window(ffprobe)
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
            absolute_path.to_string_lossy().as_ref(),
        ])
        .output()
        .context("fallo la ejecucion de ffprobe")?;

    if !output.status.success() {
        anyhow::bail!("ffprobe no pudo leer el archivo");
    }

    let raw: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    Ok(parse_probe(&raw))
}

/// Turns the JSON of `ffprobe -show_format -show_streams` into what the app keeps.
pub fn parse_probe(raw: &serde_json::Value) -> MediaInfo {
    let streams = raw
        .get("streams")
        .and_then(|value| value.as_array())
        .cloned()
        .unwrap_or_default();
    let format = raw.get("format").cloned().unwrap_or_default();

    let mut width = None;
    let mut height = None;
    let mut fps = None;
    let mut video_codec = None;
    let mut audio_codec = None;
    let mut has_audio = false;
    let mut subtitle_tracks = Vec::new();
    let mut video_stream = None;
    let mut cover_stream = None;
    let mut rotation = None;
    let mut stream_duration: Option<f64> = None;

    for stream in streams {
        if stream_duration.is_none() {
            stream_duration = stream
                .get("duration")
                .and_then(|v| v.as_str())
                .and_then(|v| v.parse::<f64>().ok())
                .or_else(|| {
                    stream
                        .get("tags")
                        .and_then(|t| t.get("DURATION").or_else(|| t.get("duration")))
                        .and_then(|v| v.as_str())
                        .and_then(parse_clock)
                })
                .filter(|d| *d > 0.0);
        }
        let index = stream.get("index").and_then(|value| value.as_i64());
        let attached_pic = stream
            .get("disposition")
            .and_then(|d| d.get("attached_pic"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            == 1;
        match stream.get("codec_type").and_then(|value| value.as_str()) {
            Some("video") if attached_pic => {
                if cover_stream.is_none() {
                    cover_stream = index;
                }
            }
            Some("video") if video_codec.is_none() => {
                video_stream = index;
                rotation = stream_rotation(&stream);
                width = stream.get("width").and_then(|value| value.as_i64());
                height = stream.get("height").and_then(|value| value.as_i64());
                video_codec = stream
                    .get("codec_name")
                    .and_then(|value| value.as_str())
                    .map(str::to_string);
                fps = stream
                    .get("avg_frame_rate")
                    .and_then(|v| v.as_str())
                    .and_then(parse_fraction)
                    .filter(|v| *v > 1.0 && *v <= 240.0)
                    .or_else(|| {
                        stream
                            .get("r_frame_rate")
                            .and_then(|v| v.as_str())
                            .and_then(parse_fraction)
                            .filter(|v| *v > 1.0 && *v <= 240.0)
                    });
            }
            Some("audio") => {
                has_audio = true;
                if audio_codec.is_none() {
                    audio_codec = stream
                        .get("codec_name")
                        .and_then(|value| value.as_str())
                        .map(str::to_string);
                }
            }
            Some("subtitle") => {
                if let Some(codec) = stream.get("codec_name").and_then(|value| value.as_str()) {
                    subtitle_tracks.push(codec.to_string());
                }
            }
            _ => {}
        }
    }

    let duration_seconds = format
        .get("duration")
        .and_then(|value| value.as_str())
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| *value > 0.0)
        .or(stream_duration)
        .map(|value| value.round() as i64);

    let container = format
        .get("format_name")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let tags = read_tags(&format);

    MediaInfo {
        duration_seconds,
        width,
        height,
        fps,
        has_audio: Some(has_audio),
        video_codec,
        audio_codec,
        container,
        subtitle_tracks,
        video_stream,
        cover_stream,
        rotation,
        probe_version: PROBE_VERSION,
        tags,
    }
}

// ── What the file says about itself ───────────────────────────────────────────────────────

/// Container tags with their names folded to lower case (MKV writes `TITLE`, MP4 `title`).
fn tag_map(format: &serde_json::Value) -> std::collections::HashMap<String, String> {
    format
        .get("tags")
        .and_then(|t| t.as_object())
        .map(|tags| {
            tags.iter()
                .filter_map(|(k, v)| Some((k.to_lowercase(), v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn clean_tag(value: &str, max_chars: usize) -> Option<String> {
    let value: String = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    Some(value.chars().take(max_chars).collect())
}

fn first_tag(tags: &std::collections::HashMap<String, String>, names: &[&str], max_chars: usize) -> Option<String> {
    names.iter().find_map(|name| tags.get(*name).and_then(|v| clean_tag(v, max_chars)))
}

/// First run of digits ("S01E05" → 1 is not what is wanted here: callers pass numeric tags).
fn leading_number(value: &str) -> Option<i64> {
    let digits: String = value.trim().chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
    digits.parse().ok().filter(|n| (0..=10_000).contains(n))
}

/// "S02E07", "2x07" → (2, 7).
fn season_and_episode(value: &str) -> Option<(i64, i64)> {
    let lower = value.to_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() || (bytes[i] == b's' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let start = if bytes[i] == b's' { i + 1 } else { i };
            let mut j = start;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j < bytes.len() && (bytes[j] == b'e' || bytes[j] == b'x') && bytes.get(j + 1).is_some_and(u8::is_ascii_digit) {
                let mut k = j + 1;
                while k < bytes.len() && bytes[k].is_ascii_digit() {
                    k += 1;
                }
                if let (Ok(season), Ok(episode)) = (lower[start..j].parse(), lower[j + 1..k].parse()) {
                    return Some((season, episode));
                }
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    None
}

fn read_tags(format: &serde_json::Value) -> MediaTags {
    let tags = tag_map(format);
    if tags.is_empty() {
        return MediaTags::default();
    }
    let mut result = MediaTags {
        title: first_tag(&tags, &["title"], 300),
        // "comment" is often a tool's signature; only a real sentence counts as a description.
        description: first_tag(&tags, &["description", "synopsis", "summary", "plot", "comment"], 4000)
            .filter(|d| d.chars().count() >= 24 && !looks_like_tool_signature(d)),
        show: first_tag(&tags, &["show", "series", "tvshow", "show_name"], 200),
        season: first_tag(&tags, &["season_number", "season", "tvsn"], 8).and_then(|v| leading_number(&v)),
        episode: first_tag(&tags, &["episode_sort", "episode", "tves", "track"], 12)
            .and_then(|v| leading_number(&v)),
        year: first_tag(&tags, &["date", "year", "originaldate"], 32)
            .and_then(|v| leading_number(&v))
            .filter(|y| (1900..=2100).contains(y)),
        genre: first_tag(&tags, &["genre"], 120),
        artist: first_tag(&tags, &["artist", "album_artist", "author", "composer", "performer"], 200),
        album: first_tag(&tags, &["album"], 200),
    };
    // "S01E05" in `episode_id` fills what the numeric tags did not say.
    if let Some((season, episode)) = tags.get("episode_id").and_then(|v| season_and_episode(v)) {
        result.season.get_or_insert(season);
        result.episode.get_or_insert(episode);
    }
    result
}

fn looks_like_tool_signature(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["handbrake", "ffmpeg", "lavf", "created by", "encoded by", "encoded with", "www.", "http://", "https://", "ripped by", "subscribe"]
        .iter()
        .any(|marker| lower.contains(marker))
}

/// Rotation from the display matrix side data or the legacy `rotate` tag.
fn stream_rotation(stream: &serde_json::Value) -> Option<i64> {
    let from_side_data = stream
        .get("side_data_list")
        .and_then(|v| v.as_array())
        .and_then(|list| {
            list.iter()
                .find_map(|entry| entry.get("rotation").and_then(|r| r.as_f64()))
        });
    let from_tag = stream
        .get("tags")
        .and_then(|t| t.get("rotate"))
        .and_then(|r| r.as_str())
        .and_then(|r| r.parse::<f64>().ok());
    from_side_data
        .or(from_tag)
        .map(|r| (r.round() as i64).rem_euclid(360))
        .filter(|r| *r != 0)
}

/// "00:10:23.123000000" -> 623.123
fn parse_clock(raw: &str) -> Option<f64> {
    let mut total = 0.0;
    for part in raw.trim().split(':') {
        total = total * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(total)
}

fn parse_fraction(raw: &str) -> Option<f64> {
    if let Some((num, den)) = raw.split_once('/') {
        let n = num.parse::<f64>().ok()?;
        let d = den.parse::<f64>().ok()?;
        if d > 0.0 {
            return Some(n / d);
        }
        return None;
    }
    raw.parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mkv_tags_in_capitals_are_read() {
        let raw = json!({
            "streams": [{"index": 0, "codec_type": "video", "codec_name": "hevc", "width": 3840, "height": 2160, "avg_frame_rate": "24000/1001"},
                        {"index": 1, "codec_type": "audio", "codec_name": "eac3"}],
            "format": {"duration": "1417.2", "format_name": "matroska,webm", "tags": {
                "TITLE": "  El  torneo de las artes marciales ", "DESCRIPTION": "Goku llega al torneo y se encuentra con viejos rivales que no veía desde hace años.",
                "ENCODER": "libmatroska", "DATE": "1986-02-26"}}
        });
        let info = parse_probe(&raw);
        assert_eq!(info.probe_version, PROBE_VERSION);
        assert_eq!(info.duration_seconds, Some(1417));
        assert_eq!(info.tags.title.as_deref(), Some("El torneo de las artes marciales"));
        assert!(info.tags.description.as_deref().unwrap().starts_with("Goku llega"));
        assert_eq!(info.tags.year, Some(1986));
    }

    #[test]
    fn mp4_episode_tags_are_understood() {
        let raw = json!({
            "streams": [{"index": 0, "codec_type": "video", "codec_name": "h264", "width": 1280, "height": 720}],
            "format": {"duration": "60", "format_name": "mov,mp4", "tags": {
                "show": "Dragon Ball", "episode_id": "S02E07", "title": "Rumbo a Namek", "genre": "Anime"}}
        });
        let tags = parse_probe(&raw).tags;
        assert_eq!(tags.show.as_deref(), Some("Dragon Ball"));
        assert_eq!((tags.season, tags.episode), (Some(2), Some(7)));
        assert_eq!(tags.genre.as_deref(), Some("Anime"));
    }

    #[test]
    fn numeric_season_and_episode_tags_win_over_episode_id() {
        let raw = json!({"streams": [], "format": {"tags": {"season_number": "3", "episode_sort": "12", "episode_id": "S09E09"}}});
        let tags = parse_probe(&raw).tags;
        assert_eq!((tags.season, tags.episode), (Some(3), Some(12)));
    }

    #[test]
    fn tool_signatures_are_not_descriptions() {
        let raw = json!({"streams": [], "format": {"tags": {
            "comment": "Encoded with HandBrake 1.6.1 using the very fast preset",
            "description": "corta"}}});
        assert_eq!(parse_probe(&raw).tags.description, None);
    }

    #[test]
    fn files_without_tags_have_empty_tags() {
        let raw = json!({"streams": [{"index": 0, "codec_type": "audio", "codec_name": "mp3"}], "format": {"duration": "12.5"}});
        let info = parse_probe(&raw);
        assert!(info.tags.is_empty());
        assert_eq!(info.has_audio, Some(true));
    }

    #[test]
    fn season_episode_patterns() {
        assert_eq!(season_and_episode("S01E05"), Some((1, 5)));
        assert_eq!(season_and_episode("2x07"), Some((2, 7)));
        assert_eq!(season_and_episode("Episodio 5"), None);
    }
}
