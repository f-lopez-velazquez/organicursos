//! Is this folder a course or a series?
//!
//! The app was born for courses, but people keep series, anime, documentaries and podcasts in the
//! same place. A series is recognised by what its files and folders say about themselves:
//! "S02E07" or "2x07" in the names, "Temporada 2" folders, episode tags inside the files or a
//! `tvshow.nfo`. Words like "Capítulo" are NOT a signal: online courses use them for their
//! modules.

use std::sync::OnceLock;

use regex::Regex;

use crate::indexing::text::fold;

fn season_episode_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[^a-z0-9])(?:s|t)(\d{1,2})[ ._-]?e(\d{1,3})(?:[^0-9]|$)|(?:^|[^a-z0-9])(\d{1,2})x(\d{2,3})(?:[^a-z0-9]|$)")
            .expect("valid pattern")
    })
}

fn episode_word_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?i)\b(?:episodio|episode)s?\b").expect("valid pattern"))
}

fn season_title_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?i)\b(?:temporada|temp|season|saga|arco)\.?\s*(\d{1,2})?\b").expect("valid pattern")
    })
}

/// Season and episode from a file name: "Serie S02E07", "Serie 2x07" → (2, 7).
pub fn season_episode(stem: &str) -> Option<(i64, i64)> {
    let captures = season_episode_pattern().captures(stem)?;
    let (season, episode) = match (captures.get(1), captures.get(2), captures.get(3), captures.get(4)) {
        (Some(s), Some(e), _, _) | (_, _, Some(s), Some(e)) => (s.as_str(), e.as_str()),
        _ => return None,
    };
    Some((season.parse().ok()?, episode.parse().ok()?))
}

/// The name numbers the episode ("S01E05", "1x05") or says "episodio".
pub fn has_episode_marker(stem: &str) -> bool {
    season_episode(stem).is_some() || episode_word_pattern().is_match(stem)
}

/// "Temporada 2", "Season 2", "Saga de Freezer" → is a season-like folder; the number when given.
pub fn season_title(title: &str) -> Option<Option<i64>> {
    let captures = season_title_pattern().captures(title)?;
    Some(captures.get(1).and_then(|m| m.as_str().parse().ok()))
}

/// Everything known about a folder when deciding what it is.
#[derive(Debug, Default, Clone)]
pub struct KindSignals<'a> {
    /// File names of the lessons, without extension.
    pub stems: Vec<&'a str>,
    pub section_titles: Vec<&'a str>,
    /// How many lessons carry a series name or season+episode inside the file.
    pub tagged_as_series: usize,
    /// A `tvshow.nfo` / `episodedetails` says so.
    pub declared_series: bool,
}

/// `"series"` or `"course"`.
pub fn classify_kind(signals: &KindSignals<'_>) -> &'static str {
    if signals.declared_series {
        return "series";
    }
    let lessons = signals.stems.len();
    if lessons == 0 {
        return "course";
    }
    let half = lessons.div_ceil(2);
    let marked = signals.stems.iter().filter(|stem| has_episode_marker(stem)).count();
    if marked >= half && marked >= 2 {
        return "series";
    }
    if signals.tagged_as_series >= half && signals.tagged_as_series >= 2 {
        return "series";
    }
    let season_folders = signals
        .section_titles
        .iter()
        .filter(|title| season_title(&fold(title)).is_some())
        .count();
    if season_folders >= 2 {
        return "series";
    }
    "course"
}

fn junk_words() -> &'static [&'static str] {
    &[
        "x264", "x265", "h264", "h265", "hevc", "1080p", "720p", "2160p", "480p", "bluray", "bdrip", "brrip", "webrip",
        "web-dl", "hdtv", "dvdrip", "remux", "www.", ".com", "yify", "rarbg", "untitled", "sin titulo", "sin título",
    ]
}

/// Is the title written inside a file worth showing instead of the one made from its name?
/// It must say something the name does not, not be a tool's leftover, and not be one title
/// shared by the whole folder (that is the show, not the episode).
pub fn meaningful_title(embedded: &str, stem: &str, course_title: &str) -> bool {
    let embedded = embedded.trim();
    if embedded.chars().count() < 3 || embedded.chars().all(|c| c.is_ascii_digit() || c.is_whitespace() || c == '.') {
        return false;
    }
    let (folded, stem_folded, course_folded) = (fold(embedded), fold(stem), fold(course_title));
    if folded == stem_folded || folded == course_folded {
        return false;
    }
    if junk_words().iter().any(|junk| folded.contains(junk)) {
        return false;
    }
    // A file extension in the title means the tool copied the file name.
    ![".mkv", ".mp4", ".avi", ".mov", ".webm", ".mp3", ".m4a", ".flac"]
        .iter()
        .any(|ext| folded.ends_with(ext))
}

