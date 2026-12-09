use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::{mpsc, OnceLock};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use regex::Regex;
use zip::ZipArchive;

static TAG_REGEX: OnceLock<Regex> = OnceLock::new();
static SUBTITLE_TIMESTAMP_REGEX: OnceLock<Regex> = OnceLock::new();

pub enum TextExtractionStatus {
    Extracted(Option<String>),
    TimedOut,
    Failed,
    SkippedLarge,
}

pub fn extract_text(path: &Path) -> Result<Option<String>> {
    let extension = path
        .extension()
        .map(|value| value.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    let output = match extension.as_str() {
        "txt" | "md" => Some(read_text_lossy(path)?),
        "srt" | "vtt" => Some(clean_subtitles(&read_text_lossy(path)?)),
        "html" | "htm" => Some(strip_html_tags(&read_text_lossy(path)?)),
        "pdf" => pdf_extract::extract_text(path).ok(),
        "docx" => extract_docx_text(path).ok(),
        "pptx" => extract_pptx_text(path).ok(),
        _ => None,
    };

    Ok(output
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty()))
}

pub fn extract_text_resilient(path: &Path) -> TextExtractionStatus {
    let extension = path
        .extension()
        .map(|value| value.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    let file_size_bytes = fs::metadata(path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);

    match extension.as_str() {
        "pdf" => {
            if file_size_bytes > 12 * 1024 * 1024 {
                TextExtractionStatus::SkippedLarge
            } else {
                run_with_timeout(path, Duration::from_secs(3))
            }
        }
        "docx" => {
            if file_size_bytes > 8 * 1024 * 1024 {
                TextExtractionStatus::SkippedLarge
            } else {
                run_with_timeout(path, Duration::from_secs(2))
            }
        }
        "pptx" => {
            if file_size_bytes > 20 * 1024 * 1024 {
                TextExtractionStatus::SkippedLarge
            } else {
                run_with_timeout(path, Duration::from_secs(4))
            }
        }
        _ => match extract_text(path) {
            Ok(value) => TextExtractionStatus::Extracted(value),
            Err(_) => TextExtractionStatus::Failed,
        },
    }
}

fn read_text_lossy(path: &Path) -> Result<String> {
    let bytes = fs::read(path)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn run_with_timeout(path: &Path, timeout: Duration) -> TextExtractionStatus {
    let owned_path = path.to_path_buf();
    let (sender, receiver) = mpsc::channel();

    thread::spawn(move || {
        let result = extract_text(&owned_path);
        let _ = sender.send(result);
    });

    match receiver.recv_timeout(timeout) {
        Ok(Ok(value)) => TextExtractionStatus::Extracted(value),
        Ok(Err(_)) => TextExtractionStatus::Failed,
        Err(mpsc::RecvTimeoutError::Timeout) => TextExtractionStatus::TimedOut,
        Err(mpsc::RecvTimeoutError::Disconnected) => TextExtractionStatus::Failed,
    }
}

fn extract_docx_text(path: &Path) -> Result<String> {
    let file = fs::File::open(path)?;
    let mut archive = ZipArchive::new(file)?;
    let mut xml = String::new();
    archive
        .by_name("word/document.xml")?
        .read_to_string(&mut xml)?;
    let tag_regex = TAG_REGEX.get_or_init(|| Regex::new(r"<[^>]+>").expect("regex"));
    Ok(tag_regex
        .replace_all(&xml, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" "))
}

fn extract_pptx_text(path: &Path) -> Result<String> {
    let file = fs::File::open(path)?;
    let mut archive = ZipArchive::new(file)?;
    let tag_regex = TAG_REGEX.get_or_init(|| Regex::new(r"<[^>]+>").expect("regex"));
    let mut collected = Vec::new();

    for index in 0..archive.len() {
        let mut file = archive.by_index(index)?;
        // A name that cannot be decoded is not a slide.
        let Ok(name) = file.name().map(|name| name.into_owned()) else {
            continue;
        };
        if !name.starts_with("ppt/slides/slide") || !name.ends_with(".xml") {
            continue;
        }

        let mut xml = String::new();
        file.read_to_string(&mut xml)?;
        let text = tag_regex.replace_all(&xml, " ").to_string();
        let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !normalized.is_empty() {
            collected.push(normalized);
        }
    }

    Ok(collected.join("\n"))
}

pub fn clean_subtitles(value: &str) -> String {
    let regex = SUBTITLE_TIMESTAMP_REGEX
        .get_or_init(|| Regex::new(r"^\d+$|^\d{2}:\d{2}:\d{2}[\.,]\d{3} -->").expect("regex"));

    value
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty()
                && trimmed != "WEBVTT"
                && !regex.is_match(trimmed)
                && !trimmed.starts_with("NOTE")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_html_tags(value: &str) -> String {
    let tag_regex = TAG_REGEX.get_or_init(|| Regex::new(r"<[^>]+>").expect("regex"));
    tag_regex
        .replace_all(value, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::Path;

    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    use super::{clean_subtitles, extract_text};

    #[test]
    fn strips_subtitle_timestamps_and_indexes() {
        let raw = "1\n00:00:01,000 --> 00:00:03,000\nHola mundo\n\n2\n00:00:04,000 --> 00:00:06,000\nOrganiCursos";
        assert_eq!(clean_subtitles(raw), "Hola mundo OrganiCursos");
    }

    fn write_zip(path: &Path, entries: &[(&str, &str)]) {
        let mut writer = ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, body) in entries {
            writer.start_file(*name, SimpleFileOptions::default()).unwrap();
            writer.write_all(body.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
    }

    /// A one-page PDF whose cross-reference table has exact byte offsets.
    fn tiny_pdf(text: &str) -> Vec<u8> {
        let stream = format!("BT /F1 24 Tf 20 72 Td ({text}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 144] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_string(),
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_string(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, body) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
        }
        let xref = pdf.len();
        let size = objects.len() + 1;
        pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        pdf
    }

    #[test]
    fn reads_the_text_of_word_documents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("apuntes.docx");
        write_zip(
            &path,
            &[(
                "word/document.xml",
                "<w:document><w:body><w:p><w:r><w:t>Hola</w:t></w:r></w:p>\
                 <w:p><w:r><w:t>mundo útil</w:t></w:r></w:p></w:body></w:document>",
            )],
        );
        assert_eq!(extract_text(&path).unwrap().as_deref(), Some("Hola mundo útil"));
    }

    #[test]
    fn reads_presentations_slide_by_slide_and_skips_layouts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clase.pptx");
        write_zip(
            &path,
            &[
                ("ppt/slides/slide1.xml", "<p:sld><a:t>Primera</a:t></p:sld>"),
                ("ppt/slideLayouts/slideLayout1.xml", "<a:t>Plantilla</a:t>"),
                ("ppt/slides/slide2.xml", "<p:sld><a:t>Segunda</a:t></p:sld>"),
            ],
        );
        assert_eq!(extract_text(&path).unwrap().as_deref(), Some("Primera\nSegunda"));
    }

    #[test]
    fn reads_the_text_of_pdf_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("guia.pdf");
        std::fs::write(&path, tiny_pdf("Hola desde el PDF")).unwrap();
        let text = extract_text(&path).unwrap().unwrap_or_default();
        assert!(text.contains("Hola desde el PDF"), "texto leído: {text:?}");
    }

    #[test]
    fn broken_documents_are_skipped_instead_of_failing() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["roto.docx", "roto.pptx", "roto.pdf"] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"esto no es un documento").unwrap();
            assert_eq!(extract_text(&path).unwrap(), None, "{name}");
        }
    }
}
