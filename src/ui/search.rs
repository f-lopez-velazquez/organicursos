//! Quick search (Ctrl+K). Courses appear instantly while typing; lessons, subtitles, materials
//! and notes arrive a moment later from the full-text index. With an empty box it offers what
//! the user most likely wants: the courses they are in the middle of.

use std::collections::HashSet;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Id, Key, Margin, Modifiers, Pos2, Rect,
    Sense, Stroke, Ui,
};
use egui_phosphor::regular as icons;

use crate::indexing::text::{fold, natural_cmp};
use crate::models::{CourseCard, SearchFilters, SearchInput, SearchResult};
use crate::search::run_hybrid_search;
use crate::ui::artwork::ArtKind;
use crate::ui::theme::{self, alpha, font, Weight};
use crate::ui::vocab::Vocab;
use crate::ui::widgets;
use crate::ui::{OrganiCursosApp, StartMode};

const DEBOUNCE: Duration = Duration::from_millis(140);
const ROW_HEIGHT: f32 = 54.0;

type SearchReply = (u64, String, Vec<SearchResult>);

pub(crate) struct SearchState {
    open: bool,
    query: String,
    selected: usize,
    focus_pending: bool,
    scroll_to_selected: bool,
    last_pointer: Option<Pos2>,
    changed_at: Option<Instant>,
    sent_query: String,
    seq: u64,
    in_flight: bool,
    remote: Vec<SearchResult>,
    remote_query: String,
    tx: Sender<SearchReply>,
    rx: Receiver<SearchReply>,
}

impl Default for SearchState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            open: false,
            query: String::new(),
            selected: 0,
            focus_pending: false,
            scroll_to_selected: false,
            last_pointer: None,
            changed_at: None,
            sent_query: String::new(),
            seq: 0,
            in_flight: false,
            remote: Vec::new(),
            remote_query: String::new(),
            tx,
            rx,
        }
    }
}

impl SearchState {
    pub fn open(&mut self) {
        if self.open {
            self.focus_pending = true;
            return;
        }
        self.open = true;
        self.query.clear();
        self.sent_query.clear();
        self.remote.clear();
        self.remote_query.clear();
        self.selected = 0;
        self.focus_pending = true;
        self.last_pointer = None;
    }

