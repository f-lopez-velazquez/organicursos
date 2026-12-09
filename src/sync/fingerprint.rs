use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::Result;
use blake3::Hasher;

const SAMPLE_CHUNK_BYTES: usize = 131_072; // 128 KiB head + 128 KiB tail

#[derive(Debug, Clone)]
pub struct FileFingerprint {
    pub file_size_bytes: u64,
    pub modified_at: String,
    /// Cross-OS, path-independent content hash: blake3(size_le || head_128k || tail_128k).
    pub content_hash: String,
    pub fingerprint_key: String,
}

pub fn fingerprint_file(path: &Path) -> Result<FileFingerprint> {
    let metadata = path.metadata()?;
    let modified_at = metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs().to_string())
        .unwrap_or_else(|| "0".to_string());
    let file_size_bytes = metadata.len();

    let mut file = File::open(path)?;
    let mut hasher = Hasher::new();
    hasher.update(&file_size_bytes.to_le_bytes());

    let mut head_buf = vec![0u8; SAMPLE_CHUNK_BYTES];
    let head_read = read_up_to(&mut file, &mut head_buf)?;
    hasher.update(&head_buf[..head_read]);

    if file_size_bytes > SAMPLE_CHUNK_BYTES as u64 {
        let tail_start = file_size_bytes.saturating_sub(SAMPLE_CHUNK_BYTES as u64);
        if file.seek(SeekFrom::Start(tail_start)).is_ok() {
            let mut tail_buf = vec![0u8; SAMPLE_CHUNK_BYTES];
            let tail_read = read_up_to(&mut file, &mut tail_buf)?;
            hasher.update(&tail_buf[..tail_read]);
        }
    }

    let content_hash = hasher.finalize().to_hex().to_string();
    let canonical = path.to_string_lossy().replace('\\', "/");
    let fingerprint_key = format!("{canonical}:{file_size_bytes}:{content_hash}");

    Ok(FileFingerprint {
        file_size_bytes,
        modified_at,
        content_hash,
        fingerprint_key,
    })
}

fn read_up_to(file: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0usize;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::fingerprint_file;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn identical_content_at_different_paths_produces_same_content_hash() {
        let dir = tempdir().expect("tempdir");
        let a = dir.path().join("drive_e").join("01_intro.mp4");
        let b = dir.path().join("mount_usb").join("renamed_chapter.mp4");
        fs::create_dir_all(a.parent().unwrap()).unwrap();
        fs::create_dir_all(b.parent().unwrap()).unwrap();

        let payload = vec![42u8; 300_000];
        fs::write(&a, &payload).unwrap();
        fs::write(&b, &payload).unwrap();

        let fp_a = fingerprint_file(&a).unwrap();
        let fp_b = fingerprint_file(&b).unwrap();

        assert_eq!(fp_a.content_hash, fp_b.content_hash);
        assert_eq!(fp_a.file_size_bytes, fp_b.file_size_bytes);
        assert_ne!(fp_a.fingerprint_key, fp_b.fingerprint_key);
    }
}
