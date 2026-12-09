//! Choosing the frame that best stands for a video — the one a person would pick as its cover.
//!
//! A frame taken at a fixed time is a lottery: black fades, studio logos, title cards, credits,
//! mid-blink faces. Instead:
//!
//! 1. A handful of positions spread over the body of the video (never the first or last tenth,
//!    where intros and credits live) are read as **key frames only**. A key frame is a complete
//!    picture, so no neighbouring frames need decoding: ~0.25 s each even for 4K HEVC from a USB
//!    disk, against ~1 s for the thumbnail filter.
//! 2. Black bars (pillarbox/letterbox) are cropped away.
//! 3. Each frame is scored on what makes a picture worth looking at: exposure, contrast,
//!    sharpness, colour, detail, and not being a flat card with a little text.
//! 4. Across several videos of one course or series, the frame whose colours look like the
//!    typical shot wins over a one-off scene, so the cover resembles the content.
//!
//! Everything here is local and deterministic: the same files give the same cover.

use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use image::imageops::FilterType;
use image::RgbImage;

use crate::media::tools::{command_no_window, MediaToolchain};

/// Version of the selection logic. Part of every cached file name, so improving it regenerates
/// covers and thumbnails without leaving stale ones in use.
pub const FRAMEPICK_VERSION: u32 = 2;

/// Longest a single frame may take (a drive that stopped answering must not stall indexing).
const GRAB_TIMEOUT: Duration = Duration::from_secs(25);
/// Brightness spread under which a picture is considered blank.
const BLANK_STD: f32 = 5.0;
/// Analysis happens on a small copy: scores do not need more and stay fast.
const ANALYSIS_WIDTH: u32 = 192;

// ── Positions ─────────────────────────────────────────────────────────────────────────────

/// `count` times (seconds) spread over the body of a video of `duration` seconds.
pub fn sample_times(duration: f64, count: usize) -> Vec<f64> {
    let count = count.max(1);
    if duration <= 1.0 {
        return vec![0.0];
    }
    let (from, to) = if duration >= 240.0 {
        (0.12, 0.80)
    } else if duration >= 60.0 {
        (0.15, 0.75)
    } else {
        (0.20, 0.70)
    };
    (0..count)
        .map(|i| {
            let fraction = if count == 1 { (from + to) / 2.0 } else { from + (to - from) * i as f64 / (count - 1) as f64 };
            (duration * fraction * 10.0).round() / 10.0
        })
        .collect()
}

// ── Reading frames ────────────────────────────────────────────────────────────────────────

/// Which frame to take at a position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grab {
    /// The first key frame at or after the position: complete picture, no neighbours to decode.
    KeyFrame,
    /// The frame exactly at the position (decodes from the previous key frame: slower).
    Exact,
}

/// The key frame at or just after `at` seconds, `width` pixels wide. `None` when the file
/// cannot be read, has no video, or no key frame follows that position.
pub fn grab_keyframe(toolchain: &MediaToolchain, video: &Path, at: f64, width: u32) -> Option<RgbImage> {
    grab_frame(toolchain, video, at, width, Grab::KeyFrame)
}

