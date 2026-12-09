use std::collections::{HashMap, HashSet};

use crate::ai::embeddings::{cosine_similarity, encode_text, fold_accents_lowercase, is_stopword, MODEL_NAME};
use crate::models::{CourseInsightWriteInput, PendingCourseAiDocument, SimilarityCandidateInput};

struct CategoryProfile {
    label: &'static str,
    keywords: &'static [&'static str],
}

const CATEGORY_PROFILES: &[CategoryProfile] = &[
    CategoryProfile {
        label: "Programación",
        keywords: &[
            "rust", "python", "javascript", "typescript", "java", "kotlin", "swift", "golang",
            "csharp", "cpp", "react", "vue", "angular", "node", "backend", "frontend", "fullstack",
            "api", "sql", "sqlite", "postgres", "docker", "kubernetes", "git", "linux", "algoritmos",
            "codigo", "programacion", "desarrollo", "software", "web", "html", "css", "flutter",
            "android", "ios", "microservicios", "testing", "devops", "cloud", "aws", "azure",
        ],
    },
    CategoryProfile {
        label: "Datos e IA",
        keywords: &[
            "datos", "data", "analytics", "machine", "learning", "deep", "ia", "inteligencia",
            "artificial", "pandas", "numpy", "pytorch", "tensorflow", "estadistica", "powerbi",
            "tableau", "excel", "etl", "bigquery", "spark", "llm", "prompt", "redes", "neuronales",
        ],
    },
    CategoryProfile {
        label: "Diseño",
        keywords: &[
            "diseno", "figma", "photoshop", "illustrator", "blender", "ux", "ui", "tipografia",
            "color", "branding", "ilustracion", "dibujo", "3d", "after", "effects", "premiere",
            "motion", "animacion", "arquitectura", "autocad", "revit", "sketch",
        ],
    },
    CategoryProfile {
        label: "Negocios",
        keywords: &[
            "negocios", "empresa", "emprendimiento", "ventas", "liderazgo", "gestion", "proyectos",
            "scrum", "agile", "estrategia", "operaciones", "recursos", "humanos", "negociacion",
            "clientes", "b2b", "startup", "product", "management",
        ],
    },
    CategoryProfile {
        label: "Finanzas",
        keywords: &[
            "finanzas", "contabilidad", "inversiones", "bolsa", "trading", "impuestos", "presupuesto",
            "economia", "cripto", "valuacion", "flujo", "efectivo", "estados", "financieros",
        ],
    },
    CategoryProfile {
        label: "Marketing",
        keywords: &[
            "marketing", "seo", "sem", "ads", "publicidad", "copywriting", "redes", "sociales",
            "instagram", "tiktok", "youtube", "funnel", "embudo", "trafico", "contenido", "marca",
        ],
    },
    CategoryProfile {
        label: "Idiomas",
        keywords: &[
            "ingles", "english", "frances", "aleman", "japones", "chino", "italiano", "portugues",
            "gramatica", "pronunciacion", "vocabulario", "speaking", "listening", "toefl", "ielts",
        ],
    },
    CategoryProfile {
        label: "Multimedia",
        keywords: &[
            "fotografia", "video", "audio", "musica", "guitarra", "piano", "produccion", "edicion",
            "davinci", "ableton", "flstudio", "mezcla", "mastering", "cine", "iluminacion", "camara",
        ],
    },
    CategoryProfile {
        label: "Productividad",
        keywords: &[
            "productividad", "notion", "obsidian", "habitos", "tiempo", "enfoque", "lectura",
            "memoria", "estudio", "organizacion", "automatizacion", "ofimatica", "word", "powerpoint",
        ],
    },
    CategoryProfile {
        label: "Ciencia y Matemáticas",
        keywords: &[
            "matematicas", "calculo", "algebra", "fisica", "quimica", "biologia", "electronica",
            "arduino", "robotica", "circuitos", "ingenieria", "ecuaciones", "geometria",
        ],
    },
];

