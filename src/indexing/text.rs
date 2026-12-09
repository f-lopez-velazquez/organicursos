//! Small text toolkit shared by the ordering and title-cleaning logic.
//!
//! Everything here is deliberately dependency-free and deterministic: the same folder
//! must always produce the same course outline on every machine, otherwise portable
//! progress could not be matched back.

/// Lowercases and strips diacritics so `Lección` == `leccion`.
pub fn fold(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        for lower in c.to_lowercase() {
            out.push(fold_lower(lower));
        }
    }
    out
}

pub fn fold_lower(c: char) -> char {
    match c {
        'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' | 'ā' | 'ą' | 'ª' => 'a',
        'é' | 'è' | 'ë' | 'ê' | 'ē' | 'ę' | 'ě' => 'e',
        'í' | 'ì' | 'ï' | 'î' | 'ī' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' | 'ø' | 'ō' | 'º' => 'o',
        'ú' | 'ù' | 'ü' | 'û' | 'ū' | 'ů' => 'u',
        'ñ' | 'ń' => 'n',
        'ç' | 'č' | 'ć' => 'c',
        'ý' | 'ÿ' => 'y',
        'š' | 'ś' => 's',
        'ž' | 'ź' | 'ż' => 'z',
        'ł' => 'l',
        'ř' => 'r',
        'ď' => 'd',
        'ť' => 't',
        'ß' => 's',
        '–' | '—' | '−' => '-',
        other => other,
    }
}

/// Parses a roman numeral (canonical form only, 1..=100) so `ii`, `iv`, `xii` work but
/// words such as `mix` or `civil` never do.
pub fn parse_roman(token: &str) -> Option<u64> {
    let lower = token.to_ascii_lowercase();
    if lower.is_empty() || lower.len() > 8 {
        return None;
    }
    let mut total: i64 = 0;
    let mut prev = 0i64;
    for c in lower.chars().rev() {
        let value = match c {
            'i' => 1,
            'v' => 5,
            'x' => 10,
            'l' => 50,
            'c' => 100,
            _ => return None,
        };
        if value < prev {
            total -= value;
        } else {
            total += value;
            prev = value;
        }
    }
    if !(1..=100).contains(&total) {
        return None;
    }
    let total = total as u64;
    (to_roman(total) == lower).then_some(total)
}

