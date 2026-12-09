//! Human-friendly titles from file and folder names.
//!
//! `01-introduccion_al_curso_1080p` -> `Introducción al curso`
//! `Curso Rust - 03 - Ownership [FreeCourseSite.com]` -> `Ownership`
//! `LECCION 4 - VARIABLES EN PYTHON` -> `Variables en Python`

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use super::ordering::{leading_number, strip_bracket_noise};
use super::text::{
    fold, is_domain_like, is_encode_noise, is_platform_name, is_sequence_keyword, number_word,
    parse_roman,
};

/// Cleans one name without sibling context.
pub fn clean_title(raw: &str) -> String {
    let spanish = looks_spanish(&[raw]);
    let tokens = base_tokens(raw);
    finish(&tokens, 0, 0, FULL, spanish)
}

/// Cleans a course/collection folder name (keeps keyword numbers such as "Curso 2").
pub fn clean_course_title(raw: &str) -> String {
    let spanish = looks_spanish(&[raw]);
    let tokens = base_tokens(raw);
    let title = finish(&tokens, 0, 0, KEEP_KEYWORDS, spanish);
    if title.is_empty() {
        raw.trim().to_string()
    } else {
        title
    }
}

/// Cleans a group of sibling names together so shared labels ("Curso Rust - ") are removed
/// and keyword stripping never makes two titles identical.
pub fn clean_sibling_titles<S: AsRef<str>>(names: &[S]) -> Vec<String> {
    let raws: Vec<&str> = names.iter().map(AsRef::as_ref).collect();
    let spanish = looks_spanish(&raws);
    let tokenized: Vec<Vec<String>> = raws.iter().map(|r| base_tokens(r)).collect();
    let (prefix, suffix) = shared_label_tokens(&tokenized);

    // From the most aggressive cleaning to the most literal one: a title falls back to the
    // next variant whenever the cleaner one would collide with a sibling.
    let variants: [Vec<String>; 3] = [
        tokenized.iter().map(|t| finish(t, prefix, suffix, FULL, spanish)).collect(),
        tokenized.iter().map(|t| finish(t, 0, 0, KEEP_KEYWORDS, spanish)).collect(),
        tokenized.iter().map(|t| finish(t, 0, 0, LITERAL, spanish)).collect(),
    ];
    let collisions = |variant: &Vec<String>| {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for title in variant {
            *counts.entry(fold(title)).or_default() += 1;
        }
        counts
    };
    let counts: Vec<HashMap<String, usize>> = variants.iter().map(collisions).collect();

    (0..raws.len())
        .map(|index| {
            for (level, variant) in variants.iter().enumerate() {
                let title = &variant[index];
                let unique = counts[level].get(&fold(title)).copied().unwrap_or(0) <= 1;
                let has_letters = title.chars().any(char::is_alphabetic);
                let last = level == variants.len() - 1;
                if !title.is_empty() && ((unique && has_letters) || last) {
                    return title.clone();
                }
            }
            raws[index].trim().to_string()
        })
        .collect()
}

#[derive(Clone, Copy)]
struct Strip {
    ordinal: bool,
    keyword: bool,
}

const FULL: Strip = Strip { ordinal: true, keyword: true };
const KEEP_KEYWORDS: Strip = Strip { ordinal: true, keyword: false };
const LITERAL: Strip = Strip { ordinal: false, keyword: false };

/// True when a cleaned title carries no information ("Video", "1", "VID_2023...").
pub fn is_generic_title(title: &str) -> bool {
    let folded = fold(title.trim());
    if folded.chars().filter(|c| c.is_alphabetic()).count() < 2 {
        return true;
    }
    if CAMERA_NAME.is_match(&folded) || RECORDER_NAME.is_match(&folded) {
        return true;
    }
    let meaningful: Vec<&str> = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && w.chars().any(char::is_alphabetic))
        .collect();
    meaningful.is_empty()
        || meaningful.iter().all(|w| {
            matches!(
                *w,
                "video"
                    | "videos"
                    | "vid"
                    | "clase"
                    | "clases"
                    | "leccion"
                    | "lesson"
                    | "lecture"
                    | "parte"
                    | "part"
                    | "clip"
                    | "recording"
                    | "grabacion"
                    | "untitled"
                    | "sin"
                    | "titulo"
                    | "nuevo"
                    | "new"
                    | "index"
                    | "main"
                    | "output"
                    | "export"
                    | "render"
                    | "movie"
                    | "pelicula"
                    | "captura"
                    | "screen"
                    | "pantalla"
                    | "obs"
                    | "zoom"
                    | "meeting"
                    | "reunion"
                    | "copia"
                    | "copy"
                    | "de"
                    | "at"
            )
        })
}

