//! Descriptions that travel next to the files.
//!
//! Courses and series often come with more than video: a Kodi/Jellyfin `.nfo`, the `.info.json`
//! and `.description` that yt-dlp writes, a Calibre `.opf`, a `README` or `about.txt`. They hold
//! the synopsis, the year, the genre, even the episode title. Reading them is best effort: a
//! file that cannot be understood is skipped, never an error.
//!
//! Only small files are read (a few hundred KB at most) and nothing here walks a folder tree: a
//! course folder is listed once and each lesson looks for companions with its own name.

use std::fs;
use std::path::Path;

use serde_json::Value;

/// Files bigger than this are not descriptions.
const MAX_SIDECAR_BYTES: u64 = 512 * 1024;
const MAX_DESCRIPTION_CHARS: usize = 1500;

/// What a companion file says about a course, a series or one episode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sidecar {
    pub title: Option<String>,
    pub description: Option<String>,
    pub genres: Vec<String>,
    pub year: Option<i64>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    /// Name of the series the item belongs to (`<showtitle>`, `series`).
    pub show: Option<String>,
    pub author: Option<String>,
    /// The file itself says this is a TV series (`<tvshow>`, `<episodedetails>`).
    pub series: bool,
}

impl Sidecar {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Keeps what is already known and fills the gaps with `other`.
    pub fn or(mut self, other: Sidecar) -> Sidecar {
        self.title = self.title.or(other.title);
        self.description = self.description.or(other.description);
        if self.genres.is_empty() {
            self.genres = other.genres;
        }
        self.year = self.year.or(other.year);
        self.season = self.season.or(other.season);
        self.episode = self.episode.or(other.episode);
        self.show = self.show.or(other.show);
        self.author = self.author.or(other.author);
        self.series |= other.series;
        self
    }
}

// ── Text helpers ──────────────────────────────────────────────────────────────────────────

fn tidy(text: &str, max_chars: usize) -> Option<String> {
    // Keep paragraph breaks, collapse every other run of whitespace.
    let paragraphs: Vec<String> = text
        .split('\n')
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    let mut out = String::new();
    let mut blank = 0;
    for line in paragraphs {
        if line.is_empty() {
            blank += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if blank > 0 { "\n\n" } else { "\n" });
        }
        blank = 0;
        out.push_str(&line);
    }
    let out = out.trim().to_string();
    if out.is_empty() {
        return None;
    }
    if out.chars().count() <= max_chars {
        return Some(out);
    }
    let cut: String = out.chars().take(max_chars).collect();
    // Do not end in the middle of a word.
    let cut = cut.rsplit_once(char::is_whitespace).map_or(cut.as_str(), |(head, _)| head);
    Some(format!("{}…", cut.trim_end_matches(['.', ',', ';', ':', ' ']))).filter(|s| s.len() > 1)
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix('#')
                .and_then(|n| match n.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => n.parse().ok(),
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Text of the CDATA sections and plain text of an XML fragment, without tags.
fn xml_text(fragment: &str) -> String {
    let mut out = String::new();
    let mut rest = fragment;
    while !rest.is_empty() {
        if let Some(inner) = rest.strip_prefix("<![CDATA[") {
            let end = inner.find("]]>").unwrap_or(inner.len());
            out.push_str(&inner[..end]);
            rest = inner.get(end + 3..).unwrap_or("");
        } else if rest.starts_with('<') {
            match rest.find('>') {
                Some(end) => {
                    // A paragraph or line break inside the text.
                    let tag = rest[1..end].trim_start_matches('/').to_lowercase();
                    if tag.starts_with("br") || tag.starts_with('p') && tag.len() <= 2 {
                        out.push('\n');
                    }
                    rest = &rest[end + 1..];
                }
                None => break,
            }
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            out.push_str(&decode_entities(&rest[..end]));
            rest = &rest[end..];
        }
    }
    out
}

/// Every `<tag ...>content</tag>` of the document (first level of nesting only matters little
/// for the flat files these are). Case-insensitive on the tag name.
fn xml_elements<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let lower = xml.to_lowercase();
    let open = format!("<{}", tag.to_lowercase());
    let close = format!("</{}>", tag.to_lowercase());
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(start) = lower[from..].find(&open).map(|i| i + from) {
        let after = start + open.len();
        // `<plot>` or `<plot attr=...>`, not `<plotline>`.
        let boundary = lower[after..].chars().next();
        if !matches!(boundary, Some('>') | Some(' ') | Some('/') | Some('\n') | Some('\t') | Some('\r')) {
            from = after;
            continue;
        }
        let Some(open_end) = lower[after..].find('>').map(|i| i + after) else {
            break;
        };
        if lower[..open_end].ends_with('/') {
            from = open_end;
            continue;
        }
        let Some(end) = lower[open_end..].find(&close).map(|i| i + open_end) else {
            break;
        };
        found.push(&xml[open_end + 1..end]);
        from = end + close.len();
    }
    found
}

