//! Native video/audio player.
//!
//! * ffmpeg decodes the video into raw RGBA frames (already scaled to the screen size) and the
//!   audio into f32 PCM, through two pipes.
//! * rodio plays the PCM; the number of samples it consumed is the master clock.
//! * The UI thread calls [`PlayerEngine::poll`] every frame and receives the frame that matches
//!   the clock, so presentation is vsync-aligned and audio/video never drift.
//!
//! Robustness rules:
//! * Opening a lesson never blocks the UI (probing and file checks run on a helper thread).
//! * A stream that stops early because the file became unreadable (USB unplugged, network drive
//!   gone) is reported as [`PlayerStatus::MediaLost`] with the last position actually shown —
//!   it is **never** reported as a natural end, so the lesson is not marked as completed.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use egui::Color32;
use parking_lot::Mutex;
use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink, Source};

use crate::config::is_audio_extension;
use crate::media::ffprobe::probe_media;
use crate::media::subtitles::{active_cue_at, load_subtitle_cues, SubtitleCue};
use crate::media::tools::{command_no_window, MediaToolchain};
use crate::models::MediaInfo;

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
const MAX_QUEUED_FRAMES: usize = 6;
const MAX_BUFFERED_SAMPLES: usize = SAMPLE_RATE as usize * CHANNELS as usize * 2;

/// Limits (milliseconds) of the picture/voice correction: negative moves the picture ahead of
/// the sound, positive holds it back.
pub const SYNC_MIN_MS: i32 = -1000;
pub const SYNC_MAX_MS: i32 = 2500;

#[derive(Debug, Clone, PartialEq)]
pub enum PlayerStatus {
    Idle,
    /// Opening a file or seeking: the previous frame stays on screen.
    Loading,
    Playing,
    Paused,
    /// Reached the real end of the media.
    Ended,
    /// The file stopped being readable (drive disconnected). `at` is the last position shown.
    MediaLost { at: f64 },
    /// ffmpeg is not available and the file is not plain audio.
    NoEngine,
    Error(String),
}

pub struct VideoFrame {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Color32>,
    pub pts: f64,
}

impl VideoFrame {
    pub fn into_color_image(self) -> egui::ColorImage {
        egui::ColorImage {
            size: [self.width, self.height],
            pixels: self.pixels,
        }
    }
}

pub struct LoadRequest {
    pub path: PathBuf,
    pub media: Option<MediaInfo>,
    pub subtitle_path: Option<PathBuf>,
    pub start_seconds: f64,
    pub autoplay: bool,
}

#[derive(Default)]
pub struct PollOutput {
    /// A new frame to upload (only when it changed).
    pub frame: Option<VideoFrame>,
    /// When the UI should run again (None = only on input).
    pub repaint_after: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamEnd {
    Running,
    Natural,
    Lost,
    Failed,
}

/// State shared with the decoding threads of ONE pipeline. A new seek creates a new one, so
/// late writes from old threads can never leak into the current playback.
struct PipelineShared {
    stop: AtomicBool,
    frames: Mutex<VecDeque<VideoFrame>>,
    video_end: Mutex<StreamEnd>,
    audio_end: Mutex<StreamEnd>,
    audio: Mutex<VecDeque<f32>>,
    audio_reader_done: AtomicBool,
    audio_frames_played: AtomicU64,
    stderr_tail: Mutex<String>,
}

impl PipelineShared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            stop: AtomicBool::new(false),
            frames: Mutex::new(VecDeque::with_capacity(MAX_QUEUED_FRAMES + 1)),
            video_end: Mutex::new(StreamEnd::Running),
            audio_end: Mutex::new(StreamEnd::Running),
            audio: Mutex::new(VecDeque::with_capacity(MAX_BUFFERED_SAMPLES)),
            audio_reader_done: AtomicBool::new(false),
            audio_frames_played: AtomicU64::new(0),
            stderr_tail: Mutex::new(String::new()),
        })
    }
}

/// rodio source fed from the PCM ring buffer. Underruns play silence without advancing the
/// clock, so video waits for audio instead of drifting.
struct RingSource {
    shared: Arc<PipelineShared>,
    local: Vec<f32>,
    pos: usize,
    odd: bool,
}

impl Iterator for RingSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.pos >= self.local.len() {
            self.local.clear();
            self.pos = 0;
            let mut queue = self.shared.audio.lock();
            let take = queue.len().min(2048);
            self.local.extend(queue.drain(..take));
            drop(queue);
            if self.local.is_empty() {
                if self.shared.stop.load(Ordering::Relaxed)
                    || self.shared.audio_reader_done.load(Ordering::Acquire)
                {
                    return None;
                }
                return Some(0.0); // underrun: silence, clock does not move
            }
        }
        let sample = self.local[self.pos];
        self.pos += 1;
        if self.odd {
            self.shared.audio_frames_played.fetch_add(1, Ordering::Relaxed);
        }
        self.odd = !self.odd;
        Some(sample)
    }
}

