//! Player screen: the video edge to edge, controls that get out of the way, the course outline
//! beside it, and calm overlays for every situation (loading, drive unplugged, up next, done).

use std::time::{Duration, Instant};

use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Key, Layout, Margin,
    Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, ViewportCommand,
};
use egui_phosphor::{fill as icons_fill, regular as icons};

use crate::media::output::OutputKind;
use crate::media::player::PlayerStatus;
use crate::models::{BookmarkMutationInput, CourseDetail, LessonAssetRecord, NoteMutationInput};
use crate::ui::artwork::ArtKind;
use crate::ui::sync::{format_ms, STEP_MS};
use crate::ui::theme::{self, alpha, font, Weight};
use crate::ui::vocab::Vocab;
use crate::ui::widgets::{self, ButtonKind};
use crate::ui::{OrganiCursosApp, Route, StartMode, UP_NEXT_SECONDS};

/// Classes for a course, episodes for a series: the wording for what is playing.
fn vocab(app: &OrganiCursosApp) -> Vocab {
    app.playback
        .as_ref()
        .and_then(|p| app.course_card(p.course_id))
        .map_or_else(Vocab::course, Vocab::of)
}

/// Controls fade out after this long without mouse or keyboard activity while playing.
const HIDE_AFTER: Duration = Duration::from_millis(2600);
const SPEEDS: [f64; 9] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];
/// Below this window width the outline panel would squeeze the video too much.
const PANEL_MIN_WINDOW_WIDTH: f32 = 1100.0;
const PANEL_WIDTH: f32 = 372.0;
const BOTTOM_CHROME: f32 = 104.0;
const TOP_CHROME: f32 = 78.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum SideTab {
    #[default]
    Lessons,
    Notes,
    Materials,
}

#[derive(Default)]
pub(crate) struct PlayerUi {
    /// What the user wants (F, double click, F11, Esc).
    pub fullscreen: bool,
    /// Last fullscreen wish that was turned into a window command.
    pub fullscreen_applied: bool,
    /// A window command waiting for the window manager: (fullscreen?, sent at).
    pub fullscreen_requested: Option<(bool, Instant)>,
    last_activity: Option<Instant>,
    last_pointer: Option<Pos2>,
    feedback: Option<(&'static str, Option<String>, Instant)>,
    drag_preview: Option<f64>,
    side_tab: SideTab,
    note_draft: String,
    scroll_to_current: bool,
    window_title: String,
    speed_menu_open: bool,
    sync_open: bool,
}

impl PlayerUi {
    pub fn on_new_lesson(&mut self) {
        self.feedback = None;
        self.drag_preview = None;
        self.scroll_to_current = true;
        self.last_activity = Some(Instant::now());
        self.note_draft.clear();
    }

    fn flash(&mut self, icon: &'static str, text: Option<String>) {
        self.feedback = Some((icon, text, Instant::now()));
        self.last_activity = Some(Instant::now());
    }

    pub(crate) fn poke(&mut self) {
        self.last_activity = Some(Instant::now());
    }
}

enum Action {
    TogglePlay,
    Seek(f64),
    SeekFraction(f64),
    SeekRelative(f64),
    SetVolume(f32),
    VolumeStep(f32),
    ToggleMute,
    SetSpeed(f64),
    SpeedStep(i32),
    /// Moves the picture/voice correction by this many milliseconds (positive: picture later).
    SyncNudge(i32),
    SyncReset,
    SyncAuto(bool),
    ToggleSubtitles,
    ToggleFullscreen,
    TogglePanel,
    Next,
    Previous,
    Leave,
    PlayLesson(i64),
    PlayUpNextNow,
    CancelUpNext,
    Replay,
    GoHome,
    ContinueCourse(i64),
    ExternalPlayer,
    AddNote(String),
    AddBookmark,
    DeleteNote(i64),
    DeleteBookmark(i64),
    OpenFile(String),
    SetTab(SideTab),
    /// Re-analyse the current course's library (finds moved or renamed lessons).
    Reanalyze,
    /// The frame on screen becomes the cover of the content.
    UseFrameAsCover,
}

pub(super) fn show(app: &mut OrganiCursosApp, ctx: &egui::Context) {
    if app.playback.is_none() {
        app.route = Route::Home;
        return;
    }
    let mut actions = Vec::new();
    keyboard(app, ctx, &mut actions);
    update_window_title(app, ctx);

    let fullscreen = app.player_ui.fullscreen;
    let wide_enough = ctx.screen_rect().width() >= PANEL_MIN_WINDOW_WIDTH;
    let panel_open = app.settings.side_panel_open && !fullscreen && wide_enough;
    if panel_open {
        egui::SidePanel::right("player-side")
            .exact_width(PANEL_WIDTH)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::NONE
                    .fill(theme::BG_RAISED)
                    .inner_margin(Margin::symmetric(18, 18)),
            )
            .show(ctx, |ui| side_panel(app, ui, &mut actions));
    }
    egui::CentralPanel::default()
        .frame(Frame::NONE.fill(Color32::BLACK))
        .show(ctx, |ui| video_area(app, ui, &mut actions));

    apply(app, actions);
}

fn update_window_title(app: &mut OrganiCursosApp, ctx: &egui::Context) {
    let title = app
        .playback
        .as_ref()
        .map(|p| format!("{} — OrganiCursos", p.payload.lesson.title))
        .unwrap_or_else(|| "OrganiCursos".to_string());
    if title != app.player_ui.window_title {
        ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
        app.player_ui.window_title = title;
    }
}

/// Puts the plain app name back in the title bar once the player is gone.
pub(super) fn reset_window_title(app: &mut OrganiCursosApp, ctx: &egui::Context) {
    if !app.player_ui.window_title.is_empty() && app.player_ui.window_title != "OrganiCursos" {
        ctx.send_viewport_cmd(ViewportCommand::Title("OrganiCursos".to_string()));
        app.player_ui.window_title = "OrganiCursos".to_string();
    }
}