/// One frame of `video` near `at` seconds, `width` pixels wide (see [`Grab`]).
pub fn grab_frame(toolchain: &MediaToolchain, video: &Path, at: f64, width: u32, mode: Grab) -> Option<RgbImage> {
    let ffmpeg = toolchain.ffmpeg.as_ref()?;
    let mut command = command_no_window(ffmpeg);
    command.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-ss", &format!("{:.2}", at.max(0.0))]);
    if mode == Grab::KeyFrame {
        command.args(["-skip_frame", "nokey"]);
    }
    command
        .arg("-i")
        .arg(video)
        .args([
            "-map",
            "0:V:0?",
            "-an",
            "-sn",
            "-dn",
            "-frames:v",
            "1",
            "-vf",
            &format!("scale={width}:-2:flags=bicubic"),
            "-f",
            "image2pipe",
            "-c:v",
            "mjpeg",
            "-q:v",
            "2",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let deadline = Instant::now() + GRAB_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    let bytes = reader.join().ok()?;
    if bytes.len() < 200 {
        return None;
    }
    image::load_from_memory(&bytes).ok().map(|img| img.to_rgb8())
}

// ── Bars ──────────────────────────────────────────────────────────────────────────────────

fn luma(r: u8, g: u8, b: u8) -> f32 {
    0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)
}

/// Removes black bars around the picture (4:3 content inside a 16:9 frame and the like). The
/// picture is left alone when the bars would eat too much of it (a genuinely dark scene).
pub fn crop_bars(img: &RgbImage) -> RgbImage {
    let (w, h) = img.dimensions();
    if w < 32 || h < 32 {
        return img.clone();
    }
    // A line is a bar when nearly all of it is near-black.
    let dark_line = |points: &mut dyn Iterator<Item = (u32, u32)>| -> bool {
        let (mut dark, mut total) = (0u32, 0u32);
        for (x, y) in points {
            let p = img.get_pixel(x, y).0;
            total += 1;
            if luma(p[0], p[1], p[2]) < 22.0 {
                dark += 1;
            }
        }
        total > 0 && dark * 100 >= total * 97
    };
    let sample_step_x = (w / 96).max(1);
    let sample_step_y = (h / 96).max(1);
    let row_is_bar = |y: u32| dark_line(&mut (0..w).step_by(sample_step_x as usize).map(|x| (x, y)));
    let col_is_bar = |x: u32| dark_line(&mut (0..h).step_by(sample_step_y as usize).map(|y| (x, y)));

    let mut top = 0;
    while top < h / 2 && row_is_bar(top) {
        top += 1;
    }
    let mut bottom = h;
    while bottom > h / 2 && row_is_bar(bottom - 1) {
        bottom -= 1;
    }
    let mut left = 0;
    while left < w / 2 && col_is_bar(left) {
        left += 1;
    }
    let mut right = w;
    while right > w / 2 && col_is_bar(right - 1) {
        right -= 1;
    }
    let (cw, ch) = (right.saturating_sub(left), bottom.saturating_sub(top));
    // Ignore hairline bars (compression edges) and crops that leave too little.
    let trims_something = top + (h - bottom) >= h / 40 || left + (w - right) >= w / 40;
    if cw < w / 2 || ch < h / 2 || !trims_something {
        return img.clone();
    }
    // Leave a hair inside the bars so no dark edge survives the scaling.
    let inset_x = if left > 0 || right < w { 1 } else { 0 };
    let inset_y = if top > 0 || bottom < h { 1 } else { 0 };
    image::imageops::crop_imm(
        img,
        left + inset_x,
        top + inset_y,
        cw.saturating_sub(2 * inset_x),
        ch.saturating_sub(2 * inset_y),
    )
    .to_image()
}

// ── Scoring ───────────────────────────────────────────────────────────────────────────────

/// How good a picture is on its own, 0..1, and the pieces it is made of.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quality {
    pub score: f32,
    /// Spread of the brightness (0–255 scale). A picture with almost none is blank.
    pub luma_std: f32,
    pub exposure: f32,
    pub contrast: f32,
    pub sharpness: f32,
    pub colour: f32,
    pub detail: f32,
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// 0 → 0, 1 → 0.63, 2 → 0.86, 3 → 0.95: rises fast, never quite flat.
fn soft(x: f32) -> f32 {
    1.0 - (-x.max(0.0)).exp()
}

fn small(img: &RgbImage) -> RgbImage {
    if img.width() <= ANALYSIS_WIDTH {
        return img.clone();
    }
    let height = (img.height() as f32 * ANALYSIS_WIDTH as f32 / img.width() as f32).round().max(8.0) as u32;
    image::imageops::resize(img, ANALYSIS_WIDTH, height, FilterType::Triangle)
}

pub fn quality(img: &RgbImage) -> Quality {
    let pic = small(img);
    let (w, h) = pic.dimensions();
    let n = (w * h) as f32;
    if n < 16.0 {
        return Quality { score: 0.0, luma_std: 0.0, exposure: 0.0, contrast: 0.0, sharpness: 0.0, colour: 0.0, detail: 0.0 };
    }
    let mut lumas = Vec::with_capacity((w * h) as usize);
    let (mut sum, mut clipped) = (0.0f32, 0u32);
    let (mut rg_sum, mut yb_sum, mut rg_sq, mut yb_sq) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut bins = std::collections::HashMap::<u16, u32>::new();
    let mut histogram = [0u32; 32];
    for p in pic.pixels() {
        let [r, g, b] = p.0;
        let l = luma(r, g, b);
        lumas.push(l);
        sum += l;
        if !(8.0..=247.0).contains(&l) {
            clipped += 1;
        }
        histogram[(l as usize / 8).min(31)] += 1;
        let (rf, gf, bf) = (f32::from(r), f32::from(g), f32::from(b));
        let rg = rf - gf;
        let yb = 0.5 * (rf + gf) - bf;
        rg_sum += rg;
        yb_sum += yb;
        rg_sq += rg * rg;
        yb_sq += yb * yb;
        *bins.entry((u16::from(r >> 4) << 8) | (u16::from(g >> 4) << 4) | u16::from(b >> 4)).or_default() += 1;
    }
    let mean = sum / n;
    let variance = lumas.iter().map(|l| (l - mean).powi(2)).sum::<f32>() / n;
    let std = variance.sqrt();

    // Exposure: comfortable between 80 and 180, nothing at the extremes.
    let exposure = if mean < 80.0 {
        clamp01((mean - 18.0) / 62.0)
    } else if mean > 180.0 {
        clamp01((246.0 - mean) / 66.0)
    } else {
        1.0
    };
    // Contrast, sharpness and colour saturate gently, so a crisper or more vivid frame always
    // ranks above a merely good one instead of both hitting the ceiling.
    let contrast = soft(std / 45.0);
    let clip_fraction = clipped as f32 / n;
    let clip_score = 1.0 - clamp01((clip_fraction - 0.25) / 0.5);

    // Sharpness: variance of the Laplacian (blurred, faded or out-of-focus frames score low).
    let at = |x: u32, y: u32| lumas[(y * w + x) as usize];
    let (mut lap_sum, mut lap_sq, mut edge_pixels, mut count) = (0.0f32, 0.0f32, 0u32, 0u32);
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let lap = 4.0 * at(x, y) - at(x - 1, y) - at(x + 1, y) - at(x, y - 1) - at(x, y + 1);
            lap_sum += lap;
            lap_sq += lap * lap;
            count += 1;
            let gx = at(x + 1, y) - at(x - 1, y);
            let gy = at(x, y + 1) - at(x, y - 1);
            if gx.abs() + gy.abs() > 36.0 {
                edge_pixels += 1;
            }
        }
    }
    let lap_mean = lap_sum / count.max(1) as f32;
    let lap_var = lap_sq / count.max(1) as f32 - lap_mean * lap_mean;
    let sharpness = clamp01(lap_var / (lap_var + 250.0) * 1.25);
    // Detail: enough edges to be a scene, not so many that it is noise or a wall of text.
    let edge_density = edge_pixels as f32 / count.max(1) as f32;
    let detail = clamp01(edge_density / 0.10) * (1.0 - clamp01((edge_density - 0.45) / 0.4));

    // Colour: Hasler–Süsstrunk colourfulness.
    let (rg_mean, yb_mean) = (rg_sum / n, yb_sum / n);
    let rg_std = (rg_sq / n - rg_mean * rg_mean).max(0.0).sqrt();
    let yb_std = (yb_sq / n - yb_mean * yb_mean).max(0.0).sqrt();
    let colourfulness = (rg_std * rg_std + yb_std * yb_std).sqrt() + 0.3 * (rg_mean * rg_mean + yb_mean * yb_mean).sqrt();
    let colour = soft(colourfulness / 55.0);

    // Entropy of the brightness: flat cards and fades have little.
    let entropy: f32 = histogram
        .iter()
        .filter(|c| **c > 0)
        .map(|c| {
            let p = *c as f32 / n;
            -p * p.log2()
        })
        .sum();
    let entropy_score = clamp01(entropy / 4.6);

    // Cards with a little text on a flat background use very few colours.
    let significant = bins.values().filter(|c| **c as f32 >= n * 0.004).count();
    let card_penalty = if significant < 6 { 0.45 + 0.09 * significant as f32 } else { 1.0 };

    let base = 0.26 * contrast + 0.20 * exposure + 0.20 * sharpness + 0.14 * colour + 0.10 * detail + 0.10 * entropy_score;
    Quality {
        score: clamp01(base * clip_score * card_penalty),
        luma_std: std,
        exposure,
        contrast,
        sharpness,
        colour,
        detail,
    }
}

