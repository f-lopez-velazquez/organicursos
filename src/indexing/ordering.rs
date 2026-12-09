//! Smart ordering for course folders and lessons.
//!
//! Course material is named in wildly different ways ("01-intro.mp4", "Lección 2 - Variables",
//! "Parte IV", "S01E03", "Bienvenida.mp4", "Curso Rust - 10 - Final"...). Plain alphabetical or
//! even "natural" sorting gets many of those wrong, so every sibling gets a structured key:
//!
//! 1. Words shared by *all* siblings at the start (course name, "Clase", ...) are ignored.
//! 2. A sequence number is extracted: leading numbers (`01`, `1.2`, `2023-05-01`), episode
//!    codes (`S01E02`, `1x02`), keyword numbers (`Clase 3`, `Parte IV`, `Episodio dos`,
//!    `Primera parte`) or `#7`.
//! 3. Items without a number are placed by intent: introductions first, wrap-ups/extras last.
//! 4. Everything else falls back to natural, accent-insensitive ordering.

use std::cmp::Ordering;
use std::sync::LazyLock;

use regex::Regex;

use super::text::{
    fold, is_bracket_noise, is_domain_like, is_encode_noise, is_platform_name, is_sequence_keyword,
    natural_cmp, number_word, ordinal_word, parse_roman, words,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    Intro,
    Main,
    /// Wrap-ups: conclusion, summary, final project...
    Outro,
    /// Bonus material, resources, appendices: always at the very end.
    Extra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrdinalSource {
    Leading,
    Episode,
    Keyword,
    Hash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortKey {
    pub tier: Tier,
    pub ordinal: Option<Vec<u64>>,
    pub source: Option<OrdinalSource>,
    rest: String,
    full: String,
    raw: String,
}

impl SortKey {
    fn effective_tier(&self) -> Tier {
        if self.ordinal.is_some() {
            Tier::Main
        } else {
            self.tier
        }
    }
}

impl Ord for SortKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.effective_tier()
            .cmp(&other.effective_tier())
            .then_with(|| other.ordinal.is_some().cmp(&self.ordinal.is_some()))
            .then_with(|| self.ordinal.cmp(&other.ordinal))
            .then_with(|| natural_cmp(&self.rest, &other.rest))
            .then_with(|| natural_cmp(&self.full, &other.full))
            .then_with(|| self.raw.cmp(&other.raw))
    }
}

impl PartialOrd for SortKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Builds comparable keys for a set of siblings (files of one folder, or folders of one parent).
pub fn sibling_keys<S: AsRef<str>>(names: &[S]) -> Vec<SortKey> {
    let prepared: Vec<String> = names.iter().map(|n| prepare(n.as_ref())).collect();
    let shared = shared_prefix_tokens(&prepared);
    prepared
        .iter()
        .zip(names.iter())
        .map(|(p, raw)| build_key(&strip_tokens(p, shared), p, raw.as_ref()))
        .collect()
}

/// Returns the indices of `names` in their correct order.
pub fn sorted_indices<S: AsRef<str>>(names: &[S]) -> Vec<usize> {
    let keys = sibling_keys(names);
    let mut indices: Vec<usize> = (0..names.len()).collect();
    indices.sort_by(|a, b| keys[*a].cmp(&keys[*b]));
    indices
}

/// Sorts any collection in place by the name returned from `name_of`.
pub fn sort_by_name<T, F>(items: &mut Vec<T>, name_of: F)
where
    F: Fn(&T) -> String,
{
    let names: Vec<String> = items.iter().map(&name_of).collect();
    let order = sorted_indices(&names);
    let mut slots: Vec<Option<T>> = items.drain(..).map(Some).collect();
    for index in order {
        if let Some(item) = slots[index].take() {
            items.push(item);
        }
    }
}

/// Sequence number of a single name, without sibling context.
pub fn sequence_number(name: &str) -> Option<Vec<u64>> {
    let prepared = prepare(name);
    build_key(&prepared, &prepared, name).ordinal
}

