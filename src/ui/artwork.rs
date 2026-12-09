//! Texture cache for covers, blurred backdrops and lesson thumbnails.
//!
//! Images are decoded on a small worker pool and uploaded a few per frame, so scrolling a large
//! library never stutters. Least-recently-used textures are evicted to cap GPU memory.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;

use egui::{Color32, ColorImage, TextureHandle, TextureOptions};
use image::imageops::FilterType;
use parking_lot::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArtKind {
    /// Library cards (640 px wide).
    Cover,
    /// Hero and course header (up to 1280 px wide).
    CoverLarge,
    /// Tiny blurred version used as a backdrop.
    Backdrop,
    /// Lesson frame thumbnails.
    Thumb,
}

enum Entry {
    Loading,
    Ready(TextureHandle),
    Failed,
}

struct Slot {
    entry: Entry,
    last_used: u64,
}

struct Job {
    key: String,
    path: PathBuf,
    kind: ArtKind,
}

struct Done {
    key: String,
    image: Option<ColorImage>,
}

const MAX_TEXTURES: usize = 140;
const UPLOADS_PER_FRAME: usize = 6;

pub struct ArtworkCache {
    slots: HashMap<String, Slot>,
    jobs: Sender<Job>,
    done: Receiver<Done>,
    generated: HashMap<u64, TextureHandle>,
    frame: u64,
}

impl ArtworkCache {
    pub fn new(ctx: &egui::Context) -> Self {
        let (jobs, job_rx) = mpsc::channel::<Job>();
        let (done_tx, done) = mpsc::channel::<Done>();
        let job_rx = Arc::new(Mutex::new(job_rx));
        for index in 0..3 {
            let job_rx = job_rx.clone();
            let done_tx = done_tx.clone();
            let ctx = ctx.clone();
            let _ = thread::Builder::new()
                .name(format!("artwork-{index}"))
                .spawn(move || loop {
                    let job = { job_rx.lock().recv() };
                    let Ok(job) = job else {
                        return;
                    };
                    let image = decode(&job.path, job.kind);
                    if done_tx
                        .send(Done {
                            key: job.key,
                            image,
                        })
                        .is_err()
                    {
                        return;
                    }
                    ctx.request_repaint();
                });
        }
        Self {
            slots: HashMap::new(),
            jobs,
            done,
            generated: HashMap::new(),
            frame: 0,
        }
    }

    /// Uploads finished decodes and evicts textures not used for a while. Call once per frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        let mut uploaded = 0;
        while uploaded < UPLOADS_PER_FRAME {
            let Ok(done) = self.done.try_recv() else {
                break;
            };
            uploaded += 1;
            let Some(slot) = self.slots.get_mut(&done.key) else {
                continue;
            };
            slot.entry = match done.image {
                Some(image) => Entry::Ready(ctx.load_texture(
                    format!("art:{}", done.key),
                    image,
                    TextureOptions::LINEAR,
                )),
                None => Entry::Failed,
            };
        }
        if self.slots.len() > MAX_TEXTURES {
            let mut by_age: Vec<(String, u64)> = self
                .slots
                .iter()
                .filter(|(_, slot)| matches!(slot.entry, Entry::Ready(_)))
                .map(|(key, slot)| (key.clone(), slot.last_used))
                .collect();
            by_age.sort_by_key(|(_, used)| *used);
            let excess = self.slots.len() - MAX_TEXTURES;
            for (key, used) in by_age.into_iter().take(excess) {
                if used + 2 < self.frame {
                    self.slots.remove(&key);
                }
            }
        }
        if uploaded == UPLOADS_PER_FRAME {
            // There may be more decoded images waiting: keep the frames coming.
            ctx.request_repaint();
        }
    }

    /// Texture for an image file, requesting it on first use.
    pub fn get(&mut self, path: &str, kind: ArtKind) -> Option<TextureHandle> {
        if path.is_empty() {
            return None;
        }
        let key = format!("{kind:?}|{path}");
        let frame = self.frame;
        if let Some(slot) = self.slots.get_mut(&key) {
            slot.last_used = frame;
            return match &slot.entry {
                Entry::Ready(texture) => Some(texture.clone()),
                _ => None,
            };
        }
        self.slots.insert(
            key.clone(),
            Slot {
                entry: Entry::Loading,
                last_used: frame,
            },
        );
        let _ = self.jobs.send(Job {
            key,
            path: PathBuf::from(path),
            kind,
        });
        None
    }

    /// True while the image is still being decoded (callers can show a shimmer).
    pub fn is_loading(&self, path: &str, kind: ArtKind) -> bool {
        let key = format!("{kind:?}|{path}");
        matches!(self.slots.get(&key).map(|s| &s.entry), Some(Entry::Loading))
    }

    pub fn invalidate_all(&mut self) {
        self.slots.clear();
    }

    /// Deterministic gradient art for courses without a cover.
    pub fn fallback(&mut self, ctx: &egui::Context, seed: &str) -> TextureHandle {
        let hash = seed_hash(seed);
        self.generated
            .entry(hash % 24)
            .or_insert_with(|| {
                ctx.load_texture(
                    format!("fallback:{}", hash % 24),
                    generate_fallback(hash % 24),
                    TextureOptions::LINEAR,
                )
            })
            .clone()
    }
}