/// Titles that should be replaced by "Clase N": no words at all, camera/recorder names or a
/// lone generic word ("Video"). "Lesson 3" or "Video 2" are kept: that is how the author named them.
pub fn is_placeholder_title(title: &str) -> bool {
    let folded = fold(title.trim());
    if folded.chars().filter(|c| c.is_alphabetic()).count() < 2 {
        return true;
    }
    if CAMERA_NAME.is_match(&folded) || RECORDER_NAME.is_match(&folded) {
        return true;
    }
    is_generic_title(title) && !folded.chars().any(|c| c.is_ascii_digit())
}

static CAMERA_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(vid|img|dsc|mvi|gopr|gp|dji|pxl|mov|wp|signal|whatsapp video)[ _-]?\d").unwrap()
});
static RECORDER_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d{4}[ _.-]\d{2}[ _.-]\d{2}[ _.-]+\d{2}[ _.-]\d{2}([ _.-]\d{2})?|screen recording.*|grabacion de pantalla.*)$")
        .unwrap()
});

/// Steps shared by every variant: remove bracket noise, unglue separators, drop noise tokens.
fn base_tokens(raw: &str) -> Vec<String> {
    let mut s = strip_bracket_noise(raw).replace('_', " ");
    s = s.trim().to_string();
    if !s.contains(char::is_whitespace) {
        s = unglue(&s);
        if !s.contains(char::is_whitespace) {
            s = split_camel_case(&s);
        }
    }
    let mut tokens: Vec<String> = s
        .split_whitespace()
        .filter(|t| {
            let folded = fold(t);
            let core = folded.trim_matches(|c: char| !c.is_alphanumeric());
            !(is_encode_noise(core) || is_domain_like(&folded))
        })
        .map(str::to_string)
        .collect();

    // "Udemy - Curso de Rust" -> "Curso de Rust"
    while tokens.len() > 1 {
        let first = fold(&tokens[0]);
        let core = first.trim_matches(|c: char| !c.is_alphanumeric());
        if is_platform_name(core) {
            tokens.remove(0);
            while tokens.first().is_some_and(|t| is_separator_token(t)) {
                tokens.remove(0);
            }
        } else {
            break;
        }
    }
    tokens
}