/// Lowercased, accent-free, noise-free version of a file or folder name used for sorting.
pub fn prepare(name: &str) -> String {
    let without_brackets = strip_bracket_noise(name);
    let mut s = fold(&without_brackets).replace('_', " ").trim().to_string();
    if !s.contains(char::is_whitespace) {
        s = split_glued_separators(&s);
    }
    let tokens: Vec<&str> = s
        .split_whitespace()
        .filter(|t| {
            let core = t.trim_matches(|c: char| !c.is_alphanumeric());
            !(is_encode_noise(core) || is_domain_like(t))
        })
        .collect();
    let mut joined = tokens.join(" ");
    // Leading platform names: "Udemy - Curso de Rust"
    loop {
        let first = joined
            .split(|c: char| !c.is_alphanumeric())
            .next()
            .unwrap_or("")
            .to_string();
        if first.is_empty() || !is_platform_name(&first) || first.len() == joined.len() {
            break;
        }
        joined = joined[first.len()..]
            .trim_start_matches(|c: char| !c.is_alphanumeric() && c != '#')
            .to_string();
    }
    joined.trim().to_string()
}

/// "intro.al.curso" / "intro-al-curso" -> "intro al curso" but keeps "1.2" and "2023-01-05".
fn split_glued_separators(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in chars.iter().enumerate() {
        if c == '.' || c == '-' {
            let prev_digit = i > 0 && chars[i - 1].is_ascii_digit();
            let next_digit = chars.get(i + 1).is_some_and(|n| n.is_ascii_digit());
            if prev_digit && next_digit {
                out.push(c);
            } else {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Removes `[1080p]`, `(www.site.com)`, `{Español}` ... while keeping `(Parte 2)` or `[01]`.
pub fn strip_bracket_noise(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        let close = match chars[i] {
            '[' => Some(']'),
            '(' => Some(')'),
            '{' => Some('}'),
            _ => None,
        };
        if let Some(close) = close {
            if let Some(rel) = chars[i + 1..].iter().position(|&c| c == close) {
                let inner: String = chars[i + 1..i + 1 + rel].iter().collect();
                if bracket_is_noise(&inner) {
                    out.push(' ');
                    i += rel + 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn bracket_is_noise(inner: &str) -> bool {
    let folded = fold(inner.trim());
    if folded.is_empty() {
        return true;
    }
    if is_domain_like(&folded) {
        return true;
    }
    let tokens: Vec<&str> = folded
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '+' | '/' | '|' | '-' | '_' | '&'))
        .filter(|t| !t.is_empty())
        .collect();
    !tokens.is_empty()
        && tokens.iter().all(|t| {
            is_bracket_noise(t) || is_domain_like(t) || matches!(*t, "web" | "dl" | "rip" | "by")
        })
}

/// Number of leading whitespace tokens shared by every name (only when 2+ names).
fn shared_prefix_tokens(prepared: &[String]) -> usize {
    if prepared.len() < 2 {
        return 0;
    }
    let tokenized: Vec<Vec<&str>> = prepared.iter().map(|p| p.split_whitespace().collect()).collect();
    let min_len = tokenized.iter().map(Vec::len).min().unwrap_or(0);
    let mut shared = 0;
    'outer: while shared < min_len {
        let candidate = tokenized[0][shared];
        for tokens in &tokenized[1..] {
            if tokens[shared] != candidate {
                break 'outer;
            }
        }
        shared += 1;
    }
    // Never strip everything from a name: every sibling must keep at least one token.
    while shared > 0 && tokenized.iter().any(|t| t.len() <= shared) {
        shared -= 1;
    }
    shared
}

fn strip_tokens(prepared: &str, count: usize) -> String {
    if count == 0 {
        return prepared.to_string();
    }
    let mut rest = prepared;
    for _ in 0..count {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        rest = &rest[end..];
    }
    rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '.' | ':' | '|' | ',' | ')' | ']'))
        .to_string()
}

static EPISODE_SE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^a-z0-9])s(\d{1,2})\s?[ ._-]?\s?e(?:p)?(\d{1,3})(?:[^0-9]|$)").unwrap()
});
static EPISODE_X: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^a-z0-9])(\d{1,2})x(\d{2,3})(?:[^0-9a-z]|$)").unwrap());
static HASH_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"#\s?(\d{1,4})").unwrap());