fn to_roman(mut value: u64) -> String {
    const TABLE: &[(u64, &str)] = &[
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut out = String::new();
    for (n, s) in TABLE {
        while value >= *n {
            out.push_str(s);
            value -= n;
        }
    }
    out
}

/// Cardinal number words in Spanish and English (folded).
pub fn number_word(token: &str) -> Option<u64> {
    Some(match token {
        "cero" | "zero" => 0,
        "uno" | "una" | "un" | "one" => 1,
        "dos" | "two" => 2,
        "tres" | "three" => 3,
        "cuatro" | "four" => 4,
        "cinco" | "five" => 5,
        "seis" | "six" => 6,
        "siete" | "seven" => 7,
        "ocho" | "eight" => 8,
        "nueve" | "nine" => 9,
        "diez" | "ten" => 10,
        "once" | "eleven" => 11,
        "doce" | "twelve" => 12,
        "trece" | "thirteen" => 13,
        "catorce" | "fourteen" => 14,
        "quince" | "fifteen" => 15,
        "dieciseis" | "sixteen" => 16,
        "diecisiete" | "seventeen" => 17,
        "dieciocho" | "eighteen" => 18,
        "diecinueve" | "nineteen" => 19,
        "veinte" | "twenty" => 20,
        _ => return None,
    })
}

/// Ordinal words ("primera", "second") in Spanish and English (folded).
pub fn ordinal_word(token: &str) -> Option<u64> {
    Some(match token {
        "primero" | "primera" | "primer" | "first" => 1,
        "segundo" | "segunda" | "second" => 2,
        "tercero" | "tercera" | "tercer" | "third" => 3,
        "cuarto" | "cuarta" | "fourth" => 4,
        "quinto" | "quinta" | "fifth" => 5,
        "sexto" | "sexta" | "sixth" => 6,
        "septimo" | "septima" | "setimo" | "setima" | "seventh" => 7,
        "octavo" | "octava" | "eighth" => 8,
        "noveno" | "novena" | "ninth" => 9,
        "decimo" | "decima" | "tenth" => 10,
        "ultimo" | "ultima" | "last" | "final" => 9_999,
        _ => return None,
    })
}

/// Words that introduce a sequence number: "Clase 3", "Part II", "Episodio uno"...
pub fn is_sequence_keyword(token: &str) -> bool {
    matches!(
        token,
        "clase"
            | "leccion"
            | "lesson"
            | "lecture"
            | "lec"
            | "class"
            | "video"
            | "vid"
            | "capitulo"
            | "cap"
            | "chapter"
            | "ch"
            | "chap"
            | "episodio"
            | "episode"
            | "ep"
            | "epi"
            | "parte"
            | "part"
            | "pt"
            | "modulo"
            | "module"
            | "mod"
            | "seccion"
            | "section"
            | "sec"
            | "sesion"
            | "session"
            | "tema"
            | "topic"
            | "unidad"
            | "unit"
            | "dia"
            | "day"
            | "semana"
            | "week"
            | "paso"
            | "step"
            | "ejercicio"
            | "exercise"
            | "lab"
            | "laboratorio"
            | "practica"
            | "practice"
            | "taller"
            | "workshop"
            | "bloque"
            | "block"
            | "nivel"
            | "level"
            | "track"
            | "pista"
            | "reto"
            | "challenge"
            | "actividad"
            | "activity"
            | "tutorial"
            | "demo"
            | "no"
            | "num"
            | "numero"
            | "n"
    )
}

/// Folder words that describe a *part of a course* (module, week, chapter...).
pub fn is_module_word(token: &str) -> bool {
    matches!(
        token,
        "modulo"
            | "modulos"
            | "module"
            | "modules"
            | "mod"
            | "seccion"
            | "section"
            | "capitulo"
            | "chapter"
            | "unidad"
            | "unit"
            | "semana"
            | "week"
            | "tema"
            | "topic"
            | "bloque"
            | "block"
            | "dia"
            | "day"
            | "parte"
            | "part"
            | "leccion"
            | "lesson"
            | "clase"
            | "class"
            | "sesion"
            | "session"
            | "nivel"
            | "level"
            | "etapa"
            | "fase"
            | "phase"
            | "paso"
            | "step"
            | "lecture"
    )
}

/// Generic section-ish folder names ("Extras", "Proyecto final", "Fundamentos").
pub fn is_section_word(token: &str) -> bool {
    matches!(
        token,
        "intro"
            | "introduccion"
            | "introduction"
            | "bienvenida"
            | "welcome"
            | "fundamentos"
            | "fundamentals"
            | "basics"
            | "basico"
            | "basicos"
            | "conceptos"
            | "avanzado"
            | "advanced"
            | "intermedio"
            | "intermediate"
            | "proyecto"
            | "proyectos"
            | "project"
            | "projects"
            | "ejercicios"
            | "exercises"
            | "practicas"
            | "practice"
            | "extras"
            | "extra"
            | "bonus"
            | "recursos"
            | "resources"
            | "material"
            | "materiales"
            | "conclusion"
            | "conclusiones"
            | "cierre"
            | "despedida"
            | "teoria"
            | "theory"
            | "examen"
            | "exam"
            | "quiz"
            | "repaso"
            | "review"
            | "anexo"
            | "anexos"
            | "appendix"
            | "instalacion"
            | "installation"
            | "setup"
            | "configuracion"
    )
}

/// Words that mark a folder as *a whole course* (singular forms only).
pub fn is_course_word(token: &str) -> bool {
    matches!(
        token,
        "curso"
            | "course"
            | "bootcamp"
            | "masterclass"
            | "diplomado"
            | "especializacion"
            | "specialization"
            | "certificacion"
            | "certification"
            | "tutorial"
            | "training"
            | "formacion"
            | "seminario"
            | "seminar"
            | "nanodegree"
            | "carrera"
            | "programa"
            | "workshop"
            | "taller"
    )
}

/// Words that mark a folder as a *collection of courses*.
pub fn is_collection_word(token: &str) -> bool {
    matches!(
        token,
        "cursos"
            | "courses"
            | "biblioteca"
            | "library"
            | "coleccion"
            | "collection"
            | "tutoriales"
            | "tutorials"
            | "bootcamps"
            | "diplomados"
            | "trainings"
            | "videos"
            | "descargas"
            | "downloads"
            | "aprendizaje"
            | "learning"
            | "educacion"
            | "education"
            | "academia"
            | "academy"
            | "estudios"
            | "study"
            | "estudio"
    )
}

/// Tokens that only describe the encode/quality and never the content.
pub fn is_encode_noise(token: &str) -> bool {
    if token.len() >= 4 && token.ends_with('p') && token[..token.len() - 1].chars().all(|c| c.is_ascii_digit()) {
        // 480p, 720p, 1080p, 2160p
        let value: u32 = token[..token.len() - 1].parse().unwrap_or(0);
        return (240..=4320).contains(&value);
    }
    if let Some(prefix) = token.strip_suffix("fps") {
        return !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit());
    }
    if let Some(prefix) = token.strip_suffix("kbps") {
        return !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit() || c == '.');
    }
    matches!(
        token,
        "4k" | "8k"
            | "uhd"
            | "fhd"
            | "x264"
            | "x265"
            | "h264"
            | "h265"
            | "hevc"
            | "av1"
            | "vp9"
            | "webrip"
            | "webdl"
            | "web-dl"
            | "bluray"
            | "bdrip"
            | "brrip"
            | "hdrip"
            | "dvdrip"
            | "hdtv"
            | "remux"
            | "10bit"
            | "8bit"
            | "yify"
            | "rarbg"
    )
}

