//! OrganiCursos desktop interface.
//!
//! Three screens and nothing else: the library (home), a course and the player. Settings and
//! search are overlays. Everything slow (indexing, drives, image decoding, saving progress)
//! runs off the UI thread and reports back through channels.

mod artwork;
mod course;
mod home;
mod player;
mod search;
mod settings;
mod sync;
mod theme;
#[cfg(debug_assertions)]
mod tour;
mod vocab;
mod widgets;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use egui::{Color32, Key, TextureHandle, ViewportCommand};
use egui_phosphor::regular as icons;
use uuid::Uuid;

use crate::db::Database;
use crate::indexing::artwork::{clear_user_cover, ensure_lesson_thumbnail, set_cover_from_frame, set_user_cover};
use crate::indexing::service::{index_library, reindex_course as reindex_content, IndexSummary};
use crate::media::wake::{Need, WakeGuard};
use crate::media::player::{LoadRequest, PlayerEngine, PlayerStatus};
use crate::media::tools::MediaToolchain;
use crate::models::{
    AppSettingsPayload, CourseCard, CourseDetail, DetectedVolume, DiscoveredPortableVault,
    LastSessionRecord, LessonPlayerPayload, LibraryRecord, SaveProgressInput,
};
use crate::storage::automount::BlockDevice;
use crate::storage::availability;
use crate::storage::volumes::{self, list_mounted_volumes};
use crate::storage::watcher::{DriveCommand, DriveEvent, DriveWatcher};
use crate::sync::saver::ProgressSaver;

use self::artwork::ArtworkCache;
use self::player::PlayerUi;
use self::search::SearchState;
use self::sync::AudioSync;
use self::vocab::Vocab;