/// `stripped` is the name without the words every sibling shares; `full` keeps them so
/// "Parte IV" still finds its keyword after "Parte" was stripped as a shared prefix.
fn build_key(stripped: &str, full: &str, raw: &str) -> SortKey {
    let mut ordinal: Option<Vec<u64>> = None;
    let mut source = None;
    let mut rest = stripped.to_string();

    if let Some(caps) = EPISODE_SE.captures(full).or_else(|| EPISODE_X.captures(full)) {
        let season: u64 = caps[1].parse().unwrap_or(0);
        let episode: u64 = caps[2].parse().unwrap_or(0);
        ordinal = Some(vec![season, episode]);
        source = Some(OrdinalSource::Episode);
    } else if let Some((values, consumed)) = leading_number(stripped) {
        ordinal = Some(values);
        source = Some(OrdinalSource::Leading);
        rest = stripped[consumed..].to_string();
    } else if let Some((value, consumed)) = leading_roman(stripped) {
        ordinal = Some(vec![value]);
        source = Some(OrdinalSource::Leading);
        rest = stripped[consumed..].to_string();
    } else if let Some((values, first_pos)) = keyword_numbers(full) {
        // Keywords far into the title ("Introducción a la sección 3") describe the topic,
        // not the position, unless the title has nothing else to go on.
        if first_pos <= 2 || tier_of(full) == Tier::Main {
            ordinal = Some(values);
            source = Some(OrdinalSource::Keyword);
        }
    } else if let Some(caps) = HASH_NUMBER.captures(full) {
        ordinal = Some(vec![caps[1].parse().unwrap_or(0)]);
        source = Some(OrdinalSource::Hash);
    }

    SortKey {
        tier: tier_of(&rest),
        ordinal,
        source,
        rest: rest.trim().to_string(),
        full: stripped.to_string(),
        raw: raw.to_string(),
    }
}

/// `01`, `1.2`, `001_`, `[03]`, `2023-05-01`, `15-01-2024`, `3a` ... at the very start.
/// Returns the numbers and how many bytes of the input they (and trailing separators) used.
pub(crate) fn leading_number(s: &str) -> Option<(Vec<u64>, usize)> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && matches!(b[i], b'[' | b'(' | b'{' | b'#' | b' ') {
        i += 1;
    }
    let mut values = Vec::new();
    let mut digit_lengths = Vec::new();

    let first_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let first_len = i - first_start;
    if first_len == 0 || first_len > 8 {
        return None;
    }
    values.push(s[first_start..i].parse::<u64>().ok()?);
    digit_lengths.push(first_len);

    while i + 1 < b.len() && matches!(b[i], b'.' | b'-' | b'_') && b[i + 1].is_ascii_digit() {
        let start = i + 1;
        let mut j = start;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j - start > 4 || values.len() >= 4 {
            break;
        }
        values.push(s[start..j].parse::<u64>().ok()?);
        digit_lengths.push(j - start);
        i = j;
    }

    // Ordinal suffixes (1st, 2nd, 1º->1o, 1er, 2do) or a single sub-letter (3a, 3b).
    let after_numbers = i;
    let mut letters_end = i;
    while letters_end < b.len() && b[letters_end].is_ascii_alphabetic() {
        letters_end += 1;
    }
    let letters = &s[i..letters_end];
    let boundary_ok = letters_end >= b.len() || !b[letters_end].is_ascii_alphanumeric();
    if !letters.is_empty() {
        let is_suffix = matches!(letters, "st" | "nd" | "rd" | "th" | "er" | "ro" | "do" | "to" | "vo" | "no" | "mo");
        if boundary_ok && is_suffix {
            i = letters_end;
        } else if !(boundary_ok && letters.len() == 1) {
            // "3ds max", "4k" ... are words, not positions.
            return None;
        }
        // A single letter stays in the remainder so "3a" < "3b".
    } else if i < b.len() && b[i].is_ascii_alphanumeric() {
        return None;
    }

    // dd-mm-yyyy / mm-dd-yyyy -> yyyy, mm, dd
    if values.len() == 3 && digit_lengths[2] == 4 && digit_lengths[0] <= 2 && digit_lengths[1] <= 2 {
        let (a, b2, y) = (values[0], values[1], values[2]);
        values = if b2 > 12 { vec![y, a, b2] } else { vec![y, b2, a] };
    }

    let mut consumed = if letters.len() == 1 { after_numbers } else { i };
    let bytes = s.as_bytes();
    while consumed < bytes.len()
        && matches!(bytes[consumed], b' ' | b'.' | b'-' | b'_' | b')' | b']' | b'}' | b':' | b'|' | b',')
    {
        consumed += 1;
    }
    Some((values, consumed))
}