    pub fn toggle(&mut self) {
        if self.open {
            self.open = false;
        } else {
            self.open();
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    #[cfg(debug_assertions)]
    pub fn close(&mut self) {
        self.open = false;
    }

    #[cfg(debug_assertions)]
    pub fn set_query(&mut self, query: &str) {
        self.query = query.to_string();
        self.changed_at = Some(Instant::now() - DEBOUNCE);
        self.selected = 0;
    }

    /// Receives finished searches and starts a new one once typing pauses.
    fn pump(&mut self, app_db: &std::sync::Arc<crate::db::Database>, ctx: &egui::Context) {
        while let Ok((seq, query, results)) = self.rx.try_recv() {
            if seq == self.seq {
                self.remote = results;
                self.remote_query = query;
                self.in_flight = false;
            }
        }
        let query = self.query.trim().to_string();
        if query == self.sent_query {
            return;
        }
        if query.chars().count() < 2 {
            self.sent_query = query;
            self.remote.clear();
            self.remote_query.clear();
            self.in_flight = false;
            return;
        }
        let waited = self.changed_at.map(|t| t.elapsed()).unwrap_or(DEBOUNCE);
        if waited < DEBOUNCE {
            ctx.request_repaint_after(DEBOUNCE - waited + Duration::from_millis(5));
            return;
        }
        self.seq += 1;
        self.sent_query = query.clone();
        self.in_flight = true;
        let seq = self.seq;
        let tx = self.tx.clone();
        let db = app_db.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let input = SearchInput {
                query: query.clone(),
                limit: Some(40),
                filters: SearchFilters::default(),
            };
            let results = run_hybrid_search(&db, &input).unwrap_or_default();
            let _ = tx.send((seq, query, results));
            ctx.request_repaint();
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Target {
    Continue(i64),
    Course(i64),
    Lesson(i64),
    Asset(i64),
    Note(i64),
}

struct Hit {
    target: Target,
    group: &'static str,
    icon: &'static str,
    title: String,
    detail: String,
    /// Full-text excerpt with matches wrapped in [brackets].
    snippet: Option<String>,
    course: Option<CourseCard>,
    progress: Option<f32>,
}

pub(super) fn show(app: &mut OrganiCursosApp, ctx: &egui::Context) {
    if !app.search.open {
        return;
    }
    let db = app.db.clone();
    app.search.pump(&db, ctx);
    let hits = collect_hits(app);
    if app.search.selected >= hits.len() {
        app.search.selected = hits.len().saturating_sub(1);
    }

    // Keys are taken before the text field sees them so the caret does not jump around.
    let (up, down, enter, escape) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::ArrowUp),
            i.consume_key(Modifiers::NONE, Key::ArrowDown),
            i.consume_key(Modifiers::NONE, Key::Enter),
            i.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    if down && !hits.is_empty() {
        app.search.selected = (app.search.selected + 1) % hits.len();
        app.search.scroll_to_selected = true;
    }
    if up && !hits.is_empty() {
        app.search.selected = (app.search.selected + hits.len() - 1) % hits.len();
        app.search.scroll_to_selected = true;
    }
    let mut activate: Option<Target> = None;
    if enter {
        activate = hits.get(app.search.selected).map(|h| h.target);
    }
    let mut close = escape;

    let screen = ctx.screen_rect();
    let width = (screen.width() - 48.0).min(660.0);
    let list_max = (screen.height() - 300.0).clamp(160.0, 460.0);
    let area = egui::Modal::default_area(Id::new("quick-search")).anchor(Align2::CENTER_TOP, vec2(0.0, (screen.height() * 0.12).clamp(40.0, 120.0)));
    let modal = egui::Modal::new(Id::new("quick-search"))
        .area(area)
        .frame(
            super::course::modal_frame()
                .inner_margin(Margin::same(0)),
        )
        .backdrop_color(Color32::from_black_alpha(140))
        .show(ctx, |ui| {
            ui.set_width(width);
            // ── Input ──────────────────────────────────────────────────────────────────────
            let input_rect = ui
                .horizontal(|ui| {
                    // Fix the row height first so the icon centres on the text, not above it.
                    ui.set_min_height(62.0);
                    ui.add_space(20.0);
                    ui.label(
                        egui::RichText::new(icons::MAGNIFYING_GLASS)
                            .font(font(20.0, Weight::Regular))
                            .color(theme::TEXT_2),
                    );
                    ui.add_space(6.0);
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut app.search.query)
                            .hint_text(
                                egui::RichText::new(Vocab::search_hint(app.courses.iter().any(CourseCard::is_series)))
                                    .color(theme::TEXT_3),
                            )
                            .font(font(17.0, Weight::Regular))
                            .text_color(theme::TEXT)
                            .frame(false)
                            .margin(Margin::symmetric(4, 20))
                            .desired_width(ui.available_width() - 56.0),
                    );
                    if app.search.focus_pending {
                        response.request_focus();
                        app.search.focus_pending = false;
                    }
                    if response.changed() {
                        app.search.changed_at = Some(Instant::now());
                        app.search.selected = 0;
                        app.search.scroll_to_selected = true;
                    }
                    let (spin, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                    if app.search.in_flight {
                        widgets::spinner(ui, spin.center(), 8.0, theme::TEXT_3);
                    }
                })
                .response
                .rect;
            let painter = ui.painter();
            painter.hline(
                input_rect.x_range(),
                input_rect.bottom(),
                Stroke::new(1.0_f32, theme::STROKE),
            );

            // ── Results ────────────────────────────────────────────────────────────────────
            let query = app.search.query.trim().to_string();
            if hits.is_empty() {
                ui.add_space(26.0);
                let message = if query.is_empty() {
                    "Escribe para buscar en todos tus cursos.".to_string()
                } else if app.search.in_flight || query.chars().count() < 2 {
                    "Buscando…".to_string()
                } else {
                    format!("Nada coincide con «{query}».")
                };
                ui.vertical_centered(|ui| {
                    ui.label(egui::RichText::new(message).font(font(14.0, Weight::Regular)).color(theme::TEXT_3));
                });
                ui.add_space(26.0);
            } else {
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .max_height(list_max)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let mut last_group = "";
                        for (index, hit) in hits.iter().enumerate() {
                            if hit.group != last_group {
                                last_group = hit.group;
                                ui.add_space(6.0);
                                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
                                ui.painter().text(
                                    pos2(r.left() + 22.0, r.center().y),
                                    Align2::LEFT_CENTER,
                                    hit.group.to_uppercase(),
                                    font(11.5, Weight::Semibold),
                                    theme::TEXT_3,
                                );
                            }
                            if let Some(target) = hit_row(app, ui, hit, index) {
                                activate = Some(target);
                            }
                        }
                        ui.add_space(8.0);
                    });
            }

            // ── Footer ─────────────────────────────────────────────────────────────────────
            let (footer, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
            let painter = ui.painter();
            painter.hline(footer.x_range(), footer.top(), Stroke::new(1.0_f32, theme::STROKE));
            let hints = [("↑↓", "moverte"), ("↵", "abrir"), ("esc", "cerrar")];
            let mut x = footer.left() + 22.0;
            for (key, label) in hints {
                let key_g = widgets::galley(ui, key, font(11.5, Weight::Semibold), theme::TEXT_2);
                let key_rect = Rect::from_min_size(
                    pos2(x, footer.center().y - 10.0),
                    vec2(key_g.size().x + 12.0, 20.0),
                );
                painter.rect_filled(key_rect, CornerRadius::same(5), alpha(Color32::WHITE, 0.07));
                painter.galley(key_rect.center() - key_g.size() / 2.0, key_g, theme::TEXT_2);
                let label_g = widgets::galley(ui, label, font(12.0, Weight::Regular), theme::TEXT_3);
                let label_pos = pos2(key_rect.right() + 6.0, footer.center().y - label_g.size().y / 2.0);
                let label_w = label_g.size().x;
                painter.galley(label_pos, label_g, theme::TEXT_3);
                x = key_rect.right() + 6.0 + label_w + 18.0;
            }
        });
    if modal.backdrop_response.clicked() {
        close = true;
    }

    if let Some(target) = activate {
        app.search.open = false;
        open_target(app, target);
    } else if close {
        app.search.open = false;
    }
}

fn hit_row(app: &mut OrganiCursosApp, ui: &mut Ui, hit: &Hit, index: usize) -> Option<Target> {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    let row = rect.shrink2(vec2(10.0, 2.0));
    if index == app.search.selected && app.search.scroll_to_selected {
        ui.scroll_to_rect(rect, None);
        app.search.scroll_to_selected = false;
    }
    // The mouse selects only when it actually moves, so a resting pointer does not fight
    // the arrow keys.
    if let Some(pointer) = ui.ctx().pointer_hover_pos() {
        if response.hovered() && app.search.last_pointer != Some(pointer) {
            app.search.selected = index;
        }
        app.search.last_pointer = Some(pointer);
    }
    if !ui.is_rect_visible(rect) {
        return response.clicked().then_some(hit.target);
    }
    let selected = index == app.search.selected;
    let painter = ui.painter().clone();
    if selected {
        painter.rect_filled(row, CornerRadius::same(12), alpha(theme::ACCENT, 0.16));
    }

    // Leading visual: course art for courses, an icon chip for everything else.
    let lead = Rect::from_min_size(pos2(row.left() + 12.0, row.center().y - 18.0), vec2(64.0, 36.0));
    let text_x;
    if let Some(course) = &hit.course {
        super::home::paint_cover(app, ui, &painter, lead, course, 7, 0.0, ArtKind::Cover);
        if let Some(progress) = hit.progress {
            let bar = Rect::from_min_size(pos2(lead.left() + 5.0, lead.bottom() - 6.0), vec2(lead.width() - 10.0, 3.0));
            widgets::progress_bar(&painter, bar, progress, theme::ACCENT, Color32::from_black_alpha(140));
        }
        text_x = lead.right() + 14.0;
    } else {
        let chip = Rect::from_center_size(pos2(row.left() + 30.0, row.center().y), vec2(36.0, 36.0));
        painter.rect_filled(chip, CornerRadius::same(10), alpha(Color32::WHITE, 0.06));
        painter.text(chip.center(), Align2::CENTER_CENTER, hit.icon, font(18.0, Weight::Regular), theme::TEXT_2);
        text_x = chip.right() + 14.0;
    }

    let trailing = if selected {
        match hit.target {
            Target::Continue(_) => "Continuar ↵",
            Target::Lesson(_) | Target::Note(_) => "Reproducir ↵",
            Target::Asset(_) => "Abrir ↵",
            Target::Course(_) if hit.course.as_ref().is_some_and(CourseCard::is_series) => "Ver serie ↵",
            Target::Course(_) => "Ver curso ↵",
        }
    } else {
        ""
    };
    let trailing_g = widgets::galley(ui, trailing, font(12.0, Weight::Medium), theme::TEXT_2);
    let text_w = row.right() - text_x - trailing_g.size().x - 22.0;

    let title_g = widgets::galley_wrapped(ui, &hit.title, font(14.5, Weight::Medium), theme::TEXT, text_w, 1);
    let second = match &hit.snippet {
        Some(snippet) => snippet_job(ui, &hit.detail, snippet, text_w),
        None => widgets::galley_wrapped(ui, &hit.detail, font(12.5, Weight::Regular), theme::TEXT_3, text_w, 1),
    };
    let total_h = title_g.size().y + 2.0 + second.size().y;
    let top = row.center().y - total_h / 2.0;
    painter.galley(pos2(text_x, top), title_g.clone(), theme::TEXT);
    painter.galley(pos2(text_x, top + title_g.size().y + 2.0), second, theme::TEXT_3);
    if selected {
        painter.galley(
            pos2(row.right() - trailing_g.size().x - 14.0, row.center().y - trailing_g.size().y / 2.0),
            trailing_g,
            theme::TEXT_2,
        );
    }
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .clicked()
        .then_some(hit.target)
}

/// "Course · …excerpt with **matches**…" on one line.
fn snippet_job(ui: &Ui, detail: &str, snippet: &str, width: f32) -> std::sync::Arc<egui::Galley> {
    let normal = TextFormat {
        font_id: font(12.5, Weight::Regular),
        color: theme::TEXT_3,
        ..Default::default()
    };
    let strong = TextFormat {
        font_id: font(12.5, Weight::Semibold),
        color: theme::TEXT,
        ..Default::default()
    };
    let mut job = LayoutJob::default();
    if !detail.is_empty() {
        job.append(&format!("{detail} · "), 0.0, normal.clone());
    }
    let clean = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut highlighted = false;
    let mut buffer = String::new();
    for ch in clean.chars() {
        match ch {
            '[' if !highlighted => {
                job.append(&buffer, 0.0, normal.clone());
                buffer.clear();
                highlighted = true;
            }
            ']' if highlighted => {
                job.append(&buffer, 0.0, strong.clone());
                buffer.clear();
                highlighted = false;
            }
            _ => buffer.push(ch),
        }
    }
    job.append(&buffer, 0.0, if highlighted { strong } else { normal });
    job.wrap = TextWrapping {
        max_width: width.max(10.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.fonts(|f| f.layout_job(job))
}

fn course_title(app: &OrganiCursosApp, course_id: Option<i64>) -> String {
    course_id
        .and_then(|id| app.course_card(id))
        .map(|c| c.title.clone())
        .unwrap_or_default()
}

fn strip_marks(text: &str) -> String {
    text.chars().filter(|c| *c != '[' && *c != ']').collect()
}

fn collect_hits(app: &OrganiCursosApp) -> Vec<Hit> {
    let query = app.search.query.trim();
    let mut hits = Vec::new();

    if query.is_empty() {
        let mut ongoing: Vec<&CourseCard> = app
            .courses
            .iter()
            .filter(|c| c.progress_percent > 0.0 && c.progress_percent < 99.5)
            .collect();
        ongoing.sort_by(|a, b| b.last_viewed_at.cmp(&a.last_viewed_at));
        for course in ongoing.into_iter().take(5) {
            hits.push(Hit {
                target: Target::Continue(course.id),
                group: "Seguir viendo",
                icon: icons::PLAY,
                title: course.title.clone(),
                detail: if course.is_available {
                    format!("{:.0} % visto", course.progress_percent)
                } else {
                    format!("{:.0} % visto · {}", course.progress_percent, offline_note(app, course))
                },
                snippet: None,
                course: Some(course.clone()),
                progress: Some((course.progress_percent / 100.0) as f32),
            });
        }
        return hits;
    }

    // Instant: course titles, accent-insensitive, every word must appear.
    let folded = fold(query);
    let tokens: Vec<&str> = folded.split_whitespace().collect();
    let mut local: Vec<(u8, &CourseCard)> = app
        .courses
        .iter()
        .filter_map(|course| {
            let hay = fold(&course.title);
            if !tokens.iter().all(|t| hay.contains(t)) {
                return None;
            }
            let rank = if hay.starts_with(folded.as_str()) {
                0
            } else if hay
                .split(|ch: char| !ch.is_alphanumeric())
                .any(|word| tokens.first().is_some_and(|t| word.starts_with(t)))
            {
                1
            } else {
                2
            };
            Some((rank, course))
        })
        .collect();
    local.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| natural_cmp(&a.1.title, &b.1.title)));
    let mut seen: HashSet<Target> = HashSet::new();
    let mut courses: Vec<Hit> = Vec::new();
    for (_, course) in local.into_iter().take(6) {
        seen.insert(Target::Course(course.id));
        courses.push(course_hit(app, course));
    }

    // Full text: only results for what is typed now (or a prefix of it while typing on).
    let remote_query = app.search.remote_query.trim();
    let usable = !remote_query.is_empty() && fold(query).starts_with(&fold(remote_query));
    let mut lessons = Vec::new();
    let mut assets = Vec::new();
    let mut notes = Vec::new();
    if usable {
        for result in &app.search.remote {
            match result.entity_type.as_str() {
                "course" => {
                    let target = Target::Course(result.entity_id);
                    if courses.len() < 8 && seen.insert(target) {
                        if let Some(course) = app.course_card(result.entity_id) {
                            courses.push(course_hit(app, course));
                        }
                    }
                }
                "lesson" => {
                    let lesson_id = result.lesson_id.unwrap_or(result.entity_id);
                    let target = Target::Lesson(lesson_id);
                    if lessons.len() < 8 && seen.insert(target) {
                        // Show the excerpt only when the match is inside the content
                        // (subtitles), not just the lesson name.
                        let plain = fold(&strip_marks(&result.snippet));
                        let snippet = (!plain.trim_start_matches('.').trim().starts_with(&fold(&result.title)))
                            .then(|| result.snippet.clone());
                        lessons.push(Hit {
                            target,
                            group: Vocab::lessons_group(app.courses.iter().any(CourseCard::is_series)),
                            icon: icons::PLAY_CIRCLE,
                            title: result.title.clone(),
                            detail: course_title(app, result.course_id),
                            snippet,
                            course: None,
                            progress: None,
                        });
                    }
                }
                "asset" => {
                    let target = Target::Asset(result.entity_id);
                    if assets.len() < 6 && seen.insert(target) {
                        assets.push(Hit {
                            target,
                            group: "Materiales",
                            icon: icons::FILE_TEXT,
                            title: result.title.clone(),
                            detail: course_title(app, result.course_id),
                            snippet: Some(result.snippet.clone()),
                            course: None,
                            progress: None,
                        });
                    }
                }
                "note" => {
                    let target = Target::Note(result.entity_id);
                    if notes.len() < 6 && seen.insert(target) {
                        notes.push(Hit {
                            target,
                            group: "Notas",
                            icon: icons::NOTE_PENCIL,
                            title: strip_marks(&result.snippet).trim().trim_matches('.').trim().to_string(),
                            detail: course_title(app, result.course_id),
                            snippet: None,
                            course: None,
                            progress: None,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    hits.extend(courses);
    hits.extend(lessons);
    hits.extend(assets);
    hits.extend(notes);
    hits
}

/// "MEDIA desconectada" or, for a nameless drive, "sin conexión".
fn offline_note(app: &OrganiCursosApp, course: &CourseCard) -> String {
    match app.drive_name(course) {
        Some(name) => format!("{name} desconectada"),
        None => "sin conexión".to_string(),
    }
}

fn course_hit(app: &OrganiCursosApp, course: &CourseCard) -> Hit {
    let lessons = Vocab::of(course).count(course.lesson_count);
    let detail = if !course.is_available {
        format!("{lessons} · {}", offline_note(app, course))
    } else if course.progress_percent >= 99.5 {
        format!("{lessons} · terminado")
    } else if course.progress_percent > 0.0 {
        format!("{lessons} · {:.0} % visto", course.progress_percent)
    } else {
        lessons
    };
    Hit {
        target: Target::Course(course.id),
        group: Vocab::courses_group(app.courses.iter().any(CourseCard::is_series)),
        icon: icons::BOOKS,
        title: course.title.clone(),
        detail,
        snippet: None,
        course: Some(course.clone()),
        progress: (course.progress_percent > 0.0).then_some((course.progress_percent / 100.0) as f32),
    }
}

fn open_target(app: &mut OrganiCursosApp, target: Target) {
    match target {
        Target::Continue(course_id) => app.continue_course(course_id),
        Target::Course(course_id) => app.open_course(course_id),
        Target::Lesson(lesson_id) => app.play_lesson(lesson_id, StartMode::Resume),
        Target::Asset(asset_id) => match app.db.asset_path(asset_id) {
            Ok(Some(path)) => app.open_file(&path),
            _ => app.toast(icons::WARNING, theme::WARNING, "Ese material ya no está en la biblioteca."),
        },
        Target::Note(note_id) => match app.db.note_anchor(note_id) {
            Ok(Some((Some(lesson_id), at))) => {
                let start = at.map(|t| (t as f64 - 2.0).max(0.0));
                match start {
                    Some(start) => app.play_lesson(lesson_id, StartMode::At(start)),
                    None => app.play_lesson(lesson_id, StartMode::Resume),
                }
            }
            _ => app.toast(icons::WARNING, theme::WARNING, "Esa nota ya no existe."),
        },
    }
}