/// Colour distribution (4×4×4 bins, sums to 1) used to tell whether a frame looks like the
/// rest of the content.
pub fn signature(img: &RgbImage) -> [f32; 64] {
    let pic = small(img);
    let mut bins = [0.0f32; 64];
    for p in pic.pixels() {
        let [r, g, b] = p.0;
        bins[usize::from(r >> 6) * 16 + usize::from(g >> 6) * 4 + usize::from(b >> 6)] += 1.0;
    }
    let total: f32 = bins.iter().sum();
    if total > 0.0 {
        bins.iter_mut().for_each(|b| *b /= total);
    }
    bins
}

/// Histogram intersection: 1 = same colours, 0 = nothing in common.
pub fn similarity(a: &[f32; 64], b: &[f32; 64]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x.min(*y)).sum()
}

// ── Choosing ──────────────────────────────────────────────────────────────────────────────

/// A frame ready to be judged: bars cropped, quality measured.
#[derive(Clone)]
pub struct Frame {
    pub image: RgbImage,
    pub quality: Quality,
    pub signature: [f32; 64],
}

impl Frame {
    pub fn new(image: RgbImage) -> Self {
        let image = crop_bars(&image);
        let quality = quality(&image);
        let signature = signature(&image);
        Self { image, quality, signature }
    }
}