/// `I. Introducción`, `IV - Avanzado`, `XII) Final` ...
fn leading_roman(s: &str) -> Option<(u64, usize)> {
    let end = s.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(s.len());
    if end == 0 || end == s.len() {
        return None;
    }
    let next = s.as_bytes()[end];
    if !matches!(next, b'.' | b'-' | b')' | b':' | b'_') {
        return None;
    }
    let value = parse_roman(&s[..end])?;
    let mut consumed = end;
    let bytes = s.as_bytes();
    while consumed < bytes.len() && matches!(bytes[consumed], b' ' | b'.' | b'-' | b'_' | b')' | b':' | b'|') {
        consumed += 1;
    }
    Some((value, consumed))
}

/// Tokens where `1.2` stays together but everything else is split on punctuation.
fn sequence_tokens(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut tokens = Vec::new();
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let keep_dot = c == '.'
            && i > 0
            && chars[i - 1].is_ascii_digit()
            && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit());
        if c.is_alphanumeric() || keep_dot {
            current.push(c);
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn parse_number_token(token: &str) -> Option<Vec<u64>> {
    if token.chars().all(|c| c.is_ascii_digit() || c == '.') && token.chars().next()?.is_ascii_digit() {
        let parts: Vec<u64> = token
            .split('.')
            .filter(|p| !p.is_empty())
            .filter_map(|p| p.parse().ok())
            .collect();
        if !parts.is_empty() && token.split('.').all(|p| p.len() <= 6) {
            return Some(parts);
        }
        return None;
    }
    if let Some(value) = number_word(token) {
        return Some(vec![value]);
    }
    parse_roman(token).map(|v| vec![v])
}

/// Collects `Clase 3`, `Parte IV`, `Episodio dos`, `clase03`, `Primera parte` (in order).
/// Returns the numbers and the token index of the first keyword.
fn keyword_numbers(s: &str) -> Option<(Vec<u64>, usize)> {
    let tokens = sequence_tokens(s);
    let mut values = Vec::new();
    let mut first_pos = None;
    let mut index = 0;
    while index < tokens.len() && values.len() < 3 {
        let token = tokens[index].as_str();
        if is_sequence_keyword(token) {
            if let Some(next) = tokens.get(index + 1) {
                if let Some(mut found) = parse_number_token(next) {
                    values.append(&mut found);
                    first_pos.get_or_insert(index);
                    index += 2;
                    continue;
                }
            }
        } else if let Some(split_at) = token.find(|c: char| c.is_ascii_digit()) {
            // "clase03", "ep12", "parte2"
            let (word, digits) = token.split_at(split_at);
            if !word.is_empty() && is_sequence_keyword(word) && digits.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(value) = digits.parse::<u64>() {
                    values.push(value);
                    first_pos.get_or_insert(index);
                }
            }
        } else if let Some(value) = ordinal_word(token) {
            if tokens.get(index + 1).is_some_and(|n| is_sequence_keyword(n)) {
                values.push(value);
                first_pos.get_or_insert(index);
                index += 2;
                continue;
            }
        }
        index += 1;
    }
    first_pos.map(|pos| (values, pos))
}

