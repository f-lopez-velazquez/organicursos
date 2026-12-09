use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use anyhow::Result;
use regex::Regex;

static CUE_RANGE_REGEX: OnceLock<Regex> = OnceLock::new();
static HTML_TAG_REGEX: OnceLock<Regex> = OnceLock::new();

#[derive(Debug, Clone)]
pub struct SubtitleCue {
    pub start_sec: f64,
    pub end_sec: f64,
    pub text: String,
}

pub fn load_subtitle_cues(path: &Path) -> Result<Vec<SubtitleCue>> {
    let raw = fs::read(path)?;
    let content = String::from_utf8_lossy(&raw);
    Ok(parse_subtitles(&content))
}

pub fn parse_subtitles(content: &str) -> Vec<SubtitleCue> {
    let range_re = CUE_RANGE_REGEX.get_or_init(|| {
        Regex::new(
            r"(?x)
            (?P<sh>\d{1,2}:)?(?P<sm>\d{2}):(?P<ss>\d{2})[.,](?P<sms>\d{1,3})
            \s*-->\s*
            (?P<eh>\d{1,2}:)?(?P<em>\d{2}):(?P<es>\d{2})[.,](?P<ems>\d{1,3})
            ",
        )
        .expect("cue range regex")
    });
    let tag_re = HTML_TAG_REGEX.get_or_init(|| Regex::new(r"<[^>]+>").expect("tag regex"));

    let normalized = content
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    let mut cues = Vec::new();
    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() || lines[0].starts_with("WEBVTT") || lines[0].starts_with("NOTE") {
            continue;
        }

        let mut range_idx = None;
        let mut parsed_range = None;
        for (idx, line) in lines.iter().enumerate() {
            if let Some(caps) = range_re.captures(line) {
                let start = capture_to_seconds(&caps, "sh", "sm", "ss", "sms");
                let end = capture_to_seconds(&caps, "eh", "em", "es", "ems");
                if let (Some(s), Some(e)) = (start, end) {
                    range_idx = Some(idx);
                    parsed_range = Some((s, e));
                    break;
                }
            }
        }

        let (Some(idx), Some((start_sec, end_sec))) = (range_idx, parsed_range) else {
            continue;
        };
        let raw_text = lines[(idx + 1)..].join("\n");
        let clean_text = tag_re.replace_all(&raw_text, "").trim().to_string();
        if !clean_text.is_empty() {
            cues.push(SubtitleCue {
                start_sec,
                end_sec: end_sec.max(start_sec + 0.2),
                text: clean_text,
            });
        }
    }

    cues.sort_by(|a, b| {
        a.start_sec
            .partial_cmp(&b.start_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    cues
}

pub fn active_cue_at(cues: &[SubtitleCue], time_sec: f64) -> Option<&str> {
    cues.iter()
        .find(|cue| time_sec >= cue.start_sec && time_sec <= cue.end_sec)
        .map(|cue| cue.text.as_str())
}

fn capture_to_seconds(
    caps: &regex::Captures<'_>,
    h_name: &str,
    m_name: &str,
    s_name: &str,
    ms_name: &str,
) -> Option<f64> {
    let hours: f64 = caps
        .name(h_name)
        .map(|m| m.as_str().trim_end_matches(':').parse::<f64>().unwrap_or(0.0))
        .unwrap_or(0.0);
    let mins: f64 = caps.name(m_name)?.as_str().parse().ok()?;
    let secs: f64 = caps.name(s_name)?.as_str().parse().ok()?;
    let ms_raw = caps.name(ms_name)?.as_str();
    let ms_val: f64 = ms_raw.parse().ok()?;
    let ms = match ms_raw.len() {
        1 => ms_val / 10.0,
        2 => ms_val / 100.0,
        _ => ms_val / 1000.0,
    };
    Some(hours * 3600.0 + mins * 60.0 + secs + ms)
}

#[cfg(test)]
mod tests {
    use super::{active_cue_at, parse_subtitles};

    #[test]
    fn parses_srt_and_vtt_and_resolves_active_cue() {
        let srt = "1\r\n00:00:01,000 --> 00:00:03,500\r\nHola <b>Rust</b>\r\n\r\n2\r\n00:00:04,000 --> 00:00:06,000\r\nMundo";
        let cues = parse_subtitles(srt);
        assert_eq!(cues.len(), 2);
        assert_eq!(active_cue_at(&cues, 2.0), Some("Hola Rust"));
        assert_eq!(active_cue_at(&cues, 3.8), None);
        assert_eq!(active_cue_at(&cues, 5.0), Some("Mundo"));
    }
}