/// The best frame among `frames`: good on its own and typical of the rest. With a single
/// candidate its own quality decides. `None` when nothing is usable (everything black).
pub fn choose(frames: Vec<Frame>) -> Option<Frame> {
    if frames.is_empty() {
        return None;
    }
    let mut mean = [0.0f32; 64];
    for frame in &frames {
        for (m, s) in mean.iter_mut().zip(frame.signature.iter()) {
            *m += s / frames.len() as f32;
        }
    }
    let similarities: Vec<f32> = frames.iter().map(|f| similarity(&f.signature, &mean)).collect();
    let best_similarity = similarities.iter().copied().fold(f32::MIN, f32::max).max(1e-3);
    let mut ranked: Vec<(f32, Frame)> = frames
        .into_iter()
        .zip(similarities)
        .map(|(frame, similarity)| {
            // Typical colours add up to 30 % to a frame's score and unusual ones take up to 30 %.
            let typical = if best_similarity > 0.0 { similarity / best_similarity } else { 1.0 };
            (frame.quality.score * (0.7 + 0.6 * typical), frame)
        })
        .collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (_, frame) = ranked.into_iter().next()?;
    // A blank picture (black, a flat fade, a solid card) is not a cover; a dark but real one is.
    (frame.quality.luma_std >= BLANK_STD).then_some(frame)
}

/// What to read from a set of videos and how long to spend on it.
pub struct PickPlan {
    /// Frames to read per video.
    pub per_video: usize,
    /// Width of the frames read (and of the picture returned).
    pub width: u32,
    /// Stop reading new frames after this long (the best of what was read is still returned).
    pub budget: Duration,
}