impl Source for RingSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        CHANNELS
    }
    fn sample_rate(&self) -> u32 {
        SAMPLE_RATE
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

struct Session {
    shared: Arc<PipelineShared>,
    children: Vec<Child>,
    sink: Option<Sink>,
    /// rodio-only playback (no ffmpeg): position comes from the sink.
    sink_only: bool,
    start: f64,
    speed: f64,
    audio_clock: bool,
    wall_anchor_media: f64,
    wall_anchor: Option<Instant>,
    on_wall_clock: bool,
    paused: bool,
    first_frame_shown: bool,
    last_frame_at: Instant,
    started_at: Instant,
    /// Seconds between handing a sample to the sound card and hearing it (buffers, Bluetooth
    /// codec and radio link). The picture waits that long so lips and voice meet; negative
    /// values move the picture ahead instead.
    latency: f64,
    /// When the end of an audio-only file was first seen: the last sounds are still on their
    /// way to the ears for `latency` seconds.
    drain_seen: Option<Instant>,
}

impl Session {
    /// Media time of what is being *heard* right now, given how much audio was handed over.
    fn heard(&self, handed_over: f64) -> f64 {
        let heard = handed_over - self.latency * self.speed;
        if self.latency > 0.0 {
            // Until the first sound arrives the picture stays on the first frame.
            heard.max(self.start)
        } else {
            heard
        }
    }

    fn clock(&mut self) -> f64 {
        if self.sink_only {
            let pos = self
                .sink
                .as_ref()
                .map(|s| s.get_pos().as_secs_f64())
                .unwrap_or(self.start);
            return self.heard(pos);
        }
        if self.audio_clock && !self.on_wall_clock {
            let frames = self.shared.audio_frames_played.load(Ordering::Relaxed);
            let audio_time = self.start + frames as f64 / f64::from(SAMPLE_RATE) * self.speed;
            let drained = self.shared.audio_reader_done.load(Ordering::Acquire)
                && self.shared.audio.lock().is_empty();
            if !drained {
                return self.heard(audio_time);
            }
            // Audio finished before the video: keep going on the wall clock.
            self.on_wall_clock = true;
            self.wall_anchor_media = self.heard(audio_time);
            self.wall_anchor = (!self.paused).then(Instant::now);
        }
        match self.wall_anchor {
            Some(at) => self.wall_anchor_media + at.elapsed().as_secs_f64() * self.speed,
            None => self.wall_anchor_media,
        }
    }

    fn set_paused(&mut self, paused: bool) {
        if self.paused == paused {
            return;
        }
        if paused {
            let now = self.clock();
            self.wall_anchor_media = now;
            self.wall_anchor = None;
            if let Some(sink) = &self.sink {
                sink.pause();
            }
        } else {
            if self.first_frame_shown || self.audio_clock || self.sink_only {
                self.wall_anchor = Some(Instant::now());
            }
            if let Some(sink) = &self.sink {
                sink.play();
            }
        }
        self.paused = paused;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(sink) = self.sink.take() {
            sink.stop();
        }
        let mut children = std::mem::take(&mut self.children);
        for child in &mut children {
            let _ = child.kill();
        }
        // Reap in the background: never block the UI on a process stuck on a dead drive.
        if !children.is_empty() {
            thread::spawn(move || {
                for mut child in children {
                    let _ = child.wait();
                }
            });
        }
    }
}

struct LoadedMedia {
    path: PathBuf,
    info: MediaInfo,
    duration: f64,
    audio_only: bool,
}

enum Prepared {
    Ready {
        info: MediaInfo,
        cues: Vec<SubtitleCue>,
    },
    Missing,
}

struct PendingLoad {
    token: u64,
    rx: Receiver<Prepared>,
    path: PathBuf,
    start: f64,
}

pub struct PlayerEngine {
    toolchain: MediaToolchain,
    audio_out: Option<(OutputStream, OutputStreamHandle)>,
    audio_out_tried: bool,
    session: Option<Session>,
    pending: Option<PendingLoad>,
    load_token: u64,
    media: Option<LoadedMedia>,
    status: PlayerStatus,
    speed: f64,
    volume: f32,
    muted: bool,
    max_size: (u32, u32),
    low_resource: bool,
    cues: Vec<SubtitleCue>,
    pub subtitles_enabled: bool,
    /// Position of the frame on screen (or the target of a pending seek).
    position: f64,
    want_play: bool,
    repaint: Option<egui::Context>,
    /// Picture/voice correction in milliseconds (see [`Session::latency`]).
    sync_ms: i32,
}

impl PlayerEngine {
    pub fn new(toolchain: MediaToolchain) -> Self {
        Self {
            toolchain,
            audio_out: None,
            audio_out_tried: false,
            session: None,
            pending: None,
            load_token: 0,
            media: None,
            status: PlayerStatus::Idle,
            speed: 1.0,
            volume: 1.0,
            muted: false,
            max_size: (1920, 1080),
            low_resource: false,
            cues: Vec::new(),
            subtitles_enabled: true,
            position: 0.0,
            want_play: false,
            repaint: None,
            sync_ms: 0,
        }
    }

    /// Holds the picture back `ms` milliseconds (negative: moves it ahead) so it meets the sound
    /// that reaches the ears late — Bluetooth headphones, TV soundbars, long audio chains.
    /// Takes effect immediately, also while playing.
    pub fn set_sync_offset_ms(&mut self, ms: i32) {
        self.sync_ms = ms.clamp(SYNC_MIN_MS, SYNC_MAX_MS);
        let latency = f64::from(self.sync_ms) / 1000.0;
        if let Some(session) = self.session.as_mut() {
            session.latency = latency;
        }
    }

    pub fn sync_offset_ms(&self) -> i32 {
        self.sync_ms
    }

    pub fn set_repaint_ctx(&mut self, ctx: egui::Context) {
        self.repaint = Some(ctx);
    }

    pub fn set_low_resource_mode(&mut self, enabled: bool) {
        self.low_resource = enabled;
    }

    /// Largest size frames will ever be shown at (the monitor, in physical pixels).
    pub fn set_max_output_size(&mut self, width: u32, height: u32) {
        let w = width.clamp(640, 3840);
        let h = height.clamp(360, 2160);
        self.max_size = (w, h);
    }

    pub fn toolchain(&self) -> &MediaToolchain {
        &self.toolchain
    }

    fn audio_handle(&mut self) -> Option<OutputStreamHandle> {
        if !self.audio_out_tried {
            self.audio_out_tried = true;
            match OutputStream::try_default() {
                Ok(pair) => self.audio_out = Some(pair),
                Err(err) => tracing::warn!("Sin salida de audio: {err}"),
            }
        }
        self.audio_out.as_ref().map(|(_, handle)| handle.clone())
    }

    /// Starts loading a lesson. Returns immediately; the file is checked and opened on a helper
    /// thread and playback starts in a later [`poll`](Self::poll).
    pub fn load(&mut self, request: LoadRequest) {
        self.session = None;
        self.media = None;
        self.cues.clear();
        self.status = PlayerStatus::Loading;
        self.position = request.start_seconds.max(0.0);
        self.want_play = request.autoplay;
        self.load_token += 1;

        let (tx, rx) = mpsc::channel();
        let token = self.load_token;
        let toolchain = self.toolchain.clone();
        let path = request.path.clone();
        let known = request.media.clone();
        let subtitle_path = request.subtitle_path.clone();
        let repaint = self.repaint.clone();
        thread::spawn(move || {
            let prepared = if !path.is_file() {
                Prepared::Missing
            } else {
                let usable = known
                    .as_ref()
                    .is_some_and(|m| m.duration_seconds.is_some() && (m.video_codec.is_some() || m.audio_codec.is_some()));
                let info = if usable {
                    known.unwrap_or_default()
                } else {
                    probe_media(&toolchain, &path).ok().or(known).unwrap_or_default()
                };
                let cues = subtitle_path
                    .as_deref()
                    .and_then(|p| load_subtitle_cues(p).ok())
                    .unwrap_or_default();
                Prepared::Ready { info, cues }
            };
            let _ = tx.send(prepared);
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        });
        self.pending = Some(PendingLoad {
            token,
            rx,
            path: request.path,
            start: request.start_seconds.max(0.0),
        });
    }

    pub fn stop(&mut self) {
        self.session = None;
        self.pending = None;
        self.media = None;
        self.cues.clear();
        self.status = PlayerStatus::Idle;
        self.position = 0.0;
        self.want_play = false;
    }

    fn finish_pending(&mut self) {
        let Some(pending) = self.pending.as_ref() else {
            return;
        };
        let message = match pending.rx.try_recv() {
            Ok(message) => message,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Prepared::Missing,
        };
        let pending = self.pending.take().expect("pending load");
        if pending.token != self.load_token {
            return;
        }
        match message {
            Prepared::Missing => {
                self.status = PlayerStatus::MediaLost { at: pending.start };
            }
            Prepared::Ready { info, cues } => {
                let ext = pending
                    .path
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                let audio_only = is_audio_extension(&ext)
                    || (info.video_codec.is_none() && info.width.is_none() && info.audio_codec.is_some())
                    || (info.video_stream.is_none() && info.cover_stream.is_some());
                let duration = info.duration_seconds.unwrap_or(0).max(0) as f64;
                self.cues = cues;
                self.media = Some(LoadedMedia {
                    path: pending.path,
                    info,
                    duration,
                    audio_only,
                });
                let start = if duration > 3.0 {
                    pending.start.clamp(0.0, duration - 1.0)
                } else {
                    pending.start
                };
                // `want_play` starts as the request's autoplay and follows play/pause presses
                // made while the file was still opening.
                self.start_pipeline(start, self.want_play);
            }
        }
    }

    fn target_size(&self, info: &MediaInfo) -> (usize, usize) {
        let (mut src_w, mut src_h) = (
            info.width.filter(|v| *v > 0).unwrap_or(1280) as f64,
            info.height.filter(|v| *v > 0).unwrap_or(720) as f64,
        );
        if matches!(info.rotation, Some(90) | Some(270)) {
            std::mem::swap(&mut src_w, &mut src_h);
        }
        let (max_w, max_h) = if self.low_resource {
            (1280.0, 720.0)
        } else {
            (f64::from(self.max_size.0.min(2560)), f64::from(self.max_size.1.min(1440)))
        };
        let scale = (max_w / src_w).min(max_h / src_h).min(1.0);
        let even = |v: f64| ((v.round() as usize).max(2) / 2) * 2;
        (even(src_w * scale).max(64), even(src_h * scale).max(36))
    }

    fn start_pipeline(&mut self, at: f64, play: bool) {
        self.session = None;
        let Some(media) = self.media.as_ref() else {
            return;
        };
        let path = media.path.clone();
        let info = media.info.clone();
        let audio_only = media.audio_only;
        let duration = media.duration;
        self.position = at;
        self.status = PlayerStatus::Loading;

        let Some(ffmpeg) = self.toolchain.ffmpeg.clone() else {
            if audio_only {
                self.start_rodio_only(&path, at, play);
            } else {
                self.status = PlayerStatus::NoEngine;
            }
            return;
        };

        let shared = PipelineShared::new();
        let mut children = Vec::new();
        let mut sink = None;
        let mut audio_clock = false;

        let wants_audio = info.has_audio.unwrap_or(true) || audio_only;
        if wants_audio {
            if let Some(handle) = self.audio_handle() {
                if let Ok(new_sink) = Sink::try_new(&handle) {
                    let mut cmd = command_no_window(&ffmpeg);
                    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-ss", &format!("{at:.3}"), "-i"])
                        .arg(&path)
                        .args([
                            "-map",
                            "0:a:0?",
                            "-vn",
                            "-sn",
                            "-dn",
                            "-af",
                            &atempo_chain(self.speed),
                            "-ar",
                            &SAMPLE_RATE.to_string(),
                            "-ac",
                            &CHANNELS.to_string(),
                            "-f",
                            "f32le",
                            "pipe:1",
                        ])
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped());
                    if let Ok(mut child) = cmd.spawn() {
                        if let (Some(stdout), stderr) = (child.stdout.take(), child.stderr.take()) {
                            spawn_stderr_collector(stderr, shared.clone());
                            spawn_audio_reader(stdout, shared.clone(), path.clone(), at, duration, self.speed, audio_only);
                            new_sink.set_volume(self.effective_volume());
                            if !play {
                                new_sink.pause();
                            }
                            new_sink.append(RingSource {
                                shared: shared.clone(),
                                local: Vec::with_capacity(2048),
                                pos: 0,
                                odd: false,
                            });
                            sink = Some(new_sink);
                            children.push(child);
                            audio_clock = true;
                        } else {
                            let _ = child.kill();
                        }
                    }
                }
            }
        }

        if !audio_only {
            let (w, h) = self.target_size(&info);
            let src_fps = info.fps.unwrap_or(30.0).clamp(10.0, 120.0);
            let max_fps = if self.low_resource || w * h > 2_200_000 { 30.0 } else { 60.0 };
            let fps = src_fps.min(max_fps);
            let filter = format!(
                "yadif=deint=interlaced,fps={fps:.4},scale={w}:{h}:flags=bicubic,format=rgba"
            );
            let mut cmd = command_no_window(&ffmpeg);
            cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-ss", &format!("{at:.3}"), "-i"])
                .arg(&path)
                .args([
                    "-map", "0:V:0?", "-an", "-sn", "-dn", "-vf", &filter, "-pix_fmt", "rgba", "-f", "rawvideo",
                    "pipe:1",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            match cmd.spawn() {
                Ok(mut child) => {
                    if let Some(stdout) = child.stdout.take() {
                        spawn_stderr_collector(child.stderr.take(), shared.clone());
                        spawn_video_reader(
                            stdout,
                            shared.clone(),
                            VideoReaderConfig {
                                width: w,
                                height: h,
                                fps,
                                start: at,
                                duration,
                                path: path.clone(),
                                repaint: self.repaint.clone(),
                            },
                        );
                        children.push(child);
                    }
                }
                Err(err) => {
                    self.status = PlayerStatus::Error(format!("No se pudo iniciar el decodificador: {err}"));
                    return;
                }
            }
        }

        let now = Instant::now();
        self.session = Some(Session {
            shared,
            children,
            sink,
            sink_only: false,
            start: at,
            speed: self.speed,
            audio_clock,
            wall_anchor_media: at,
            wall_anchor: None,
            on_wall_clock: false,
            paused: !play,
            first_frame_shown: false,
            last_frame_at: now,
            started_at: now,
            latency: f64::from(self.sync_ms) / 1000.0,
            drain_seen: None,
        });
        self.want_play = play;
        if audio_only {
            self.status = if play { PlayerStatus::Playing } else { PlayerStatus::Paused };
            if let Some(session) = self.session.as_mut() {
                session.first_frame_shown = true;
                if play && !session.audio_clock {
                    session.wall_anchor = Some(Instant::now());
                }
            }
        }
    }

    /// Plain rodio playback for audio files when ffmpeg is missing.
    fn start_rodio_only(&mut self, path: &Path, at: f64, play: bool) {
        let Some(handle) = self.audio_handle() else {
            self.status = PlayerStatus::Error("No hay salida de audio disponible.".into());
            return;
        };
        let source = File::open(path)
            .ok()
            .and_then(|file| Decoder::new(BufReader::new(file)).ok());
        let (Some(source), Ok(sink)) = (source, Sink::try_new(&handle)) else {
            self.status = PlayerStatus::Error("Este formato de audio necesita el componente de video.".into());
            return;
        };
        sink.set_volume(self.effective_volume());
        sink.set_speed(self.speed as f32);
        sink.append(source);
        if at > 0.5 {
            let _ = sink.try_seek(Duration::from_secs_f64(at));
        }
        if !play {
            sink.pause();
        }
        let now = Instant::now();
        self.session = Some(Session {
            shared: PipelineShared::new(),
            children: Vec::new(),
            sink: Some(sink),
            sink_only: true,
            start: at,
            speed: self.speed,
            audio_clock: false,
            wall_anchor_media: at,
            wall_anchor: None,
            on_wall_clock: false,
            paused: !play,
            first_frame_shown: true,
            last_frame_at: now,
            started_at: now,
            latency: f64::from(self.sync_ms) / 1000.0,
            drain_seen: None,
        });
        self.status = if play { PlayerStatus::Playing } else { PlayerStatus::Paused };
        self.want_play = play;
    }

    fn effective_volume(&self) -> f32 {
        if self.muted {
            0.0
        } else {
            // Perceptual curve: the slider feels linear to the ear.
            self.volume * self.volume
        }
    }

    /// Advances playback. Call once per UI frame.
    pub fn poll(&mut self) -> PollOutput {
        self.finish_pending();
        let mut out = PollOutput::default();
        if self.pending.is_some() {
            out.repaint_after = Some(Duration::from_millis(50));
            return out;
        }
        let duration = self.media.as_ref().map(|m| m.duration).unwrap_or(0.0);
        let audio_only = self.media.as_ref().is_some_and(|m| m.audio_only);
        let Some(session) = self.session.as_mut() else {
            return out;
        };

        if session.sink_only {
            let pos = session.clock();
            self.position = pos;
            if let Some(sink) = &session.sink {
                if sink.empty() && !session.paused {
                    self.position = duration.max(pos);
                    self.status = PlayerStatus::Ended;
                    self.session = None;
                    return out;
                }
            }
            if !session.paused {
                out.repaint_after = Some(Duration::from_millis(250));
            }
            return out;
        }

        if audio_only {
            let now = session.clock();
            if !session.paused {
                self.position = now;
            }
            let ended = *session.shared.audio_end.lock();
            let drained = session.shared.audio.lock().is_empty();
            if ended != StreamEnd::Running && drained {
                // The last sounds are still on their way to the ears (Bluetooth): let them land.
                let seen = *session.drain_seen.get_or_insert_with(Instant::now);
                let travelling = (session.latency - seen.elapsed().as_secs_f64()).max(0.0);
                if ended != StreamEnd::Natural || session.paused || travelling <= 0.0 {
                    self.resolve_end(ended, duration);
                    return out;
                }
                out.repaint_after = Some(Duration::from_secs_f64(travelling.min(0.1)));
                return out;
            }
            if !session.paused {
                out.repaint_after = Some(Duration::from_millis(200));
            }
            return out;
        }

        // Video: show the first decoded frame at once (even paused), then follow the clock.
        let mut presented: Option<VideoFrame> = None;
        let clock_now = (session.first_frame_shown && !session.paused).then(|| session.clock());
        {
            let mut frames = session.shared.frames.lock();
            if !session.first_frame_shown {
                if let Some(frame) = frames.pop_front() {
                    presented = Some(frame);
                }
            } else if let Some(now) = clock_now {
                while frames.front().is_some_and(|f| f.pts <= now + 0.008) {
                    presented = frames.pop_front();
                }
            }
        }
        if let Some(frame) = presented {
            if !session.first_frame_shown {
                session.first_frame_shown = true;
                session.wall_anchor_media = frame.pts;
                if !session.paused {
                    session.wall_anchor = Some(Instant::now());
                }
                self.status = if session.paused { PlayerStatus::Paused } else { PlayerStatus::Playing };
            }
            session.last_frame_at = Instant::now();
            self.position = frame.pts;
            out.frame = Some(frame);
        }

        let video_end = *session.shared.video_end.lock();
        if video_end != StreamEnd::Running && session.shared.frames.lock().is_empty() {
            self.resolve_end(video_end, duration);
            return out;
        }

        if !session.paused || !session.first_frame_shown {
            // Wake up right when the next frame is due.
            let next_pts = session.shared.frames.lock().front().map(|f| f.pts);
            let wait = match next_pts {
                Some(pts) if session.first_frame_shown => {
                    let now = session.clock();
                    ((pts - now) / session.speed.max(0.1)).clamp(0.0, 0.05)
                }
                _ => 0.01,
            };
            out.repaint_after = Some(Duration::from_secs_f64(wait));
        }
        out
    }

    fn resolve_end(&mut self, end: StreamEnd, duration: f64) {
        let at = self.position;
        let stderr = self
            .session
            .as_ref()
            .map(|s| s.shared.stderr_tail.lock().clone())
            .unwrap_or_default();
        self.session = None;
        self.want_play = false;
        self.status = match end {
            StreamEnd::Natural | StreamEnd::Running => {
                if duration > 0.0 {
                    self.position = duration.max(at);
                }
                PlayerStatus::Ended
            }
            StreamEnd::Lost => PlayerStatus::MediaLost { at },
            StreamEnd::Failed => {
                tracing::warn!("ffmpeg no pudo reproducir el archivo: {stderr}");
                PlayerStatus::Error(friendly_decode_error(&stderr))
            }
        };
    }

    pub fn play(&mut self) {
        match self.status {
            PlayerStatus::Ended => {
                self.want_play = true;
                self.start_pipeline(0.0, true);
            }
            PlayerStatus::Paused => {
                self.want_play = true;
                if let Some(session) = self.session.as_mut() {
                    session.set_paused(false);
                }
                self.status = PlayerStatus::Playing;
            }
            PlayerStatus::Loading => {
                self.want_play = true;
                if let Some(session) = self.session.as_mut() {
                    session.set_paused(false);
                }
            }
            _ => {}
        }
    }

    pub fn pause(&mut self) {
        match self.status {
            PlayerStatus::Playing => {
                if let Some(session) = self.session.as_mut() {
                    session.set_paused(true);
                }
                self.status = PlayerStatus::Paused;
                self.want_play = false;
            }
            PlayerStatus::Loading => {
                self.want_play = false;
                if let Some(session) = self.session.as_mut() {
                    session.set_paused(true);
                }
            }
            _ => {}
        }
    }

    pub fn toggle_play_pause(&mut self) {
        if self.is_playing() || (self.status == PlayerStatus::Loading && self.want_play) {
            self.pause();
        } else {
            self.play();
        }
    }

    pub fn seek(&mut self, seconds: f64) {
        if self.media.is_none() {
            return;
        }
        let duration = self.duration_seconds();
        let target = if duration > 1.0 {
            seconds.clamp(0.0, duration - 0.25)
        } else {
            seconds.max(0.0)
        };
        let play = self.want_play || self.is_playing();
        self.start_pipeline(target, play);
    }

    pub fn seek_relative(&mut self, delta: f64) {
        let now = self.position();
        self.seek(now + delta);
    }

    pub fn set_speed(&mut self, speed: f64) {
        let speed = speed.clamp(0.5, 3.0);
        if (speed - self.speed).abs() < 0.01 {
            return;
        }
        self.speed = speed;
        if self.session.is_some() && !matches!(self.status, PlayerStatus::Ended) {
            let at = self.position();
            let play = self.want_play || self.is_playing();
            self.start_pipeline(at, play);
        }
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        if self.volume > 0.0 {
            self.muted = false;
        }
        let effective = self.effective_volume();
        if let Some(sink) = self.session.as_ref().and_then(|s| s.sink.as_ref()) {
            sink.set_volume(effective);
        }
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        let effective = self.effective_volume();
        if let Some(sink) = self.session.as_ref().and_then(|s| s.sink.as_ref()) {
            sink.set_volume(effective);
        }
    }

    pub fn open_in_external_player(&self, path: &Path, at: f64) -> anyhow::Result<()> {
        if let Some(mpv) = self.toolchain.mpv.as_ref() {
            command_no_window(mpv)
                .arg(format!("--start={}", at.floor() as i64))
                .arg(format!("--speed={:.2}", self.speed))
                .arg(path)
                .spawn()?;
            return Ok(());
        }
        open::that(path)?;
        Ok(())
    }

    pub fn status(&self) -> PlayerStatus {
        self.status.clone()
    }

    pub fn is_playing(&self) -> bool {
        self.status == PlayerStatus::Playing
    }

    pub fn wants_to_play(&self) -> bool {
        self.want_play
    }

    pub fn is_loading(&self) -> bool {
        self.status == PlayerStatus::Loading
    }

    /// True when playback is running but no new frame arrived for a while (slow/hung drive).
    pub fn is_stalled(&self) -> bool {
        match (&self.session, &self.status) {
            (Some(session), PlayerStatus::Playing) => {
                !session.sink_only
                    && !self.media.as_ref().is_some_and(|m| m.audio_only)
                    && session.last_frame_at.elapsed() > Duration::from_millis(1500)
            }
            (Some(session), PlayerStatus::Loading) => session.started_at.elapsed() > Duration::from_millis(1500),
            (None, PlayerStatus::Loading) => true,
            _ => false,
        }
    }

    pub fn is_audio_only(&self) -> bool {
        self.media.as_ref().is_some_and(|m| m.audio_only)
    }

    pub fn has_media(&self) -> bool {
        self.media.is_some() || self.pending.is_some()
    }

    /// Current playback position (the frame on screen, or the target of a pending seek).
    pub fn position(&self) -> f64 {
        let duration = self.duration_seconds();
        let pos = self.position;
        if duration > 0.0 {
            pos.clamp(0.0, duration)
        } else {
            pos.max(0.0)
        }
    }

    pub fn duration_seconds(&self) -> f64 {
        self.media.as_ref().map(|m| m.duration).unwrap_or(0.0)
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    pub fn aspect_ratio(&self) -> f32 {
        let Some(media) = &self.media else {
            return 16.0 / 9.0;
        };
        match (media.info.width, media.info.height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => {
                let ratio = if matches!(media.info.rotation, Some(90) | Some(270)) {
                    h as f32 / w as f32
                } else {
                    w as f32 / h as f32
                };
                ratio.clamp(0.3, 3.5)
            }
            _ => 16.0 / 9.0,
        }
    }

    pub fn active_subtitle(&self) -> Option<&str> {
        if !self.subtitles_enabled || self.cues.is_empty() {
            return None;
        }
        active_cue_at(&self.cues, self.position())
    }

    pub fn has_subtitles(&self) -> bool {
        !self.cues.is_empty()
    }

    pub fn media_info(&self) -> Option<&MediaInfo> {
        self.media.as_ref().map(|m| &m.info)
    }
}

impl Drop for PlayerEngine {
    fn drop(&mut self) {
        self.session = None;
    }
}

struct VideoReaderConfig {
    width: usize,
    height: usize,
    fps: f64,
    start: f64,
    duration: f64,
    path: PathBuf,
    repaint: Option<egui::Context>,
}

fn spawn_video_reader(stdout: std::process::ChildStdout, shared: Arc<PipelineShared>, cfg: VideoReaderConfig) {
    thread::Builder::new()
        .name("video-reader".into())
        .spawn(move || {
            let pixels_per_frame = cfg.width * cfg.height;
            let mut reader = BufReader::with_capacity(pixels_per_frame * 4, stdout);
            let mut index: u64 = 0;
            let io_failure = loop {
                if shared.stop.load(Ordering::Acquire) {
                    return;
                }
                let mut pixels = vec![Color32::BLACK; pixels_per_frame];
                if let Err(err) = reader.read_exact(bytemuck::cast_slice_mut(&mut pixels)) {
                    break err.kind() != std::io::ErrorKind::UnexpectedEof;
                }
                let pts = cfg.start + index as f64 / cfg.fps;
                index += 1;
                // Backpressure: wait while the presentation queue is full.
                loop {
                    if shared.stop.load(Ordering::Acquire) {
                        return;
                    }
                    if shared.frames.lock().len() < MAX_QUEUED_FRAMES {
                        break;
                    }
                    thread::sleep(Duration::from_millis(4));
                }
                shared.frames.lock().push_back(VideoFrame {
                    width: cfg.width,
                    height: cfg.height,
                    pixels,
                    pts,
                });
                if index == 1 {
                    if let Some(ctx) = &cfg.repaint {
                        ctx.request_repaint();
                    }
                }
            };
            if shared.stop.load(Ordering::Acquire) {
                return;
            }
            let reached = cfg.start + index as f64 / cfg.fps;
            let end = classify_end(&cfg.path, reached, cfg.duration, index, io_failure);
            *shared.video_end.lock() = end;
            if let Some(ctx) = &cfg.repaint {
                ctx.request_repaint();
            }
        })
        .ok();
}

fn spawn_audio_reader(
    stdout: std::process::ChildStdout,
    shared: Arc<PipelineShared>,
    path: PathBuf,
    start: f64,
    duration: f64,
    speed: f64,
    decides_end: bool,
) {
    thread::Builder::new()
        .name("audio-reader".into())
        .spawn(move || {
            let mut reader = BufReader::with_capacity(64 * 1024, stdout);
            let mut raw = vec![0u8; 16 * 1024];
            let mut carry: Vec<u8> = Vec::with_capacity(4);
            let mut total_samples: u64 = 0;
            let mut io_failure = false;
            loop {
                if shared.stop.load(Ordering::Acquire) {
                    return;
                }
                let n = match reader.read(&mut raw) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        io_failure = true;
                        break;
                    }
                };
                let mut bytes = std::mem::take(&mut carry);
                bytes.extend_from_slice(&raw[..n]);
                let usable = bytes.len() / 4 * 4;
                let samples: Vec<f32> = bytes[..usable]
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect();
                carry.extend_from_slice(&bytes[usable..]);
                total_samples += samples.len() as u64;
                loop {
                    if shared.stop.load(Ordering::Acquire) {
                        return;
                    }
                    let mut queue = shared.audio.lock();
                    if queue.len() + samples.len() <= MAX_BUFFERED_SAMPLES {
                        queue.extend(samples.iter().copied());
                        break;
                    }
                    drop(queue);
                    thread::sleep(Duration::from_millis(8));
                }
            }
            shared.audio_reader_done.store(true, Ordering::Release);
            if shared.stop.load(Ordering::Acquire) || !decides_end {
                *shared.audio_end.lock() = StreamEnd::Natural;
                return;
            }
            let frames = total_samples / u64::from(CHANNELS);
            let reached = start + frames as f64 / f64::from(SAMPLE_RATE) * speed;
            *shared.audio_end.lock() = classify_end(&path, reached, duration, frames, io_failure);
        })
        .ok();
}

fn spawn_stderr_collector(stderr: Option<std::process::ChildStderr>, shared: Arc<PipelineShared>) {
    let Some(mut stderr) = stderr else {
        return;
    };
    thread::spawn(move || {
        let mut buf = [0u8; 1024];
        while let Ok(n) = stderr.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut tail = shared.stderr_tail.lock();
            tail.push_str(&String::from_utf8_lossy(&buf[..n]));
            if tail.len() > 4000 {
                let cut = tail.len() - 3000;
                let cut = (cut..tail.len()).find(|i| tail.is_char_boundary(*i)).unwrap_or(0);
                tail.drain(..cut);
            }
        }
    });
}