fn keyboard(app: &mut OrganiCursosApp, ctx: &egui::Context, actions: &mut Vec<Action>) {
    if ctx.wants_keyboard_input()
        || app.search.is_open()
        || app.settings_open
        || app.rename.is_some()
        || app.confirm.is_some()
    {
        return;
    }
    let speed_menu_open = app.player_ui.speed_menu_open || app.player_ui.sync_open;
    let fullscreen = app.player_ui.fullscreen;
    let mut close_speed_menu = false;
    let any = ctx.input_mut(|i| {
        let none = Modifiers::NONE;
        let mut any = false;
        let mut take = |i: &mut egui::InputState, key: Key| -> bool {
            let hit = i.consume_key(none, key);
            any |= hit;
            hit
        };
        if take(i, Key::Space) || take(i, Key::K) {
            actions.push(Action::TogglePlay);
        }
        if take(i, Key::ArrowLeft) {
            actions.push(Action::SeekRelative(-5.0));
        }
        if take(i, Key::ArrowRight) {
            actions.push(Action::SeekRelative(5.0));
        }
        if take(i, Key::J) {
            actions.push(Action::SeekRelative(-10.0));
        }
        if take(i, Key::L) {
            actions.push(Action::SeekRelative(10.0));
        }
        if take(i, Key::ArrowUp) {
            actions.push(Action::VolumeStep(0.05));
        }
        if take(i, Key::ArrowDown) {
            actions.push(Action::VolumeStep(-0.05));
        }
        if take(i, Key::M) {
            actions.push(Action::ToggleMute);
        }
        if take(i, Key::F) {
            actions.push(Action::ToggleFullscreen);
        }
        if take(i, Key::C) {
            actions.push(Action::ToggleSubtitles);
        }
        if take(i, Key::B) {
            actions.push(Action::AddBookmark);
        }
        if take(i, Key::N) {
            actions.push(Action::Next);
        }
        if take(i, Key::P) {
            actions.push(Action::Previous);
        }
        if take(i, Key::OpenBracket) || take(i, Key::Minus) {
            actions.push(Action::SpeedStep(-1));
        }
        if take(i, Key::CloseBracket) || take(i, Key::Plus) || take(i, Key::Equals) {
            actions.push(Action::SpeedStep(1));
        }
        if take(i, Key::Comma) {
            actions.push(Action::SyncNudge(-STEP_MS));
        }
        if take(i, Key::Period) {
            actions.push(Action::SyncNudge(STEP_MS));
        }
        if take(i, Key::Home) {
            actions.push(Action::Seek(0.0));
        }
        let digits = [
            Key::Num0,
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        for (index, key) in digits.into_iter().enumerate() {
            if take(i, key) {
                actions.push(Action::SeekFraction(index as f64 / 10.0));
            }
        }
        if take(i, Key::Escape) {
            if speed_menu_open {
                close_speed_menu = true;
            } else if fullscreen {
                actions.push(Action::ToggleFullscreen);
            } else {
                actions.push(Action::Leave);
            }
        }
        if i.pointer.button_pressed(egui::PointerButton::Extra1) {
            actions.push(Action::Leave);
        }
        any
    });
    if close_speed_menu {
        ctx.memory_mut(|m| m.close_popup());
    }
    if any {
        app.player_ui.poke();
    }
}

// ── Video surface ─────────────────────────────────────────────────────────────────────────

fn video_area(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let rect = ui.max_rect();
    let ctx = ui.ctx().clone();
    let background = ui.interact(rect, Id::new("video-surface"), Sense::click());
    // Right click on the picture: what is worth doing with this exact moment.
    background.context_menu(|ui| {
        ui.set_min_width(270.0);
        if widgets::menu_item(ui, icons::IMAGE, "Usar este fotograma como portada", false).clicked() {
            actions.push(Action::UseFrameAsCover);
            ui.close_menu();
        }
        if widgets::menu_item(ui, icons::BOOKMARK_SIMPLE, "Guardar este momento", false).clicked() {
            actions.push(Action::AddBookmark);
            ui.close_menu();
        }
        if widgets::menu_item(ui, icons::ARROW_SQUARE_OUT, "Abrir con otro reproductor", false).clicked() {
            actions.push(Action::ExternalPlayer);
            ui.close_menu();
        }
    });

    // Mouse movement over the video counts as activity and brings the controls back.
    let pointer = ctx.pointer_hover_pos().filter(|p| rect.contains(*p));
    if let Some(p) = pointer {
        if app.player_ui.last_pointer != Some(p) {
            app.player_ui.last_pointer = Some(p);
            app.player_ui.poke();
        }
    }
    let status = app.player.status();
    let playing = status == PlayerStatus::Playing;
    let recently_active = app
        .player_ui
        .last_activity
        .is_some_and(|t| t.elapsed() < HIDE_AFTER);
    let in_chrome_zone =
        |p: Pos2| p.y > rect.bottom() - BOTTOM_CHROME - 20.0 || p.y < rect.top() + TOP_CHROME;
    let over_controls = pointer.is_some_and(in_chrome_zone);
    let wants_controls = !playing
        || recently_active
        || over_controls
        || app.player_ui.drag_preview.is_some()
        || app.player_ui.speed_menu_open
        || app.player_ui.sync_open;
    let vis = ctx.animate_bool_with_time(Id::new("controls-vis"), wants_controls, 0.22);
    if !wants_controls && pointer.is_some() {
        ctx.set_cursor_icon(CursorIcon::None);
    }
    if playing && recently_active {
        let elapsed = app
            .player_ui
            .last_activity
            .map(|t| t.elapsed())
            .unwrap_or_default();
        ctx.request_repaint_after(HIDE_AFTER.saturating_sub(elapsed) + Duration::from_millis(30));
    }

    let painter = ui.painter().clone();

    // ── Picture ────────────────────────────────────────────────────────────────────────────
    if app.player.is_audio_only() {
        audio_art(app, ui, &painter, rect);
    } else if let Some(texture) = &app.video_texture {
        let size = texture.size_vec2();
        let aspect = if size.y > 0.0 {
            size.x / size.y
        } else {
            app.player.aspect_ratio()
        };
        painter.image(
            texture.id(),
            fit_rect(rect, aspect),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        loading_backdrop(app, &painter, rect);
    }

    // ── Subtitles ──────────────────────────────────────────────────────────────────────────
    if let Some(text) = app.player.active_subtitle() {
        let size = (rect.height() * 0.042).clamp(17.0, 40.0);
        let mut job = egui::text::LayoutJob::simple(
            text.to_string(),
            font(size, Weight::Semibold),
            Color32::WHITE,
            rect.width() * 0.78,
        );
        job.halign = Align::Center;
        let galley = ui.fonts(|f| f.layout_job(job));
        let lift = 36.0 + vis * 96.0;
        let box_size = galley.size() + vec2(28.0, 14.0);
        let center_x = rect.center().x;
        let box_rect = Rect::from_min_size(
            pos2(center_x - box_size.x / 2.0, rect.bottom() - lift - box_size.y),
            box_size,
        );
        painter.rect_filled(box_rect, CornerRadius::same(10), Color32::from_black_alpha(150));
        painter.galley(pos2(center_x, box_rect.top() + 7.0), galley, Color32::WHITE);
    }

    // ── Status overlays ────────────────────────────────────────────────────────────────────
    let mut blocking_overlay = false;
    match &status {
        PlayerStatus::MediaLost { at } => {
            blocking_overlay = true;
            media_lost_overlay(app, ui, rect, *at, actions);
        }
        PlayerStatus::Error(message) => {
            blocking_overlay = true;
            let title = vocab(app).cannot_play();
            error_overlay(app, ui, rect, title, message, actions);
        }
        PlayerStatus::NoEngine => {
            blocking_overlay = true;
            error_overlay(
                app,
                ui,
                rect,
                "Falta el componente de video",
                "Reinstala OrganiCursos para recuperar la reproducción integrada. Mientras tanto puedes abrir el video con otro reproductor.",
                actions,
            );
        }
        PlayerStatus::Ended => {
            blocking_overlay = ended_overlay(app, ui, rect, actions);
        }
        _ => {}
    }

    if !blocking_overlay {
        let stalled = app.player.is_stalled();
        let loading = status == PlayerStatus::Loading || stalled;
        if loading && (stalled || app.video_texture.is_none()) {
            widgets::spinner(ui, rect.center(), 22.0, Color32::WHITE);
        } else if status == PlayerStatus::Paused && vis > 0.01 {
            let r = 38.0;
            painter.circle_filled(rect.center(), r, Color32::from_black_alpha((120.0 * vis) as u8));
            painter.circle_stroke(rect.center(), r, Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.18 * vis)));
            painter.text(
                rect.center() + vec2(3.0, 0.0),
                Align2::CENTER_CENTER,
                icons_fill::PLAY,
                theme::icon_font(30.0, true),
                alpha(Color32::WHITE, vis),
            );
        }
        feedback_flash(app, ui, rect);
    }

    // Click on the picture: play/pause. Double click: fullscreen. Clicks on the control bars
    // (between buttons) do nothing, so aiming for a button never pauses by accident.
    let click_in_chrome = vis > 0.5
        && background
            .interact_pointer_pos()
            .is_some_and(in_chrome_zone);
    if background.double_clicked() {
        actions.push(Action::ToggleFullscreen);
    } else if background.clicked() && !blocking_overlay && !click_in_chrome {
        actions.push(Action::TogglePlay);
    }

    // ── Chrome ─────────────────────────────────────────────────────────────────────────────
    if vis > 0.01 {
        top_chrome(app, ui, rect, vis, actions);
        if !matches!(status, PlayerStatus::MediaLost { .. } | PlayerStatus::NoEngine) {
            bottom_chrome(app, ui, rect, vis, actions);
        }
    }
}

fn fit_rect(area: Rect, aspect: f32) -> Rect {
    let aspect = aspect.max(0.1);
    let area_aspect = area.width() / area.height().max(1.0);
    let size = if area_aspect > aspect {
        vec2(area.height() * aspect, area.height())
    } else {
        vec2(area.width(), area.width() / aspect)
    };
    Rect::from_center_size(area.center(), size)
}

/// While the first frame decodes, show the lesson's own picture blurred instead of black.
fn loading_backdrop(app: &mut OrganiCursosApp, painter: &egui::Painter, rect: Rect) {
    let Some(thumb) = app
        .playback
        .as_ref()
        .and_then(|p| p.payload.lesson.thumbnail_path.clone())
    else {
        return;
    };
    if let Some(texture) = app.artwork.get(&thumb, ArtKind::Backdrop) {
        let fit = fit_rect(rect, app.player.aspect_ratio());
        widgets::paint_image_cover(
            painter,
            fit,
            texture.id(),
            texture.size_vec2(),
            CornerRadius::ZERO,
            Color32::from_gray(110),
        );
    }
}

fn audio_art(app: &mut OrganiCursosApp, ui: &Ui, painter: &egui::Painter, rect: Rect) {
    let Some(card) = app
        .playback
        .as_ref()
        .and_then(|p| app.course_card(p.course_id))
        .cloned()
    else {
        return;
    };
    let lesson_title = app
        .playback
        .as_ref()
        .map(|p| p.payload.lesson.title.clone())
        .unwrap_or_default();

    // Ambient backdrop: the course cover (or its generated colours), dimmed so the
    // controls stay legible, never a flat black void.
    let path = card.cover_path.clone().unwrap_or_default();
    let backdrop = match app.artwork.get(&path, ArtKind::Backdrop) {
        Some(texture) => Some(texture),
        // The real cover is a moment away: don't flash the generated colours first.
        None if !path.is_empty() && app.artwork.is_loading(&path, ArtKind::Backdrop) => None,
        None => Some(app.artwork.fallback(ui.ctx(), &card.title)),
    };
    if let Some(backdrop) = backdrop {
        widgets::paint_image_cover(
            painter,
            rect,
            backdrop.id(),
            backdrop.size_vec2(),
            CornerRadius::ZERO,
            Color32::from_gray(78),
        );
    }
    widgets::vertical_gradient(painter, rect, Color32::from_black_alpha(40), Color32::from_black_alpha(150));

    let text_block = 84.0;
    let height = ((rect.height() - text_block) * 0.46)
        .min(rect.width() * 0.5 * 9.0 / 16.0)
        .clamp(90.0, 340.0);
    let cover = Rect::from_center_size(
        rect.center() - vec2(0.0, 20.0 + text_block / 2.0),
        vec2(height * 16.0 / 9.0, height),
    );
    widgets::soft_shadow(painter, cover, theme::RADIUS_LG, 1.0);
    super::home::paint_cover(app, ui, painter, cover, &card, theme::RADIUS_LG, 0.0, ArtKind::CoverLarge);

    let width = (cover.width() + 120.0).min(rect.width() - 64.0).max(160.0);
    let centered = |text: &str, font_id: egui::FontId, color: Color32, rows: usize| {
        let mut job = egui::text::LayoutJob::single_section(
            text.to_string(),
            egui::TextFormat { font_id, color, ..Default::default() },
        );
        job.wrap = egui::text::TextWrapping {
            max_width: width,
            max_rows: rows,
            break_anywhere: false,
            overflow_character: Some('…'),
        };
        job.halign = Align::Center;
        ui.fonts(|f| f.layout_job(job))
    };
    let title = centered(&lesson_title, font(22.0, Weight::Semibold), Color32::WHITE, 2);
    let title_top = cover.bottom() + 26.0;
    let title_h = title.size().y;
    painter.galley(pos2(rect.center().x, title_top), title, Color32::WHITE);
    let course = centered(&card.title, font(14.5, Weight::Medium), alpha(Color32::WHITE, 0.62), 1);
    painter.galley(pos2(rect.center().x, title_top + title_h + 6.0), course, Color32::WHITE);
}