const AUTOSAVE_EVERY: Duration = Duration::from_secs(5);
const RESUME_REWIND_SECONDS: f64 = 3.0;
/// Countdown before the next lesson starts on its own.
pub(crate) const UP_NEXT_SECONDS: u64 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    Home,
    Course(i64),
    Player,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HomeFilter {
    All,
    InProgress,
    NotStarted,
    Finished,
    Favorites,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum StartMode {
    /// Continue where the user left off (with a short rewind), or from the start when finished.
    Resume,
    FromStart,
    At(f64),
}

#[derive(Clone, Debug)]
pub(crate) enum ToastAction {
    RestartLesson,
}

pub(crate) struct Toast {
    pub id: u64,
    pub icon: &'static str,
    pub color: Color32,
    pub text: String,
    pub action: Option<(String, ToastAction)>,
    pub born: Instant,
    pub ttl: Duration,
}

#[derive(Clone, Debug)]
pub(crate) enum Banner {
    NewDrive { name: String, mount_point: String },
    PortableVault(DiscoveredPortableVault),
    Ambiguity {
        library_id: i64,
        library_name: String,
        guessed_collection: bool,
    },
    /// A quiet, occasional invitation to support the project.
    Support,
}

impl Banner {
    pub(crate) fn key(&self) -> String {
        match self {
            Banner::NewDrive { mount_point, .. } => format!("drive:{mount_point}"),
            Banner::PortableVault(vault) => format!("vault:{}", vault.root_path),
            Banner::Ambiguity { library_id, .. } => format!("ambiguity:{library_id}"),
            Banner::Support => "support".to_string(),
        }
    }
}

/// Background results go through here: sending also wakes the UI so they show at once,
/// even when nothing else is animating.
#[derive(Clone)]
struct BgSender {
    tx: Sender<BackgroundEvent>,
    ctx: egui::Context,
}

impl BgSender {
    fn send(&self, event: BackgroundEvent) -> Result<(), mpsc::SendError<BackgroundEvent>> {
        let result = self.tx.send(event);
        self.ctx.request_repaint();
        result
    }
}

pub(crate) struct IndexJob {
    pub job_id: String,
    pub root: String,
    pub name: String,
    pub progress: f64,
    pub message: String,
}

enum BackgroundEvent {
    IndexDone {
        job_id: String,
        root: String,
        /// Title of the one content that was analysed again (`None`: a whole folder).
        course: Option<String>,
        result: Result<IndexSummary, String>,
    },
    ThumbnailReady,
    CoverSet {
        result: Result<(), String>,
        /// What to tell the person when it worked.
        done: &'static str,
    },
    BackupExported {
        result: Result<(String, u64), String>,
    },
    Volumes(Vec<DetectedVolume>),
    BackupImported {
        result: Result<u64, String>,
    },
}

pub(crate) struct UpNext {
    pub lesson_id: i64,
    pub title: String,
    pub thumbnail: Option<String>,
    pub deadline: Instant,
    pub cancelled: bool,
}

/// The lesson currently loaded in the player.
pub(crate) struct Playback {
    pub payload: LessonPlayerPayload,
    pub lesson_id: i64,
    pub course_id: i64,
    pub last_saved_at: Instant,
    pub last_status: PlayerStatus,
    pub lost_at: Option<f64>,
    pub lost_was_playing: bool,
    pub lost_checked_at: Instant,
    /// When the file went missing (to tell a yanked drive from a moved file).
    pub lost_since: Instant,
    pub ended_handled: bool,
    pub up_next: Option<UpNext>,
    pub course_finished: bool,
}

pub(crate) enum Confirm {
    RemoveLibrary { id: i64, name: String },
}

/// The support note appears on every fourth launch unless it was postponed.
fn support_note_due(settings: &AppSettingsPayload, now: i64) -> bool {
    settings.launch_count > 0 && settings.launch_count % 4 == 0 && now >= settings.support_snoozed_until
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub struct OrganiCursosApp {
    db: Arc<Database>,
    toolchain: MediaToolchain,
    settings: AppSettingsPayload,
    settings_dirty_at: Option<Instant>,
    route: Route,

    courses: Vec<CourseCard>,
    libraries: Vec<LibraryRecord>,
    last_session: Option<LastSessionRecord>,
    course: Option<CourseDetail>,
    data_generation: u64,

    saver: ProgressSaver,
    drives: DriveWatcher,
    devices: Vec<BlockDevice>,
    volumes: Vec<DetectedVolume>,
    /// A volume listing is running off the UI thread / another one was asked meanwhile.
    volumes_in_flight: bool,
    volumes_dirty: bool,
    /// The drive watcher restored progress while a library was being analysed.
    restored_during_index: bool,

    bg_tx: BgSender,
    bg_rx: Receiver<BackgroundEvent>,
    jobs: Vec<IndexJob>,
    jobs_polled_at: Instant,

    player: PlayerEngine,
    playback: Option<Playback>,
    video_texture: Option<TextureHandle>,
    player_ui: PlayerUi,

    artwork: ArtworkCache,
    logo: Option<TextureHandle>,
    home_filter: HomeFilter,
    banners: Vec<Banner>,
    dismissed_banners: HashSet<String>,
    toasts: Vec<Toast>,
    next_toast_id: u64,
    search: SearchState,
    settings_open: bool,
    rename: Option<(i64, String)>,
    confirm: Option<Confirm>,
    pending_open: Option<PathBuf>,
    startup_restore_pending: bool,
    output_size_set: bool,
    /// Keeps the computer awake while something plays.
    wake: WakeGuard,
    /// Holds the picture back for sound that reaches the ears late (Bluetooth, soundbars).
    sync: AudioSync,
    #[cfg(debug_assertions)]
    tour: Option<tour::Tour>,
}

impl OrganiCursosApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        db: Arc<Database>,
        initial_open_path: Option<PathBuf>,
    ) -> Self {
        let ctx = cc.egui_ctx.clone();
        let mut settings = db.get_settings().unwrap_or_default();
        settings.launch_count = settings.launch_count.saturating_add(1);
        let show_support = support_note_due(&settings, unix_now());
        let _ = db.save_settings(&settings);
        theme::install_fonts(&ctx);
        theme::apply_style(&ctx, settings.reduced_motion);

        let toolchain = MediaToolchain::discover();
        let mut player = PlayerEngine::new(toolchain.clone());
        player.set_repaint_ctx(ctx.clone());
        player.set_low_resource_mode(settings.low_resource_mode);
        player.set_speed(settings.playback_speed);
        player.set_volume(settings.playback_volume as f32);
        player.subtitles_enabled = settings.subtitles_enabled;

        let wake_ctx = ctx.clone();
        let drives = DriveWatcher::spawn(db.clone(), move || wake_ctx.request_repaint());
        let saver = ProgressSaver::spawn(db.clone());
        let (bg_tx, bg_rx) = mpsc::channel();

        let mut app = Self {
            db,
            toolchain,
            startup_restore_pending: settings.auto_restore_last_lesson,
            settings,
            settings_dirty_at: None,
            route: Route::Home,
            courses: Vec::new(),
            libraries: Vec::new(),
            last_session: None,
            course: None,
            data_generation: u64::MAX,
            saver,
            drives,
            devices: Vec::new(),
            volumes: Vec::new(),
            volumes_in_flight: false,
            volumes_dirty: false,
            restored_during_index: false,
            bg_tx: BgSender {
                tx: bg_tx,
                ctx: ctx.clone(),
            },
            bg_rx,
            jobs: Vec::new(),
            jobs_polled_at: Instant::now(),
            player,
            playback: None,
            video_texture: None,
            player_ui: PlayerUi::default(),
            artwork: ArtworkCache::new(&ctx),
            logo: None,
            home_filter: HomeFilter::All,
            banners: Vec::new(),
            dismissed_banners: HashSet::new(),
            toasts: Vec::new(),
            next_toast_id: 1,
            search: SearchState::default(),
            settings_open: false,
            rename: None,
            confirm: None,
            pending_open: initial_open_path,
            output_size_set: false,
            wake: WakeGuard::new(),
            sync: AudioSync::new(),
            #[cfg(debug_assertions)]
            tour: tour::Tour::from_env(),
        };
        app.refresh_data();
        app.refresh_volumes();
        app.collect_ambiguity_banners();
        if show_support {
            app.banners.push(Banner::Support);
        }
        app
    }

    // ── Data ───────────────────────────────────────────────────────────────────────────────

    fn refresh_data(&mut self) {
        self.data_generation = availability::generation();
        match self.db.list_courses() {
            Ok(courses) => self.courses = courses,
            Err(err) => tracing::warn!("No se pudieron cargar los cursos: {err}"),
        }
        self.libraries = self.db.list_libraries().unwrap_or_default();
        self.last_session = self.db.get_last_session().ok().flatten();
        let course_id = match self.route {
            Route::Course(id) => Some(id),
            Route::Player => self.playback.as_ref().map(|p| p.course_id),
            Route::Home => None,
        };
        if let Some(course_id) = course_id {
            self.load_course(course_id);
        }
    }

    fn load_course(&mut self, course_id: i64) {
        match self.db.get_course_detail(course_id) {
            Ok(detail) => self.course = Some(detail),
            Err(err) => {
                tracing::warn!("No se pudo abrir el curso {course_id}: {err}");
                self.course = None;
            }
        }
    }

    /// Lists mounted drives off the UI thread: a drive yanked mid-read can make the OS take
    /// its time answering, and the window must never freeze while it does.
    fn refresh_volumes(&mut self) {
        if self.volumes_in_flight {
            self.volumes_dirty = true;
            return;
        }
        self.volumes_in_flight = true;
        let tx = self.bg_tx.clone();
        thread::spawn(move || {
            let _ = tx.send(BackgroundEvent::Volumes(list_mounted_volumes()));
        });
    }

    /// Keeps each reachable library's drive label true to the drive it is on right now
    /// (renamed sticks, folders copied to another disk, labels saved by older versions).
    fn sync_library_labels(&mut self) {
        for library in &mut self.libraries {
            if !library.is_available {
                continue;
            }
            let current = volumes::label_in(&self.volumes, &library.root_path);
            if current != library.volume_label
                && self
                    .db
                    .set_library_volume_label(library.id, current.as_deref())
                    .is_ok()
            {
                library.volume_label = current;
            }
        }
    }

    fn collect_ambiguity_banners(&mut self) {
        for library in self.libraries.clone() {
            let Ok(rules) = self.db.get_scan_rules(library.id) else {
                continue;
            };
            if rules.ambiguity_resolved {
                continue;
            }
            if let Some(guess) = rules.ambiguous_root.as_deref() {
                self.push_banner(Banner::Ambiguity {
                    library_id: library.id,
                    library_name: library.name.clone(),
                    guessed_collection: guess == "collection",
                });
            }
        }
    }

    fn push_banner(&mut self, banner: Banner) {
        let key = banner.key();
        if self.dismissed_banners.contains(&key) || self.banners.iter().any(|b| b.key() == key) {
            return;
        }
        // One drive, one suggestion: a portable vault already says everything a generic
        // "new drive with videos" notice would, and says it better.
        match &banner {
            Banner::NewDrive { mount_point, .. } => {
                let covered = self.banners.iter().any(|b| {
                    matches!(b, Banner::PortableVault(vault)
                        if availability::contains(mount_point, &vault.root_path))
                });
                if covered {
                    return;
                }
            }
            Banner::PortableVault(vault) => {
                self.banners.retain(|b| {
                    !matches!(b, Banner::NewDrive { mount_point, .. }
                        if availability::contains(mount_point, &vault.root_path))
                });
            }
            Banner::Ambiguity { .. } | Banner::Support => {}
        }
        self.banners.push(banner);
    }

    /// "Later" (or closing the note): it stays away for two weeks.
    pub(crate) fn snooze_support(&mut self, days: i64) {
        self.settings.support_snoozed_until = unix_now() + days * 86_400;
        self.persist_settings_now();
        self.dismiss_banner("support");
    }

    /// Opens the donation page and leaves the person in peace for a good while.
    pub(crate) fn donate(&mut self) {
        let _ = open::that_detached(crate::config::DONATION_URL);
        self.snooze_support(90);
    }

    pub(crate) fn dismiss_banner(&mut self, key: &str) {
        self.dismissed_banners.insert(key.to_string());
        self.banners.retain(|b| b.key() != key);
    }

    pub(crate) fn toast(&mut self, icon: &'static str, color: Color32, text: impl Into<String>) {
        self.toast_with_action(icon, color, text, None);
    }

    pub(crate) fn toast_with_action(
        &mut self,
        icon: &'static str,
        color: Color32,
        text: impl Into<String>,
        action: Option<(String, ToastAction)>,
    ) {
        let text = text.into();
        self.toasts.retain(|t| t.text != text);
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        let ttl = if action.is_some() {
            Duration::from_secs(7)
        } else {
            Duration::from_millis(4200)
        };
        self.toasts.push(Toast {
            id,
            icon,
            color,
            text,
            action,
            born: Instant::now(),
            ttl,
        });
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
    }

    pub(crate) fn mark_settings_dirty(&mut self) {
        self.settings_dirty_at = Some(Instant::now());
    }

    fn persist_settings_now(&mut self) {
        self.settings_dirty_at = None;
        if let Err(err) = self.db.save_settings(&self.settings) {
            tracing::warn!("No se pudieron guardar los ajustes: {err}");
        }
    }

    /// The app icon as a texture (top bar, onboarding, about).
    pub(crate) fn logo(&mut self, ctx: &egui::Context) -> TextureHandle {
        if let Some(logo) = &self.logo {
            return logo.clone();
        }
        let bytes = include_bytes!("../../assets/icons/mark.png");
        let image = image::load_from_memory(bytes)
            .map(|img| img.to_rgba8())
            .ok()
            .map(|rgba| {
                egui::ColorImage::from_rgba_unmultiplied(
                    [rgba.width() as usize, rgba.height() as usize],
                    rgba.as_raw(),
                )
            })
            .unwrap_or_else(|| egui::ColorImage::new([1, 1], theme::ACCENT));
        let texture = ctx.load_texture("app-logo", image, egui::TextureOptions::LINEAR);
        self.logo = Some(texture.clone());
        texture
    }

    pub(crate) fn course_card(&self, course_id: i64) -> Option<&CourseCard> {
        self.courses.iter().find(|c| c.id == course_id)
    }

    pub(crate) fn library_for_course(&self, course: &CourseCard) -> Option<&LibraryRecord> {
        self.libraries.iter().find(|l| l.id == course.library_id)
    }

    /// Human label of the drive that holds a course ("KINGSTON").
    /// Name of the drive a course lives on, when it has one worth showing ("MEDIA").
    pub(crate) fn drive_name(&self, course: &CourseCard) -> Option<String> {
        self.library_for_course(course)
            .and_then(|l| volumes::display_label(l.volume_label.as_deref()))
    }

    /// "Conecta «MEDIA»" or, for a nameless drive, "Conecta la unidad".
    pub(crate) fn connect_label(&self, course: &CourseCard) -> String {
        match self.drive_name(course) {
            Some(name) => format!("Conecta «{name}»"),
            None => "Conecta la unidad".to_string(),
        }
    }

    // ── Navigation ─────────────────────────────────────────────────────────────────────────

    pub(crate) fn go_home(&mut self) {
        if self.route == Route::Player {
            self.checkpoint_progress();
            self.stop_playback();
        }
        self.route = Route::Home;
        self.course = None;
        self.refresh_data();
    }

    pub(crate) fn open_course(&mut self, course_id: i64) {
        if self.route == Route::Player {
            self.checkpoint_progress();
            self.stop_playback();
        }
        self.route = Route::Course(course_id);
        self.refresh_data();
    }

    /// "Continue" for a course: resumes the right lesson in one click.
    pub(crate) fn continue_course(&mut self, course_id: i64) {
        match self.db.course_resume_target(course_id) {
            Ok(Some((lesson_id, _))) => self.play_lesson(lesson_id, StartMode::Resume),
            Ok(None) => {
                let vocab = self.course_card(course_id).map(Vocab::of).unwrap_or_else(Vocab::course);
                self.toast(icons::WARNING, theme::WARNING, vocab.empty());
            }
            Err(err) => self.toast(
                icons::WARNING,
                theme::DANGER,
                format!("No se pudo abrir: {err}"),
            ),
        }
    }

    pub(crate) fn play_lesson(&mut self, lesson_id: i64, mode: StartMode) {
        if self.playback.as_ref().is_some_and(|p| p.lesson_id != lesson_id) {
            self.checkpoint_progress();
        }
        let payload = match self.db.get_lesson_player_payload(lesson_id) {
            Ok(payload) => payload,
            Err(err) => {
                self.toast(
                    icons::WARNING,
                    theme::DANGER,
                    format!("No se pudo abrir el video: {err}"),
                );
                return;
            }
        };
        let lesson = payload.lesson.clone();
        let duration = lesson.duration_seconds.unwrap_or(0) as f64;
        let threshold = payload.completion_threshold_percent as f64 / 100.0;
        let saved = lesson.progress_seconds as f64;
        let start = match mode {
            StartMode::FromStart => 0.0,
            StartMode::At(at) => at.max(0.0),
            StartMode::Resume => {
                let near_end = duration > 0.0 && saved >= duration * threshold;
                if saved < 5.0 || near_end || (lesson.completed && saved >= duration - 15.0) {
                    0.0
                } else {
                    (saved - RESUME_REWIND_SECONDS).max(0.0)
                }
            }
        };

        self.player.load(LoadRequest {
            path: PathBuf::from(&lesson.absolute_path),
            media: lesson.media_info.clone(),
            subtitle_path: lesson.subtitle_path.as_ref().map(PathBuf::from),
            start_seconds: start,
            autoplay: true,
        });
        let course_id = lesson.course_id;
        if self.course.as_ref().map(|c| c.card.id) != Some(course_id) {
            self.load_course(course_id);
        }
        self.video_texture = None;
        self.playback = Some(Playback {
            payload,
            lesson_id,
            course_id,
            last_saved_at: Instant::now(),
            last_status: PlayerStatus::Loading,
            lost_at: None,
            lost_was_playing: true,
            lost_checked_at: Instant::now(),
            lost_since: Instant::now(),
            ended_handled: false,
            up_next: None,
            course_finished: false,
        });
        self.player_ui.on_new_lesson();
        self.route = Route::Player;
        if mode == StartMode::Resume && start > 0.0 {
            self.toast_with_action(
                icons::CLOCK_COUNTER_CLOCKWISE,
                theme::ACCENT,
                format!("Continuando en {}", widgets::format_clock(start)),
                Some(("Desde el inicio".to_string(), ToastAction::RestartLesson)),
            );
        }
        // Prepare the "up next" picture while this lesson plays.
        if let Some(next_id) = self.playback.as_ref().and_then(|p| p.payload.next_lesson_id) {
            self.request_thumbnail(next_id);
        }
        // Record the session right away so "continue" points here even after a crash.
        if let Some(mut input) = self.progress_input(false) {
            input.current_time_seconds = start.floor() as i64;
            self.saver.save(input, false);
        }
    }

    fn request_thumbnail(&self, lesson_id: i64) {
        let db = self.db.clone();
        let toolchain = self.toolchain.clone();
        let tx = self.bg_tx.clone();
        thread::spawn(move || {
            if ensure_lesson_thumbnail(&db, &toolchain, lesson_id).is_some() {
                let _ = tx.send(BackgroundEvent::ThumbnailReady);
            }
        });
    }

    pub(crate) fn play_next(&mut self) {
        let next = self.playback.as_ref().and_then(|p| p.payload.next_lesson_id);
        if let Some(next) = next {
            self.mark_current_watched_if_near_end();
            self.play_lesson(next, StartMode::Resume);
        }
    }

    pub(crate) fn play_previous(&mut self) {
        let previous = self
            .playback
            .as_ref()
            .and_then(|p| p.payload.previous_lesson_id);
        if let Some(previous) = previous {
            self.play_lesson(previous, StartMode::Resume);
        }
    }

    fn mark_current_watched_if_near_end(&mut self) {
        let Some(playback) = self.playback.as_ref() else {
            return;
        };
        let duration = self.player.duration_seconds();
        let threshold = playback.payload.completion_threshold_percent as f64 / 100.0;
        if duration > 0.0 && self.player.position() >= duration * threshold {
            self.save_progress_with(true, true);
        }
    }

    /// Leaves the player for the course page, saving everything first.
    pub(crate) fn leave_player(&mut self) {
        self.checkpoint_progress();
        let course_id = self.playback.as_ref().map(|p| p.course_id);
        self.stop_playback();
        self.player_ui.fullscreen = false;
        self.route = match course_id {
            Some(id) => Route::Course(id),
            None => Route::Home,
        };
        self.refresh_data();
    }

    fn stop_playback(&mut self) {
        self.player.stop();
        self.playback = None;
        self.video_texture = None;
        self.player_ui.fullscreen = false;
    }

    // ── Progress ───────────────────────────────────────────────────────────────────────────

    fn progress_input(&self, completed: bool) -> Option<SaveProgressInput> {
        let playback = self.playback.as_ref()?;
        let position = match self.player.status() {
            PlayerStatus::MediaLost { at } => at,
            _ => self.player.position(),
        };
        Some(SaveProgressInput {
            lesson_id: playback.lesson_id,
            current_time_seconds: position.floor() as i64,
            speed: self.player.speed(),
            volume: self.player.volume() as f64,
            completed,
            capture_watch_history: false,
        })
    }

    fn save_progress(&mut self, checkpoint: bool) {
        self.save_progress_with(false, checkpoint);
    }

    fn save_progress_with(&mut self, completed: bool, checkpoint: bool) {
        if let Some(input) = self.progress_input(completed) {
            self.saver.save(input, checkpoint);
        }
        if let Some(playback) = self.playback.as_mut() {
            playback.last_saved_at = Instant::now();
        }
    }

    /// Saves the current position and refreshes the portable copy on the drive.
    fn checkpoint_progress(&mut self) {
        if self.playback.is_none() {
            return;
        }
        let lost = matches!(self.player.status(), PlayerStatus::MediaLost { .. });
        if let Some(mut input) = self.progress_input(false) {
            input.capture_watch_history = !lost;
            self.saver.save(input, !lost);
        }
    }

    // ── Player tick ────────────────────────────────────────────────────────────────────────

    fn tick_player(&mut self, ctx: &egui::Context) {
        if !self.output_size_set {
            if let Some(monitor) = ctx.input(|i| i.viewport().monitor_size) {
                let ppp = ctx.pixels_per_point();
                self.player
                    .set_max_output_size((monitor.x * ppp) as u32, (monitor.y * ppp) as u32);
                self.output_size_set = true;
            }
        }
        if self.playback.is_none() {
            self.update_wake(ctx, None);
            self.sync.tick(&self.settings, &mut self.player, false);
            return;
        }
        let output = self.player.poll();
        if let Some(frame) = output.frame {
            let image = frame.into_color_image();
            match self.video_texture.as_mut() {
                Some(texture) if texture.size() == image.size => {
                    texture.set(image, egui::TextureOptions::LINEAR)
                }
                _ => {
                    self.video_texture = Some(ctx.load_texture(
                        "video-frame",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
            }
        }
        if let Some(after) = output.repaint_after {
            ctx.request_repaint_after(after);
        }

        let status = self.player.status();
        let previous = self
            .playback
            .as_ref()
            .map(|p| p.last_status.clone())
            .unwrap_or(PlayerStatus::Idle);
        if status != previous {
            if let Some(playback) = self.playback.as_mut() {
                playback.last_status = status.clone();
            }
            self.on_status_change(&previous, &status);
        }

        let want = self.wake_need(&status);
        self.sync.tick(&self.settings, &mut self.player, want.is_some());
        self.update_wake(ctx, want);

        match status {
            PlayerStatus::Playing => {
                let due = self
                    .playback
                    .as_ref()
                    .is_some_and(|p| p.last_saved_at.elapsed() >= AUTOSAVE_EVERY);
                if due {
                    self.save_progress(false);
                }
            }
            PlayerStatus::MediaLost { .. } => self.try_resume_lost_media(ctx),
            PlayerStatus::Ended => self.tick_up_next(ctx),
            _ => {}
        }
    }

    /// What playback needs the computer to stay awake for right now: the screen for video, only
    /// the system for audio. Pausing, a lost drive or leaving the player give it back.
    fn wake_need(&self, status: &PlayerStatus) -> Option<Need> {
        let playback = self.playback.as_ref()?;
        let active = match status {
            // Opening a file, seeking or waiting on a slow drive still counts as playing.
            PlayerStatus::Playing | PlayerStatus::Loading => true,
            // The next episode is about to start by itself.
            PlayerStatus::Ended => playback.up_next.as_ref().is_some_and(|next| !next.cancelled),
            _ => false,
        };
        active.then(|| {
            if self.player.is_audio_only() {
                Need::System
            } else {
                Need::Screen
            }
        })
    }

    fn update_wake(&mut self, ctx: &egui::Context, want: Option<Need>) {
        if let Some(again_in) = self.wake.update(Instant::now(), want) {
            // Nothing else may repaint while paused, but a pending release needs a visit.
            ctx.request_repaint_after(again_in);
        }
    }

    fn on_status_change(&mut self, previous: &PlayerStatus, status: &PlayerStatus) {
        match status {
            PlayerStatus::Paused if *previous == PlayerStatus::Playing => {
                self.save_progress(true);
            }
            PlayerStatus::MediaLost { at } => {
                let was_playing = matches!(previous, PlayerStatus::Playing | PlayerStatus::Loading);
                if let Some(playback) = self.playback.as_mut() {
                    playback.lost_at = Some(*at);
                    playback.lost_was_playing = was_playing;
                    playback.lost_checked_at = Instant::now();
                    playback.lost_since = Instant::now();
                }
                // Local database only: the drive is gone.
                self.save_progress(false);
            }
            PlayerStatus::Ended => self.on_lesson_ended(),
            PlayerStatus::Playing => {
                if let Some(playback) = self.playback.as_mut() {
                    playback.lost_at = None;
                }
            }
            _ => {}
        }
    }

    fn try_resume_lost_media(&mut self, ctx: &egui::Context) {
        let Some(playback) = self.playback.as_mut() else {
            return;
        };
        ctx.request_repaint_after(Duration::from_millis(500));
        if playback.lost_checked_at.elapsed() < Duration::from_millis(900) {
            return;
        }
        playback.lost_checked_at = Instant::now();
        let lesson_id = playback.lesson_id;
        let at = playback.lost_at.unwrap_or(0.0);
        let play = playback.lost_was_playing;
        // The drive may come back under another path: always re-read the lesson.
        let Ok(lesson) = self.db.get_lesson(lesson_id) else {
            return;
        };
        if !availability::file_available(&lesson.absolute_path) {
            return;
        }
        let resume_at = (at - 2.0).max(0.0);
        self.player.load(LoadRequest {
            path: PathBuf::from(&lesson.absolute_path),
            media: lesson.media_info.clone(),
            subtitle_path: lesson.subtitle_path.as_ref().map(PathBuf::from),
            start_seconds: resume_at,
            autoplay: play,
        });
        if let Some(playback) = self.playback.as_mut() {
            playback.payload.lesson = lesson;
            playback.lost_at = None;
            playback.last_status = PlayerStatus::Loading;
        }
        let text = if resume_at >= 3.0 {
            format!(
                "Unidad reconectada · sigues en {}",
                widgets::format_clock(resume_at)
            )
        } else {
            "Unidad reconectada · empezamos desde el inicio".to_string()
        };
        self.toast(icons::PLUGS_CONNECTED, theme::SUCCESS, text);
    }

    fn on_lesson_ended(&mut self) {
        let Some(playback) = self.playback.as_mut() else {
            return;
        };
        if playback.ended_handled {
            return;
        }
        playback.ended_handled = true;
        let next_id = playback.payload.next_lesson_id;
        let course_id = playback.course_id;
        self.save_progress_with(true, true);
        // Refresh outline marks (this lesson is now finished). The saver is asynchronous, so
        // mark it locally as well.
        self.load_course(course_id);
        if let (Some(course), Some(playback)) = (self.course.as_mut(), self.playback.as_ref()) {
            for lesson in course.sections.iter_mut().flat_map(|s| s.lessons.iter_mut()) {
                if lesson.id == playback.lesson_id {
                    lesson.completed = true;
                    lesson.progress_percent = 100.0;
                }
            }
        }

        match next_id {
            Some(next_id) => {
                let (title, thumbnail) = match self.db.get_lesson(next_id) {
                    Ok(next) => (next.title, next.thumbnail_path),
                    Err(_) => {
                        let vocab = self.course_card(course_id).map(Vocab::of).unwrap_or_else(Vocab::course);
                        (vocab.next().to_string(), None)
                    }
                };
                let autoplay = self.settings.autoplay_next;
                if let Some(playback) = self.playback.as_mut() {
                    playback.up_next = Some(UpNext {
                        lesson_id: next_id,
                        title,
                        thumbnail,
                        deadline: Instant::now() + Duration::from_secs(UP_NEXT_SECONDS),
                        cancelled: !autoplay,
                    });
                }
            }
            None => {
                let finished = self.course.as_ref().is_some_and(|c| {
                    c.sections
                        .iter()
                        .flat_map(|s| &s.lessons)
                        .all(|l| l.completed)
                });
                if let Some(playback) = self.playback.as_mut() {
                    playback.course_finished = finished;
                }
            }
        }
    }

    fn tick_up_next(&mut self, ctx: &egui::Context) {
        let pending = self
            .playback
            .as_ref()
            .and_then(|p| p.up_next.as_ref())
            .filter(|next| !next.cancelled)
            .map(|next| (next.lesson_id, next.deadline));
        if let Some((lesson_id, deadline)) = pending {
            if Instant::now() >= deadline {
                self.play_lesson(lesson_id, StartMode::Resume);
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
    }

    // ── Library management ─────────────────────────────────────────────────────────────────

    pub(crate) fn pick_folder(&mut self) {
        let dialog = rfd::FileDialog::new().set_title("Elige la carpeta de tus cursos");
        if let Some(folder) = dialog.pick_folder() {
            self.add_folder(folder);
        }
    }

    pub(crate) fn pick_folder_in(&mut self, start: &str) {
        let dialog = rfd::FileDialog::new()
            .set_title("Elige la carpeta de cursos en esta unidad")
            .set_directory(start);
        if let Some(folder) = dialog.pick_folder() {
            self.add_folder(folder);
        }
    }

    pub(crate) fn add_folder(&mut self, folder: PathBuf) {
        if !folder.is_dir() {
            self.toast(icons::WARNING, theme::DANGER, "Esa carpeta ya no está disponible.");
            return;
        }
        let root = folder.to_string_lossy().to_string();
        self.start_index(root);
    }

    pub(crate) fn reindex_library(&mut self, library_id: i64) {
        if let Ok(root) = self.db.get_library_root_path(library_id) {
            if !availability::dir_available(&root) {
                self.toast(
                    icons::PLUG,
                    theme::WARNING,
                    "Conecta la unidad para volver a analizarla.",
                );
                return;
            }
            self.start_index(root);
        }
    }

    fn start_index(&mut self, root: String) {
        if self.jobs.iter().any(|job| job.root == root) {
            return;
        }
        let job_id = Uuid::new_v4().to_string();
        let _ = self.db.queue_job(&job_id, "index_library", Some(&root), None);
        let name = Path::new(&root)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| root.clone());
        self.jobs.push(IndexJob {
            job_id: job_id.clone(),
            root: root.clone(),
            name,
            progress: 0.0,
            message: "Preparando…".to_string(),
        });
        let db = self.db.clone();
        let toolchain = self.toolchain.clone();
        let tx = self.bg_tx.clone();
        thread::spawn(move || {
            let result = index_library(&db, &toolchain, &root, &job_id).map_err(|err| {
                let _ = db.set_job_finished(
                    &job_id,
                    "failed",
                    Some("No se pudo analizar"),
                    Some(&err.to_string()),
                );
                err.to_string()
            });
            let _ = tx.send(BackgroundEvent::IndexDone {
                job_id,
                root,
                course: None,
                result,
            });
        });
    }

    /// Analyses ONE content (a course or a series) again: sections, order, titles, descriptions and
    /// cover are recomputed from its files. Progress, notes and favourites stay as they were.
    pub(crate) fn reindex_course(&mut self, course_id: i64) {
        let Some(card) = self.course_card(course_id).cloned() else {
            return;
        };
        let Ok(library_root) = self.db.get_library_root_path(card.library_id) else {
            return;
        };
        if !card.is_available || !availability::dir_available(&library_root) {
            self.toast(
                icons::PLUG,
                theme::WARNING,
                "Conecta la unidad para volver a analizar este contenido.",
            );
            return;
        }
        if self.jobs.iter().any(|job| job.root == library_root) {
            self.toast(
                icons::INFO,
                theme::WARNING,
                "Ya se está analizando esa carpeta. Espera a que termine.",
            );
            return;
        }
        let job_id = Uuid::new_v4().to_string();
        let _ = self.db.queue_job(&job_id, "index_course", Some(&card.root_path), None);
        self.jobs.push(IndexJob {
            job_id: job_id.clone(),
            root: library_root.clone(),
            name: card.title.clone(),
            progress: 0.0,
            message: "Preparando…".to_string(),
        });
        let db = self.db.clone();
        let toolchain = self.toolchain.clone();
        let tx = self.bg_tx.clone();
        let title = card.title;
        thread::spawn(move || {
            let result = reindex_content(&db, &toolchain, course_id, &job_id).map_err(|err| {
                let _ = db.set_job_finished(
                    &job_id,
                    "failed",
                    Some("No se pudo analizar"),
                    Some(&err.to_string()),
                );
                err.to_string()
            });
            let _ = tx.send(BackgroundEvent::IndexDone {
                job_id,
                root: library_root,
                course: Some(title),
                result,
            });
        });
    }

    pub(crate) fn remove_library(&mut self, library_id: i64) {
        let playing_library = self
            .playback
            .as_ref()
            .and_then(|p| self.course_card(p.course_id))
            .map(|c| c.library_id);
        if playing_library == Some(library_id) {
            self.checkpoint_progress();
            self.stop_playback();
            self.route = Route::Home;
        }
        match self.db.remove_library(library_id) {
            Ok(()) => {
                if let Route::Course(id) = self.route {
                    if self.course_card(id).map(|c| c.library_id) == Some(library_id) {
                        self.route = Route::Home;
                    }
                }
                self.refresh_data();
                self.artwork.invalidate_all();
                self.toast(
                    icons::CHECK,
                    theme::SUCCESS,
                    "Carpeta quitada. Tus archivos siguen intactos.",
                );
            }
            Err(err) => self.toast(
                icons::WARNING,
                theme::DANGER,
                format!("No se pudo quitar: {err}"),
            ),
        }
    }

    pub(crate) fn resolve_ambiguity(&mut self, library_id: i64, is_single_course: bool) {
        let mut rules = self.db.get_scan_rules(library_id).unwrap_or_default();
        rules.course_folders.retain(|f| !f.is_empty());
        rules.collection_folders.retain(|f| !f.is_empty());
        if is_single_course {
            rules.course_folders.push(String::new());
        } else {
            rules.collection_folders.push(String::new());
        }
        rules.ambiguity_resolved = true;
        rules.ambiguous_root = None;
        self.dismiss_banner(&format!("ambiguity:{library_id}"));
        if self.db.save_scan_rules(library_id, &rules).is_ok() {
            self.reindex_library(library_id);
        }
    }

    pub(crate) fn keep_ambiguity_guess(&mut self, library_id: i64) {
        let mut rules = self.db.get_scan_rules(library_id).unwrap_or_default();
        rules.ambiguity_resolved = true;
        self.dismiss_banner(&format!("ambiguity:{library_id}"));
        let _ = self.db.save_scan_rules(library_id, &rules);
    }

    // ── Course actions ─────────────────────────────────────────────────────────────────────

    pub(crate) fn toggle_favorite(&mut self, course_id: i64) {
        let favorite = self
            .course_card(course_id)
            .map(|c| !c.is_favorite)
            .unwrap_or(true);
        if self.db.toggle_course_favorite(course_id, favorite).is_ok() {
            self.saver.touch_course(course_id, false);
            self.refresh_data();
        }
    }

    pub(crate) fn set_course_completed(&mut self, course_id: i64, completed: bool) {
        let vocab = self.course_card(course_id).map_or_else(Vocab::course, Vocab::of);
        if self.db.set_course_completed(course_id, completed).is_ok() {
            self.saver.touch_course(course_id, true);
            self.refresh_data();
            self.toast(
                icons::CHECK_CIRCLE,
                theme::SUCCESS,
                if completed { vocab.marked_seen() } else { vocab.progress_reset() },
            );
        }
    }

    pub(crate) fn set_lesson_completed(&mut self, lesson_id: i64, course_id: i64, completed: bool) {
        if self.db.set_lesson_completed(lesson_id, completed).is_ok() {
            self.saver.touch_course(course_id, true);
            self.refresh_data();
        }
    }

    pub(crate) fn pick_cover(&mut self, course_id: i64) {
        let dialog = rfd::FileDialog::new()
            .set_title("Elige una imagen de portada")
            .add_filter("Imágenes", &["jpg", "jpeg", "png", "webp", "bmp", "gif"]);
        let Some(path) = dialog.pick_file() else {
            return;
        };
        let db = self.db.clone();
        let tx = self.bg_tx.clone();
        thread::spawn(move || {
            let result = set_user_cover(&db, course_id, &path)
                .map(|_| ())
                .map_err(|err| err.to_string());
            let _ = tx.send(BackgroundEvent::CoverSet { result, done: "Portada actualizada." });
        });
    }

    /// Back to the cover the app chooses by itself (the one picked before is forgotten).
    pub(crate) fn restore_automatic_cover(&mut self, course_id: i64) {
        let db = self.db.clone();
        let toolchain = self.toolchain.clone();
        let tx = self.bg_tx.clone();
        thread::spawn(move || {
            let result = clear_user_cover(&db, &toolchain, course_id).map_err(|err| err.to_string());
            let _ = tx.send(BackgroundEvent::CoverSet { result, done: "Portada automática restaurada." });
        });
    }

    /// The frame on screen becomes the cover of the content being watched.
    pub(crate) fn use_frame_as_cover(&mut self) {
        let Some(playback) = self.playback.as_ref() else {
            return;
        };
        let course_id = playback.course_id;
        let path = PathBuf::from(&playback.payload.lesson.absolute_path);
        let at = self.player.position();
        let db = self.db.clone();
        let toolchain = self.toolchain.clone();
        let tx = self.bg_tx.clone();
        thread::spawn(move || {
            let result = set_cover_from_frame(&db, &toolchain, course_id, &path, at)
                .map(|_| ())
                .map_err(|err| err.to_string());
            let _ = tx.send(BackgroundEvent::CoverSet { result, done: "Este fotograma es ahora la portada." });
        });
    }

    pub(crate) fn rename_course(&mut self, course_id: i64, title: &str) {
        match self.db.rename_course(course_id, title) {
            Ok(_) => {
                self.saver.touch_course(course_id, false);
                self.refresh_data();
            }
            Err(err) => self.toast(
                icons::WARNING,
                theme::DANGER,
                format!("No se pudo renombrar: {err}"),
            ),
        }
    }

    pub(crate) fn open_in_file_manager(&mut self, path: &str) {
        if !availability::dir_available(path) && !availability::file_available(path) {
            self.toast(
                icons::PLUG,
                theme::WARNING,
                "Conecta la unidad para abrir esta carpeta.",
            );
            return;
        }
        let target = Path::new(path);
        let folder = if target.is_file() {
            target.parent().unwrap_or(target)
        } else {
            target
        };
        if let Err(err) = open::that_detached(folder) {
            self.toast(icons::WARNING, theme::DANGER, format!("No se pudo abrir: {err}"));
        }
    }

    pub(crate) fn open_file(&mut self, path: &str) {
        if !availability::file_available(path) {
            self.toast(
                icons::PLUG,
                theme::WARNING,
                "Conecta la unidad para abrir este archivo.",
            );
            return;
        }
        if let Err(err) = open::that_detached(path) {
            self.toast(icons::WARNING, theme::DANGER, format!("No se pudo abrir: {err}"));
        }
    }

    pub(crate) fn eject_drive(&mut self, mount_point: String, name: String) {
        // Release the file before asking the system to eject.
        let mount = availability::normalize(&mount_point);
        let playing_there = self.playback.as_ref().is_some_and(|p| {
            let path = availability::normalize(&p.payload.lesson.absolute_path);
            path == mount || path.starts_with(&format!("{mount}/"))
        });
        if playing_there {
            self.checkpoint_progress();
            self.stop_playback();
            if self.route == Route::Player {
                self.route = Route::Home;
            }
        }
        let _ = self.saver.flush(Duration::from_secs(3));
        self.drives.send(DriveCommand::Eject { mount_point, name });
    }

    pub(crate) fn mount_device(&mut self, device: String) {
        self.drives.send(DriveCommand::Mount { device });
    }

    pub(crate) fn rescan_drives(&mut self) {
        self.drives.send(DriveCommand::Rescan);
        self.refresh_volumes();
    }

    /// A library whose folder moved (renamed, other drive letter…): let the user point at it.
    pub(crate) fn relink_library(&mut self, library_id: i64) {
        let name = self
            .libraries
            .iter()
            .find(|l| l.id == library_id)
            .map(|l| l.name.clone())
            .unwrap_or_default();
        let dialog = rfd::FileDialog::new().set_title(format!("¿Dónde está ahora «{name}»?"));
        let Some(folder) = dialog.pick_folder() else {
            return;
        };
        let root = folder.to_string_lossy().to_string();
        let label = crate::storage::volumes::volume_label_for_path(&folder);
        match self.db.relink_library_root(library_id, &root, label.as_deref()) {
            Ok(()) => {
                availability::set_root(&root, true);
                self.refresh_data();
                self.reindex_library(library_id);
                self.drives.send(DriveCommand::Rescan);
            }
            Err(err) => self.toast(icons::WARNING, theme::DANGER, format!("No se pudo usar esa carpeta: {err}")),
        }
    }

    pub(crate) fn export_backup(&mut self) {
        let name = format!("OrganiCursos {}.organi", chrono::Local::now().format("%Y-%m-%d"));
        let dialog = rfd::FileDialog::new()
            .set_title("Guardar copia de seguridad")
            .set_file_name(name)
            .add_filter("Copia de OrganiCursos", &["organi"]);
        let Some(mut path) = dialog.save_file() else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("organi");
        }
        self.checkpoint_progress();
        let _ = self.saver.flush(Duration::from_secs(3));
        self.toast(icons::ARCHIVE, theme::ACCENT, "Creando la copia de seguridad…");
        let db = self.db.clone();
        let tx = self.bg_tx.clone();
        thread::spawn(move || {
            let result = crate::export::export_backup_package(&db, &path)
                .map(|bytes| (path.to_string_lossy().to_string(), bytes))
                .map_err(|err| err.to_string());
            let _ = tx.send(BackgroundEvent::BackupExported { result });
        });
    }

    pub(crate) fn import_backup(&mut self) {
        let dialog = rfd::FileDialog::new()
            .set_title("Restaurar una copia de seguridad")
            .add_filter("Copia de OrganiCursos", &["organi", "zip"]);
        let Some(path) = dialog.pick_file() else {
            return;
        };
        // The database is about to be replaced: release everything that points into it.
        if self.playback.is_some() {
            self.checkpoint_progress();
            self.stop_playback();
        }
        let _ = self.saver.flush(Duration::from_secs(3));
        self.route = Route::Home;
        self.course = None;
        self.toast(icons::ARCHIVE, theme::ACCENT, "Restaurando la copia…");
        let db = self.db.clone();
        let tx = self.bg_tx.clone();
        thread::spawn(move || {
            let result = crate::export::import_backup_package(&db, &path).map_err(|err| err.to_string());
            let _ = tx.send(BackgroundEvent::BackupImported { result });
        });
    }

    // ── Event pumps ────────────────────────────────────────────────────────────────────────

    fn poll_background(&mut self) {
        while let Ok(event) = self.bg_rx.try_recv() {
            match event {
                BackgroundEvent::IndexDone {
                    job_id,
                    root,
                    course,
                    result,
                } => {
                    self.jobs.retain(|job| job.job_id != job_id);
                    self.artwork.invalidate_all();
                    self.refresh_data();
                    self.collect_ambiguity_banners();
                    let drive_keys: Vec<String> = self
                        .banners
                        .iter()
                        .filter_map(|b| match b {
                            Banner::NewDrive { mount_point, .. }
                                if availability::contains(mount_point, &root) =>
                            {
                                Some(b.key())
                            }
                            Banner::PortableVault(vault)
                                if availability::normalize(&vault.root_path)
                                    == availability::normalize(&root) =>
                            {
                                Some(b.key())
                            }
                            _ => None,
                        })
                        .collect();
                    for key in drive_keys {
                        self.dismiss_banner(&key);
                    }
                    let name = course.clone().unwrap_or_else(|| {
                        Path::new(&root)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or(root)
                    });
                    match result {
                        Ok(summary) => {
                            let mut text = if course.is_some() {
                                let vocab = if summary.series_indexed > 0 { Vocab::series() } else { Vocab::course() };
                                let mut text = format!("«{name}» al día · {}", vocab.count(summary.lessons_indexed as i64));
                                if summary.pruned_lessons > 0 {
                                    text.push_str(&format!(" · se quitó lo que ya no estaba ({})", summary.pruned_lessons));
                                }
                                text
                            } else {
                                format!(
                                    "«{name}» lista: {}",
                                    Vocab::library_summary(summary.courses_indexed, summary.series_indexed, summary.lessons_indexed),
                                )
                            };
                            let restored_meanwhile =
                                self.jobs.is_empty() && std::mem::take(&mut self.restored_during_index);
                            if summary.restored_progress_lessons > 0 || restored_meanwhile {
                                text.push_str(" · progreso recuperado");
                            }
                            self.toast(icons::CHECK_CIRCLE, theme::SUCCESS, text);
                        }
                        Err(err) => self.toast(
                            icons::WARNING,
                            theme::DANGER,
                            format!("No se pudo analizar «{name}»: {err}"),
                        ),
                    }
                    self.drives.send(DriveCommand::Rescan);
                }
                BackgroundEvent::Volumes(volumes) => {
                    self.volumes = volumes;
                    self.volumes_in_flight = false;
                    self.sync_library_labels();
                    if std::mem::take(&mut self.volumes_dirty) {
                        self.refresh_volumes();
                    }
                }
                BackgroundEvent::ThumbnailReady => {
                    if let Some(next) = self
                        .playback
                        .as_mut()
                        .and_then(|playback| playback.up_next.as_mut())
                    {
                        if next.thumbnail.is_none() {
                            next.thumbnail = self
                                .db
                                .get_lesson(next.lesson_id)
                                .ok()
                                .and_then(|l| l.thumbnail_path);
                        }
                    }
                }
                BackgroundEvent::BackupExported { result } => match result {
                    Ok((path, bytes)) => {
                        let name = Path::new(&path)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or(path);
                        self.toast(
                            icons::CHECK_CIRCLE,
                            theme::SUCCESS,
                            format!(
                                "Copia guardada: {name} ({})",
                                crate::storage::automount::human_size(bytes)
                            ),
                        );
                    }
                    Err(err) => self.toast(
                        icons::WARNING,
                        theme::DANGER,
                        format!("No se pudo crear la copia: {err}"),
                    ),
                },
                BackgroundEvent::BackupImported { result } => match result {
                    Ok(_) => {
                        self.settings = self.db.get_settings().unwrap_or_default();
                        self.player.set_speed(self.settings.playback_speed);
                        self.player.set_volume(self.settings.playback_volume as f32);
                        self.player.subtitles_enabled = self.settings.subtitles_enabled;
                        self.artwork.invalidate_all();
                        self.banners.clear();
                        self.refresh_data();
                        self.collect_ambiguity_banners();
                        self.drives.send(DriveCommand::Rescan);
                        self.toast(icons::CHECK_CIRCLE, theme::SUCCESS, "Copia restaurada. Tu biblioteca está como la guardaste.");
                    }
                    Err(err) => self.toast(
                        icons::WARNING,
                        theme::DANGER,
                        format!("No se pudo restaurar: {err}"),
                    ),
                },
                BackgroundEvent::CoverSet { result, done } => match result {
                    Ok(()) => {
                        self.artwork.invalidate_all();
                        self.refresh_data();
                        self.toast(icons::IMAGE, theme::SUCCESS, done);
                    }
                    Err(err) => self.toast(
                        icons::WARNING,
                        theme::DANGER,
                        format!("No se pudo cambiar la portada: {err}"),
                    ),
                },
            }
        }

        if !self.jobs.is_empty() && self.jobs_polled_at.elapsed() >= Duration::from_millis(350) {
            self.jobs_polled_at = Instant::now();
            if let Ok(records) = self.db.list_jobs() {
                for job in &mut self.jobs {
                    if let Some(record) = records.iter().find(|r| r.id == job.job_id) {
                        job.progress = record.progress;
                        if let Some(message) = &record.message {
                            job.message = message.clone();
                        }
                    }
                }
            }
        }
    }

    fn poll_drives(&mut self) {
        while let Some(event) = self.drives.try_recv() {
            match event {
                DriveEvent::Availability { online, offline } => {
                    self.refresh_data();
                    self.refresh_volumes();
                    let label = |library: &LibraryRecord| {
                        volumes::display_label(library.volume_label.as_deref())
                            .unwrap_or_else(|| library.name.clone())
                    };
                    let online_name = self
                        .libraries
                        .iter()
                        .find(|l| online.contains(&l.id))
                        .map(label);
                    let offline_name = self
                        .libraries
                        .iter()
                        .find(|l| offline.contains(&l.id))
                        .map(label);
                    if let Some(name) = online_name {
                        self.toast(
                            icons::PLUGS_CONNECTED,
                            theme::SUCCESS,
                            format!("«{name}» conectada · tus cursos están disponibles"),
                        );
                    }
                    let player_waiting =
                        matches!(self.player.status(), PlayerStatus::MediaLost { .. });
                    if let (Some(name), false) = (offline_name, player_waiting) {
                        self.toast(
                            icons::PLUG,
                            theme::WARNING,
                            format!("«{name}» se desconectó · tu progreso está guardado"),
                        );
                    }
                }
                DriveEvent::Reconciled(report) => {
                    self.refresh_data();
                    for (name, _, _) in &report.relinked_libraries {
                        self.toast(
                            icons::PLUGS_CONNECTED,
                            theme::SUCCESS,
                            format!("Encontramos «{name}» en su nueva ubicación"),
                        );
                    }
                    if report.restored_lessons > 0 {
                        if self.jobs.is_empty() {
                            self.toast(
                                icons::ARROWS_CLOCKWISE,
                                theme::ACCENT,
                                format!(
                                    "Progreso sincronizado desde la unidad ({})",
                                    widgets::plural(report.restored_lessons as i64, "clase", "clases")
                                ),
                            );
                        } else {
                            // An analysis is running: its "ready" notice will say it once.
                            self.restored_during_index = true;
                        }
                    }
                    for vault in report.discovered_new_vaults {
                        self.push_banner(Banner::PortableVault(vault));
                    }
                }
                DriveEvent::Mounted {
                    name, read_only, ..
                } => {
                    self.refresh_volumes();
                    let text = if read_only {
                        format!("«{name}» conectada en modo solo lectura")
                    } else {
                        format!("«{name}» conectada")
                    };
                    self.toast(icons::USB, theme::SUCCESS, text);
                }
                DriveEvent::MountFailed { name, reason } => {
                    self.toast(
                        icons::WARNING,
                        theme::DANGER,
                        format!("No se pudo abrir «{name}»: {reason}"),
                    );
                }
                DriveEvent::Devices(devices) => {
                    self.devices = devices;
                    self.refresh_volumes();
                }
                DriveEvent::NewDriveWithVideos { name, mount_point } => {
                    self.refresh_volumes();
                    self.push_banner(Banner::NewDrive { name, mount_point });
                }
                DriveEvent::Ejected { name, error } => {
                    self.refresh_volumes();
                    match error {
                        None => self.toast(
                            icons::EJECT,
                            theme::SUCCESS,
                            format!("Ya puedes retirar «{name}» con seguridad"),
                        ),
                        Some(err) => self.toast(icons::WARNING, theme::DANGER, err),
                    }
                }
            }
        }
        if availability::generation() != self.data_generation {
            self.refresh_data();
        }
    }

    fn handle_global_input(&mut self, ctx: &egui::Context) {
        // Folders dropped on the window become libraries.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect()
        });
        for path in dropped {
            let folder = if path.is_dir() {
                Some(path)
            } else {
                path.parent().map(Path::to_path_buf)
            };
            if let Some(folder) = folder {
                self.add_folder(folder);
            }
        }

        let (search, add, settings_key, fullscreen) = ctx.input_mut(|i| {
            let cmd = egui::Modifiers::COMMAND;
            (
                i.consume_key(cmd, Key::K) || i.consume_key(cmd, Key::F),
                i.consume_key(cmd, Key::O),
                i.consume_key(cmd, Key::Comma),
                i.consume_key(egui::Modifiers::NONE, Key::F11),
            )
        });
        if search {
            self.search.toggle();
        }
        if add {
            self.pick_folder();
        }
        if settings_key {
            self.settings_open = !self.settings_open;
        }
        if fullscreen && self.route == Route::Player {
            self.player_ui.fullscreen = !self.player_ui.fullscreen;
        }

        let overlay_open = self.search.is_open()
            || self.settings_open
            || self.rename.is_some()
            || self.confirm.is_some();
        if !ctx.wants_keyboard_input() && !overlay_open {
            if let Route::Course(_) = self.route {
                let back = ctx.input(|i| {
                    i.key_pressed(Key::Escape)
                        || i.key_pressed(Key::Backspace)
                        || (i.modifiers.alt && i.key_pressed(Key::ArrowLeft))
                        || i.pointer.button_pressed(egui::PointerButton::Extra1)
                });
                if back {
                    self.go_home();
                }
            }
        }

        if let Some(path) = self.pending_open.take() {
            if path.is_dir() {
                self.add_folder(path);
            }
        }

        if let Some(since) = self.settings_dirty_at {
            if since.elapsed() > Duration::from_millis(1200) {
                self.persist_settings_now();
            } else {
                ctx.request_repaint_after(Duration::from_millis(1300));
            }
        }
    }

    /// Applies the player's fullscreen wish to the real window. Edge-triggered: a command is
    /// sent only when the wish changes, and when the system changes fullscreen on its own
    /// (window-manager shortcut, refusal) the player follows the real state instead of
    /// fighting it.
    fn sync_fullscreen(&mut self, ctx: &egui::Context) {
        let want = self.route == Route::Player && self.player_ui.fullscreen;
        let is = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        let state = &mut self.player_ui;
        if want != state.fullscreen_applied {
            state.fullscreen_applied = want;
            if want != is {
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(want));
                state.fullscreen_requested = Some((want, Instant::now()));
            }
            return;
        }
        if let Some((requested, at)) = state.fullscreen_requested {
            if is == requested || at.elapsed() >= Duration::from_secs(2) {
                state.fullscreen_requested = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(120));
                return;
            }
        }
        if self.route == Route::Player && is != state.fullscreen {
            state.fullscreen = is;
            state.fullscreen_applied = is;
        }
    }

    fn startup_restore(&mut self) {
        if !self.startup_restore_pending {
            return;
        }
        self.startup_restore_pending = false;
        let lesson = self
            .last_session
            .as_ref()
            .filter(|s| s.is_available)
            .and_then(|s| s.lesson_id);
        if let Some(lesson_id) = lesson {
            self.play_lesson(lesson_id, StartMode::Resume);
        }
    }
}