fn unglue(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in chars.iter().enumerate() {
        if c == '.' || c == '-' {
            let prev_digit = i > 0 && chars[i - 1].is_ascii_digit();
            let next_digit = chars.get(i + 1).is_some_and(|n| n.is_ascii_digit());
            if prev_digit && next_digit {
                out.push(c);
                continue;
            }
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

const CAMEL_KEEP: &[&str] = &[
    "JavaScript", "TypeScript", "GitHub", "GitLab", "PowerShell", "PowerPoint", "PostgreSQL", "MySQL",
    "MongoDB", "NoSQL", "GraphQL", "WordPress", "YouTube", "LinkedIn", "iPhone", "iPad", "macOS", "iOS",
    "DevOps", "FastAPI", "NumPy", "PyTorch", "TensorFlow", "OpenAI", "ChatGPT", "IntelliJ", "VSCode",
    "DaVinci", "AutoCAD", "SolidWorks", "SketchUp", "InDesign", "LaTeX", "OpenGL", "WebGL", "WebSocket",
    "NextJS", "NodeJS", "ReactJS", "VueJS", "jQuery", "PayPal", "BigQuery", "DynamoDB", "TikTok",
    "SQLite", "MariaDB", "CSS3", "HTML5", "AngularJS", "ExpressJS", "SharePoint", "OneNote", "OneDrive",
];

/// "IntroduccionAlCurso" -> "Introduccion Al Curso" (only for long, clearly camel-cased names).
fn split_camel_case(s: &str) -> String {
    let humps = s
        .chars()
        .zip(s.chars().skip(1))
        .filter(|(a, b)| a.is_lowercase() && b.is_uppercase())
        .count();
    if humps < 2 || s.chars().count() < 12 {
        return s.to_string();
    }
    let mut protected: Vec<(usize, usize)> = Vec::new();
    for word in CAMEL_KEEP {
        let mut from = 0;
        while let Some(pos) = s[from..].find(word) {
            protected.push((from + pos, from + pos + word.len()));
            from += pos + word.len();
        }
    }
    let mut out = String::with_capacity(s.len() + 8);
    let mut prev: Option<char> = None;
    for (i, c) in s.char_indices() {
        let inside = protected.iter().any(|(a, b)| i >= *a && i < *b);
        let interior = protected.iter().any(|(a, b)| i > *a && i < *b);
        if let Some(p) = prev {
            if !interior && p.is_lowercase() && c.is_uppercase() {
                out.push(' ');
            }
        }
        // The capitals only marked word boundaries: lower them so sentence casing applies.
        if inside {
            out.push(c);
        } else {
            out.extend(c.to_lowercase());
        }
        prev = Some(c);
    }
    out
}

fn is_separator_token(token: &str) -> bool {
    !token.is_empty() && token.chars().all(|c| matches!(c, '-' | '–' | '—' | ':' | '|' | '.' | '·' | '~' | '/' | ','))
}

/// Shared leading/trailing labels across siblings, only when they are clearly labels:
/// a prefix must be followed by a number or a separator, a suffix must start with a separator.
fn shared_label_tokens(tokenized: &[Vec<String>]) -> (usize, usize) {
    if tokenized.len() < 2 {
        return (0, 0);
    }
    let folded: Vec<Vec<String>> = tokenized
        .iter()
        .map(|t| t.iter().map(|w| fold(w)).collect())
        .collect();
    let min_len = folded.iter().map(Vec::len).min().unwrap_or(0);

    let mut prefix = 0;
    while prefix < min_len && folded.iter().all(|t| t[prefix] == folded[0][prefix]) {
        prefix += 1;
    }
    while prefix > 0 && folded.iter().any(|t| t.len() <= prefix) {
        prefix -= 1;
    }
    if prefix > 0 {
        let label_like = is_separator_token(&folded[0][prefix - 1])
            || folded.iter().all(|t| starts_with_number(&t[prefix]));
        if !label_like {
            // Try backing off to the last separator inside the shared run.
            prefix = (1..prefix)
                .rev()
                .find(|&p| is_separator_token(&folded[0][p - 1]))
                .unwrap_or(0);
        }
    }

    let mut suffix = 0;
    if tokenized.len() >= 3 {
        while suffix < min_len.saturating_sub(prefix)
            && folded
                .iter()
                .all(|t| t[t.len() - 1 - suffix] == folded[0][folded[0].len() - 1 - suffix])
        {
            suffix += 1;
        }
        while suffix > 0 {
            let first = &folded[0][folded[0].len() - suffix];
            if is_separator_token(first) && folded.iter().all(|t| t.len() > prefix + suffix) {
                break;
            }
            suffix -= 1;
        }
    }
    (prefix, suffix)
}

fn starts_with_number(token: &str) -> bool {
    token.chars().next().is_some_and(|c| c.is_ascii_digit())
        || parse_roman(token.trim_matches(|c: char| !c.is_alphanumeric())).is_some()
}

fn finish(tokens: &[String], prefix: usize, suffix: usize, strip: Strip, spanish: bool) -> String {
    if tokens.is_empty() {
        return String::new();
    }
    let end = tokens.len().saturating_sub(suffix).max(prefix.min(tokens.len()));
    let mut s = tokens[prefix.min(end)..end].join(" ");

    if strip.ordinal {
        s = strip_leading_ordinal(&s);
    }
    if strip.keyword {
        s = strip_leading_keyword(&s);
    }
    s = trim_separators(&s);
    s = s.replace(" - ", " – ").replace(" -- ", " – ");
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() {
        return s;
    }
    s = fix_case(&s);
    s = restore_accents(&s, spanish);
    capitalize_first(&s)
}

static EPISODE_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(s\d{1,2}\s?[ ._-]?\s?e(p)?\d{1,3}|\d{1,2}x\d{2,3})\b").unwrap()
});

fn strip_leading_ordinal(s: &str) -> String {
    if let Some(m) = EPISODE_PREFIX.find(s) {
        return s[m.end()..].to_string();
    }
    let lower = s.to_ascii_lowercase();
    if let Some((_, consumed)) = leading_number(&lower) {
        let mut rest = &s[consumed..];
        // "3a Teoría" -> drop the sub letter too when something meaningful follows.
        let bytes = rest.as_bytes();
        if bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && matches!(bytes[1], b' ' | b'.' | b'-' | b')' | b'_') {
            rest = &rest[1..];
        }
        let trimmed = trim_separators(rest);
        if trimmed.chars().any(char::is_alphabetic) {
            return trimmed;
        }
        return s.to_string();
    }
    // Roman numeral followed by a separator: "IV. Funciones"
    let end = s.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(s.len());
    if end > 0 && end < s.len() && matches!(s.as_bytes()[end], b'.' | b')' | b':' | b'-') && parse_roman(&s[..end]).is_some() {
        let rest = trim_separators(&s[end..]);
        if rest.chars().any(char::is_alphabetic) {
            return rest;
        }
    }
    s.to_string()
}

/// "Clase 5 - Variables" -> "Variables", "Lección 03: Bucles" -> "Bucles", "clase05 Intro" -> "Intro".
fn strip_leading_keyword(s: &str) -> String {
    let tokens: Vec<&str> = s.split_whitespace().collect();
    if tokens.len() < 2 {
        return s.to_string();
    }
    let first = fold(tokens[0]);
    let first_core = first.trim_matches(|c: char| !c.is_alphanumeric());
    let mut cut = None;
    if is_sequence_keyword(first_core) {
        let second = fold(tokens[1]);
        let second_core = second.trim_matches(|c: char| !c.is_alphanumeric());
        let numeric = !second_core.is_empty()
            && (second_core.chars().all(|c| c.is_ascii_digit() || c == '.')
                || number_word(second_core).is_some()
                || parse_roman(second_core).is_some());
        if numeric {
            cut = Some(2);
        }
    } else if let Some(split_at) = first_core.find(|c: char| c.is_ascii_digit()) {
        let (word, digits) = first_core.split_at(split_at);
        if !word.is_empty() && is_sequence_keyword(word) && digits.chars().all(|c| c.is_ascii_digit()) {
            cut = Some(1);
        }
    }
    let Some(cut) = cut else {
        return s.to_string();
    };
    let rest: Vec<&str> = tokens[cut..]
        .iter()
        .copied()
        .skip_while(|t| is_separator_token(t))
        .collect();
    let joined = rest.join(" ");
    if joined.chars().filter(|c| c.is_alphabetic()).count() >= 3 {
        trim_separators(&joined)
    } else {
        s.to_string()
    }
}

fn trim_separators(s: &str) -> String {
    let leading: &[char] = &[' ', '-', '–', '—', '_', '.', ':', '|', ',', ';', ')', ']', '}', '·', '~'];
    let trailing: &[char] = &[' ', '-', '–', '—', '_', '.', ':', '|', ',', ';', '(', '[', '{', '·', '~'];
    s.trim_start_matches(leading).trim_end_matches(trailing).to_string()
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) if first.is_lowercase() => first.to_uppercase().collect::<String>() + chars.as_str(),
        Some(first) => first.to_string() + chars.as_str(),
        None => String::new(),
    }
}