fn feedback_flash(app: &mut OrganiCursosApp, ui: &Ui, rect: Rect) {
    let Some((icon, text, at)) = app.player_ui.feedback.clone() else {
        return;
    };
    let age = at.elapsed().as_secs_f32();
    let life = 0.7;
    if age > life {
        app.player_ui.feedback = None;
        return;
    }
    let t = 1.0 - age / life;
    let painter = ui.painter();
    let center = rect.center();
    match text {
        Some(text) => {
            let g = widgets::galley(ui, text, font(17.0, Weight::Semibold), Color32::WHITE);
            let pill = Rect::from_center_size(center, g.size() + vec2(36.0, 22.0));
            painter.rect_filled(pill, CornerRadius::same(24), Color32::from_black_alpha((140.0 * t) as u8));
            painter.galley(pill.center() - g.size() / 2.0, g, alpha(Color32::WHITE, t));
        }
        None => {
            let r = 34.0 + 10.0 * (1.0 - t);
            painter.circle_filled(center, r, Color32::from_black_alpha((130.0 * t) as u8));
            painter.text(
                center,
                Align2::CENTER_CENTER,
                icon,
                theme::icon_font(28.0, true),
                alpha(Color32::WHITE, t),
            );
        }
    }
    ui.ctx().request_repaint();
}

// ── Chrome ────────────────────────────────────────────────────────────────────────────────

fn top_chrome(app: &mut OrganiCursosApp, ui: &mut Ui, rect: Rect, vis: f32, actions: &mut Vec<Action>) {
    let painter = ui.painter().clone();
    let bar = Rect::from_min_size(rect.min, vec2(rect.width(), 120.0));
    widgets::vertical_gradient(&painter, bar, Color32::from_black_alpha((170.0 * vis) as u8), Color32::TRANSPARENT);
    let Some(playback) = app.playback.as_ref() else {
        return;
    };
    let lesson_title = playback.payload.lesson.title.clone();
    let course_title = playback.payload.course_title.clone();
    // The section only helps when the course really has several of them.
    let several_sections = app.course.as_ref().is_some_and(|c| c.sections.len() > 1);
    let kicker = match playback.payload.section_title.as_deref() {
        Some(section)
            if several_sections
                && !section.trim().is_empty()
                && section != "General"
                && section != course_title =>
        {
            format!("{course_title} · {section}")
        }
        _ => course_title,
    };
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                rect.min + vec2(16.0, 14.0),
                pos2(rect.right() - 16.0, rect.top() + 66.0),
            ))
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.set_opacity(vis);
    let back_tip = format!("{} (Esc)", vocab(app).back_to());
    if widgets::icon_button_ex(&mut child, icons::ARROW_LEFT, 42.0, &back_tip, false, Color32::WHITE).clicked() {
        actions.push(Action::Leave);
    }
    child.add_space(8.0);
    let text_w = (child.available_width() - 64.0).max(120.0);
    child.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        let k = widgets::galley_wrapped(ui, &kicker, font(12.5, Weight::Medium), alpha(Color32::WHITE, 0.7), text_w, 1);
        let (r, _) = ui.allocate_exact_size(k.size(), Sense::hover());
        ui.painter().galley(r.min, k, Color32::WHITE);
        let t = widgets::galley_wrapped(ui, &lesson_title, font(18.0, Weight::Semibold), Color32::WHITE, text_w, 1);
        let (r, _) = ui.allocate_exact_size(t.size(), Sense::hover());
        ui.painter().galley(r.min, t, Color32::WHITE);
    });
    let can_show_panel = !app.player_ui.fullscreen && ui.ctx().screen_rect().width() >= PANEL_MIN_WINDOW_WIDTH;
    if can_show_panel {
        let panel_open = app.settings.side_panel_open;
        child.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let tip = if panel_open { "Ocultar temario" } else { "Mostrar temario" };
            if widgets::icon_button_ex(ui, icons::SIDEBAR_SIMPLE, 40.0, tip, panel_open, Color32::WHITE).clicked() {
                actions.push(Action::TogglePanel);
            }
        });
    }
}

fn bottom_chrome(app: &mut OrganiCursosApp, ui: &mut Ui, rect: Rect, vis: f32, actions: &mut Vec<Action>) {
    let painter = ui.painter().clone();
    let zone = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 160.0), rect.max);
    widgets::vertical_gradient(&painter, zone, Color32::TRANSPARENT, Color32::from_black_alpha((210.0 * vis) as u8));

    let duration = app.player.duration_seconds();
    let position = app.player_ui.drag_preview.unwrap_or_else(|| app.player.position());

    let seek_rect = Rect::from_min_max(
        pos2(rect.left() + 20.0, rect.bottom() - 88.0),
        pos2(rect.right() - 20.0, rect.bottom() - 62.0),
    );
    seek_bar(app, ui, seek_rect, vis, duration, position, actions);

    let row = Rect::from_min_max(
        pos2(rect.left() + 12.0, rect.bottom() - 58.0),
        pos2(rect.right() - 12.0, rect.bottom() - 10.0),
    );
    let mut child = ui.new_child(UiBuilder::new().max_rect(row).layout(Layout::left_to_right(Align::Center)));
    child.set_opacity(vis);
    child.spacing_mut().item_spacing.x = 2.0;
    let white = Color32::WHITE;
    let (has_prev, has_next) = app.playback.as_ref().map_or((false, false), |p| {
        (p.payload.previous_lesson_id.is_some(), p.payload.next_lesson_id.is_some())
    });
    let playing = app.player.is_playing() || (app.player.is_loading() && app.player.wants_to_play());

    let play_tip = if playing { "Pausa (Espacio)" } else { "Reproducir (Espacio)" };
    if play_button(&mut child, playing, play_tip).clicked() {
        actions.push(Action::TogglePlay);
    }
    child.add_space(2.0);
    let words = vocab(app);
    if has_prev && widgets::icon_button_ex(&mut child, icons::SKIP_BACK, 40.0, &format!("{} (P)", words.previous()), false, white).clicked() {
        actions.push(Action::Previous);
    }
    if widgets::icon_button_ex(&mut child, icons::ARROW_COUNTER_CLOCKWISE, 40.0, "Atrás 10 s (J)", false, white).clicked() {
        actions.push(Action::SeekRelative(-10.0));
    }
    if widgets::icon_button_ex(&mut child, icons::ARROW_CLOCKWISE, 40.0, "Adelante 10 s (L)", false, white).clicked() {
        actions.push(Action::SeekRelative(10.0));
    }
    if has_next && widgets::icon_button_ex(&mut child, icons::SKIP_FORWARD, 40.0, &format!("{} (N)", words.next()), false, white).clicked() {
        actions.push(Action::Next);
    }
    child.add_space(2.0);
    volume_control(app, &mut child, actions);
    child.add_space(10.0);
    let time = if duration > 0.0 {
        format!("{}  /  {}", widgets::format_clock(position), widgets::format_clock(duration))
    } else {
        widgets::format_clock(position)
    };
    let g = widgets::galley(&child, time, font(13.5, Weight::Medium), alpha(white, 0.92));
    let (r, _) = child.allocate_exact_size(g.size(), Sense::hover());
    child.painter().galley(r.min, g, white);

    child.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let (fs_icon, fs_tip) = if app.player_ui.fullscreen {
            (icons::CORNERS_IN, "Salir de pantalla completa (F)")
        } else {
            (icons::CORNERS_OUT, "Pantalla completa (F)")
        };
        if widgets::icon_button_ex(ui, fs_icon, 40.0, fs_tip, false, white).clicked() {
            actions.push(Action::ToggleFullscreen);
        }
        if app.player.has_subtitles() {
            let on = app.player.subtitles_enabled;
            let tip = if on { "Ocultar subtítulos (C)" } else { "Mostrar subtítulos (C)" };
            if widgets::icon_button_ex(ui, icons::CLOSED_CAPTIONING, 40.0, tip, on, white).clicked() {
                actions.push(Action::ToggleSubtitles);
            }
        }
        if widgets::icon_button_ex(ui, icons::BOOKMARK_SIMPLE, 40.0, "Guardar este momento (B)", false, white).clicked() {
            actions.push(Action::AddBookmark);
        }
        speed_button(app, ui, actions);
        sync_button(app, ui, actions, white);
    });
}

fn play_button(ui: &mut Ui, playing: bool, tooltip: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::click());
    let t = ui.ctx().animate_bool_with_time(response.id.with("h"), response.hovered(), 0.12);
    let painter = ui.painter();
    painter.circle_filled(rect.center(), 21.0 + t, alpha(Color32::WHITE, 0.92 + 0.08 * t));
    let (icon, offset) = if playing {
        (icons_fill::PAUSE, Vec2::ZERO)
    } else {
        (icons_fill::PLAY, vec2(1.5, 0.0))
    };
    painter.text(
        rect.center() + offset,
        Align2::CENTER_CENTER,
        icon,
        theme::icon_font(19.0, true),
        theme::PRIMARY_TEXT,
    );
    response.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tooltip)
}