fn first_text(xml: &str, tag: &str, max_chars: usize) -> Option<String> {
    xml_elements(xml, tag)
        .into_iter()
        .find_map(|inner| tidy(&xml_text(inner), max_chars))
}

fn number(value: Option<String>) -> Option<i64> {
    let digits: String = value?.chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn plausible_year(year: Option<i64>) -> Option<i64> {
    year.filter(|y| (1900..=2100).contains(y))
}

// ── Formats ───────────────────────────────────────────────────────────────────────────────

/// Kodi / Jellyfin / Emby `.nfo`: `<tvshow>`, `<episodedetails>` or `<movie>`.
pub fn parse_nfo(xml: &str) -> Option<Sidecar> {
    let lower = xml.to_lowercase();
    let series = lower.contains("<tvshow") || lower.contains("<episodedetails");
    let description = first_text(xml, "plot", MAX_DESCRIPTION_CHARS)
        .or_else(|| first_text(xml, "outline", MAX_DESCRIPTION_CHARS))
        .or_else(|| first_text(xml, "overview", MAX_DESCRIPTION_CHARS))
        .or_else(|| first_text(xml, "description", MAX_DESCRIPTION_CHARS));
    let year = plausible_year(number(first_text(xml, "year", 8)).or_else(|| {
        number(first_text(xml, "premiered", 16).or_else(|| first_text(xml, "aired", 16)).or_else(|| first_text(xml, "releasedate", 16)))
    }));
    let sidecar = Sidecar {
        title: first_text(xml, "title", 300),
        description,
        genres: xml_elements(xml, "genre")
            .into_iter()
            .filter_map(|g| tidy(&xml_text(g), 60))
            .collect(),
        year,
        season: number(first_text(xml, "season", 8)).filter(|s| *s >= 0),
        episode: number(first_text(xml, "episode", 8)).filter(|e| *e >= 0),
        show: first_text(xml, "showtitle", 200),
        author: first_text(xml, "director", 120).or_else(|| first_text(xml, "studio", 120)),
        series,
    };
    (!sidecar.is_empty()).then_some(sidecar)
}

/// yt-dlp `.info.json` (also the usual shape of a hand-written `info.json` / `metadata.json`).
pub fn parse_info_json(raw: &str) -> Option<Sidecar> {
    let value: Value = serde_json::from_str(raw).ok()?;
    let object = value.as_object()?;
    let text = |keys: &[&str], max: usize| -> Option<String> {
        keys.iter().find_map(|k| object.get(*k)?.as_str().and_then(|s| tidy(s, max)))
    };
    let int = |keys: &[&str]| -> Option<i64> {
        keys.iter().find_map(|k| {
            let v = object.get(*k)?;
            v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        })
    };
    // yt-dlp: "upload_date": "20190402"
    let year = plausible_year(
        int(&["year", "release_year"]).or_else(|| {
            let date = object.get("release_date").or_else(|| object.get("upload_date"))?.as_str()?;
            date.get(..4)?.parse().ok()
        }),
    );
    let genres = object
        .get("genres")
        .or_else(|| object.get("categories"))
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(|g| g.as_str().and_then(|s| tidy(s, 60))).collect())
        .unwrap_or_default();
    let sidecar = Sidecar {
        title: text(&["episode", "title", "name", "fulltitle"], 300),
        description: text(&["description", "synopsis", "summary", "overview", "plot"], MAX_DESCRIPTION_CHARS),
        genres,
        year,
        season: int(&["season_number", "season"]),
        episode: int(&["episode_number", "episode_id"]),
        show: text(&["series", "show", "playlist_title"], 200),
        author: text(&["uploader", "channel", "author", "instructor", "creator", "artist"], 120),
        series: object.get("series").is_some_and(|s| s.as_str().is_some_and(|s| !s.is_empty())),
    };
    (!sidecar.is_empty()).then_some(sidecar)
}