/// All-lowercase or ALL-CAPS names become sentence case (keeping acronyms and product names);
/// names that already have deliberate casing are respected.
fn fix_case(s: &str) -> String {
    let letters: Vec<char> = s.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.is_empty() {
        return s.to_string();
    }
    let has_lower = letters.iter().any(|c| c.is_lowercase());
    let has_upper = letters.iter().any(|c| c.is_uppercase());
    if has_lower && has_upper {
        // Respect mixed casing, but normalise known names written in lowercase ("curso de python").
        return s
            .split(' ')
            .map(|word| known_word_case(word).unwrap_or_else(|| word.to_string()))
            .collect::<Vec<_>>()
            .join(" ");
    }
    if !has_lower && !s.contains(' ') && letters.len() <= 5 {
        return s.to_string(); // "API", "SQL", "FAQ"
    }
    s.split(' ')
        .enumerate()
        .map(|(index, word)| {
            if let Some(known) = known_word_case(word) {
                return known;
            }
            let lower = word.to_lowercase();
            if index == 0 {
                capitalize_first(&lower)
            } else {
                lower
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn known_word_case(word: &str) -> Option<String> {
    let start = word.find(|c: char| c.is_alphanumeric() || c == '.' || c == '#' || c == '+')?;
    let end = word
        .rfind(|c: char| c.is_alphanumeric() || c == '#' || c == '+')
        .map(|i| i + word[i..].chars().next().map(char::len_utf8).unwrap_or(1))?;
    if end <= start {
        return None;
    }
    let core = &word[start..end];
    let replacement = KNOWN_WORDS.get(core.to_lowercase().as_str())?;
    Some(format!("{}{}{}", &word[..start], replacement, &word[end..]))
}

static KNOWN_WORDS: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    [
        ("html", "HTML"), ("html5", "HTML5"), ("css", "CSS"), ("css3", "CSS3"), ("sql", "SQL"), ("api", "API"),
        ("apis", "APIs"), ("json", "JSON"), ("xml", "XML"), ("http", "HTTP"), ("https", "HTTPS"), ("url", "URL"),
        ("dns", "DNS"), ("tcp", "TCP"), ("udp", "UDP"), ("ip", "IP"), ("vpn", "VPN"), ("ssh", "SSH"), ("cli", "CLI"),
        ("ide", "IDE"), ("oop", "OOP"), ("poo", "POO"), ("mvc", "MVC"), ("seo", "SEO"), ("crm", "CRM"), ("erp", "ERP"),
        ("plc", "PLC"), ("usb", "USB"), ("ssd", "SSD"), ("hdd", "HDD"), ("cpu", "CPU"), ("gpu", "GPU"), ("ram", "RAM"),
        ("pdf", "PDF"), ("ui", "UI"), ("ux", "UX"), ("ia", "IA"), ("ai", "AI"), ("ml", "ML"), ("nlp", "NLP"),
        ("llm", "LLM"), ("llms", "LLMs"), ("aws", "AWS"), ("gcp", "GCP"), ("azure", "Azure"), ("ios", "iOS"),
        ("macos", "macOS"), ("linux", "Linux"), ("windows", "Windows"), ("android", "Android"), ("python", "Python"),
        ("javascript", "JavaScript"), ("typescript", "TypeScript"), ("js", "JS"), ("java", "Java"),
        ("kotlin", "Kotlin"), ("swift", "Swift"), ("rust", "Rust"), ("golang", "Golang"), ("php", "PHP"),
        ("ruby", "Ruby"), ("rails", "Rails"), ("django", "Django"), ("flask", "Flask"), ("fastapi", "FastAPI"),
        ("react", "React"), ("angular", "Angular"), ("vue", "Vue"), ("svelte", "Svelte"), ("nextjs", "Next.js"),
        ("next.js", "Next.js"), ("nodejs", "Node.js"), ("node.js", "Node.js"), ("mongodb", "MongoDB"),
        ("mysql", "MySQL"), ("postgresql", "PostgreSQL"), ("postgres", "Postgres"), ("sqlite", "SQLite"),
        ("redis", "Redis"), ("docker", "Docker"), ("kubernetes", "Kubernetes"), ("git", "Git"),
        ("github", "GitHub"), ("gitlab", "GitLab"), ("excel", "Excel"), ("powerpoint", "PowerPoint"),
        ("photoshop", "Photoshop"), ("illustrator", "Illustrator"), ("figma", "Figma"), ("blender", "Blender"),
        ("autocad", "AutoCAD"), ("solidworks", "SolidWorks"), ("arduino", "Arduino"), ("unreal", "Unreal"),
        ("wordpress", "WordPress"), ("shopify", "Shopify"), ("youtube", "YouTube"), ("instagram", "Instagram"),
        ("facebook", "Facebook"), ("tiktok", "TikTok"), ("google", "Google"), ("microsoft", "Microsoft"),
        ("chatgpt", "ChatGPT"), ("openai", "OpenAI"), ("c++", "C++"), ("c#", "C#"), (".net", ".NET"),
        ("matlab", "MATLAB"), ("latex", "LaTeX"), ("tensorflow", "TensorFlow"), ("pytorch", "PyTorch"),
        ("numpy", "NumPy"), ("jupyter", "Jupyter"), ("vscode", "VS Code"), ("nginx", "Nginx"),
        ("graphql", "GraphQL"), ("firebase", "Firebase"), ("supabase", "Supabase"), ("tailwind", "Tailwind"),
        ("jquery", "jQuery"), ("sass", "Sass"), ("rgb", "RGB"), ("cmyk", "CMYK"), ("3d", "3D"), ("2d", "2D"),
        ("4k", "4K"), ("hd", "HD"), ("tv", "TV"), ("pc", "PC"), ("faq", "FAQ"), ("kpi", "KPI"), ("kpis", "KPIs"),
        ("roi", "ROI"), ("b2b", "B2B"), ("saas", "SaaS"), ("qa", "QA"), ("devops", "DevOps"), ("scrum", "Scrum"),
        ("iot", "IoT"), ("gps", "GPS"), ("bim", "BIM"), ("gis", "GIS"), ("sap", "SAP"), ("rpa", "RPA"),
        ("cnc", "CNC"), ("pcb", "PCB"), ("npm", "npm"), ("vite", "Vite"), ("webpack", "webpack"),
        ("davinci", "DaVinci"), ("premiere", "Premiere"), ("ableton", "Ableton"), ("unity", "Unity"),
        ("godot", "Godot"), ("bash", "Bash"), ("powershell", "PowerShell"), ("dax", "DAX"), ("bi", "BI"),
        ("powerbi", "Power BI"), ("tableau", "Tableau"), ("ux/ui", "UX/UI"), ("ui/ux", "UI/UX"),
    ]
    .into_iter()
    .collect()
});

/// Spanish words that lost their accent in a file name. Only words that are not valid
/// without the accent (or not English) are restored unconditionally.
static ACCENTS: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    [
        ("introduccion", "introducción"), ("leccion", "lección"), ("seccion", "sección"),
        ("capitulo", "capítulo"), ("presentacion", "presentación"), ("configuracion", "configuración"),
        ("instalacion", "instalación"), ("funcion", "función"), ("programacion", "programación"),
        ("analisis", "análisis"), ("basico", "básico"), ("basica", "básica"), ("basicos", "básicos"),
        ("basicas", "básicas"), ("logica", "lógica"), ("metodo", "método"), ("metodos", "métodos"),
        ("codigo", "código"), ("codigos", "códigos"), ("aplicacion", "aplicación"), ("informacion", "información"),
        ("evaluacion", "evaluación"), ("sesion", "sesión"), ("tecnica", "técnica"), ("tecnicas", "técnicas"),
        ("matematicas", "matemáticas"), ("matematica", "matemática"), ("fisica", "física"), ("quimica", "química"),
        ("grafico", "gráfico"), ("graficos", "gráficos"), ("diseno", "diseño"), ("espanol", "español"),
        ("despues", "después"), ("tambien", "también"), ("teoria", "teoría"), ("metodologia", "metodología"),
        ("categoria", "categoría"), ("geometria", "geometría"), ("trigonometria", "trigonometría"),
        ("estadistica", "estadística"), ("economia", "economía"), ("biologia", "biología"),
        ("tecnologia", "tecnología"), ("psicologia", "psicología"), ("fotografia", "fotografía"),
        ("ingenieria", "ingeniería"), ("energia", "energía"), ("guia", "guía"), ("dia", "día"), ("dias", "días"),
        ("modulo", "módulo"), ("modulos", "módulos"), ("arbol", "árbol"), ("arboles", "árboles"),
        ("pagina", "página"), ("paginas", "páginas"), ("imagenes", "imágenes"), ("animacion", "animación"),
        ("ilustracion", "ilustración"), ("edicion", "edición"), ("produccion", "producción"),
        ("composicion", "composición"), ("iluminacion", "iluminación"), ("comunicacion", "comunicación"),
        ("educacion", "educación"), ("administracion", "administración"), ("gestion", "gestión"),
        ("organizacion", "organización"), ("solucion", "solución"), ("conexion", "conexión"),
        ("expresion", "expresión"), ("condicion", "condición"), ("iteracion", "iteración"),
        ("operacion", "operación"), ("declaracion", "declaración"), ("implementacion", "implementación"),
        ("optimizacion", "optimización"), ("autenticacion", "autenticación"), ("validacion", "validación"),
        ("navegacion", "navegación"), ("publicacion", "publicación"), ("creacion", "creación"),
        ("practico", "práctico"), ("practicos", "prácticos"), ("clasico", "clásico"), ("rapido", "rápido"),
        ("facil", "fácil"), ("dificil", "difícil"), ("musica", "música"), ("armonia", "armonía"),
        ("teorico", "teórico"), ("nucleo", "núcleo"), ("electronica", "electrónica"), ("electrico", "eléctrico"),
        ("mecanica", "mecánica"), ("robotica", "robótica"), ("informatica", "informática"),
        ("politica", "política"), ("economico", "económico"), ("unico", "único"), ("utiles", "útiles"),
        ("ademas", "además"), ("asi", "así"), ("aqui", "aquí"), ("ultima", "última"), ("ultimos", "últimos"),
        ("busqueda", "búsqueda"), ("numeros", "números"), ("calculos", "cálculos"), ("cientifico", "científico"),
        ("electronico", "electrónico"), ("automatizacion", "automatización"), ("depuracion", "depuración"),
        ("compilacion", "compilación"), ("integracion", "integración"), ("migracion", "migración"),
        ("serializacion", "serialización"), ("excepcion", "excepción"), ("excepciones", "excepciones"),
        ("coleccion", "colección"), ("relacion", "relación"), ("traduccion", "traducción"),
        ("ecuacion", "ecuación"), ("multiplicacion", "multiplicación"), ("division", "división"),
        ("anatomia", "anatomía"), ("filosofia", "filosofía"), ("pedagogia", "pedagogía"),
        ("vocabulario", "vocabulario"), ("pronunciacion", "pronunciación"), ("gramatica", "gramática"),
        ("dinamica", "dinámica"), ("estatica", "estática"), ("termodinamica", "termodinámica"),
        ("acustica", "acústica"), ("optica", "óptica"), ("mecanicas", "mecánicas"), ("practicas", "prácticas"),
    ]
    .into_iter()
    .collect()
});