fn seed_hash(seed: &str) -> u64 {
    // FNV-1a: stable across runs and platforms.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in seed.to_lowercase().bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn decode(path: &PathBuf, kind: ArtKind) -> Option<ColorImage> {
    let image = image::open(path).ok()?;
    let (w, h) = (image.width().max(1), image.height().max(1));
    let max_w = match kind {
        ArtKind::Cover => 640,
        ArtKind::CoverLarge => 1280,
        ArtKind::Backdrop => 72,
        ArtKind::Thumb => 400,
    };
    let image = if w > max_w {
        let new_h = ((h as f64) * (max_w as f64) / (w as f64)).round().max(1.0) as u32;
        let filter = if kind == ArtKind::Backdrop {
            FilterType::Triangle
        } else {
            FilterType::CatmullRom
        };
        image.resize_exact(max_w, new_h, filter)
    } else {
        image
    };
    let mut rgba = image.to_rgba8();
    if kind == ArtKind::Backdrop {
        let (bw, bh) = rgba.dimensions();
        let mut pixels: Vec<[f32; 3]> = rgba
            .pixels()
            .map(|p| [p[0] as f32, p[1] as f32, p[2] as f32])
            .collect();
        for _ in 0..3 {
            box_blur(&mut pixels, bw as usize, bh as usize, 3);
        }
        for (dst, src) in rgba.pixels_mut().zip(pixels) {
            // Slightly richer colors so the blur does not look muddy.
            let luma = 0.299 * src[0] + 0.587 * src[1] + 0.114 * src[2];
            for c in 0..3 {
                let saturated = luma + (src[c] - luma) * 1.25;
                dst[c] = saturated.clamp(0.0, 255.0) as u8;
            }
            dst[3] = 255;
        }
    }
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

fn box_blur(pixels: &mut [[f32; 3]], w: usize, h: usize, radius: usize) {
    if w == 0 || h == 0 {
        return;
    }
    let mut tmp = pixels.to_vec();
    // Horizontal
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f32; 3];
            let mut n = 0.0;
            let lo = x.saturating_sub(radius);
            let hi = (x + radius).min(w - 1);
            for xx in lo..=hi {
                let p = pixels[y * w + xx];
                acc[0] += p[0];
                acc[1] += p[1];
                acc[2] += p[2];
                n += 1.0;
            }
            tmp[y * w + x] = [acc[0] / n, acc[1] / n, acc[2] / n];
        }
    }
    // Vertical
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f32; 3];
            let mut n = 0.0;
            let lo = y.saturating_sub(radius);
            let hi = (y + radius).min(h - 1);
            for yy in lo..=hi {
                let p = tmp[yy * w + x];
                acc[0] += p[0];
                acc[1] += p[1];
                acc[2] += p[2];
                n += 1.0;
            }
            pixels[y * w + x] = [acc[0] / n, acc[1] / n, acc[2] / n];
        }
    }
}

fn hsl(h: f32, s: f32, l: f32) -> [f32; 3] {
    let h = h.rem_euclid(360.0) / 360.0;
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let channel = |t: f32| {
        let t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [channel(h + 1.0 / 3.0), channel(h), channel(h - 1.0 / 3.0)]
}

/// 24 hand-tuned dark duotones: deep, desaturated and calm (never neon).
fn generate_fallback(index: u64) -> ColorImage {
    let (w, h) = (96usize, 54usize);
    let base_hue = (index as f32) * 15.0 + 200.0;
    let a = hsl(base_hue, 0.42, 0.30);
    let b = hsl(base_hue + 48.0, 0.50, 0.14);
    let mut pixels = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let u = x as f32 / (w - 1) as f32;
            let v = y as f32 / (h - 1) as f32;
            let t = (u * 0.65 + v * 0.35).clamp(0.0, 1.0);
            // Soft light bloom near the top-left corner.
            let dx = u - 0.18;
            let dy = v - 0.1;
            let glow = (1.0 - (dx * dx + dy * dy).sqrt() * 1.6).clamp(0.0, 1.0) * 0.18;
            let r = (a[0] + (b[0] - a[0]) * t + glow).clamp(0.0, 1.0);
            let g = (a[1] + (b[1] - a[1]) * t + glow).clamp(0.0, 1.0);
            let bl = (a[2] + (b[2] - a[2]) * t + glow).clamp(0.0, 1.0);
            pixels.push(Color32::from_rgb(
                (r * 255.0) as u8,
                (g * 255.0) as u8,
                (bl * 255.0) as u8,
            ));
        }
    }
    ColorImage {
        size: [w, h],
        pixels,
    }
}

/// Two-letter monogram for generated art ("Curso de Python" → "CP", "Rust" → "RU").
pub fn monogram(title: &str) -> String {
    const SKIP: &[&str] = &[
        "de", "del", "la", "el", "los", "las", "y", "en", "a", "the", "of", "and", "to", "for",
        "con", "para", "un", "una",
    ];
    let words: Vec<&str> = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !SKIP.contains(&w.to_lowercase().as_str()))
        .collect();
    let mut out = String::new();
    match words.as_slice() {
        [] => out.push('•'),
        [single] => {
            out.extend(single.chars().take(2));
        }
        [first, second, ..] => {
            out.extend(first.chars().take(1));
            out.extend(second.chars().take(1));
        }
    }
    out.to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monograms_skip_connectors() {
        assert_eq!(monogram("Curso de Python"), "CP");
        assert_eq!(monogram("Rust"), "RU");
        assert_eq!(monogram("El arte de la fotografía"), "AF");
        assert_eq!(monogram("---"), "•");
    }

    #[test]
    fn fallback_art_is_deterministic() {
        assert_eq!(seed_hash("Python"), seed_hash("python"));
        let image = generate_fallback(3);
        assert_eq!(image.size, [96, 54]);
    }
}