#[allow(clippy::too_many_arguments)]
fn seek_bar(
    app: &mut OrganiCursosApp,
    ui: &mut Ui,
    rect: Rect,
    vis: f32,
    duration: f64,
    position: f64,
    actions: &mut Vec<Action>,
) {
    let response = ui.interact(rect, Id::new("seek-bar"), Sense::click_and_drag());
    let active = response.hovered() || response.dragged();
    let hover = ui.ctx().animate_bool_with_time(Id::new("seek-hover"), active, 0.12);
    let track_h = 4.0 + 2.0 * hover;
    let track = Rect::from_center_size(rect.center(), vec2(rect.width(), track_h));
    let to_x = |seconds: f64| -> f32 {
        if duration <= 0.0 {
            track.left()
        } else {
            track.left() + track.width() * (seconds / duration).clamp(0.0, 1.0) as f32
        }
    };
    let from_x = |x: f32| -> f64 {
        if duration <= 0.0 {
            0.0
        } else {
            (((x - track.left()) / track.width()).clamp(0.0, 1.0) as f64) * duration
        }
    };
    let painter = ui.painter();
    let radius = CornerRadius::same(3);
    painter.rect_filled(track, radius, alpha(Color32::WHITE, 0.22 * vis));
    let pointer_x = response
        .hover_pos()
        .or_else(|| response.interact_pointer_pos())
        .map(|p| p.x.clamp(track.left(), track.right()));
    if let Some(x) = pointer_x {
        painter.rect_filled(
            Rect::from_min_max(track.min, pos2(x, track.bottom())),
            radius,
            alpha(Color32::WHITE, 0.16 * vis),
        );
    }
    painter.rect_filled(
        Rect::from_min_max(track.min, pos2(to_x(position).max(track.left() + track_h), track.bottom())),
        radius,
        alpha(theme::ACCENT, vis),
    );

    // Notes and bookmarks as small dots on the timeline.
    if let Some(playback) = app.playback.as_ref() {
        if duration > 0.0 {
            let marks = playback
                .payload
                .bookmarks
                .iter()
                .map(|b| b.timestamp_seconds as f64)
                .chain(playback.payload.notes.iter().filter_map(|n| n.timestamp_seconds.map(|t| t as f64)));
            for at in marks {
                painter.circle_filled(
                    pos2(to_x(at), track.center().y),
                    2.0 + hover,
                    alpha(Color32::WHITE, 0.85 * vis),
                );
            }
        }
    }

    if hover > 0.0 || app.player_ui.drag_preview.is_some() {
        painter.circle_filled(
            pos2(to_x(position), track.center().y),
            7.0 * hover.max(0.6),
            alpha(Color32::WHITE, vis),
        );
    }

    if let Some(x) = pointer_x {
        let label = widgets::format_clock(from_x(x));
        let g = widgets::galley(ui, label, font(12.5, Weight::Semibold), theme::PRIMARY_TEXT);
        let bubble = Rect::from_center_size(
            pos2(x.clamp(rect.left() + 30.0, rect.right() - 30.0), track.top() - 20.0),
            g.size() + vec2(14.0, 8.0),
        );
        let painter = ui.painter();
        painter.rect_filled(bubble, CornerRadius::same(8), alpha(Color32::WHITE, 0.95 * vis));
        painter.galley(bubble.min + vec2(7.0, 4.0), g, theme::PRIMARY_TEXT);
    }

    if response.dragged() {
        if let Some(p) = response.interact_pointer_pos() {
            app.player_ui.drag_preview = Some(from_x(p.x));
        }
    }
    if response.drag_stopped() {
        if let Some(at) = app.player_ui.drag_preview.take() {
            actions.push(Action::Seek(at));
        }
    } else if response.clicked() {
        if let Some(p) = response.interact_pointer_pos() {
            actions.push(Action::Seek(from_x(p.x)));
        }
    }
    let _ = response.on_hover_cursor(CursorIcon::PointingHand);
}

fn volume_control(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let volume = app.player.volume();
    let muted = app.player.is_muted() || volume <= 0.001;
    let icon = if muted {
        icons::SPEAKER_X
    } else if volume < 0.5 {
        icons::SPEAKER_LOW
    } else {
        icons::SPEAKER_HIGH
    };
    let id = Id::new("volume-open");
    let icon_resp = widgets::icon_button_ex(ui, icon, 40.0, "", false, Color32::WHITE);
    if icon_resp.clicked() {
        actions.push(Action::ToggleMute);
    }
    let open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let open_t = ui.ctx().animate_bool_with_time(id.with("t"), open, 0.15);
    let (slider_rect, slider) = ui.allocate_exact_size(vec2((100.0 * open_t).max(1.0), 40.0), Sense::click_and_drag());
    if open_t > 0.02 {
        let track = Rect::from_center_size(slider_rect.center(), vec2((slider_rect.width() - 14.0).max(1.0), 4.0));
        let shown = if muted { 0.0 } else { volume };
        let painter = ui.painter();
        painter.rect_filled(track, CornerRadius::same(2), alpha(Color32::WHITE, 0.25 * open_t));
        let x = track.left() + track.width() * shown;
        painter.rect_filled(Rect::from_min_max(track.min, pos2(x, track.bottom())), CornerRadius::same(2), alpha(Color32::WHITE, open_t));
        painter.circle_filled(pos2(x, track.center().y), 6.0, alpha(Color32::WHITE, open_t));
        if slider.dragged() || slider.clicked() {
            if let Some(p) = slider.interact_pointer_pos() {
                actions.push(Action::SetVolume(((p.x - track.left()) / track.width()).clamp(0.0, 1.0)));
            }
        }
    }
    // Stay open while the pointer is anywhere over the icon + slider strip (no flicker in
    // the gap between them) or while dragging. The wheel works there too.
    let zone = icon_resp.rect.union(slider_rect).expand(4.0);
    let pointer_inside = ui.ctx().pointer_hover_pos().is_some_and(|p| zone.contains(p));
    if pointer_inside {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll.abs() > 0.5 {
            actions.push(Action::VolumeStep(scroll / 600.0));
        }
    }
    ui.data_mut(|d| d.insert_temp(id, pointer_inside || slider.dragged()));
}

fn speed_button(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let speed = app.player.speed();
    let label = format_speed(speed);
    let kind = if (speed - 1.0).abs() < 0.01 { ButtonKind::Ghost } else { ButtonKind::Secondary };
    let response = widgets::pill_sized(ui, None, &label, kind, 34.0).on_hover_text("Velocidad ([ y ])");
    let popup_id = Id::new("speed-menu");
    if response.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }
    app.player_ui.speed_menu_open = ui.memory(|m| m.is_popup_open(popup_id));
    egui::popup::popup_above_or_below_widget(
        ui,
        popup_id,
        &response,
        egui::AboveOrBelow::Above,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(170.0);
            for value in SPEEDS.iter().rev() {
                let selected = (value - speed).abs() < 0.01;
                let icon = if selected { icons::CHECK } else { "" };
                let label = if (*value - 1.0).abs() < 0.01 {
                    "Normal".to_string()
                } else {
                    format_speed(*value)
                };
                if widgets::menu_item(ui, icon, &label, false).clicked() {
                    actions.push(Action::SetSpeed(*value));
                }
            }
        },
    );
}

fn format_speed(speed: f64) -> String {
    let text = format!("{speed:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text}×")
}

/// Paints wrapped text and reserves its space.
fn popover_text(ui: &mut Ui, text: &str, size: f32, weight: Weight, color: Color32, width: f32, rows: usize) {
    let g = widgets::galley_wrapped(ui, text, font(size, weight), color, width, rows);
    let (r, _) = ui.allocate_exact_size(vec2(width, g.size().y), Sense::hover());
    ui.painter().galley(r.min, g, color);
}

/// Picture and voice out of step (typical with Bluetooth): automatic compensation plus a fine
/// adjustment that is remembered for the output in use.
fn sync_button(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>, color: Color32) {
    let output = app.sync.output().cloned();
    let bluetooth = output.as_ref().is_some_and(|o| o.kind == OutputKind::Bluetooth);
    let auto_on = app.settings.auto_audio_sync;
    let auto_ms = app.sync.auto_ms();
    let trim = app.sync.trim_ms(&app.settings);
    let total = app.sync.total_ms(&app.settings);

    let icon = if bluetooth { icons::BLUETOOTH_CONNECTED } else { icons::HEADPHONES };
    let tip = if total == 0 {
        "Sincronía de voz e imagen (, y .)".to_string()
    } else {
        format!("Sincronía de voz e imagen: {} (, y .)", format_ms(total))
    };
    let response = widgets::icon_button_ex(ui, icon, 40.0, &tip, total != 0, color);
    let popup_id = Id::new("sync-menu");
    if response.clicked() {
        let opening = !ui.memory(|m| m.is_popup_open(popup_id));
        ui.memory_mut(|m| m.toggle_popup(popup_id));
        if opening {
            app.sync.refresh();
        }
    }
    app.player_ui.sync_open = ui.memory(|m| m.is_popup_open(popup_id));
    egui::popup::popup_above_or_below_widget(
        ui,
        popup_id,
        &response,
        egui::AboveOrBelow::Above,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let width = 318.0;
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 4.0;

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, theme::icon_font(18.0, false), theme::ACCENT);
                popover_text(ui, "Sincronía de voz e imagen", 15.0, Weight::Semibold, theme::TEXT, width - 34.0, 1);
            });
            let (name, transport) = match &output {
                Some(o) => (o.label.clone(), o.transport_label()),
                None => ("Salida de audio".to_string(), "No se pudo identificar".to_string()),
            };
            popover_text(ui, &name, 13.0, Weight::Medium, theme::TEXT_2, width, 1);
            popover_text(ui, &transport, 12.0, Weight::Regular, theme::TEXT_3, width, 1);
            ui.add_space(10.0);

            // Automatic part.
            ui.horizontal(|ui| {
                ui.set_min_height(26.0);
                popover_text(ui, "Compensar automáticamente", 13.5, Weight::Medium, theme::TEXT, width - 58.0, 1);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut on = auto_on;
                    widgets::switch(ui, &mut on);
                    if on != auto_on {
                        actions.push(Action::SyncAuto(on));
                    }
                });
            });
            let auto_note = if !auto_on {
                "Desactivado: solo cuenta tu ajuste fino.".to_string()
            } else if auto_ms > 0 {
                format!("La imagen espera {auto_ms} ms para llegar junto con el sonido de este equipo.")
            } else {
                "Esta salida no necesita compensación.".to_string()
            };
            popover_text(ui, &auto_note, 12.0, Weight::Regular, theme::TEXT_3, width, 2);
            ui.add_space(10.0);

            // The person's own part.
            ui.horizontal(|ui| {
                ui.set_min_height(34.0);
                popover_text(ui, "Ajuste fino", 13.5, Weight::Medium, theme::TEXT, 96.0, 1);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if widgets::icon_button(ui, icons::PLUS, 32.0, "La voz se oye después de los labios (.)").clicked() {
                        actions.push(Action::SyncNudge(STEP_MS));
                    }
                    let g = widgets::galley(ui, format_ms(trim), font(14.0, Weight::Semibold), theme::TEXT);
                    let (r, _) = ui.allocate_exact_size(vec2(74.0, 32.0), Sense::hover());
                    ui.painter().galley(r.center() - g.size() / 2.0, g, theme::TEXT);
                    if widgets::icon_button(ui, icons::MINUS, 32.0, "La voz se oye antes que los labios (,)").clicked() {
                        actions.push(Action::SyncNudge(-STEP_MS));
                    }
                });
            });
            popover_text(
                ui,
                "Si la voz se oye después de los labios, sube el valor; si se oye antes, bájalo. Con el teclado: «,» baja y «.» sube.",
                12.0,
                Weight::Regular,
                theme::TEXT_3,
                width,
                3,
            );
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                let applied = match total {
                    0 => "Sin retraso aplicado".to_string(),
                    1.. => format!("Imagen retrasada {total} ms"),
                    _ => format!("Imagen adelantada {} ms", -total),
                };
                popover_text(ui, &applied, 12.5, Weight::Medium, theme::TEXT_2, width - 118.0, 1);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if trim != 0 && widgets::pill_sized(ui, None, "Restablecer", ButtonKind::Ghost, 30.0).clicked() {
                        actions.push(Action::SyncReset);
                    }
                });
            });
        },
    );
}