/// Why did a stream stop? A stream that stops before the end of a file that can no longer be
/// read is "lost", never "ended".
fn classify_end(path: &Path, reached: f64, duration: f64, units: u64, io_failure: bool) -> StreamEnd {
    let near_end = duration > 0.0 && reached >= duration - 2.5;
    if near_end && !io_failure {
        return StreamEnd::Natural;
    }
    if !file_is_readable(path) {
        return StreamEnd::Lost;
    }
    if units == 0 {
        return StreamEnd::Failed;
    }
    // Readable but stopped early: truncated or partially corrupt file. Nothing more to show.
    StreamEnd::Natural
}

fn file_is_readable(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 4096];
    if file.read(&mut buf).is_err() {
        return false;
    }
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return false;
    };
    if len > 8192 {
        if file.seek(SeekFrom::Start(len / 2)).is_err() || file.read(&mut buf).is_err() {
            return false;
        }
    }
    true
}

/// ffmpeg's atempo accepts 0.5..=2.0 per instance; chain them for faster speeds.
fn atempo_chain(speed: f64) -> String {
    let mut remaining = speed.clamp(0.5, 3.0);
    let mut parts = Vec::new();
    while remaining > 2.0 {
        parts.push("atempo=2.0".to_string());
        remaining /= 2.0;
    }
    parts.push(format!("atempo={remaining:.4}"));
    parts.join(",")
}