const INTRO_WORDS: &[&str] = &[
    "intro",
    "introduccion",
    "introduction",
    "introducao",
    "bienvenida",
    "bienvenido",
    "bienvenidos",
    "welcome",
    "prefacio",
    "preface",
    "prologo",
    "prologue",
    "trailer",
    "teaser",
    "promo",
    "orientacion",
    "orientation",
    "presentacion",
];

const INTRO_PHRASES: &[&str] = &[
    "start here",
    "empieza aqui",
    "comienza aqui",
    "antes de empezar",
    "antes de comenzar",
    "before you start",
    "before you begin",
    "acerca del curso",
    "sobre el curso",
    "about this course",
    "about the course",
    "course overview",
    "vision general",
    "descripcion del curso",
    "getting started",
    "primeros pasos",
];

const OUTRO_WORDS: &[&str] = &[
    "conclusion",
    "conclusiones",
    "outro",
    "despedida",
    "cierre",
    "epilogo",
    "epilogue",
    "agradecimientos",
    "gracias",
    "goodbye",
    "adios",
    "recap",
    "resumen",
    "summary",
    "certificado",
    "certificate",
];

const EXTRA_WORDS: &[&str] = &[
    "bonus",
    "extra",
    "extras",
    "recursos",
    "resources",
    "anexo",
    "anexos",
    "appendix",
    "apendice",
    "material",
    "materiales",
    "descargas",
    "downloads",
    "adicional",
    "adicionales",
];

const OUTRO_PHRASES: &[&str] = &[
    "next steps",
    "siguientes pasos",
    "proximos pasos",
    "wrap up",
    "wrapping up",
    "final words",
    "palabras finales",
    "proyecto final",
    "final project",
    "examen final",
    "final exam",
    "evaluacion final",
    "fin del curso",
    "end of course",
    "thank you",
    "muchas gracias",
];