const MEDIA_EXTENSIONS: &[&str] = &[
    ".mkv", ".mp4", ".m4v", ".avi", ".mov", ".webm", ".wmv", ".flv", ".ts", ".mp3", ".m4a", ".flac", ".ogg", ".opus", ".wav",
];

fn strip_media_extension(title: &str) -> &str {
    for ext in MEDIA_EXTENSIONS {
        let cut = title.len().saturating_sub(ext.len());
        if title.len() > ext.len() && title.is_char_boundary(cut) && title[cut..].eq_ignore_ascii_case(ext) {
            return &title[..cut];
        }
    }
    title
}

/// Pieces of a title written "Show - S01E01 - Name" (hyphen, en/em dash or bar with spaces).
fn split_pieces(title: &str) -> Vec<&str> {
    const SEPARATORS: [&str; 4] = [" - ", " – ", " — ", " | "];
    let mut pieces = Vec::new();
    let mut rest = title;
    loop {
        let next = SEPARATORS
            .iter()
            .filter_map(|separator| rest.find(separator).map(|at| (at, separator.len())))
            .min_by_key(|(at, _)| *at);
        match next {
            Some((at, len)) => {
                pieces.push(&rest[..at]);
                rest = &rest[at + len..];
            }
            None => {
                pieces.push(rest);
                break;
            }
        }
    }
    pieces.into_iter().map(str::trim).filter(|piece| !piece.is_empty()).collect()
}

/// Letters and digits only, folded: "Ball:" → "ball".
fn token_key(token: &str) -> String {
    fold(token).chars().filter(|c| c.is_alphanumeric()).collect()
}

fn code_token_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?i)^(?:s\d{1,2}[ ._-]?e\d{1,3}|\d{1,2}x\d{2,3}|e\d{1,3}|ep\.?\d{1,3})$").expect("valid pattern"))
}

/// "S01E05", "[1x05]", "E12:" — a number for the episode, not a word.
fn is_code_token(token: &str) -> bool {
    let trimmed = token.trim_matches(|c: char| matches!(c, '[' | ']' | '(' | ')' | '{' | '}' | '.' | ',' | ':' | ';' | '-' | '_'));
    !trimmed.is_empty() && code_token_pattern().is_match(trimmed)
}

fn episode_label_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?i)^(?:episodio|episode|capitulo|capítulo|cap|ep|chapter)\.?\s*\d{1,4}$").expect("valid pattern")
    })
}

/// Removes, from the start of a piece, the show's name (when it stands alone or is followed by
/// an episode code) and the episode codes.
fn strip_lead(piece: &str, names: &[Vec<String>]) -> String {
    let tokens: Vec<&str> = piece.split_whitespace().collect();
    let mut start = 0;
    for name in names {
        let end = name.len();
        if end == 0 || end > tokens.len() {
            continue;
        }
        let same = (0..end).all(|k| token_key(tokens[k]) == name[k]);
        if same && (end == tokens.len() || is_code_token(tokens[end])) {
            start = end;
            break;
        }
    }
    while start < tokens.len() && (is_code_token(tokens[start]) || token_key(tokens[start]).is_empty()) {
        start += 1;
    }
    tokens[start..].join(" ")
}

/// "capitulo-5", "Show.S01E05": a file name pretending to be a title.
fn looks_like_slug(text: &str) -> bool {
    !text.chars().any(char::is_whitespace)
        && (text.contains('_') || text.contains('.') || (text.contains('-') && text.chars().any(|c| c.is_ascii_digit())))
}

