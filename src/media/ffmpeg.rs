//! Reading embedded cover art out of media files. (Choosing frames lives in `media::framepick`.)

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use crate::media::tools::{command_no_window, MediaToolchain};

/// Writes the embedded cover art stream (`attached_pic`) of a media file as JPEG.
pub fn extract_attached_picture(
    toolchain: &MediaToolchain,
    input_path: &Path,
    stream_index: i64,
    output_path: &Path,
) -> Result<()> {
    let Some(ffmpeg) = toolchain.ffmpeg.as_ref() else {
        anyhow::bail!("ffmpeg no disponible");
    };
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = output_path.with_extension("tmp.jpg");
    let output = command_no_window(ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            input_path.to_string_lossy().as_ref(),
            "-map",
            &format!("0:{stream_index}"),
            "-frames:v",
            "1",
            "-vf",
            "scale='min(1280,iw)':-2",
            "-q:v",
            "2",
            tmp.to_string_lossy().as_ref(),
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .context("fallo la ejecucion de ffmpeg")?;
    if !output.status.success() || !tmp.is_file() {
        let _ = fs::remove_file(&tmp);
        anyhow::bail!("ffmpeg no pudo extraer la portada incrustada");
    }
    fs::rename(&tmp, output_path)?;
    Ok(())
}