pub fn tier_of(name: &str) -> Tier {
    let ws = words(name);
    let leading: Vec<&str> = ws.iter().take(2).map(String::as_str).collect();
    let joined = ws.join(" ");
    if leading.iter().any(|w| INTRO_WORDS.contains(w)) || INTRO_PHRASES.iter().any(|p| joined.starts_with(p)) {
        return Tier::Intro;
    }
    if leading.iter().any(|w| EXTRA_WORDS.contains(w)) {
        return Tier::Extra;
    }
    if leading.iter().any(|w| OUTRO_WORDS.contains(w)) || OUTRO_PHRASES.iter().any(|p| joined.contains(p)) {
        return Tier::Outro;
    }
    Tier::Main
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(names: &[&str]) -> Vec<String> {
        sorted_indices(names).into_iter().map(|i| names[i].to_string()).collect()
    }

    #[test]
    fn numeric_prefixes_are_numeric() {
        assert_eq!(
            order(&["10-final", "2-variables", "1-intro", "11-bonus"]),
            vec!["1-intro", "2-variables", "10-final", "11-bonus"]
        );
        assert_eq!(
            order(&["010 Async", "002 Setup", "1 Intro"]),
            vec!["1 Intro", "002 Setup", "010 Async"]
        );
    }

    #[test]
    fn hierarchical_numbers() {
        assert_eq!(
            order(&["1.10 Cierre", "1.2 Tipos", "1.9 Bucles", "2.1 Funciones", "1.1 Intro"]),
            vec!["1.1 Intro", "1.2 Tipos", "1.9 Bucles", "1.10 Cierre", "2.1 Funciones"]
        );
    }

    #[test]
    fn keyword_numbers_and_words() {
        assert_eq!(
            order(&["Lección 10 - Final", "Lección 2 - Variables", "Clase 1 - Intro"]),
            vec!["Clase 1 - Intro", "Lección 2 - Variables", "Lección 10 - Final"]
        );
        assert_eq!(
            order(&["Parte IX", "Parte VIII", "Parte IV", "Parte X", "Parte V"]),
            vec!["Parte IV", "Parte V", "Parte VIII", "Parte IX", "Parte X"]
        );
        assert_eq!(
            order(&["Episodio tres", "Episodio uno", "Episodio dos"]),
            vec!["Episodio uno", "Episodio dos", "Episodio tres"]
        );
        assert_eq!(
            order(&["Segunda parte", "Primera parte", "Tercera parte"]),
            vec!["Primera parte", "Segunda parte", "Tercera parte"]
        );
    }

    #[test]
    fn keyword_anywhere_beats_alphabet() {
        assert_eq!(
            order(&["Variables - Lesson 4", "Introduction to Python - Lesson 3", "Loops - Lesson 5"]),
            vec!["Introduction to Python - Lesson 3", "Variables - Lesson 4", "Loops - Lesson 5"]
        );
    }

    #[test]
    fn intro_first_and_extras_last() {
        assert_eq!(
            order(&["Bonus.mp4", "02 Basics", "Conclusión", "01 Setup", "Bienvenida"]),
            vec!["Bienvenida", "01 Setup", "02 Basics", "Conclusión", "Bonus.mp4"]
        );
        assert_eq!(
            order(&["Variables", "Resumen", "Introducción", "Bucles"]),
            vec!["Introducción", "Bucles", "Variables", "Resumen"]
        );
    }

    #[test]
    fn shared_course_prefix_is_ignored() {
        assert_eq!(
            order(&["Curso Rust - 10 - Final", "Curso Rust - Intro", "Curso Rust - 02 - Tipos"]),
            vec!["Curso Rust - Intro", "Curso Rust - 02 - Tipos", "Curso Rust - 10 - Final"]
        );
    }

    #[test]
    fn episodes_and_dates() {
        assert_eq!(
            order(&["Show S01E10", "Show S01E02", "Show S02E01"]),
            vec!["Show S01E02", "Show S01E10", "Show S02E01"]
        );
        assert_eq!(
            order(&["15-02-2024 Clase", "03-01-2024 Clase", "20-01-2024 Clase"]),
            vec!["03-01-2024 Clase", "20-01-2024 Clase", "15-02-2024 Clase"]
        );
        assert_eq!(
            order(&["2024-02-01 Sesion", "2023-12-24 Sesion", "2024-01-15 Sesion"]),
            vec!["2023-12-24 Sesion", "2024-01-15 Sesion", "2024-02-01 Sesion"]
        );
    }

    #[test]
    fn noise_and_glued_names() {
        assert_eq!(
            order(&["[FreeCourseSite.com] 10.final.1080p", "02.async-await", "01-intro_al_curso"]),
            vec!["01-intro_al_curso", "02.async-await", "[FreeCourseSite.com] 10.final.1080p"]
        );
    }

    #[test]
    fn sub_letters_and_mixed_padding() {
        assert_eq!(order(&["3b Repaso", "3a Teoria", "2 Base"]), vec!["2 Base", "3a Teoria", "3b Repaso"]);
        assert_eq!(order(&["01-zeta", "1-alpha"]), vec!["1-alpha", "01-zeta"]);
    }

    #[test]
    fn modules_with_words() {
        assert_eq!(
            order(&["Módulo 10 - Deploy", "Módulo 2 - Datos", "Módulo 1 - Fundamentos"]),
            vec!["Módulo 1 - Fundamentos", "Módulo 2 - Datos", "Módulo 10 - Deploy"]
        );
        assert_eq!(
            order(&["Section 2 Lecture 15", "Section 2 Lecture 3", "Section 1 Lecture 20"]),
            vec!["Section 1 Lecture 20", "Section 2 Lecture 3", "Section 2 Lecture 15"]
        );
    }

    #[test]
    fn three_d_titles_do_not_break_plain_lists() {
        // Unnumbered lists stay alphabetical, intro first.
        assert_eq!(
            order(&["Texturizado", "Introducción a Blender", "Iluminación"]),
            vec!["Introducción a Blender", "Iluminación", "Texturizado"]
        );
    }
}