pub fn build_course_insight(doc: &PendingCourseAiDocument) -> CourseInsightWriteInput {
    let source = fold_accents_lowercase(&format!("{}\n{}", doc.title, doc.text));
    let tokens: Vec<String> = source
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 2)
        .map(str::to_string)
        .collect();

    let mut cat_scores: Vec<(&'static str, f64)> = CATEGORY_PROFILES
        .iter()
        .map(|profile| {
            let mut hits = 0.0f64;
            let mut unique_hits = HashSet::new();
            for tok in &tokens {
                if profile.keywords.iter().any(|kw| *kw == tok || tok.starts_with(kw)) {
                    hits += 1.0;
                    unique_hits.insert(tok.as_str());
                }
            }
            let score = if hits == 0.0 {
                0.0
            } else {
                let raw = (unique_hits.len() as f64 * 0.22) + (hits.ln_1p() * 0.14);
                raw.min(0.98)
            };
            (profile.label, score)
        })
        .collect();
    cat_scores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let best_cat = cat_scores.first().copied();
    let inferred_category = doc
        .current_category
        .clone()
        .or_else(|| best_cat.filter(|(_, s)| *s >= 0.30).map(|(l, _)| l.to_string()));

    let inferred_difficulty = doc
        .current_difficulty
        .clone()
        .or_else(|| Some(infer_difficulty(&source, doc.lesson_count)));

    let keywords = extract_keywords(&source);
    let inferred_title = Some(
        doc.title
            .replace(['_', '-'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    );

    let suggested_description = doc.existing_description.clone().or_else(|| {
        if keywords.len() < 2 {
            return None;
        }
        let focus = keywords.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
        let level = inferred_difficulty
            .as_deref()
            .map(str::to_lowercase)
            .unwrap_or_else(|| "guiado".to_string());
        let cat_part = inferred_category
            .as_deref()
            .map(|c| format!("de {} ", c.to_lowercase()))
            .unwrap_or_default();
        Some(format!(
            "Curso {cat_part}con {} lecciones y enfoque {level} sobre {focus}.",
            doc.lesson_count
        ))
    });

    let mut tags: Vec<(String, Option<f64>)> = Vec::new();
    if let Some((label, score)) = best_cat.filter(|(_, s)| *s >= 0.30) {
        tags.push((label.to_lowercase(), Some((score * 100.0).round() / 100.0)));
    }
    for kw in keywords.iter().take(5) {
        if !tags.iter().any(|(existing, _)| existing == kw) {
            let conf = if kw.len() >= 8 { 0.76 } else { 0.64 };
            tags.push((kw.clone(), Some(conf)));
        }
    }
    if doc.lesson_count >= 12 {
        tags.push(("curso extenso".to_string(), Some(0.58)));
    }
    tags.truncate(6);

    let confidence = best_cat
        .map(|(_, s)| (s * 100.0).round() / 100.0)
        .filter(|s| *s > 0.0);

    let evidence_json = serde_json::json!({
        "keywords": keywords.into_iter().take(8).collect::<Vec<_>>(),
        "topCategories": cat_scores.into_iter().take(3).map(|(l, s)| serde_json::json!({"label": l, "score": s})).collect::<Vec<_>>(),
    });

    CourseInsightWriteInput {
        course_id: doc.course_id,
        inferred_title,
        inferred_category,
        inferred_difficulty,
        suggested_description,
        inference_confidence: confidence,
        content_hash: doc.content_hash.clone(),
        model_name: MODEL_NAME.to_string(),
        evidence_json: Some(evidence_json),
        tags,
    }
}

pub fn build_similarity_candidates(
    documents: &[PendingCourseAiDocument],
    limit_per_course: usize,
) -> Vec<SimilarityCandidateInput> {
    let vectors: Vec<Vec<f32>> = documents
        .iter()
        .map(|doc| encode_text(&format!("{}\n{}", doc.title, doc.text)))
        .collect();
    let keyword_sets: Vec<Vec<String>> = documents
        .iter()
        .map(|doc| extract_keywords(&fold_accents_lowercase(&format!("{}\n{}", doc.title, doc.text))))
        .collect();

    let mut pairs = Vec::new();
    let mut per_course: HashMap<i64, usize> = HashMap::new();

    for i in 0..documents.len() {
        for j in (i + 1)..documents.len() {
            let sim = cosine_similarity(&vectors[i], &vectors[j]);
            if sim < 0.42 {
                continue;
            }
            let left_id = documents[i].course_id;
            let right_id = documents[j].course_id;
            if *per_course.get(&left_id).unwrap_or(&0) >= limit_per_course
                || *per_course.get(&right_id).unwrap_or(&0) >= limit_per_course
            {
                continue;
            }

            let left_set: HashSet<&str> = keyword_sets[i].iter().map(String::as_str).collect();
            let overlap: Vec<&str> = keyword_sets[j]
                .iter()
                .map(String::as_str)
                .filter(|k| left_set.contains(k))
                .take(4)
                .collect();

            let evidence = if overlap.is_empty() {
                None
            } else {
                Some(format!("Coincidencias: {}.", overlap.join(", ")))
            };

            pairs.push(SimilarityCandidateInput {
                course_id: left_id,
                related_course_id: right_id,
                similarity: sim,
                relation_kind: if sim >= 0.88 {
                    "duplicate_candidate".to_string()
                } else {
                    "related".to_string()
                },
                evidence,
            });
            *per_course.entry(left_id).or_insert(0) += 1;
            *per_course.entry(right_id).or_insert(0) += 1;
        }
    }

    pairs.sort_by(|a, b| {
        b.similarity
            .partial_cmp(&a.similarity)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    pairs
}

fn infer_difficulty(normalized: &str, lesson_count: i64) -> String {
    let advanced_hits = [
        "avanzado",
        "advanced",
        "arquitectura",
        "produccion",
        "optimizacion",
        "profundo",
        "master",
        "experto",
        "internals",
        "escalable",
        "distribuido",
    ]
    .iter()
    .filter(|kw| normalized.contains(**kw))
    .count();

    let beginner_hits = [
        "desde cero",
        "principiante",
        "beginner",
        "basico",
        "fundamentos",
        "introduccion",
        "primeros pasos",
        "guia inicial",
    ]
    .iter()
    .filter(|kw| normalized.contains(**kw))
    .count();

    if advanced_hits >= 2 && advanced_hits > beginner_hits {
        "Avanzado".to_string()
    } else if beginner_hits > 0 && advanced_hits == 0 {
        "Principiante".to_string()
    } else if lesson_count >= 25 {
        "Intermedio".to_string()
    } else {
        "Intermedio".to_string()
    }
}

fn extract_keywords(normalized: &str) -> Vec<String> {
    let mut freq: HashMap<String, usize> = HashMap::new();
    for tok in normalized.split(|c: char| !c.is_alphanumeric()) {
        if tok.len() < 4 || is_stopword(tok) || tok.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        *freq.entry(tok.to_string()).or_insert(0) += 1;
    }
    let mut entries: Vec<(String, usize)> = freq.into_iter().collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    entries.into_iter().take(10).map(|(k, _)| k).collect()
}