/// The episode's own name inside a title written by a muxing tool, which usually repeats the
/// file name: "Dragon Ball - S01E01 - Bulma y Son Goku.mkv" → "Bulma y Son Goku". `shows` are
/// the names the show goes by (folder name, series tag). `None` when nothing is left that the
/// file name does not already say.
pub fn episode_title(embedded: &str, stem: &str, shows: &[&str]) -> Option<String> {
    let title = strip_media_extension(embedded.trim());
    // The show's name as a whole and each of its parts ("Dragon Ball - Episodios").
    let mut names: Vec<Vec<String>> = Vec::new();
    for show in shows {
        for candidate in std::iter::once(*show).chain(split_pieces(show)) {
            let keys: Vec<String> = candidate.split_whitespace().map(token_key).filter(|k| !k.is_empty()).collect();
            if !keys.is_empty() && !names.contains(&keys) {
                names.push(keys);
            }
        }
    }
    // Longest names first so "Dragon Ball Z" wins over "Dragon Ball".
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));

    let kept: Vec<String> = split_pieces(title)
        .into_iter()
        .map(|piece| strip_lead(piece, &names))
        .filter(|piece| !piece.is_empty() && !episode_label_pattern().is_match(piece))
        .collect();
    let remainder = kept.join(" - ");
    let squash = |text: &str| -> String { token_key(text) };
    if remainder.is_empty() || looks_like_slug(&remainder) || squash(&remainder) == squash(stem) {
        return None;
    }
    let checks: Vec<&str> = if shows.is_empty() { vec![""] } else { shows.to_vec() };
    checks.iter().all(|show| meaningful_title(&remainder, stem, show)).then_some(remainder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn season_and_episode_are_read_from_names() {
        assert_eq!(season_episode("Dragon Ball S01E05"), Some((1, 5)));
        assert_eq!(season_episode("dragon.ball.s02e117.1080p"), Some((2, 117)));
        assert_eq!(season_episode("Serie 2x07 - Titulo"), Some((2, 7)));
        assert_eq!(season_episode("Serie T03E04"), Some((3, 4)));
        assert_eq!(season_episode("Clase 5 - Variables"), None);
        assert_eq!(season_episode("Intro to ES6E"), None);
    }

    #[test]
    fn episode_markers() {
        assert!(has_episode_marker("Episodio 12 - La batalla"));
        assert!(has_episode_marker("Show S01E01"));
        assert!(!has_episode_marker("Capítulo 3 - Funciones"));
        assert!(!has_episode_marker("01 Introducción"));
    }

    #[test]
    fn season_folders() {
        assert_eq!(season_title("Temporada 2"), Some(Some(2)));
        assert_eq!(season_title("season 10"), Some(Some(10)));
        assert!(season_title("Saga de Freezer").is_some());
        assert_eq!(season_title("Módulo 1 - Introducción"), None);
        assert_eq!(season_title("Reasoning basics"), None, "'season' inside a word is not a season");
    }

    fn kind(stems: &[&str], sections: &[&str], tagged: usize, declared: bool) -> &'static str {
        classify_kind(&KindSignals { stems: stems.to_vec(), section_titles: sections.to_vec(), tagged_as_series: tagged, declared_series: declared })
    }

    #[test]
    fn episode_names_make_a_series() {
        assert_eq!(kind(&["Show S01E01", "Show S01E02", "Show S01E03"], &["General"], 0, false), "series");
        assert_eq!(kind(&["Show 1x01", "Show 1x02", "Extra"], &["General"], 0, false), "series");
    }

    #[test]
    fn one_lookalike_name_does_not_make_a_series() {
        // "11x64" reads like season 11, episode 64, but one file among many is not a pattern.
        assert_eq!(kind(&["Windows 11x64 setup", "Intro", "Drivers", "Final"], &["General"], 0, false), "course");
    }

    #[test]
    fn course_chapters_do_not_make_a_series() {
        assert_eq!(kind(&["Capítulo 1 - Intro", "Capítulo 2 - Variables", "Capítulo 3"], &["Módulo 1", "Módulo 2"], 0, false), "course");
        assert_eq!(kind(&["01 Intro", "02 Variables"], &["General"], 0, false), "course");
    }

    #[test]
    fn season_folders_make_a_series_even_with_plain_file_names() {
        assert_eq!(kind(&["01", "02", "01", "02"], &["Temporada 1", "Temporada 2"], 0, false), "series");
        assert_eq!(kind(&["01", "02"], &["Temporada 1"], 0, false), "course", "a single folder is not enough");
    }

    #[test]
    fn tags_and_nfo_decide_too() {
        assert_eq!(kind(&["a", "b", "c", "d"], &["General"], 3, false), "series");
        assert_eq!(kind(&["a", "b"], &["General"], 0, true), "series");
        assert_eq!(kind(&[], &[], 0, false), "course");
    }

    #[test]
    fn embedded_titles_must_add_information() {
        assert!(meaningful_title("El torneo de las artes marciales", "Dragon Ball S01E05", "Dragon Ball"));
        assert!(!meaningful_title("Dragon Ball S01E05", "dragon ball s01e05", "Dragon Ball"), "same as the file name");
        assert!(!meaningful_title("Dragon Ball", "Dragon Ball S01E05", "Dragon Ball"), "the show, not the episode");
        assert!(!meaningful_title("05", "x", "y"));
        assert!(!meaningful_title("Show.S01E05.1080p.WEB-DL.x264-GROUP", "x", "y"));
        assert!(!meaningful_title("capitulo-5.mkv", "x", "y"));
        assert!(!meaningful_title("ab", "x", "y"));
    }
    #[test]
    fn the_episode_name_is_taken_out_of_a_muxer_title() {
        let shows = ["Dragon Ball - Episodios"];
        let stem = "Dragon Ball - S01E01";
        assert_eq!(
            episode_title("Dragon Ball - S01E01 - Bulma y Son Goku.mkv", stem, &shows).as_deref(),
            Some("Bulma y Son Goku")
        );
        // Without dashes, with the code glued to the name, in other spellings.
        assert_eq!(episode_title("Dragon Ball S01E02 El Maestro Roshi", "x", &shows).as_deref(), Some("El Maestro Roshi"));
        assert_eq!(episode_title("S01E03 - La Esfera de 4 Estrellas", "x", &shows).as_deref(), Some("La Esfera de 4 Estrellas"));
        assert_eq!(episode_title("1x04 - El torneo", "x", &["Otra serie"]).as_deref(), Some("El torneo"));
        assert_eq!(episode_title("Dragon Ball – S01E05 – Yamcha, el bandido.MKV", "x", &shows).as_deref(), Some("Yamcha, el bandido"));
        assert_eq!(episode_title("Show - Episode 5 - The Beginning", "x", &["Show"]).as_deref(), Some("The Beginning"));
        // A title that only had a name keeps it as is.
        assert_eq!(episode_title("El torneo de las artes marciales", "x", &shows).as_deref(), Some("El torneo de las artes marciales"));
        // Several parts separated by dashes survive in order.
        assert_eq!(episode_title("Show - S01E01 - Goku - el niño", "x", &["Show"]).as_deref(), Some("Goku - el niño"));
    }

    #[test]
    fn titles_that_say_nothing_new_are_dropped() {
        let shows = ["Dragon Ball - Episodios"];
        for embedded in [
            "Dragon Ball",
            "Dragon Ball.mkv",
            "Dragon Ball - Episodios",
            "Dragon Ball S01E05",
            "Dragon Ball - S01E05.mkv",
            "S01E05",
            "Episodio 5",
            "05",
            "",
            "Dragon Ball - S01E01",
        ] {
            assert_eq!(episode_title(embedded, "Dragon Ball - S01E01", &shows), None, "{embedded:?}");
        }
        assert_eq!(episode_title("Show - Episode 12", "x", &["Show"]), None);
        // Tool leftovers and slugs are not titles.
        assert_eq!(episode_title("capitulo-5.mkv", "ep05", &shows), None);
        assert_eq!(episode_title("Show.S01E05.1080p.WEB-DL.x264-GROUP.mkv", "x", &shows), None);
        assert_eq!(episode_title("Bulma_y_Son_Goku", "x", &shows), None);
        // The name already in the file name adds nothing.
        assert_eq!(episode_title("capitulo 5.mkv", "Capitulo 5", &shows), None);
    }

    #[test]
    fn a_name_that_merely_starts_like_the_show_is_kept() {
        // "Dragon Ball: la leyenda" is an episode title, not the show followed by a name.
        assert_eq!(episode_title("Dragon Ball: la leyenda", "x", &["Dragon Ball"]).as_deref(), Some("Dragon Ball: la leyenda"));
        assert_eq!(episode_title("300 años después", "x", &["Dragon Ball"]).as_deref(), Some("300 años después"));
    }

    #[test]
    fn longer_show_names_win_and_accents_do_not_matter() {
        assert_eq!(
            episode_title("Dragon Ball Z - S02E01 - Un nuevo comienzo.mkv", "x", &["Dragon Ball", "Dragon Ball Z"]).as_deref(),
            Some("Un nuevo comienzo")
        );
        assert_eq!(episode_title("Pokémon - S01E01 - Ahí viene Ash", "x", &["Pokemon"]).as_deref(), Some("Ahí viene Ash"));
    }
}