/// Tokens that are noise when they appear *inside brackets* (languages, quality, sites).
pub fn is_bracket_noise(token: &str) -> bool {
    is_encode_noise(token)
        || is_domain_like(token)
        || is_platform_name(token)
        || matches!(
            token,
            "hd" | "sd"
                | "hq"
                | "lq"
                | "aac"
                | "ac3"
                | "eac3"
                | "dts"
                | "mp3"
                | "mp4"
                | "mkv"
                | "avi"
                | "eng"
                | "en"
                | "es"
                | "esp"
                | "spa"
                | "lat"
                | "latino"
                | "castellano"
                | "espanol"
                | "spanish"
                | "english"
                | "ingles"
                | "sub"
                | "subs"
                | "subtitulado"
                | "subtitulos"
                | "subtitles"
                | "subbed"
                | "dual"
                | "multi"
                | "audio"
                | "video"
                | "full"
                | "completo"
                | "free"
                | "gratis"
                | "download"
                | "descargar"
                | "tutsgalaxy"
                | "freecoursesite"
                | "freecourseweb"
                | "gigacourse"
                | "coursehunter"
                | "courseclub"
                | "desirecourse"
                | "downloadly"
                | "getfreecourses"
                | "freetutorials"
                | "tutflix"
                | "2019"
                | "2020"
                | "2021"
                | "2022"
                | "2023"
                | "2024"
                | "2025"
                | "2026"
                | "2027"
        )
}

/// Learning platforms commonly prefixed to downloaded course folders.
pub fn is_platform_name(token: &str) -> bool {
    matches!(
        token,
        "udemy"
            | "coursera"
            | "platzi"
            | "domestika"
            | "edx"
            | "pluralsight"
            | "lynda"
            | "skillshare"
            | "crehana"
            | "egghead"
            | "freecodecamp"
            | "codecademy"
            | "datacamp"
            | "linkedin"
            | "linkedinlearning"
            | "oreilly"
            | "packt"
            | "zerotomastery"
            | "ztm"
            | "frontendmasters"
            | "tutsplus"
            | "openwebinars"
            | "edteam"
            | "youtube"
    )
}