/// Calibre / EPUB package metadata: `<dc:title>`, `<dc:description>`, `<dc:creator>`.
pub fn parse_opf(xml: &str) -> Option<Sidecar> {
    let sidecar = Sidecar {
        title: first_text(xml, "dc:title", 300),
        description: first_text(xml, "dc:description", MAX_DESCRIPTION_CHARS),
        genres: xml_elements(xml, "dc:subject")
            .into_iter()
            .filter_map(|g| tidy(&xml_text(g), 60))
            .collect(),
        year: plausible_year(number(first_text(xml, "dc:date", 16))),
        author: first_text(xml, "dc:creator", 120),
        ..Sidecar::default()
    };
    (!sidecar.is_empty()).then_some(sidecar)
}

/// A plain text description: yt-dlp `.description`, `description.txt`, `about.txt`, `README.md`.
/// Markdown decorations are removed and only the opening paragraphs are kept.
pub fn parse_plain_description(text: &str) -> Option<Sidecar> {
    let mut lines = Vec::new();
    let mut in_code = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code || line.starts_with("![") || line.starts_with("<!--") || line.starts_with("[![") {
            continue;
        }
        // Headings, quotes, list markers and the rulers between sections.
        let line = line.trim_start_matches(['#', '>']).trim();
        let line = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).unwrap_or(line);
        if line.chars().all(|c| matches!(c, '-' | '=' | '*' | '_' | ' ')) {
            lines.push(String::new());
            continue;
        }
        lines.push(strip_markdown_links(line).replace(['*', '`'], ""));
    }
    // Skip a leading title line when more text follows (README: "# My Course").
    let body = lines.join("\n");
    let description = tidy(&body, MAX_DESCRIPTION_CHARS)?;
    if description.chars().count() < 20 {
        return None;
    }
    Some(Sidecar { description: Some(description), ..Sidecar::default() })
}

/// `[text](url)` → `text`.
fn strip_markdown_links(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](").map(|i| i + open) else {
            break;
        };
        let Some(end) = rest[close..].find(')').map(|i| i + close) else {
            break;
        };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..close]);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

// ── Reading from disk ─────────────────────────────────────────────────────────────────────

fn read_small(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_SIDECAR_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    // UTF-8 with or without BOM; anything else is read as Latin-1 rather than dropped.
    let text = match String::from_utf8(bytes.clone()) {
        Ok(text) => text,
        Err(_) => bytes.iter().map(|b| *b as char).collect(),
    };
    Some(text.trim_start_matches('\u{feff}').to_string())
}

fn parse_by_extension(path: &Path, text: &str) -> Option<Sidecar> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    if name.ends_with(".nfo") {
        parse_nfo(text)
    } else if name.ends_with(".json") {
        parse_info_json(text)
    } else if name.ends_with(".opf") {
        parse_opf(text)
    } else {
        parse_plain_description(text)
    }
}

/// Names (lower case) that describe the folder they are in, best first.
const COURSE_SIDECAR_NAMES: &[&str] = &[
    "tvshow.nfo",
    "show.nfo",
    "course.nfo",
    "movie.nfo",
    "info.json",
    "metadata.json",
    "course.json",
    "description.txt",
    "descripcion.txt",
    "descripción.txt",
    "sinopsis.txt",
    "synopsis.txt",
    "resumen.txt",
    "about.txt",
    "readme.md",
    "readme.txt",
    "readme",
    "leeme.txt",
    "leeme.md",
];

