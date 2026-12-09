use std::cmp::Ordering;
use std::path::{Path, PathBuf};

pub fn file_stem_string(path: &Path) -> String {
    path.file_stem()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn relative_string(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .map(PathBuf::from)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .replace('\\', "/")
}

/// Joins a library/course root path with a cross-OS normalized POSIX relative path (`a/b/c.mp4`).
pub fn join_posix_relative(root: &Path, posix_rel: &str) -> PathBuf {
    let trimmed = posix_rel.trim().trim_start_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        return root.to_path_buf();
    }
    let mut out = root.to_path_buf();
    for segment in trimmed.split('/') {
        if !segment.is_empty() && segment != "." {
            out.push(segment);
        }
    }
    out
}

/// Natural alphanumeric ordering so "2-Variables.mp4" sorts BEFORE "10-Async.mp4".
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut a_chars = a.chars().peekable();
    let mut b_chars = b.chars().peekable();

    loop {
        match (a_chars.peek(), b_chars.peek()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(&ac), Some(&bc)) if ac.is_ascii_digit() && bc.is_ascii_digit() => {
                let mut a_num = String::new();
                while let Some(&c) = a_chars.peek() {
                    if c.is_ascii_digit() {
                        a_num.push(c);
                        a_chars.next();
                    } else {
                        break;
                    }
                }
                let mut b_num = String::new();
                while let Some(&c) = b_chars.peek() {
                    if c.is_ascii_digit() {
                        b_num.push(c);
                        b_chars.next();
                    } else {
                        break;
                    }
                }

                let a_trimmed = a_num.trim_start_matches('0');
                let b_trimmed = b_num.trim_start_matches('0');
                let ord = a_trimmed
                    .len()
                    .cmp(&b_trimmed.len())
                    .then_with(|| a_trimmed.cmp(b_trimmed))
                    .then_with(|| a_num.len().cmp(&b_num.len()));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(_), Some(_)) => {
                let ac = a_chars.next().unwrap().to_lowercase().next().unwrap_or('\0');
                let bc = b_chars.next().unwrap().to_lowercase().next().unwrap_or('\0');
                if ac != bc {
                    return ac.cmp(&bc);
                }
            }
        }
    }
}

pub fn sanitize_display_name(value: &str) -> String {
    let normalized = value
        .replace(['_', '.'], " ")
        .replace(['[', ']', '(', ')'], " ")
        .replace('-', " ");

    let cleaned = normalized
        .split_whitespace()
        .filter(|segment| !looks_like_noise(segment))
        .collect::<Vec<_>>()
        .join(" ");

    let without_prefix = cleaned
        .trim_start_matches(|character: char| {
            character.is_ascii_digit() || character == ' ' || character == '-'
        })
        .trim()
        .to_string();

    let base = if without_prefix.is_empty() {
        cleaned
    } else {
        without_prefix
    };

    base.split_whitespace()
        .map(|segment| {
            if segment.len() > 1
                && segment
                    .chars()
                    .all(|character| character.is_ascii_uppercase())
            {
                return segment.to_string();
            }
            let mut chars = segment.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn looks_like_noise(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "1080p"
            | "720p"
            | "480p"
            | "2160p"
            | "4k"
            | "x264"
            | "x265"
            | "h264"
            | "h265"
            | "hevc"
            | "webrip"
            | "bluray"
            | "aac"
            | "es"
            | "eng"
            | "final"
    )
}

#[cfg(test)]
mod tests {
    use super::{natural_cmp, sanitize_display_name};

    #[test]
    fn cleans_prefixed_video_titles() {
        assert_eq!(
            sanitize_display_name("01-introduccion_al_curso_1080p"),
            "Introduccion Al Curso"
        );
        assert_eq!(sanitize_display_name("02.async-await.final"), "Async Await");
    }

    #[test]
    fn sorts_chapters_naturally() {
        let mut items = vec![
            "10-final.mp4",
            "2-variables.mp4",
            "1-intro.mp4",
            "11-bonus.mp4",
        ];
        items.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            items,
            vec!["1-intro.mp4", "2-variables.mp4", "10-final.mp4", "11-bonus.mp4"]
        );
    }
}