/// Restored only in clearly Spanish titles (they are also English words or verb forms).
static ACCENTS_SPANISH_ONLY: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    [
        ("conclusion", "conclusión"), ("conclusiones", "conclusiones"), ("version", "versión"),
        ("revision", "revisión"), ("algebra", "álgebra"), ("practica", "práctica"), ("numero", "número"),
        ("calculo", "cálculo"), ("ultimo", "último"), ("publico", "público"), ("critica", "crítica"),
        ("decision", "decisión"), ("television", "televisión"), ("mision", "misión"), ("vision", "visión"),
        ("animacion", "animación"), ("ingles", "inglés"), ("frances", "francés"), ("aleman", "alemán"),
        ("japones", "japonés"), ("examenes", "exámenes"), ("como", "cómo"), ("que", "qué"),
    ]
    .into_iter()
    .collect()
});

fn restore_accents(s: &str, spanish: bool) -> String {
    s.split(' ')
        .enumerate()
        .map(|(index, word)| {
            let start = word.find(|c: char| c.is_alphabetic());
            let end = word.rfind(|c: char| c.is_alphabetic()).map(|i| i + 1);
            let (Some(start), Some(end)) = (start, end) else {
                return word.to_string();
            };
            let core = &word[start..end];
            if !core.is_ascii() {
                return word.to_string();
            }
            let lower = core.to_lowercase();
            let mut replacement = ACCENTS.get(lower.as_str()).copied();
            if replacement.is_none() && spanish {
                // "como"/"que" only take the accent as the first word of a question-like title.
                if (lower == "como" || lower == "que") && index != 0 {
                    replacement = None;
                } else {
                    replacement = ACCENTS_SPANISH_ONLY.get(lower.as_str()).copied();
                }
            }
            let Some(accented) = replacement else {
                return word.to_string();
            };
            let cased = if core.chars().all(|c| c.is_uppercase()) && core.len() > 1 {
                accented.to_uppercase()
            } else if core.chars().next().is_some_and(char::is_uppercase) {
                capitalize_first(accented)
            } else {
                accented.to_string()
            };
            format!("{}{}{}", &word[..start], cased, &word[end..])
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn looks_spanish(names: &[&str]) -> bool {
    let mut spanish = 0;
    let mut english = 0;
    for name in names {
        for word in fold(name).split(|c: char| !c.is_alphanumeric()) {
            match word {
                "de" | "del" | "la" | "las" | "el" | "los" | "y" | "en" | "con" | "para" | "por" | "una"
                | "al" | "sobre" | "entre" | "sin" | "clase" | "leccion" | "curso" | "modulo" | "seccion"
                | "introduccion" | "capitulo" | "parte" | "tema" | "unidad" => spanish += 1,
                "the" | "of" | "and" | "to" | "with" | "for" | "on" | "an" | "lesson" | "lecture"
                | "course" | "chapter" | "section" | "module" | "introduction" | "how" | "what" => english += 1,
                _ => {}
            }
        }
    }
    spanish > english
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_prefixed_names() {
        assert_eq!(clean_title("01-introduccion_al_curso_1080p"), "Introducción al curso");
        assert_eq!(clean_title("02.async-await.final"), "Async await final");
        assert_eq!(clean_title("1. Getting Started with Rust"), "Getting Started with Rust");
        assert_eq!(clean_title("[FreeCourseSite.com] 03 - Ownership y borrowing"), "Ownership y borrowing");
        assert_eq!(clean_title("LECCION 4 - VARIABLES EN PYTHON"), "Variables en Python");
        assert_eq!(clean_title("Clase 05: Bucles for"), "Bucles for");
        assert_eq!(clean_title("S01E02 - The Borrow Checker"), "The Borrow Checker");
        assert_eq!(clean_title("IV. Funciones avanzadas"), "Funciones avanzadas");
        assert_eq!(clean_title("IntroduccionAlCursoDeJavaScript"), "Introducción al curso de JavaScript");
    }

    #[test]
    fn keeps_meaningful_numbers() {
        assert_eq!(clean_title("Clase 5"), "Clase 5");
        assert_eq!(clean_title("Python 3 para principiantes"), "Python 3 para principiantes");
        assert_eq!(clean_course_title("Curso 2 de Rust"), "Curso 2 de Rust");
    }

    #[test]
    fn sibling_context_removes_shared_labels() {
        let titles = clean_sibling_titles(&[
            "Curso Rust - 01 - Intro",
            "Curso Rust - 02 - Tipos de datos",
            "Curso Rust - 03 - Ownership",
        ]);
        assert_eq!(titles, vec!["Intro", "Tipos de datos", "Ownership"]);

        let titles = clean_sibling_titles(&["Variables y tipos", "Variables y funciones"]);
        assert_eq!(titles, vec!["Variables y tipos", "Variables y funciones"]);

        let titles = clean_sibling_titles(&["Parte 1 - Variables", "Parte 2 - Variables", "Parte 3 - Bucles"]);
        assert_eq!(titles, vec!["Parte 1 – Variables", "Parte 2 – Variables", "Bucles"]);

        let titles = clean_sibling_titles(&["Intro - Curso Rust", "Variables - Curso Rust", "Bucles - Curso Rust"]);
        assert_eq!(titles, vec!["Intro", "Variables", "Bucles"]);

        let titles = clean_sibling_titles(&["01 - Repaso", "02 - Repaso", "03 - Tipos"]);
        assert_eq!(titles, vec!["01 – Repaso", "02 – Repaso", "Tipos"]);
    }

    #[test]
    fn platform_prefixes_and_generic_names() {
        assert_eq!(clean_course_title("Udemy - Curso Completo de Python [2024]"), "Curso Completo de Python");
        assert!(is_generic_title("VID_20230101_123456"));
        assert!(is_generic_title("Video 3"));
        assert!(is_generic_title("2024-01-15 10-22-31"));
        assert!(!is_generic_title("Variables"));
    }
}