/// `www.site.com`, `freecoursesite.com`, `gigacourse.me` ...
pub fn is_domain_like(token: &str) -> bool {
    let t = token.trim_matches(|c: char| !c.is_alphanumeric());
    if t.starts_with("www.") || t.starts_with("http") {
        return true;
    }
    let Some((name, tld)) = t.rsplit_once('.') else {
        return false;
    };
    if name.is_empty() || !name.chars().any(|c| c.is_alphabetic()) {
        return false;
    }
    matches!(
        tld,
        "com" | "net" | "org" | "me" | "io" | "co" | "mx" | "info" | "xyz" | "cc" | "tv" | "to" | "ws" | "ru" | "us" | "site" | "online" | "club" | "top" | "pro" | "edu" | "app" | "dev"
    )
}

/// Splits into lowercase-folded alphanumeric words.
pub fn words(input: &str) -> Vec<String> {
    fold(input)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Natural ordering: "2-Variables" < "10-Async", accent and case insensitive.
/// Differences that only come from zero padding are used as a last resort tie-break.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let a: Vec<char> = a.chars().map(|c| c.to_lowercase().next().map(fold_lower).unwrap_or(c)).collect();
    let b: Vec<char> = b.chars().map(|c| c.to_lowercase().next().map(fold_lower).unwrap_or(c)).collect();
    let (mut i, mut j) = (0usize, 0usize);
    let mut padding_tiebreak = Ordering::Equal;

    while i < a.len() && j < b.len() {
        let (ca, cb) = (a[i], b[j]);
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let start_a = i;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            let start_b = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let run_a: String = a[start_a..i].iter().collect();
            let run_b: String = b[start_b..j].iter().collect();
            let trim_a = run_a.trim_start_matches('0');
            let trim_b = run_b.trim_start_matches('0');
            let ord = trim_a.len().cmp(&trim_b.len()).then_with(|| trim_a.cmp(trim_b));
            if ord != Ordering::Equal {
                return ord;
            }
            if padding_tiebreak == Ordering::Equal {
                padding_tiebreak = run_a.len().cmp(&run_b.len());
            }
            continue;
        }
        let na = normalize_separator(ca);
        let nb = normalize_separator(cb);
        if na != nb {
            return na.cmp(&nb);
        }
        i += 1;
        j += 1;
    }

    (a.len() - i)
        .cmp(&(b.len() - j))
        .then(padding_tiebreak)
}

fn normalize_separator(c: char) -> char {
    match c {
        '_' | '-' | '.' | ' ' => ' ',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roman_numerals_are_strict() {
        assert_eq!(parse_roman("iv"), Some(4));
        assert_eq!(parse_roman("XII"), Some(12));
        assert_eq!(parse_roman("viii"), Some(8));
        assert_eq!(parse_roman("mix"), None);
        assert_eq!(parse_roman("civil"), None);
        assert_eq!(parse_roman("iiii"), None);
    }

    #[test]
    fn natural_order_ignores_padding_until_the_end() {
        use std::cmp::Ordering;
        assert_eq!(natural_cmp("2-b", "10-a"), Ordering::Less);
        assert_eq!(natural_cmp("01-alpha", "1-zeta"), Ordering::Less);
        assert_eq!(natural_cmp("1-a", "01-a"), Ordering::Less);
        assert_eq!(natural_cmp("Lección", "leccion"), Ordering::Equal);
        assert_eq!(natural_cmp("a_b", "a b"), Ordering::Equal);
    }

    #[test]
    fn folds_accents() {
        assert_eq!(fold("Introducción Á"), "introduccion a");
    }
}
