use std::collections::HashMap;

pub const EMBEDDING_DIM: usize = 384;
pub const MODEL_NAME: &str = "organicursos-rust-semantic-v1";

/// Pure-Rust, zero-dependency, 100% offline 384-dim L2-normalized semantic feature encoder.
/// Combines accent-folded word tokens, word bigrams, and character 3..5-grams via signed
/// Blake3 feature hashing with sublinear TF weighting.
pub fn encode_text(text: &str) -> Vec<f32> {
    let normalized = fold_accents_lowercase(text);
    let tokens: Vec<&str> = normalized
        .split(|c: char| !c.is_alphanumeric())
        .filter(|tok| tok.len() >= 2 && !is_stopword(tok))
        .collect();

    if tokens.is_empty() {
        return vec![0.0; EMBEDDING_DIM];
    }

    let mut term_counts: HashMap<String, f32> = HashMap::new();

    for (idx, token) in tokens.iter().enumerate() {
        *term_counts.entry(format!("w:{token}")).or_insert(0.0) += 2.2;

        // Character slice once so all slicing is 100% UTF-8 safe for any language/script
        let chars: Vec<char> = token.chars().collect();

        // Prefix stem approximation (Spanish/English morphological matching)
        if chars.len() >= 5 {
            let stem: String = chars[..5].iter().collect();
            *term_counts.entry(format!("s:{stem}")).or_insert(0.0) += 1.2;
        }

        // Character 3-grams and 4-grams for typo/morphology resilience
        if chars.len() >= 3 && chars.len() <= 24 {
            for win in chars.windows(3) {
                let gram: String = win.iter().collect();
                *term_counts.entry(format!("c3:{gram}")).or_insert(0.0) += 0.45;
            }
        }
        if chars.len() >= 4 && chars.len() <= 24 {
            for win in chars.windows(4) {
                let gram: String = win.iter().collect();
                *term_counts.entry(format!("c4:{gram}")).or_insert(0.0) += 0.55;
            }
        }

        // Word bigrams for phrase semantics ("async await", "bases datos", etc.)
        if let Some(next) = tokens.get(idx + 1) {
            *term_counts
                .entry(format!("b:{token}_{next}"))
                .or_insert(0.0) += 1.4;
        }
    }

    let mut vector = vec![0.0f32; EMBEDDING_DIM];
    for (feature, count) in term_counts {
        let weight = 1.0 + count.ln();
        let hash = blake3::hash(feature.as_bytes());
        let bytes = hash.as_bytes();

        // Two independent hash projections per feature to minimize collisions
        let idx1 = (u16::from_le_bytes([bytes[0], bytes[1]]) as usize) % EMBEDDING_DIM;
        let sign1 = if (bytes[2] & 1) == 0 { 1.0 } else { -1.0 };
        vector[idx1] += sign1 * weight;

        let idx2 = (u16::from_le_bytes([bytes[3], bytes[4]]) as usize) % EMBEDDING_DIM;
        let sign2 = if (bytes[5] & 1) == 0 { 1.0 } else { -1.0 };
        vector[idx2] += sign2 * weight * 0.5;
    }

    l2_normalize(&mut vector);
    vector
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    let len = a.len().min(b.len());
    if len == 0 {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;
    for i in 0..len {
        let av = f64::from(a[i]);
        let bv = f64::from(b[i]);
        dot += av * bv;
        norm_a += av * av;
        norm_b += bv * bv;
    }
    if norm_a == 0.0 || norm_b == 0.0 {
        return 0.0;
    }
    (dot / (norm_a.sqrt() * norm_b.sqrt())).clamp(-1.0, 1.0)
}

pub fn vector_to_bytes(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn bytes_to_vector(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect()
}

pub fn fold_accents_lowercase(input: &str) -> String {
    input
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

fn l2_normalize(vec: &mut [f32]) {
    let norm: f32 = vec.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 1e-8 {
        for v in vec.iter_mut() {
            *v /= norm;
        }
    }
}

pub fn is_stopword(token: &str) -> bool {
    matches!(
        token,
        "el" | "la"
            | "los"
            | "las"
            | "un"
            | "una"
            | "unos"
            | "unas"
            | "de"
            | "del"
            | "en"
            | "por"
            | "para"
            | "con"
            | "sin"
            | "sobre"
            | "entre"
            | "que"
            | "como"
            | "este"
            | "esta"
            | "estos"
            | "estas"
            | "curso"
            | "clase"
            | "clases"
            | "leccion"
            | "lecciones"
            | "modulo"
            | "modulos"
            | "video"
            | "videos"
            | "parte"
            | "the"
            | "and"
            | "for"
            | "with"
            | "from"
            | "this"
            | "that"
            | "into"
            | "your"
    )
}

#[cfg(test)]
mod tests {
    use super::{bytes_to_vector, cosine_similarity, encode_text, vector_to_bytes};

    #[test]
    fn semantically_related_texts_score_higher_than_unrelated() {
        let q = encode_text("programacion asincrona async await en rust");
        let close = encode_text("Curso completo de Rust con async await y concurrencia");
        let far = encode_text("Recetas tradicionales de cocina italiana y pasta artesanal");

        assert!(cosine_similarity(&q, &close) > cosine_similarity(&q, &far));
        assert!(cosine_similarity(&q, &close) > 0.25);
    }

    #[test]
    fn roundtrips_vector_blob() {
        let v = encode_text("arquitectura local-first en sqlite");
        let bytes = vector_to_bytes(&v);
        let decoded = bytes_to_vector(&bytes);
        assert_eq!(v.len(), decoded.len());
        assert!((cosine_similarity(&v, &decoded) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn handles_multibyte_unicode_safely() {
        let v = encode_text("日本語のプログラミング講座 · Ελληνικά · Кириллица · Straße · português");
        assert_eq!(v.len(), 384);
        assert!(v.iter().any(|x| x.abs() > 0.0));
    }
}