/// The most representative frame of one or several videos `(path, duration in seconds)`.
pub fn best_frame(toolchain: &MediaToolchain, videos: &[(std::path::PathBuf, f64)], plan: &PickPlan) -> Option<RgbImage> {
    let started = Instant::now();
    let mut frames = Vec::new();
    'videos: for (path, duration) in videos {
        let times = if *duration > 0.0 { sample_times(*duration, plan.per_video) } else { vec![3.0, 12.0, 30.0] };
        let before = frames.len();
        for at in times {
            if started.elapsed() > plan.budget && !frames.is_empty() {
                break 'videos;
            }
            if let Some(image) = grab_keyframe(toolchain, path, at, plan.width) {
                if image.width() >= 16 && image.height() >= 16 {
                    frames.push(Frame::new(image));
                }
            }
        }
        // Videos with a single key frame (or none after the position) still deserve a try.
        if frames.len() == before && started.elapsed() <= plan.budget {
            let at = if *duration > 0.0 { duration * 0.35 } else { 5.0 };
            if let Some(image) = grab_frame(toolchain, path, at, plan.width, Grab::Exact) {
                if image.width() >= 16 && image.height() >= 16 {
                    frames.push(Frame::new(image));
                }
            }
        }
    }
    choose(frames).map(|frame| frame.image)
}

/// The exact frame at `at` seconds with its black bars removed: what a person sees when they
/// pause the video and ask for that picture as the cover.
pub fn frame_at(toolchain: &MediaToolchain, video: &Path, at: f64, width: u32) -> Option<RgbImage> {
    grab_frame(toolchain, video, at, width, Grab::Exact).map(|image| crop_bars(&image))
}