// ── Overlays ──────────────────────────────────────────────────────────────────────────────

/// Dims the picture and centers a column of content on it.
fn overlay_card(ui: &mut Ui, rect: Rect, width: f32, key: &str, add: impl FnOnce(&mut Ui)) {
    ui.painter().rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(165));
    let width = width.min(rect.width() - 40.0);
    let column = Rect::from_min_max(
        pos2(rect.center().x - width / 2.0, rect.top() + 40.0),
        pos2(rect.center().x + width / 2.0, rect.bottom() - 40.0),
    );
    let mut child = ui.new_child(UiBuilder::new().max_rect(column).layout(Layout::top_down(Align::Center)));
    // Measured height from the previous frame keeps the column vertically centered.
    let id = Id::new(("overlay-height", key));
    let last_h: f32 = child.data(|d| d.get_temp(id)).unwrap_or(260.0);
    child.add_space(((column.height() - last_h) / 2.0).max(0.0));
    let start = child.cursor().top();
    add(&mut child);
    let height = child.cursor().top() - start;
    child.data_mut(|d| d.insert_temp(id, height));
}

fn icon_disc(ui: &mut Ui, icon: &str, color: Color32, filled: bool) {
    let (r, _) = ui.allocate_exact_size(vec2(76.0, 76.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 36.0, alpha(color, 0.16));
    ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, theme::icon_font(32.0, filled), color);
}

fn centered_text(ui: &mut Ui, text: &str, font_id: egui::FontId, color: Color32, width: f32) {
    let width = width.min(ui.available_width());
    let mut job = egui::text::LayoutJob::simple(text.to_string(), font_id, color, width);
    job.halign = Align::Center;
    let galley = ui.fonts(|f| f.layout_job(job));
    let (r, _) = ui.allocate_exact_size(vec2(width, galley.size().y), Sense::hover());
    ui.painter().galley(pos2(r.center().x, r.top()), galley, color);
}

/// A row of buttons centered in the column.
fn centered_buttons(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    let key = Id::new(("centered-row", id));
    let last_w: f32 = ui.data(|d| d.get_temp(key)).unwrap_or(300.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.add_space(((ui.available_width() - last_w) / 2.0).max(0.0));
        let start = ui.cursor().left();
        add(ui);
        let width = ui.min_rect().right() - start;
        ui.data_mut(|d| d.insert_temp(key, width));
    });
}

fn media_lost_overlay(app: &mut OrganiCursosApp, ui: &mut Ui, rect: Rect, at: f64, actions: &mut Vec<Action>) {
    let Some(playback) = app.playback.as_ref() else {
        return;
    };
    let drive = app.course_card(playback.course_id).and_then(|c| app.drive_name(c));
    let words = vocab(app);
    let has_next = playback.payload.next_lesson_id.is_some();
    // The drive watcher knows within a second or two whether the whole drive went away.
    // If its folder is still there a while later, it is this file that moved.
    let root_online = crate::storage::availability::root_state(&playback.payload.lesson.absolute_path);
    let file_moved = root_online == Some(true) && playback.lost_since.elapsed() > Duration::from_secs(3);
    if file_moved {
        overlay_card(ui, rect, 500.0, "moved", |ui| {
            icon_disc(ui, icons::FILE_X, theme::WARNING, false);
            ui.add_space(18.0);
            centered_text(ui, words.not_found(), font(25.0, Weight::Display), Color32::WHITE, 480.0);
            ui.add_space(8.0);
            centered_text(
                ui,
                "Puede que lo hayas movido o renombrado. Vuelve a analizar la carpeta y seguirás justo aquí, con tu progreso.",
                font(15.0, Weight::Regular),
                theme::TEXT_2,
                450.0,
            );
            ui.add_space(24.0);
            centered_buttons(ui, "moved", |ui| {
                if widgets::pill_sized(ui, Some(icons::ARROWS_CLOCKWISE), "Volver a analizar", ButtonKind::Primary, 40.0).clicked() {
                    actions.push(Action::Reanalyze);
                }
                if has_next && widgets::pill_sized(ui, Some(icons::SKIP_FORWARD), words.next(), ButtonKind::Secondary, 40.0).clicked() {
                    actions.push(Action::Next);
                }
            });
            ui.add_space(10.0);
            if widgets::pill_sized(ui, None, words.back_to(), ButtonKind::Ghost, 36.0).clicked() {
                actions.push(Action::Leave);
            }
        });
        return;
    }

    let (title, target) = match (&drive, root_online) {
        (Some(name), _) => (format!("Se desconectó «{name}»"), format!("Conecta «{name}» de nuevo")),
        (None, Some(false)) => ("Se desconectó la unidad".to_string(), "Vuelve a conectar la unidad".to_string()),
        (None, _) => (words.looking_for().to_string(), "Si estaba en una unidad externa, conéctala".to_string()),
    };
    let body = if at >= 5.0 {
        format!(
            "{target} y seguirás en {} automáticamente. Tu progreso está guardado.",
            widgets::format_clock(at)
        )
    } else {
        format!("{target} y empezará solo. No tienes que hacer nada más.")
    };
    overlay_card(ui, rect, 470.0, "lost", |ui| {
        icon_disc(ui, icons::PLUG, theme::WARNING, false);
        ui.add_space(18.0);
        centered_text(ui, &title, font(25.0, Weight::Display), Color32::WHITE, 450.0);
        ui.add_space(8.0);
        centered_text(ui, &body, font(15.0, Weight::Regular), theme::TEXT_2, 430.0);
        ui.add_space(24.0);
        let (spin, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
        widgets::spinner(ui, spin.center(), 11.0, theme::ACCENT);
        ui.add_space(6.0);
        centered_text(ui, "Esperando…", font(13.0, Weight::Medium), theme::TEXT_3, 300.0);
        ui.add_space(24.0);
        if widgets::pill_sized(ui, Some(icons::ARROW_LEFT), "Volver al curso", ButtonKind::Secondary, 40.0).clicked() {
            actions.push(Action::Leave);
        }
    });
    // Keep re-evaluating which of the two situations this is.
    ui.ctx().request_repaint_after(Duration::from_millis(500));
}

fn error_overlay(app: &mut OrganiCursosApp, ui: &mut Ui, rect: Rect, title: &str, message: &str, actions: &mut Vec<Action>) {
    let has_next = app.playback.as_ref().is_some_and(|p| p.payload.next_lesson_id.is_some());
    let words = vocab(app);
    overlay_card(ui, rect, 520.0, "error", |ui| {
        icon_disc(ui, icons::WARNING_CIRCLE, theme::DANGER, false);
        ui.add_space(18.0);
        centered_text(ui, title, font(23.0, Weight::Display), Color32::WHITE, 500.0);
        ui.add_space(8.0);
        centered_text(ui, message, font(14.5, Weight::Regular), theme::TEXT_2, 470.0);
        ui.add_space(24.0);
        centered_buttons(ui, "error", |ui| {
            if widgets::pill_sized(ui, Some(icons::ARROW_SQUARE_OUT), "Abrir con otro reproductor", ButtonKind::Primary, 40.0).clicked() {
                actions.push(Action::ExternalPlayer);
            }
            if has_next && widgets::pill_sized(ui, Some(icons::SKIP_FORWARD), words.next(), ButtonKind::Secondary, 40.0).clicked() {
                actions.push(Action::Next);
            }
        });
        ui.add_space(10.0);
        if widgets::pill_sized(ui, None, words.back_to(), ButtonKind::Ghost, 36.0).clicked() {
            actions.push(Action::Leave);
        }
    });
}

/// Up-next card (non blocking) or end-of-course screen (blocking: returns true).
fn ended_overlay(app: &mut OrganiCursosApp, ui: &mut Ui, rect: Rect, actions: &mut Vec<Action>) -> bool {
    let Some(playback) = app.playback.as_ref() else {
        return false;
    };
    if let Some(next) = playback.up_next.as_ref() {
        let title = next.title.clone();
        let thumb = next.thumbnail.clone();
        let cancelled = next.cancelled;
        let remaining = next.deadline.saturating_duration_since(Instant::now()).as_secs_f32();
        up_next_card(app, ui, rect, &title, thumb.as_deref(), cancelled, remaining, actions);
        return false;
    }

    let finished = playback.course_finished;
    let course_id = playback.course_id;
    let course_title = playback.payload.course_title.clone();
    let words = vocab(app);
    overlay_card(ui, rect, 520.0, "ended", |ui| {
        if finished {
            icon_disc(ui, icons_fill::CHECK_CIRCLE, theme::SUCCESS, true);
            ui.add_space(18.0);
            centered_text(ui, words.finished(), font(29.0, Weight::Display), Color32::WHITE, 500.0);
            ui.add_space(8.0);
            centered_text(ui, &course_title, font(16.0, Weight::Medium), theme::TEXT_2, 470.0);
            ui.add_space(26.0);
            centered_buttons(ui, "finished", |ui| {
                if widgets::pill_sized(ui, None, "Ir a la biblioteca", ButtonKind::Primary, 42.0).clicked() {
                    actions.push(Action::GoHome);
                }
                if widgets::pill_sized(ui, None, words.see(), ButtonKind::Secondary, 42.0).clicked() {
                    actions.push(Action::Leave);
                }
            });
        } else {
            icon_disc(ui, icons::FLAG_CHECKERED, theme::ACCENT, false);
            ui.add_space(18.0);
            centered_text(ui, words.last_reached(), font(25.0, Weight::Display), Color32::WHITE, 500.0);
            ui.add_space(8.0);
            centered_text(ui, words.unfinished_left(), font(15.0, Weight::Regular), theme::TEXT_2, 470.0);
            ui.add_space(24.0);
            centered_buttons(ui, "last", |ui| {
                if widgets::pill_sized(ui, Some(icons_fill::PLAY), "Ir a la pendiente", ButtonKind::Primary, 42.0).clicked() {
                    actions.push(Action::ContinueCourse(course_id));
                }
                if widgets::pill_sized(ui, None, words.back_to(), ButtonKind::Secondary, 42.0).clicked() {
                    actions.push(Action::Leave);
                }
            });
        }
    });
    true
}

#[allow(clippy::too_many_arguments)]
fn up_next_card(
    app: &mut OrganiCursosApp,
    ui: &mut Ui,
    rect: Rect,
    title: &str,
    thumb: Option<&str>,
    cancelled: bool,
    remaining: f32,
    actions: &mut Vec<Action>,
) {
    let card_w = 410.0_f32.min(rect.width() - 40.0);
    let card = Rect::from_min_size(
        pos2(rect.right() - card_w - 28.0, rect.bottom() - BOTTOM_CHROME - 20.0 - 172.0),
        vec2(card_w, 172.0),
    );
    let painter = ui.painter().clone();
    widgets::soft_shadow(&painter, card, 18, 1.0);
    painter.rect(
        card,
        CornerRadius::same(18),
        alpha(theme::BG_RAISED, 0.97),
        Stroke::new(1.0_f32, theme::STROKE_STRONG),
        StrokeKind::Inside,
    );
    let thumb_rect = Rect::from_min_size(card.min + vec2(16.0, 16.0), vec2(136.0, 76.5));
    match thumb.and_then(|p| app.artwork.get(p, ArtKind::Thumb)) {
        Some(texture) => widgets::paint_image_cover(
            &painter,
            thumb_rect,
            texture.id(),
            texture.size_vec2(),
            CornerRadius::same(10),
            Color32::WHITE,
        ),
        None => {
            painter.rect_filled(thumb_rect, CornerRadius::same(10), theme::SURFACE_HOVER);
            painter.text(thumb_rect.center(), Align2::CENTER_CENTER, icons::FILM_STRIP, font(24.0, Weight::Regular), theme::TEXT_3);
        }
    }
    let text_x = thumb_rect.right() + 14.0;
    let text_w = card.right() - text_x - 16.0;
    painter.text(pos2(text_x, card.top() + 18.0), Align2::LEFT_TOP, "A CONTINUACIÓN", font(11.5, Weight::Semibold), theme::TEXT_3);
    let g = widgets::galley_wrapped(ui, title, font(15.5, Weight::Semibold), theme::TEXT, text_w, 3);
    painter.galley(pos2(text_x, card.top() + 38.0), g, theme::TEXT);

    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(card.left() + 16.0, card.bottom() - 60.0),
                pos2(card.right() - 16.0, card.bottom() - 14.0),
            ))
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 8.0;
    if cancelled {
        if widgets::pill_sized(&mut row, Some(icons_fill::PLAY), "Reproducir", ButtonKind::Primary, 38.0).clicked() {
            actions.push(Action::PlayUpNextNow);
        }
        if widgets::pill_sized(&mut row, Some(icons::ARROW_COUNTER_CLOCKWISE), "Repetir", ButtonKind::Ghost, 38.0).clicked() {
            actions.push(Action::Replay);
        }
    } else {
        let (ring_rect, _) = row.allocate_exact_size(vec2(38.0, 38.0), Sense::hover());
        let total = UP_NEXT_SECONDS as f32;
        widgets::ring(row.painter(), ring_rect.center(), 15.0, 3.0, 1.0 - remaining / total, theme::ACCENT, alpha(Color32::WHITE, 0.12));
        row.painter().text(
            ring_rect.center(),
            Align2::CENTER_CENTER,
            format!("{}", remaining.ceil().max(0.0) as i64),
            font(13.0, Weight::Semibold),
            theme::TEXT,
        );
        if widgets::pill_sized(&mut row, Some(icons_fill::PLAY), "Ahora", ButtonKind::Primary, 38.0).clicked() {
            actions.push(Action::PlayUpNextNow);
        }
        if widgets::pill_sized(&mut row, None, "Cancelar", ButtonKind::Ghost, 38.0).clicked() {
            actions.push(Action::CancelUpNext);
        }
    }
}