/// What the course folder itself says (series/course description, year, genre...).
pub fn course_sidecar(course_root: &Path) -> Option<Sidecar> {
    let entries: Vec<(String, std::path::PathBuf)> = fs::read_dir(course_root)
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| (e.file_name().to_string_lossy().to_lowercase(), e.path()))
        .collect();
    let folder_name = course_root.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut found = Sidecar::default();
    let mut candidates: Vec<&(String, std::path::PathBuf)> = Vec::new();
    for wanted in COURSE_SIDECAR_NAMES {
        candidates.extend(entries.iter().filter(|(name, _)| name == wanted));
    }
    // "<folder name>.nfo" and any Calibre package.
    candidates.extend(entries.iter().filter(|(name, _)| {
        !COURSE_SIDECAR_NAMES.contains(&name.as_str())
            && (name.ends_with(".opf") || *name == format!("{folder_name}.nfo") || *name == format!("{folder_name}.json"))
    }));
    for (_, path) in candidates {
        if let Some(parsed) = read_small(path).and_then(|text| parse_by_extension(path, &text)) {
            found = found.or(parsed);
        }
        if found.description.is_some() && found.year.is_some() && !found.genres.is_empty() {
            break;
        }
    }
    (!found.is_empty()).then_some(found)
}

/// What the files next to one lesson say about it (`<stem>.nfo`, `<stem>.info.json`,
/// `<stem>.description`).
pub fn lesson_sidecar(lesson_file: &Path) -> Option<Sidecar> {
    let dir = lesson_file.parent()?;
    let stem = lesson_file.file_stem()?.to_string_lossy().to_string();
    let mut found = Sidecar::default();
    for suffix in [".nfo", ".info.json", ".description"] {
        let path = dir.join(format!("{stem}{suffix}"));
        if let Some(parsed) = read_small(&path).and_then(|text| parse_by_extension(&path, &text)) {
            found = found.or(parsed);
        }
    }
    (!found.is_empty()).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TVSHOW: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<tvshow>
  <title>Dragon Ball</title>
  <showtitle>Dragon Ball</showtitle>
  <year>1986</year>
  <plot><![CDATA[Un joven con cola y una fuerza descomunal busca las siete esferas del dragón.
Aventura, humor y combates.]]></plot>
  <genre>Anime</genre>
  <genre>Aventura</genre>
  <studio>Toei Animation</studio>
</tvshow>"#;

    #[test]
    fn a_tvshow_nfo_gives_series_description_year_and_genres() {
        let nfo = parse_nfo(TVSHOW).unwrap();
        assert!(nfo.series);
        assert_eq!(nfo.title.as_deref(), Some("Dragon Ball"));
        assert_eq!(nfo.year, Some(1986));
        assert_eq!(nfo.genres, vec!["Anime", "Aventura"]);
        assert!(nfo.description.as_deref().unwrap().starts_with("Un joven con cola"));
        assert!(nfo.description.as_deref().unwrap().contains("Aventura, humor"));
        assert_eq!(nfo.author.as_deref(), Some("Toei Animation"));
    }

    #[test]
    fn an_episode_nfo_gives_its_number_and_synopsis() {
        let nfo = parse_nfo(
            "<episodedetails><title>El torneo</title><season>2</season><episode>7</episode><plot>Goku &amp; Krilin &quot;entrenan&quot; &#233;pico.</plot><aired>1987-03-04</aired></episodedetails>",
        )
        .unwrap();
        assert!(nfo.series);
        assert_eq!((nfo.season, nfo.episode), (Some(2), Some(7)));
        assert_eq!(nfo.description.as_deref(), Some("Goku & Krilin \"entrenan\" épico."));
        assert_eq!(nfo.year, Some(1987));
    }

    #[test]
    fn similar_tag_names_are_not_confused() {
        let nfo = parse_nfo("<movie><plotsummary>no</plotsummary><title>X</title><plot>Sí</plot></movie>").unwrap();
        assert_eq!(nfo.description.as_deref(), Some("Sí"));
    }

    #[test]
    fn yt_dlp_info_json_is_read() {
        let json = r#"{"title":"Clase 1 - Introducción","description":"En esta clase vemos las bases.\n\nSuscríbete.","uploader":"Ana Torres","upload_date":"20210314","categories":["Education"]}"#;
        let info = parse_info_json(json).unwrap();
        assert_eq!(info.title.as_deref(), Some("Clase 1 - Introducción"));
        assert_eq!(info.author.as_deref(), Some("Ana Torres"));
        assert_eq!(info.year, Some(2021));
        assert_eq!(info.genres, vec!["Education"]);
        assert!(info.description.unwrap().contains("bases"));
    }

    #[test]
    fn invalid_json_is_ignored() {
        assert!(parse_info_json("{not json").is_none());
        assert!(parse_info_json("[1,2,3]").is_none());
        assert!(parse_info_json("{}").is_none());
    }

    #[test]
    fn opf_metadata_is_read() {
        let opf = "<package><metadata><dc:title>Curso de Piano</dc:title><dc:creator>Luis Pérez</dc:creator><dc:description>&lt;p&gt;Aprende piano desde cero.&lt;/p&gt;</dc:description><dc:date>2018-05-01</dc:date></metadata></package>";
        let parsed = parse_opf(opf).unwrap();
        assert_eq!(parsed.title.as_deref(), Some("Curso de Piano"));
        assert_eq!(parsed.author.as_deref(), Some("Luis Pérez"));
        assert_eq!(parsed.year, Some(2018));
        assert!(parsed.description.unwrap().contains("Aprende piano"));
    }

    #[test]
    fn readme_markdown_becomes_plain_text() {
        let readme = "# Curso de Rust\n\n![logo](logo.png)\n\nAprende **Rust** desde cero con [el libro](https://doc.rust-lang.org/book/).\n\n```sh\ncargo new hola\n```\n\n- Variables\n- Funciones\n";
        let parsed = parse_plain_description(readme).unwrap();
        let text = parsed.description.unwrap();
        assert!(text.contains("Aprende Rust desde cero con el libro."), "{text}");
        assert!(!text.contains("cargo new"));
        assert!(!text.contains("logo.png"));
    }

    #[test]
    fn tiny_or_empty_text_is_not_a_description() {
        assert!(parse_plain_description("ok").is_none());
        assert!(parse_plain_description("   \n\n").is_none());
    }

    #[test]
    fn long_descriptions_are_cut_at_a_word() {
        let long = "palabra ".repeat(600);
        let text = parse_plain_description(&long).unwrap().description.unwrap();
        assert!(text.chars().count() <= MAX_DESCRIPTION_CHARS + 2);
        assert!(text.ends_with('…'));
        assert!(!text.contains("palabr…"));
    }

    #[test]
    fn course_and_lesson_files_are_found_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Mi Serie");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("tvshow.nfo"), TVSHOW).unwrap();
        fs::write(root.join("README.md"), "# Notas\n\nTexto largo de ejemplo para completar.").unwrap();
        fs::write(root.join("01 Piloto.mkv"), b"x").unwrap();
        fs::write(root.join("01 Piloto.nfo"), "<episodedetails><title>Piloto</title><plot>Empieza todo.</plot></episodedetails>").unwrap();
        let course = course_sidecar(&root).unwrap();
        assert!(course.series);
        assert_eq!(course.year, Some(1986));
        assert!(course.description.unwrap().starts_with("Un joven"), "nfo goes before the readme");
        let lesson = lesson_sidecar(&root.join("01 Piloto.mkv")).unwrap();
        assert_eq!(lesson.title.as_deref(), Some("Piloto"));
        assert!(lesson_sidecar(&root.join("02 Otro.mkv")).is_none());
        assert!(course_sidecar(&dir.path().join("no-existe")).is_none());
    }

    #[test]
    fn oversized_files_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("README.md"), "a ".repeat(400_000)).unwrap();
        assert!(course_sidecar(dir.path()).is_none());
    }

    #[test]
    fn latin1_files_are_not_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let bytes: Vec<u8> = b"Descripci\xf3n del curso de dise\xf1o gr\xe1fico completo.".to_vec();
        fs::write(dir.path().join("about.txt"), bytes).unwrap();
        let found = course_sidecar(dir.path()).unwrap();
        assert!(found.description.unwrap().contains("diseño gráfico"));
    }
}