/// Saves a picture as JPEG.
pub fn save_jpeg(image: &RgbImage, path: &Path, quality: u8) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let file = std::fs::File::create(&tmp)?;
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(file), quality);
        encoder.encode_image(&image::DynamicImage::ImageRgb8(image.clone()))?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GenericImageView, Rgb};

    /// A busy, colourful "scene": coloured blocks with detail inside.
    fn scene(seed: u32, hue_shift: u8) -> RgbImage {
        RgbImage::from_fn(320, 180, |x, y| {
            let block = ((x / 40) + (y / 30) * 8 + seed) % 7;
            let base = [
                [200u8, 60, 50],
                [60, 160, 90],
                [50, 90, 200],
                [230, 200, 70],
                [150, 70, 180],
                [240, 240, 235],
                [40, 40, 50],
            ][block as usize];
            let texture = (((x * 13 + y * 7 + seed * 31) % 29) as i32 - 14) * 2;
            Rgb([
                (i32::from(base[0]) + texture).clamp(0, 255) as u8,
                (i32::from(base[1].wrapping_add(hue_shift)) + texture).clamp(0, 255) as u8,
                (i32::from(base[2]) + texture).clamp(0, 255) as u8,
            ])
        })
    }

    fn black() -> RgbImage {
        RgbImage::from_pixel(320, 180, Rgb([2, 2, 2]))
    }

    fn card() -> RgbImage {
        // Solid blue with a white bar of "text".
        RgbImage::from_fn(320, 180, |x, y| if (80..240).contains(&x) && (80..100).contains(&y) { Rgb([250, 250, 250]) } else { Rgb([20, 40, 120]) })
    }

    fn pillarboxed(inner: &RgbImage) -> RgbImage {
        let mut out = RgbImage::from_pixel(inner.width() * 4 / 3, inner.height(), Rgb([0, 0, 0]));
        let offset = (out.width() - inner.width()) / 2;
        image::imageops::overlay(&mut out, inner, i64::from(offset), 0);
        out
    }

    #[test]
    fn pillarbox_bars_are_cropped() {
        let inner = scene(1, 0);
        let boxed = pillarboxed(&inner);
        let cropped = crop_bars(&boxed);
        assert!(cropped.width() <= inner.width() && cropped.width() >= inner.width() - 4, "{} vs {}", cropped.width(), inner.width());
        assert_eq!(cropped.height(), inner.height());
    }

    #[test]
    fn letterbox_bars_are_cropped_too() {
        let inner = scene(2, 0);
        let mut boxed = RgbImage::from_pixel(inner.width(), inner.height() + 80, Rgb([0, 0, 0]));
        image::imageops::overlay(&mut boxed, &inner, 0, 40);
        let cropped = crop_bars(&boxed);
        assert!(cropped.height() <= inner.height() && cropped.height() >= inner.height() - 4);
    }

    #[test]
    fn a_dark_scene_is_not_eaten_by_the_crop() {
        let dark = black();
        assert_eq!(crop_bars(&dark).dimensions(), dark.dimensions());
        let normal = scene(3, 0);
        assert_eq!(crop_bars(&normal).dimensions(), normal.dimensions());
    }

    #[test]
    fn a_real_scene_beats_black_flat_cards_and_blur() {
        let good = quality(&scene(1, 0)).score;
        let blurred = quality(&image::imageops::blur(&scene(1, 0), 6.0)).score;
        let flat_card = quality(&card()).score;
        let nothing = quality(&black()).score;
        assert!(good > blurred, "sharp {good} vs blurred {blurred}");
        assert!(good > flat_card, "scene {good} vs card {flat_card}");
        assert!(flat_card > nothing, "card {flat_card} vs black {nothing}");
        assert!(nothing < 0.1);
        assert!(good > 0.5, "{good}");
    }

    #[test]
    fn overexposed_frames_lose() {
        let white = RgbImage::from_pixel(320, 180, Rgb([252, 252, 252]));
        assert!(quality(&white).score < 0.15);
    }

    #[test]
    fn the_frame_that_looks_like_the_rest_wins() {
        // Two similar scenes and an outlier of the same quality: one of the pair is chosen.
        let a = Frame::new(scene(1, 0));
        let b = Frame::new(scene(1, 6));
        let outlier = Frame::new(RgbImage::from_fn(320, 180, |x, y| {
            let t = (((x * 5 + y * 3) % 23) as i32 - 11) * 2;
            Rgb([(30 + t).clamp(0, 255) as u8, (200 + t).clamp(0, 255) as u8, (210 + t).clamp(0, 255) as u8])
        }));
        let sig_outlier = outlier.signature;
        let chosen = choose(vec![outlier, a.clone(), b.clone()]).unwrap();
        assert_ne!(chosen.signature, sig_outlier, "the odd one out must not be the cover");
    }

    #[test]
    fn a_dark_editor_is_still_a_cover() {
        // Dark-theme code editor: near-black background, coloured lines of "code".
        let editor = RgbImage::from_fn(320, 180, |x, y| {
            let line = (y / 9) % 3 == 0 && (x % 64) < (20 + (y / 9) * 7 % 40) && x > 24;
            if line {
                Rgb([[230u8, 120, 90], [120, 200, 140], [110, 160, 240]][((y / 9) % 3 + (x / 64) % 3) as usize % 3])
            } else {
                Rgb([24, 26, 33])
            }
        });
        assert!(choose(vec![Frame::new(editor.clone()), Frame::new(black())]).is_some());
        let only_editor = choose(vec![Frame::new(editor)]).expect("a dark but real frame");
        assert!(only_editor.quality.luma_std >= BLANK_STD);
    }

    #[test]
    fn nothing_usable_gives_no_cover() {
        assert!(choose(vec![]).is_none());
        assert!(choose(vec![Frame::new(black()), Frame::new(black())]).is_none());
    }

    #[test]
    fn signatures_compare_colours() {
        let a = signature(&scene(1, 0));
        assert!((similarity(&a, &a) - 1.0).abs() < 1e-3);
        let blue = signature(&RgbImage::from_pixel(64, 64, Rgb([10, 10, 250])));
        let red = signature(&RgbImage::from_pixel(64, 64, Rgb([250, 10, 10])));
        assert!(similarity(&blue, &red) < 0.01);
    }

    #[test]
    fn positions_skip_intro_and_credits() {
        let times = sample_times(1400.0, 5);
        assert_eq!(times.len(), 5);
        assert!(times[0] >= 1400.0 * 0.11 && *times.last().unwrap() <= 1400.0 * 0.81);
        assert!(times.windows(2).all(|w| w[0] < w[1]));
        let short = sample_times(30.0, 3);
        assert!(short[0] >= 5.0 && short[2] <= 22.0);
        assert_eq!(sample_times(0.5, 4), vec![0.0]);
        assert_eq!(sample_times(100.0, 1).len(), 1);
    }

    #[test]
    fn jpeg_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out/cover.jpg");
        save_jpeg(&scene(1, 0), &path, 88).unwrap();
        let back = image::open(&path).unwrap();
        assert_eq!(back.dimensions(), (320, 180));
        assert!(!dir.path().join("out/cover.tmp").exists());
    }

    /// Development aid, not a check: shows what the picker sees in real files.
    /// `ORGANICURSOS_FRAMEPICK_FILES` (paths separated by `:`) are only read; every candidate
    /// and the winner are written under `ORGANICURSOS_FRAMEPICK_OUT`.
    /// `cargo test --lib -- --ignored --nocapture framepick::tests::real_files`
    #[test]
    #[ignore]
    fn real_files() {
        let (Ok(files), Ok(out)) = (std::env::var("ORGANICURSOS_FRAMEPICK_FILES"), std::env::var("ORGANICURSOS_FRAMEPICK_OUT")) else {
            eprintln!("define ORGANICURSOS_FRAMEPICK_FILES y ORGANICURSOS_FRAMEPICK_OUT");
            return;
        };
        let toolchain = MediaToolchain::discover();
        let out = std::path::PathBuf::from(out);
        std::fs::create_dir_all(&out).unwrap();
        let mut pool = Vec::new();
        for (n, file) in files.split(':').filter(|f| !f.is_empty()).enumerate() {
            let path = std::path::PathBuf::from(file);
            let duration = crate::media::ffprobe::probe_media(&toolchain, &path)
                .ok()
                .and_then(|m| m.duration_seconds)
                .unwrap_or(0) as f64;
            for (i, at) in sample_times(duration, 4).into_iter().enumerate() {
                let started = Instant::now();
                let Some(image) = grab_keyframe(&toolchain, &path, at, 1280) else {
                    eprintln!("[{n}] t={at:>7.1}s sin fotograma");
                    continue;
                };
                let raw = image.dimensions();
                let frame = Frame::new(image);
                let q = frame.quality;
                eprintln!(
                    "[{n}] t={at:>7.1}s {:>4}ms {}x{} -> {}x{} score={:.3} (exp {:.2} con {:.2} nit {:.2} col {:.2} det {:.2})",
                    started.elapsed().as_millis(), raw.0, raw.1, frame.image.width(), frame.image.height(),
                    q.score, q.exposure, q.contrast, q.sharpness, q.colour, q.detail
                );
                save_jpeg(&frame.image, &out.join(format!("f{n}-{i}-t{at:.0}-s{:.0}.jpg", q.score * 1000.0)), 85).unwrap();
                pool.push((n, i, frame));
            }
        }
        let frames: Vec<Frame> = pool.iter().map(|(_, _, f)| f.clone()).collect();
        if let Some(best) = choose(frames.clone()) {
            let index = frames.iter().position(|f| f.signature == best.signature && f.quality == best.quality).unwrap();
            eprintln!("GANADOR: archivo {} candidato {}", pool[index].0, pool[index].1);
            save_jpeg(&best.image, &out.join("winner.jpg"), 90).unwrap();
        }
    }

    /// Needs the system's ffmpeg: builds a small video and reads key frames from it.
    #[test]
    fn key_frames_are_read_from_a_real_video() {
        let toolchain = MediaToolchain::discover();
        let Some(ffmpeg) = toolchain.ffmpeg.clone() else {
            eprintln!("sin ffmpeg: prueba omitida");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("test.mp4");
        // A pillarboxed colourful test pattern with a key frame every second.
        let made = std::process::Command::new(&ffmpeg)
            .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=480x360:r=25:d=20", "-vf", "pad=640:360:80:0:black", "-g", "25", "-pix_fmt", "yuv420p"])
            .arg(&video)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("ffmpeg no pudo crear el video de prueba: omitida");
            return;
        }
        let frame = grab_keyframe(&toolchain, &video, 7.0, 320).expect("a key frame");
        assert_eq!(frame.width(), 320);
        let framed = Frame::new(frame);
        assert!(framed.image.width() < 320, "the pillarbox was cropped: {}", framed.image.width());
        let best = best_frame(&toolchain, &[(video.clone(), 20.0)], &PickPlan { per_video: 3, width: 320, budget: Duration::from_secs(20) });
        assert!(best.is_some());
        assert!(grab_keyframe(&toolchain, &dir.path().join("nope.mp4"), 1.0, 320).is_none());
    }
}