// ── Side panel ────────────────────────────────────────────────────────────────────────────

fn side_panel(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    // Borrow the outline out of the app for the frame (no per-frame clone of the course).
    let Some(detail) = app.course.take() else {
        return;
    };
    side_panel_content(app, ui, &detail, actions);
    app.course = Some(detail);
}

fn side_panel_content(app: &mut OrganiCursosApp, ui: &mut Ui, detail: &CourseDetail, actions: &mut Vec<Action>) {
    let Some(playback) = app.playback.as_ref() else {
        return;
    };
    let current_id = playback.lesson_id;
    let total: usize = detail.sections.iter().map(|s| s.lessons.len()).sum();
    let done = detail
        .sections
        .iter()
        .flat_map(|s| s.lessons.iter())
        .filter(|l| l.completed)
        .count();

    let title = widgets::galley_wrapped(ui, &detail.card.title, font(16.5, Weight::Semibold), theme::TEXT, ui.available_width(), 2);
    let (r, _) = ui.allocate_exact_size(title.size(), Sense::hover());
    ui.painter().galley(r.min, title, theme::TEXT);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let (bar, _) = ui.allocate_exact_size(vec2(110.0, 12.0), Sense::hover());
        let bar = Rect::from_center_size(bar.center(), vec2(bar.width(), 4.0));
        widgets::progress_bar(ui.painter(), bar, done as f32 / total.max(1) as f32, theme::ACCENT, alpha(Color32::WHITE, 0.12));
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(vocab(app).seen(done, total))
                .font(font(12.5, Weight::Medium))
                .color(theme::TEXT_3),
        );
    });
    ui.add_space(14.0);

    let materials: Vec<LessonAssetRecord> = playback
        .payload
        .assets
        .iter()
        .chain(detail.assets.iter().filter(|a| a.lesson_id.is_none()))
        .filter(|a| super::course::is_material(a))
        .cloned()
        .collect();
    let notes_count = playback.payload.notes.len() + playback.payload.bookmarks.len();
    let notes_label = if notes_count > 0 {
        format!("Notas · {notes_count}")
    } else {
        "Notas".to_string()
    };
    let mut tabs: Vec<(SideTab, String)> = vec![
        (SideTab::Lessons, vocab(app).tab().to_string()),
        (SideTab::Notes, notes_label),
    ];
    if !materials.is_empty() {
        tabs.push((SideTab::Materials, format!("Materiales · {}", materials.len())));
    }
    let tab = if tabs.iter().any(|(t, _)| *t == app.player_ui.side_tab) {
        app.player_ui.side_tab
    } else {
        SideTab::Lessons
    };
    let selected = tabs.iter().position(|(t, _)| *t == tab).unwrap_or(0);
    let labels: Vec<&str> = tabs.iter().map(|(_, l)| l.as_str()).collect();
    if let Some(index) = widgets::segmented(ui, Id::new("player-tabs"), &labels, selected) {
        actions.push(Action::SetTab(tabs[index].0));
    }
    ui.add_space(12.0);

    match tab {
        SideTab::Lessons => lessons_tab(app, ui, detail, current_id, actions),
        SideTab::Notes => notes_tab(app, ui, actions),
        SideTab::Materials => {
            egui::ScrollArea::vertical()
                .id_salt("player-materials")
                .auto_shrink(false)
                .show(ui, |ui| {
                    for asset in &materials {
                        material_row(ui, asset, actions);
                    }
                });
        }
    }
}

fn material_row(ui: &mut Ui, asset: &LessonAssetRecord, actions: &mut Vec<Action>) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(response.id.with("h"), response.hovered(), 0.12);
    let painter = ui.painter();
    if hover > 0.0 {
        painter.rect_filled(rect, CornerRadius::same(10), alpha(Color32::WHITE, 0.06 * hover));
    }
    painter.text(
        pos2(rect.left() + 16.0, rect.center().y),
        Align2::CENTER_CENTER,
        super::course::material_icon(&asset.asset_kind),
        font(17.0, Weight::Regular),
        theme::ACCENT,
    );
    widgets::text_line(ui, pos2(rect.left() + 36.0, rect.center().y - 9.0), &asset.title, font(13.5, Weight::Regular), theme::TEXT, rect.width() - 46.0);
    if response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(&asset.relative_path)
        .clicked()
    {
        actions.push(Action::OpenFile(asset.absolute_path.clone()));
    }
}