impl eframe::App for OrganiCursosApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_background();
        self.poll_drives();
        self.artwork.poll(ctx);
        self.tick_player(ctx);
        self.handle_global_input(ctx);
        self.startup_restore();

        match self.route {
            Route::Home => home::show(self, ctx),
            Route::Course(course_id) => course::show(self, ctx, course_id),
            Route::Player => player::show(self, ctx),
        }
        if self.route != Route::Player {
            player::reset_window_title(self, ctx);
        }

        settings::show(self, ctx);
        search::show(self, ctx);
        course::show_dialogs(self, ctx);
        home::show_toasts(self, ctx);
        self.sync_fullscreen(ctx);
        #[cfg(debug_assertions)]
        tour::tick(self, ctx);

        if !self.jobs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(300));
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG.to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.wake.release();
        self.checkpoint_progress();
        self.settings.playback_speed = self.player.speed();
        self.settings.playback_volume = self.player.volume() as f64;
        self.persist_settings_now();
        if !self.saver.flush(Duration::from_secs(4)) {
            tracing::warn!("El guardado final tardó demasiado; el progreso local ya estaba guardado.");
        }
        self.player.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(launch_count: u32, snoozed_until: i64) -> AppSettingsPayload {
        AppSettingsPayload { launch_count, support_snoozed_until: snoozed_until, ..Default::default() }
    }

    #[test]
    fn the_support_note_appears_every_fourth_launch() {
        let now = 1_800_000_000;
        let due: Vec<u32> = (0..=12).filter(|n| support_note_due(&settings(*n, 0), now)).collect();
        assert_eq!(due, vec![4, 8, 12], "never on the first launches, then every fourth");
    }

    #[test]
    fn postponing_the_support_note_keeps_it_away_until_the_date() {
        let now = 1_800_000_000;
        let later = now + 14 * 86_400;
        assert!(!support_note_due(&settings(8, later), now), "postponed");
        assert!(!support_note_due(&settings(8, later), later - 1));
        assert!(support_note_due(&settings(8, later), later), "back once the time has passed");
        assert!(!support_note_due(&settings(5, 0), now), "only on the right launch");
    }
}