fn friendly_decode_error(stderr: &str) -> String {
    let lower = stderr.to_lowercase();
    if lower.contains("invalid data") || lower.contains("moov atom not found") {
        "Este archivo está dañado o incompleto.".to_string()
    } else if lower.contains("permission denied") {
        "No hay permiso para leer este archivo.".to_string()
    } else if lower.contains("decoder") || lower.contains("codec") {
        "Este video usa un formato que no se pudo decodificar.".to_string()
    } else {
        "No se pudo reproducir este archivo.".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atempo_chains_for_high_speeds() {
        assert_eq!(atempo_chain(1.0), "atempo=1.0000");
        assert_eq!(atempo_chain(2.5), "atempo=2.0,atempo=1.2500");
    }

    fn session_at(start: f64, speed: f64, latency: f64) -> Session {
        let now = Instant::now();
        Session {
            shared: PipelineShared::new(),
            children: Vec::new(),
            sink: None,
            sink_only: false,
            start,
            speed,
            audio_clock: true,
            wall_anchor_media: start,
            wall_anchor: None,
            on_wall_clock: false,
            paused: false,
            first_frame_shown: true,
            last_frame_at: now,
            started_at: now,
            latency,
            drain_seen: None,
        }
    }

    fn hand_over(session: &Session, seconds: f64) {
        let frames = (seconds * f64::from(SAMPLE_RATE)) as u64;
        session.shared.audio_frames_played.store(frames, Ordering::Relaxed);
    }

    #[test]
    fn the_picture_waits_for_sound_that_is_still_travelling() {
        let mut s = session_at(10.0, 1.0, 0.2);
        hand_over(&s, 5.0);
        // 5 s of audio were handed over, but the last 200 ms are not audible yet.
        assert!((s.clock() - 14.8).abs() < 1e-6);
    }

    #[test]
    fn the_picture_holds_on_the_first_frame_until_the_first_sound_arrives() {
        let mut s = session_at(10.0, 1.0, 0.25);
        hand_over(&s, 0.1);
        assert_eq!(s.clock(), 10.0);
        hand_over(&s, 0.4);
        assert!((s.clock() - 10.15).abs() < 1e-6);
    }

    #[test]
    fn latency_is_wall_time_so_it_scales_with_the_speed() {
        // At 2× each wall second is two media seconds: 200 ms of latency hide 0.4 s of media.
        let mut s = session_at(0.0, 2.0, 0.2);
        hand_over(&s, 3.0); // 3 s of wall time → 6 s of media handed over
        assert!((s.clock() - 5.6).abs() < 1e-6);
    }

    #[test]
    fn a_negative_correction_moves_the_picture_ahead_of_the_sound() {
        let mut s = session_at(0.0, 1.0, -0.1);
        hand_over(&s, 0.0);
        assert!((s.clock() - 0.1).abs() < 1e-6);
        hand_over(&s, 2.0);
        assert!((s.clock() - 2.1).abs() < 1e-6);
    }

    #[test]
    fn without_correction_the_clock_is_the_plain_sample_count() {
        let mut s = session_at(3.0, 1.0, 0.0);
        hand_over(&s, 1.5);
        assert!((s.clock() - 4.5).abs() < 1e-6);
    }

    #[test]
    fn when_the_audio_ends_the_wall_clock_continues_from_what_is_heard() {
        let mut s = session_at(0.0, 1.0, 0.3);
        hand_over(&s, 10.0);
        s.shared.audio_reader_done.store(true, Ordering::Release);
        let before = s.clock();
        assert!(s.on_wall_clock);
        assert!((before - 9.7).abs() < 0.05, "continues from the heard position, got {before}");
    }

    #[test]
    fn the_engine_clamps_the_correction_and_keeps_it_for_the_next_session() {
        let mut engine = PlayerEngine::new(MediaToolchain { ffmpeg: None, ffprobe: None, mpv: None });
        engine.set_sync_offset_ms(180);
        assert_eq!(engine.sync_offset_ms(), 180);
        engine.set_sync_offset_ms(99_999);
        assert_eq!(engine.sync_offset_ms(), SYNC_MAX_MS);
        engine.set_sync_offset_ms(-99_999);
        assert_eq!(engine.sync_offset_ms(), SYNC_MIN_MS);
    }

    #[test]
    fn missing_file_is_lost_not_ended() {
        let end = classify_end(Path::new("/definitely/not/here.mp4"), 120.0, 600.0, 100, false);
        assert_eq!(end, StreamEnd::Lost);
        let end = classify_end(Path::new("/definitely/not/here.mp4"), 599.0, 600.0, 100, false);
        assert_eq!(end, StreamEnd::Natural);
    }
}