fn lessons_tab(app: &mut OrganiCursosApp, ui: &mut Ui, detail: &CourseDetail, current_id: i64, actions: &mut Vec<Action>) {
    let scroll_to = std::mem::take(&mut app.player_ui.scroll_to_current);
    let position = app.player.position();
    let playing = app.player.is_playing();
    egui::ScrollArea::vertical()
        .id_salt("player-lessons")
        .auto_shrink(false)
        .show(ui, |ui| {
            let multi = detail.sections.len() > 1;
            let mut number = 0;
            for section in &detail.sections {
                if multi {
                    ui.add_space(8.0);
                    let g = widgets::galley_wrapped(ui, &section.title.to_uppercase(), font(11.5, Weight::Semibold), theme::TEXT_3, ui.available_width() - 12.0, 1);
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), g.size().y + 10.0), Sense::hover());
                    ui.painter().galley(pos2(r.left() + 8.0, r.top() + 4.0), g, theme::TEXT_3);
                }
                for lesson in &section.lessons {
                    number += 1;
                    let is_current = lesson.id == current_id;
                    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click());
                    if is_current && scroll_to {
                        ui.scroll_to_rect(rect, Some(Align::Center));
                    }
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let hover = ui.ctx().animate_bool_with_time(response.id.with("h"), response.hovered(), 0.1);
                    let painter = ui.painter();
                    if is_current {
                        painter.rect_filled(rect, CornerRadius::same(10), alpha(theme::ACCENT, 0.16));
                    } else if hover > 0.0 {
                        painter.rect_filled(rect, CornerRadius::same(10), alpha(Color32::WHITE, 0.05 * hover));
                    }
                    let status = pos2(rect.left() + 20.0, rect.center().y);
                    let duration = lesson.duration_seconds.unwrap_or(0).max(0) as f64;
                    if is_current {
                        // Little equalizer: "this is playing".
                        let t = ui.input(|i| i.time) as f32;
                        for k in 0..3 {
                            let phase = t * 6.0 + k as f32 * 1.7;
                            let h = if playing { 5.0 + 6.0 * (0.5 + 0.5 * phase.sin()) } else { 5.0 };
                            let x = status.x - 7.0 + k as f32 * 5.0;
                            painter.rect_filled(
                                Rect::from_min_max(pos2(x, status.y + 6.0 - h), pos2(x + 3.0, status.y + 6.0)),
                                CornerRadius::same(1),
                                theme::ACCENT,
                            );
                        }
                        if playing {
                            ui.ctx().request_repaint_after(Duration::from_millis(60));
                        }
                    } else if hover > 0.5 {
                        painter.text(status, Align2::CENTER_CENTER, icons_fill::PLAY, theme::icon_font(15.0, true), theme::TEXT);
                    } else if lesson.completed {
                        painter.text(status, Align2::CENTER_CENTER, icons_fill::CHECK_CIRCLE, theme::icon_font(19.0, true), theme::SUCCESS);
                    } else if lesson.progress_seconds > 5 && duration > 0.0 {
                        widgets::ring(painter, status, 8.0, 2.0, (lesson.progress_seconds as f64 / duration) as f32, theme::ACCENT, alpha(Color32::WHITE, 0.14));
                    } else {
                        painter.text(status, Align2::CENTER_CENTER, number.to_string(), font(12.5, Weight::Medium), theme::TEXT_3);
                    }
                    let right = if is_current && duration > 0.0 {
                        format!("{} / {}", widgets::format_clock(position), widgets::format_clock(duration))
                    } else if duration > 0.0 {
                        widgets::format_clock(duration)
                    } else {
                        String::new()
                    };
                    let rg = widgets::galley(ui, right, font(12.0, Weight::Regular), theme::TEXT_3);
                    let text_w = rect.width() - 52.0 - rg.size().x - 10.0;
                    let color = if lesson.completed && !is_current { theme::TEXT_2 } else { theme::TEXT };
                    let weight = if is_current { Weight::Semibold } else { Weight::Regular };
                    let g = widgets::galley_wrapped(ui, &lesson.title, font(13.5, weight), color, text_w, 2);
                    let painter = ui.painter();
                    painter.galley(pos2(rect.left() + 40.0, rect.center().y - g.size().y / 2.0), g, color);
                    painter.galley(pos2(rect.right() - rg.size().x - 10.0, rect.center().y - rg.size().y / 2.0), rg, theme::TEXT_3);
                    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() && !is_current {
                        actions.push(Action::PlayLesson(lesson.id));
                    }
                }
            }
            ui.add_space(12.0);
        });
}

fn notes_tab(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let position = app.player.position();
    let hint = format!("Escribe una nota en {}…", widgets::format_clock(position));
    Frame::new()
        .fill(alpha(Color32::WHITE, 0.05))
        .stroke(Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.08)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let response = ui.add(
                egui::TextEdit::multiline(&mut app.player_ui.note_draft)
                    .hint_text(egui::RichText::new(hint).color(theme::TEXT_3))
                    .font(font(14.0, Weight::Regular))
                    .frame(false)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            // Enter saves, Shift+Enter makes a new line.
            let submit = response.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift);
            if submit {
                let text = app.player_ui.note_draft.trim().to_string();
                if !text.is_empty() {
                    actions.push(Action::AddNote(text));
                }
                app.player_ui.note_draft.clear();
            }
            ui.horizontal(|ui| {
                if widgets::pill_sized(ui, Some(icons::BOOKMARK_SIMPLE), "Marcador", ButtonKind::Ghost, 32.0)
                    .on_hover_text("Guardar este momento sin escribir nada (B)")
                    .clicked()
                {
                    actions.push(Action::AddBookmark);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let enabled = !app.player_ui.note_draft.trim().is_empty();
                    let kind = if enabled { ButtonKind::Primary } else { ButtonKind::Secondary };
                    if widgets::pill_sized(ui, None, "Guardar", kind, 32.0).clicked() && enabled {
                        actions.push(Action::AddNote(app.player_ui.note_draft.trim().to_string()));
                        app.player_ui.note_draft.clear();
                    }
                });
            });
        });
    ui.add_space(12.0);

    let Some(playback) = app.playback.as_ref() else {
        return;
    };
    struct Entry {
        at: Option<i64>,
        text: String,
        is_mark: bool,
        delete: Action,
    }
    let mut entries: Vec<Entry> = playback
        .payload
        .notes
        .iter()
        .map(|n| Entry {
            at: n.timestamp_seconds,
            text: n.body.clone(),
            is_mark: false,
            delete: Action::DeleteNote(n.id),
        })
        .chain(playback.payload.bookmarks.iter().map(|b| Entry {
            at: Some(b.timestamp_seconds),
            text: b.label.clone().unwrap_or_else(|| "Marcador".to_string()),
            is_mark: true,
            delete: Action::DeleteBookmark(b.id),
        }))
        .collect();
    entries.sort_by_key(|e| e.at.unwrap_or(-1));
    if entries.is_empty() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(icons::NOTE_PENCIL).font(font(28.0, Weight::Regular)).color(theme::TEXT_3));
            ui.add_space(6.0);
            centered_text(
                ui,
                "Tus notas quedan ligadas al minuto exacto del video. Haz clic en el tiempo para volver a ese momento.",
                font(13.0, Weight::Regular),
                theme::TEXT_3,
                280.0,
            );
        });
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("player-notes")
        .auto_shrink(false)
        .show(ui, |ui| {
            for entry in entries {
                let width = ui.available_width();
                let text_color = if entry.is_mark { theme::TEXT_2 } else { theme::TEXT };
                let text_g = widgets::galley_wrapped(ui, &entry.text, font(13.5, Weight::Regular), text_color, width - 104.0, 8);
                let height = text_g.size().y.max(22.0) + 20.0;
                let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
                let hovered = response.hovered();
                let painter = ui.painter().clone();
                if hovered {
                    painter.rect_filled(rect, CornerRadius::same(10), alpha(Color32::WHITE, 0.04));
                }
                if let Some(at) = entry.at {
                    let chip = Rect::from_min_size(rect.min + vec2(6.0, 9.0), vec2(62.0, 24.0));
                    let chip_resp = ui.interact(chip, response.id.with("chip"), Sense::click());
                    let fill = if chip_resp.hovered() { 0.32 } else { 0.18 };
                    painter.rect_filled(chip, CornerRadius::same(12), alpha(theme::ACCENT, fill));
                    let label = if entry.is_mark {
                        format!("{} {}", icons::BOOKMARK_SIMPLE, widgets::format_clock(at as f64))
                    } else {
                        widgets::format_clock(at as f64)
                    };
                    painter.text(chip.center(), Align2::CENTER_CENTER, label, font(11.5, Weight::Semibold), theme::TEXT);
                    if chip_resp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Ir a este momento")
                        .clicked()
                    {
                        actions.push(Action::Seek(at as f64));
                    }
                }
                painter.galley(rect.min + vec2(78.0, 11.0), text_g, text_color);
                if hovered {
                    let del = Rect::from_center_size(pos2(rect.right() - 14.0, rect.top() + 21.0), vec2(24.0, 24.0));
                    let del_resp = ui.interact(del, response.id.with("del"), Sense::click());
                    let color = if del_resp.hovered() { theme::DANGER } else { theme::TEXT_3 };
                    painter.text(del.center(), Align2::CENTER_CENTER, icons::TRASH, font(15.0, Weight::Regular), color);
                    if del_resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text("Eliminar").clicked() {
                        actions.push(entry.delete);
                    }
                }
            }
        });
}

// ── Actions ───────────────────────────────────────────────────────────────────────────────

fn apply(app: &mut OrganiCursosApp, actions: Vec<Action>) {
    for action in actions {
        match action {
            Action::TogglePlay => {
                let status = app.player.status();
                if matches!(status, PlayerStatus::MediaLost { .. } | PlayerStatus::Error(_) | PlayerStatus::NoEngine) {
                    continue;
                }
                let was_playing = app.player.is_playing() || (app.player.is_loading() && app.player.wants_to_play());
                if status == PlayerStatus::Ended {
                    // Play after the end = watch it again.
                    reopen_if_ended(app);
                }
                app.player.toggle_play_pause();
                let icon = if was_playing { icons_fill::PAUSE } else { icons_fill::PLAY };
                app.player_ui.flash(icon, None);
            }
            Action::Seek(at) => seek_to(app, at),
            Action::SeekFraction(fraction) => {
                let duration = app.player.duration_seconds();
                if duration > 0.0 {
                    seek_to(app, duration * fraction);
                }
            }
            Action::SeekRelative(delta) => {
                reopen_if_ended(app);
                app.player.seek_relative(delta);
                let icon = if delta < 0.0 { icons::ARROW_COUNTER_CLOCKWISE } else { icons::ARROW_CLOCKWISE };
                let sign = if delta < 0.0 { "−" } else { "+" };
                app.player_ui.flash(icon, Some(format!("{sign}{} s", delta.abs() as i64)));
            }
            Action::SetVolume(value) => set_volume(app, value, false),
            Action::VolumeStep(step) => {
                let base = if app.player.is_muted() { 0.0 } else { app.player.volume() };
                set_volume(app, (base + step).clamp(0.0, 1.0), true);
            }
            Action::ToggleMute => {
                app.player.toggle_mute();
                let icon = if app.player.is_muted() { icons::SPEAKER_X } else { icons::SPEAKER_HIGH };
                app.player_ui.flash(icon, None);
            }
            Action::SetSpeed(value) => set_speed(app, value),
            Action::SpeedStep(direction) => {
                let current = app.player.speed();
                let target = if direction < 0 {
                    SPEEDS.iter().rev().find(|s| **s < current - 0.01).copied().unwrap_or(SPEEDS[0])
                } else {
                    SPEEDS.iter().find(|s| **s > current + 0.01).copied().unwrap_or(SPEEDS[SPEEDS.len() - 1])
                };
                set_speed(app, target);
            }
            Action::SyncNudge(delta) => {
                app.sync.nudge(&mut app.settings, &mut app.player, delta);
                app.mark_settings_dirty();
                let total = app.sync.total_ms(&app.settings);
                app.player_ui.flash(icons::TIMER, Some(format!("Sincronía {}", format_ms(total))));
            }
            Action::SyncReset => {
                app.sync.set_trim(&mut app.settings, &mut app.player, 0);
                app.mark_settings_dirty();
                let total = app.sync.total_ms(&app.settings);
                app.player_ui.flash(icons::TIMER, Some(format!("Sincronía {}", format_ms(total))));
            }
            Action::SyncAuto(on) => {
                app.settings.auto_audio_sync = on;
                app.sync.apply_now(&app.settings, &mut app.player);
                app.mark_settings_dirty();
            }
            Action::ToggleSubtitles => {
                if app.player.has_subtitles() {
                    app.player.subtitles_enabled = !app.player.subtitles_enabled;
                    app.settings.subtitles_enabled = app.player.subtitles_enabled;
                    app.mark_settings_dirty();
                    let text = if app.player.subtitles_enabled { "Subtítulos activados" } else { "Subtítulos desactivados" };
                    app.player_ui.flash(icons::CLOSED_CAPTIONING, Some(text.to_string()));
                }
            }
            Action::ToggleFullscreen => {
                app.player_ui.fullscreen = !app.player_ui.fullscreen;
                app.player_ui.poke();
            }
            Action::TogglePanel => {
                app.settings.side_panel_open = !app.settings.side_panel_open;
                app.player_ui.scroll_to_current = true;
                app.mark_settings_dirty();
            }
            Action::Next => app.play_next(),
            Action::Previous => app.play_previous(),
            Action::Leave => app.leave_player(),
            Action::PlayLesson(id) => app.play_lesson(id, StartMode::Resume),
            Action::PlayUpNextNow => {
                let next = app.playback.as_ref().and_then(|p| p.up_next.as_ref()).map(|n| n.lesson_id);
                if let Some(id) = next {
                    app.play_lesson(id, StartMode::Resume);
                }
            }
            Action::CancelUpNext => {
                if let Some(next) = app.playback.as_mut().and_then(|p| p.up_next.as_mut()) {
                    next.cancelled = true;
                }
            }
            Action::Replay => {
                if let Some(id) = app.playback.as_ref().map(|p| p.lesson_id) {
                    app.play_lesson(id, StartMode::FromStart);
                }
            }
            Action::GoHome => app.go_home(),
            Action::ContinueCourse(id) => app.continue_course(id),
            Action::Reanalyze => {
                let library = app
                    .playback
                    .as_ref()
                    .and_then(|p| app.course_card(p.course_id))
                    .map(|c| c.library_id);
                if let Some(library_id) = library {
                    app.reindex_library(library_id);
                    app.toast(
                        icons::ARROWS_CLOCKWISE,
                        theme::ACCENT,
                        "Buscando el archivo… seguirá solo cuando aparezca",
                    );
                }
            }
            Action::ExternalPlayer => {
                if let Some(path) = app.playback.as_ref().map(|p| p.payload.lesson.absolute_path.clone()) {
                    let at = match app.player.status() {
                        PlayerStatus::MediaLost { at } => at,
                        _ => app.player.position(),
                    };
                    app.player.pause();
                    if let Err(err) = app.player.open_in_external_player(std::path::Path::new(&path), at) {
                        app.toast(icons::WARNING, theme::DANGER, format!("No se pudo abrir: {err}"));
                    }
                }
            }
            Action::AddNote(text) => add_note(app, text),
            Action::UseFrameAsCover => app.use_frame_as_cover(),
            Action::AddBookmark => add_bookmark(app),
            Action::DeleteNote(id) => {
                if app.db.delete_note(id).is_ok() {
                    reload_annotations(app);
                }
            }
            Action::DeleteBookmark(id) => {
                if app.db.delete_bookmark(id).is_ok() {
                    reload_annotations(app);
                }
            }
            Action::OpenFile(path) => {
                app.player.pause();
                app.open_file(&path);
            }
            Action::SetTab(tab) => app.player_ui.side_tab = tab,
        }
    }
}

fn seek_to(app: &mut OrganiCursosApp, at: f64) {
    reopen_if_ended(app);
    app.player.seek(at);
    app.player_ui.poke();
    app.save_progress(false);
}

fn set_volume(app: &mut OrganiCursosApp, value: f32, announce: bool) {
    app.player.set_volume(value);
    if app.player.is_muted() && value > 0.0 {
        app.player.toggle_mute();
    }
    if announce {
        let icon = if value <= 0.001 { icons::SPEAKER_X } else { icons::SPEAKER_HIGH };
        app.player_ui.flash(icon, Some(format!("Volumen {:.0} %", value * 100.0)));
    }
    app.settings.playback_volume = value as f64;
    app.mark_settings_dirty();
}

fn set_speed(app: &mut OrganiCursosApp, value: f64) {
    app.player.set_speed(value);
    let label = if (value - 1.0).abs() < 0.01 {
        "Velocidad normal".to_string()
    } else {
        format!("Velocidad {}", format_speed(value))
    };
    app.player_ui.flash(icons::GAUGE, Some(label));
    app.settings.playback_speed = value;
    app.mark_settings_dirty();
}

/// Seeking (or pressing play) after the end restarts playback instead of staying on "ended".
fn reopen_if_ended(app: &mut OrganiCursosApp) {
    if app.player.status() == PlayerStatus::Ended {
        if let Some(playback) = app.playback.as_mut() {
            playback.up_next = None;
            playback.course_finished = false;
            playback.ended_handled = false;
        }
    }
}

fn add_note(app: &mut OrganiCursosApp, text: String) {
    let Some(playback) = app.playback.as_ref() else {
        return;
    };
    let input = NoteMutationInput {
        note_id: None,
        course_id: Some(playback.course_id),
        lesson_id: Some(playback.lesson_id),
        timestamp_seconds: Some(app.player.position().floor() as i64),
        body: text,
    };
    match app.db.create_or_update_note(input) {
        Ok(_) => reload_annotations(app),
        Err(err) => app.toast(icons::WARNING, theme::DANGER, format!("No se pudo guardar la nota: {err}")),
    }
}

fn add_bookmark(app: &mut OrganiCursosApp) {
    let Some(playback) = app.playback.as_ref() else {
        return;
    };
    let at = app.player.position().floor() as i64;
    let lesson_id = playback.lesson_id;
    let duplicate = playback.payload.bookmarks.iter().any(|b| (b.timestamp_seconds - at).abs() <= 2);
    if duplicate {
        app.toast(icons::BOOKMARK_SIMPLE, theme::ACCENT, "Ya tienes un marcador en este momento");
        return;
    }
    let input = BookmarkMutationInput {
        lesson_id,
        timestamp_seconds: at,
        label: None,
    };
    match app.db.create_bookmark(input) {
        Ok(_) => {
            reload_annotations(app);
            app.toast(
                icons::BOOKMARK_SIMPLE,
                theme::ACCENT,
                format!("Marcador guardado en {}", widgets::format_clock(at as f64)),
            );
        }
        Err(err) => app.toast(icons::WARNING, theme::DANGER, format!("No se pudo guardar el marcador: {err}")),
    }
}

fn reload_annotations(app: &mut OrganiCursosApp) {
    let Some((lesson_id, course_id)) = app.playback.as_ref().map(|p| (p.lesson_id, p.course_id)) else {
        return;
    };
    if let Ok(fresh) = app.db.get_lesson_player_payload(lesson_id) {
        if let Some(playback) = app.playback.as_mut() {
            playback.payload.notes = fresh.notes;
            playback.payload.bookmarks = fresh.bookmarks;
        }
    }
    app.saver.touch_course(course_id, false);
}
