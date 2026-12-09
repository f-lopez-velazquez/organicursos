//! Library screen: continue hero, drive notices, filters and the course grid.

use std::cmp::Ordering;
use std::time::{Duration, Instant};

use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Layout, Margin, Rect,
    Sense, Stroke, StrokeKind, Ui, UiBuilder,
};
use egui_phosphor::{fill as icons_fill, regular as icons};

use crate::indexing::text::natural_cmp;
use crate::models::CourseCard;
use crate::storage::automount::human_size;
use crate::ui::artwork::{monogram, ArtKind};
use crate::ui::theme::{self, alpha, font, mix, Weight};
use crate::ui::vocab::Vocab;
use crate::ui::widgets::{self, ButtonKind};
use crate::ui::{Banner, HomeFilter, OrganiCursosApp, ToastAction};

const TOP_BAR_H: f32 = 64.0;

enum Action {
    OpenCourse(i64),
    Continue(i64),
    ToggleFavorite(i64),
    PickCover(i64),
    AutoCover(i64),
    Reindex(i64),
    Rename(i64, String),
    OpenFolder(String),
    MarkCourse(i64, bool),
    AddFolder(String),
    PickFolderIn(String),
    PickFolder,
    Dismiss(String),
    Donate,
    SupportLater,
    ResolveAmbiguity(i64, bool),
    KeepGuess(i64),
    Mount(String),
    Filter(HomeFilter),
    OpenSearch,
    OpenSettings,
}

pub(super) fn show(app: &mut OrganiCursosApp, ctx: &egui::Context) {
    let mut actions = Vec::new();
    egui::CentralPanel::default()
        .frame(Frame::NONE.fill(theme::BG))
        .show(ctx, |ui| {
            let panel = ui.max_rect();
            let output = egui::ScrollArea::vertical()
                .id_salt("home-scroll")
                .auto_shrink(false)
                .show(ui, |ui| {
                    content(app, ui, &mut actions);
                });
            let offset = output.state.offset.y;
            top_bar(app, ui, panel, offset, &mut actions);
        });
    drop_overlay(ctx);
    apply(app, actions);
}

fn side_margin(width: f32) -> f32 {
    if width > 1400.0 {
        56.0
    } else if width > 900.0 {
        40.0
    } else {
        24.0
    }
}

fn top_bar(app: &mut OrganiCursosApp, ui: &mut Ui, panel: Rect, offset: f32, actions: &mut Vec<Action>) {
    let rect = Rect::from_min_size(panel.min, vec2(panel.width(), TOP_BAR_H));
    let t = (offset / 48.0).clamp(0.0, 1.0);
    let painter = ui.painter();
    if t > 0.0 {
        painter.rect_filled(rect, CornerRadius::ZERO, alpha(theme::BG, 0.94 * t));
        painter.hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.06 * t)),
        );
    }
    let margin = side_margin(panel.width());
    let inner = Rect::from_min_max(
        pos2(rect.left() + margin, rect.top()),
        pos2(rect.right() - margin + 8.0, rect.bottom()),
    );
    let logo = app.logo(ui.ctx());
    let mut bar = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let (logo_rect, _) = bar.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
    bar.painter().add(
        egui::epaint::RectShape::filled(logo_rect, CornerRadius::same(7), Color32::WHITE)
            .with_texture(logo.id(), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))),
    );
    bar.add_space(6.0);
    bar.label(
        egui::RichText::new("OrganiCursos")
            .font(font(17.0, Weight::Semibold))
            .color(theme::TEXT),
    );
    bar.with_layout(Layout::right_to_left(Align::Center), |bar| {
        if widgets::icon_button(bar, icons::GEAR_SIX, 38.0, "Ajustes").clicked() {
            actions.push(Action::OpenSettings);
        }
        bar.add_space(2.0);
        if widgets::icon_button(bar, icons::PLUS, 38.0, "Agregar carpeta de cursos (Ctrl+O)").clicked() {
            actions.push(Action::PickFolder);
        }
        bar.add_space(8.0);
        if !app.courses.is_empty() && search_pill(bar).clicked() {
            actions.push(Action::OpenSearch);
        }
    });
}

fn search_pill(ui: &mut Ui) -> egui::Response {
    let width = 280.0_f32.min(ui.available_width() - 20.0).max(120.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 38.0), Sense::click());
    let t = ui
        .ctx()
        .animate_bool_with_time(response.id.with("h"), response.hovered(), 0.12);
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(19),
        alpha(Color32::WHITE, 0.06 + 0.04 * t),
        Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.07 + 0.05 * t)),
        StrokeKind::Inside,
    );
    painter.text(
        pos2(rect.left() + 16.0, rect.center().y),
        Align2::LEFT_CENTER,
        icons::MAGNIFYING_GLASS,
        font(16.0, Weight::Regular),
        theme::TEXT_3,
    );
    painter.text(
        pos2(rect.left() + 40.0, rect.center().y),
        Align2::LEFT_CENTER,
        "Buscar cursos y clases",
        font(14.0, Weight::Regular),
        theme::TEXT_3,
    );
    if width > 230.0 {
        let key = Rect::from_center_size(pos2(rect.right() - 30.0, rect.center().y), vec2(44.0, 22.0));
        painter.rect_filled(key, CornerRadius::same(6), alpha(Color32::WHITE, 0.07));
        painter.text(
            key.center(),
            Align2::CENTER_CENTER,
            "Ctrl K",
            font(11.5, Weight::Medium),
            theme::TEXT_3,
        );
    }
    response.on_hover_cursor(CursorIcon::Text)
}

fn content(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let width = ui.available_width();
    let margin = side_margin(width);

    let hero_course = hero_course(app);
    match hero_course {
        Some(course) => hero(app, ui, &course, actions),
        None => {
            ui.add_space(TOP_BAR_H + 16.0);
        }
    }

    let empty = app.libraries.is_empty() && app.jobs.is_empty() && app.courses.is_empty();
    if empty {
        onboarding(app, ui, actions);
        return;
    }

    let inner_width = width - margin * 2.0;
    ui.horizontal(|ui| {
        ui.add_space(margin);
        ui.vertical(|ui| {
            ui.set_width(inner_width);
            ui.spacing_mut().item_spacing.y = 12.0;
            jobs(app, ui);
            banners(app, ui, actions);
            library_section(app, ui, actions);
            ui.add_space(56.0);
        });
    });
}

/// Course shown in the hero: the one from the last session, otherwise the most recent one
/// in progress.
fn hero_course(app: &OrganiCursosApp) -> Option<CourseCard> {
    if let Some(course_id) = app.last_session.as_ref().and_then(|s| s.course_id) {
        if let Some(course) = app.course_card(course_id) {
            return Some(course.clone());
        }
    }
    app.courses
        .iter()
        .filter(|c| c.progress_percent > 0.0 && c.progress_percent < 99.5)
        .max_by(|a, b| a.last_viewed_at.cmp(&b.last_viewed_at))
        .cloned()
}

fn hero(app: &mut OrganiCursosApp, ui: &mut Ui, course: &CourseCard, actions: &mut Vec<Action>) {
    let width = ui.available_width();
    let margin = side_margin(width);
    let height = if width > 1100.0 { 470.0 } else { 430.0 };
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter().clone();

    // Backdrop: blurred cover, darkened, fading into the page.
    let cover_path = course.cover_path.clone().unwrap_or_default();
    let backdrop = app.artwork.get(&cover_path, ArtKind::Backdrop);
    match &backdrop {
        Some(texture) => widgets::paint_image_cover(
            &painter,
            rect,
            texture.id(),
            texture.size_vec2(),
            CornerRadius::ZERO,
            Color32::from_gray(150),
        ),
        None => {
            let fallback = app.artwork.fallback(ui.ctx(), &course.title);
            widgets::paint_image_cover(
                &painter,
                rect,
                fallback.id(),
                fallback.size_vec2(),
                CornerRadius::ZERO,
                Color32::from_gray(170),
            );
        }
    }
    widgets::horizontal_gradient(
        &painter,
        Rect::from_min_max(rect.min, pos2(rect.left() + width * 0.72, rect.bottom())),
        alpha(theme::BG, 0.92),
        alpha(theme::BG, 0.0),
    );
    widgets::vertical_gradient(
        &painter,
        Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + TOP_BAR_H + 30.0)),
        alpha(theme::BG, 0.55),
        alpha(theme::BG, 0.0),
    );
    widgets::vertical_gradient(
        &painter,
        Rect::from_min_max(pos2(rect.left(), rect.bottom() - 190.0), rect.max),
        alpha(theme::BG, 0.0),
        theme::BG,
    );

    let session = app.last_session.clone().filter(|s| s.course_id == Some(course.id));
    let show_cover = width > 980.0;
    let cover_w = if show_cover { (width * 0.34).clamp(340.0, 520.0) } else { 0.0 };
    let text_w = (width - margin * 2.0 - cover_w - 48.0).clamp(280.0, 640.0);
    let content_top = rect.top() + TOP_BAR_H + if width > 1100.0 { 60.0 } else { 44.0 };

    if show_cover {
        let cover_h = cover_w * 9.0 / 16.0;
        let cover_rect = Rect::from_min_size(
            pos2(rect.right() - margin - cover_w, content_top + 6.0),
            vec2(cover_w, cover_h),
        );
        widgets::soft_shadow(&painter, cover_rect, theme::RADIUS_LG, 1.0);
        paint_cover(app, ui, &painter, cover_rect, course, theme::RADIUS_LG, 0.0, ArtKind::CoverLarge);
        painter.rect_stroke(
            cover_rect,
            CornerRadius::same(theme::RADIUS_LG),
            Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.10)),
            StrokeKind::Inside,
        );
    }

    let text_rect = Rect::from_min_size(
        pos2(rect.left() + margin, content_top),
        vec2(text_w, rect.bottom() - content_top),
    );
    let mut col = ui.new_child(
        UiBuilder::new()
            .max_rect(text_rect)
            .layout(Layout::top_down(Align::Min)),
    );
    col.spacing_mut().item_spacing.y = 0.0;

    let kicker = if session.is_some() {
        "CONTINÚA DONDE LO DEJASTE"
    } else {
        "SIGUE APRENDIENDO"
    };
    col.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
        ui.painter().circle_filled(dot.center(), 3.5, theme::ACCENT);
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new(kicker)
                .font(font(12.0, Weight::Semibold))
                .color(theme::TEXT_2),
        );
    });
    col.add_space(14.0);
    let title_size = if width > 1100.0 { 40.0 } else { 32.0 };
    let title = widgets::galley_wrapped(&col, &course.title, font(title_size, Weight::Display), theme::TEXT, text_w, 2);
    let (title_rect, _) = col.allocate_exact_size(title.size(), Sense::hover());
    col.painter().galley(title_rect.min, title, theme::TEXT);
    col.add_space(10.0);

    if let Some(session) = &session {
        if let Some(lesson_title) = &session.lesson_title {
            let line = widgets::galley_wrapped(&col, lesson_title, font(17.0, Weight::Medium), theme::TEXT_2, text_w, 1);
            let (r, _) = col.allocate_exact_size(line.size(), Sense::hover());
            col.painter().galley(r.min, line, theme::TEXT_2);
        }
        col.add_space(16.0);
        let duration = session.duration_seconds.unwrap_or(0).max(0) as f64;
        if duration > 0.0 {
            let fraction = (session.current_time_seconds as f64 / duration).clamp(0.0, 1.0) as f32;
            col.horizontal(|ui| {
                let (bar, _) = ui.allocate_exact_size(vec2(220.0, 16.0), Sense::hover());
                let bar = Rect::from_center_size(bar.center(), vec2(bar.width(), 4.0));
                widgets::progress_bar(ui.painter(), bar, fraction, theme::ACCENT, alpha(Color32::WHITE, 0.16));
                ui.add_space(8.0);
                let remaining = (duration - session.current_time_seconds as f64).max(0.0);
                ui.label(
                    egui::RichText::new(format!("quedan {}", widgets::format_duration_long(remaining as i64)))
                        .font(font(13.0, Weight::Medium))
                        .color(theme::TEXT_2),
                );
            });
        }
    } else {
        let meta = format!(
            "{} · {} · {:.0} % completado",
            Vocab::of(course).count(course.lesson_count),
            widgets::format_duration_long(course.total_duration_seconds),
            course.progress_percent
        );
        col.label(egui::RichText::new(meta).font(font(15.0, Weight::Medium)).color(theme::TEXT_2));
    }
    col.add_space(26.0);

    col.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        if course.is_available {
            if widgets::pill_sized(ui, Some(icons_fill::PLAY), "Continuar", ButtonKind::Primary, 48.0).clicked() {
                actions.push(Action::Continue(course.id));
            }
        } else {
            let label = app.connect_label(course);
            widgets::pill_sized(ui, Some(icons::PLUG), &label, ButtonKind::Secondary, 48.0)
                .on_hover_text("Conecta la unidad y continuará sola donde te quedaste.");
        }
        if widgets::pill_sized(ui, None, Vocab::of(course).see_short(), ButtonKind::Secondary, 48.0).clicked() {
            actions.push(Action::OpenCourse(course.id));
        }
    });
}

/// Cover art (or generated art) into a rounded rect.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_cover(
    app: &mut OrganiCursosApp,
    ui: &Ui,
    painter: &egui::Painter,
    rect: Rect,
    course: &CourseCard,
    radius: u8,
    hover: f32,
    kind: ArtKind,
) {
    let radius_cr = CornerRadius::same(radius);
    let brightness = if course.is_available {
        (232.0 + 23.0 * hover) as u8
    } else {
        120
    };
    let tint = Color32::from_gray(brightness);
    let path = course.cover_path.clone().unwrap_or_default();
    let texture = app.artwork.get(&path, kind);
    match texture {
        Some(texture) => {
            widgets::paint_image_cover(painter, rect, texture.id(), texture.size_vec2(), radius_cr, tint);
        }
        None => {
            if !path.is_empty() && app.artwork.is_loading(&path, kind) {
                // Quiet placeholder while decoding.
                painter.rect_filled(rect, radius_cr, theme::SURFACE);
                return;
            }
            let fallback = app.artwork.fallback(ui.ctx(), &course.title);
            widgets::paint_image_cover(painter, rect, fallback.id(), fallback.size_vec2(), radius_cr, tint);
            let size = (rect.height() * 0.34).clamp(18.0, 96.0);
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                monogram(&course.title),
                font(size, Weight::Display),
                alpha(Color32::WHITE, if course.is_available { 0.86 } else { 0.45 }),
            );
        }
    }
}

fn jobs(app: &mut OrganiCursosApp, ui: &mut Ui) {
    for job in &app.jobs {
        Frame::new()
            .fill(theme::SURFACE)
            .stroke(Stroke::new(1.0_f32, theme::STROKE))
            .corner_radius(CornerRadius::same(theme::RADIUS_LG))
            .inner_margin(Margin::symmetric(20, 16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (spin, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                    widgets::spinner(ui, spin.center(), 10.0, theme::ACCENT);
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(
                            egui::RichText::new(format!("Analizando «{}»", job.name))
                                .font(font(15.0, Weight::Semibold))
                                .color(theme::TEXT),
                        );
                        ui.label(
                            egui::RichText::new(&job.message)
                                .font(font(13.0, Weight::Regular))
                                .color(theme::TEXT_3),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!("{:.0} %", job.progress.clamp(0.0, 100.0)))
                                .font(font(14.0, Weight::Semibold))
                                .color(theme::TEXT_2),
                        );
                        let (bar, _) = ui.allocate_exact_size(vec2(180.0_f32.min(ui.available_width() * 0.4), 14.0), Sense::hover());
                        let bar = Rect::from_center_size(bar.center(), vec2(bar.width(), 4.0));
                        widgets::progress_bar(
                            ui.painter(),
                            bar,
                            (job.progress / 100.0) as f32,
                            theme::ACCENT,
                            alpha(Color32::WHITE, 0.10),
                        );
                    });
                });
            });
    }
}

fn banners(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    // What needs a decision first; the support note always goes last.
    let mut list = app.banners.clone();
    list.sort_by_key(|b| matches!(b, Banner::Support));
    for banner in list {
        let key = banner.key();
        let (icon, color, title, subtitle) = match &banner {
            Banner::NewDrive { name, .. } => (
                icons::USB,
                theme::ACCENT,
                format!("«{name}» tiene videos"),
                "¿La agregamos a tu biblioteca? Encontraremos los cursos que contiene.".to_string(),
            ),
            Banner::PortableVault(vault) => {
                let mut subtitle = if vault.lessons_with_progress > 0 {
                    format!(
                        "Incluye tu progreso de {}.",
                        widgets::plural(vault.lessons_with_progress as i64, "clase", "clases")
                    )
                } else {
                    "Ya fue organizada en otro equipo.".to_string()
                };
                if let Some(last) = &vault.last_lesson_title {
                    subtitle.push_str(&format!(" Última clase: «{last}»."));
                }
                (
                    icons::ARROWS_CLOCKWISE,
                    theme::SUCCESS,
                    format!("Encontramos «{}» en «{}»", vault.library_name, vault.volume_label),
                    subtitle,
                )
            }
            Banner::Ambiguity {
                library_name,
                guessed_collection,
                ..
            } => (
                icons::QUESTION,
                theme::WARNING,
                format!("¿Cómo organizamos «{library_name}»?"),
                if *guessed_collection {
                    "La separamos en varios cursos. ¿Es correcto?".to_string()
                } else {
                    "La tratamos como un solo curso. ¿Es correcto?".to_string()
                },
            ),
            Banner::Support => (
                icons::HEART,
                theme::WARNING,
                "Si te está sirviendo, puedes apoyar su mantenimiento".to_string(),
                "Cada donativo ayuda a conservar las mejoras y correcciones.".to_string(),
            ),
        };
        Frame::new()
            .fill(theme::SURFACE)
            .stroke(Stroke::new(1.0_f32, theme::STROKE))
            .corner_radius(CornerRadius::same(theme::RADIUS_LG))
            .inner_margin(Margin::symmetric(18, 14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (badge, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
                    ui.painter().circle_filled(badge.center(), 20.0, alpha(color, 0.16));
                    ui.painter().text(
                        badge.center(),
                        Align2::CENTER_CENTER,
                        icon,
                        font(19.0, Weight::Regular),
                        color,
                    );
                    ui.add_space(6.0);
                    let text_width = (ui.available_width() - 360.0).max(200.0);
                    ui.vertical(|ui| {
                        ui.set_max_width(text_width);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(egui::RichText::new(title).font(font(15.0, Weight::Semibold)).color(theme::TEXT));
                        ui.label(egui::RichText::new(subtitle).font(font(13.0, Weight::Regular)).color(theme::TEXT_2));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        if widgets::icon_button(ui, icons::X, 30.0, "Ocultar").clicked() {
                            actions.push(if matches!(banner, Banner::Support) {
                                Action::SupportLater
                            } else {
                                Action::Dismiss(key.clone())
                            });
                        }
                        match &banner {
                            Banner::Support => {
                                if widgets::pill_sized(ui, Some(icons::HEART), "Apoyar", ButtonKind::Primary, 34.0).clicked() {
                                    actions.push(Action::Donate);
                                }
                                if widgets::pill_sized(ui, None, "Más tarde", ButtonKind::Ghost, 34.0).clicked() {
                                    actions.push(Action::SupportLater);
                                }
                            }
                            Banner::NewDrive { mount_point, .. } => {
                                if widgets::pill_sized(ui, None, "Elegir carpeta", ButtonKind::Ghost, 34.0).clicked() {
                                    actions.push(Action::PickFolderIn(mount_point.clone()));
                                }
                                if widgets::pill_sized(ui, None, "Agregar", ButtonKind::Primary, 34.0).clicked() {
                                    actions.push(Action::AddFolder(mount_point.clone()));
                                }
                            }
                            Banner::PortableVault(vault) => {
                                if widgets::pill_sized(ui, None, "Agregar", ButtonKind::Primary, 34.0).clicked() {
                                    actions.push(Action::AddFolder(vault.root_path.clone()));
                                }
                            }
                            Banner::Ambiguity {
                                library_id,
                                guessed_collection,
                                ..
                            } => {
                                let alternative = if *guessed_collection {
                                    "Es un solo curso"
                                } else {
                                    "Son varios cursos"
                                };
                                if widgets::pill_sized(ui, None, alternative, ButtonKind::Secondary, 34.0).clicked() {
                                    actions.push(Action::ResolveAmbiguity(*library_id, *guessed_collection));
                                }
                                if widgets::pill_sized(ui, None, "Sí, correcto", ButtonKind::Primary, 34.0).clicked() {
                                    actions.push(Action::KeepGuess(*library_id));
                                }
                            }
                        }
                    });
                });
            });
    }
}

fn library_section(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let courses = app.courses.clone();
    let in_progress = |c: &CourseCard| c.progress_percent > 0.0 && c.progress_percent < 99.5;
    let finished = |c: &CourseCard| c.progress_percent >= 99.5;
    let not_started = |c: &CourseCard| c.progress_percent <= 0.0;
    let count = |f: &dyn Fn(&CourseCard) -> bool| courses.iter().filter(|c| f(c)).count();
    let n_progress = count(&in_progress);
    let n_finished = count(&finished);
    let n_new = count(&not_started);
    let n_fav = courses.iter().filter(|c| c.is_favorite).count();

    ui.add_space(14.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new("Tu biblioteca")
                .font(font(24.0, Weight::Display))
                .color(theme::TEXT),
        );
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(courses.len().to_string())
                .font(font(15.0, Weight::Medium))
                .color(theme::TEXT_3),
        );
        ui.add_space(18.0);
        ui.spacing_mut().item_spacing.x = 6.0;
        let mut chip = |ui: &mut Ui, label: &str, filter: HomeFilter, visible: bool| {
            if visible && widgets::chip(ui, label, app.home_filter == filter).clicked() {
                actions.push(Action::Filter(filter));
            }
        };
        chip(ui, "Todos", HomeFilter::All, true);
        chip(ui, "En curso", HomeFilter::InProgress, n_progress > 0);
        chip(ui, "Sin empezar", HomeFilter::NotStarted, n_new > 0 && n_new < courses.len());
        chip(ui, "Terminados", HomeFilter::Finished, n_finished > 0);
        chip(ui, "Favoritos", HomeFilter::Favorites, n_fav > 0);
    });
    ui.add_space(10.0);

    let mut list: Vec<CourseCard> = courses
        .into_iter()
        .filter(|c| match app.home_filter {
            HomeFilter::All => true,
            HomeFilter::InProgress => in_progress(c),
            HomeFilter::NotStarted => not_started(c),
            HomeFilter::Finished => finished(c),
            HomeFilter::Favorites => c.is_favorite,
        })
        .collect();
    list.sort_by(|a, b| {
        b.is_available
            .cmp(&a.is_available)
            .then_with(|| match (&a.last_viewed_at, &b.last_viewed_at) {
                (Some(x), Some(y)) => y.cmp(x),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => natural_cmp(&a.title, &b.title),
            })
    });

    if list.is_empty() {
        ui.add_space(30.0);
        ui.vertical_centered(|ui| {
            let text = if app.courses.is_empty() {
                "Todavía no encontramos cursos en tus carpetas."
            } else {
                "No hay cursos en este filtro."
            };
            ui.label(egui::RichText::new(text).font(font(15.0, Weight::Regular)).color(theme::TEXT_3));
        });
        return;
    }

    let available = ui.available_width();
    let gap = 22.0;
    let min_card = if available > 1500.0 { 280.0 } else { 240.0 };
    let columns = (((available + gap) / (min_card + gap)).floor() as usize).max(1);
    let card_w = (available - gap * (columns as f32 - 1.0)) / columns as f32;
    let card_h = card_w * 9.0 / 16.0 + 74.0;

    for row in list.chunks(columns) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for course in row {
                course_card(app, ui, course, card_w, card_h, actions);
            }
        });
        ui.add_space(10.0);
    }
}

fn course_card(
    app: &mut OrganiCursosApp,
    ui: &mut Ui,
    course: &CourseCard,
    width: f32,
    height: f32,
    actions: &mut Vec<Action>,
) {
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let t = ui
        .ctx()
        .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.16);
    let painter = ui.painter().clone();
    let lift = -3.0 * t;
    let cover = Rect::from_min_size(rect.min + vec2(0.0, lift), vec2(width, width * 9.0 / 16.0));
    if t > 0.0 {
        widgets::soft_shadow(&painter, cover, theme::RADIUS_MD, 0.9 * t);
    }
    paint_cover(app, ui, &painter, cover, course, theme::RADIUS_MD, t, ArtKind::Cover);
    painter.rect_stroke(
        cover,
        CornerRadius::same(theme::RADIUS_MD),
        Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.06 + 0.10 * t)),
        StrokeKind::Inside,
    );

    let progress = (course.progress_percent / 100.0) as f32;
    let finished = course.progress_percent >= 99.5;
    if progress > 0.0 && !finished {
        let bar = Rect::from_min_max(
            pos2(cover.left() + 12.0, cover.bottom() - 14.0),
            pos2(cover.right() - 12.0, cover.bottom() - 10.0),
        );
        widgets::progress_bar(&painter, bar, progress, theme::ACCENT, Color32::from_black_alpha(130));
    }
    if finished {
        widgets::badge(
            &painter,
            ui,
            cover.min + vec2(10.0, 10.0),
            "Terminado",
            Some(icons_fill::CHECK_CIRCLE),
            Color32::from_rgb(198, 246, 222),
            theme::alpha(Color32::from_rgb(10, 40, 28), 0.82),
        );
    } else if !course.is_available {
        widgets::badge(
            &painter,
            ui,
            cover.min + vec2(10.0, 10.0),
            "Desconectado",
            Some(icons::PLUG),
            theme::TEXT,
            Color32::from_black_alpha(190),
        );
    }
    if course.is_favorite {
        painter.text(
            pos2(cover.right() - 14.0, cover.top() + 14.0),
            Align2::RIGHT_TOP,
            icons_fill::HEART,
            theme::icon_font(16.0, true),
            Color32::from_rgb(255, 120, 140),
        );
    }

    // Hover: a play button that continues the course directly.
    let play_center = cover.center();
    let play_r = 27.0;
    let mut over_play = false;
    if t > 0.01 && course.is_available {
        painter.rect_filled(cover, CornerRadius::same(theme::RADIUS_MD), Color32::from_black_alpha((70.0 * t) as u8));
        let pointer = ui.ctx().pointer_hover_pos();
        over_play = pointer.is_some_and(|p| p.distance(play_center) <= play_r + 4.0);
        let r = play_r * (0.86 + 0.14 * t) * if over_play { 1.06 } else { 1.0 };
        painter.circle_filled(play_center, r, alpha(Color32::WHITE, 0.95 * t));
        painter.text(
            play_center + vec2(2.0, 0.0),
            Align2::CENTER_CENTER,
            icons_fill::PLAY,
            theme::icon_font(22.0, true),
            alpha(theme::PRIMARY_TEXT, t),
        );
    }

    let text_top = cover.bottom() + 12.0;
    let title = widgets::galley_wrapped(ui, &course.title, font(15.0, Weight::Semibold), theme::TEXT, width - 4.0, 2);
    let title_h = title.size().y;
    painter.galley(pos2(rect.left() + 2.0, text_top), title, theme::TEXT);
    let mut meta = format!(
        "{} · {}",
        Vocab::of(course).count(course.lesson_count),
        widgets::format_duration_long(course.total_duration_seconds)
    );
    if progress > 0.0 && !finished {
        meta.push_str(&format!(" · {:.0} %", course.progress_percent));
    }
    if !course.is_available {
        meta = match app.drive_name(course) {
            Some(name) => format!("En «{name}» · {meta}"),
            None => format!("Sin conexión · {meta}"),
        };
    }
    widgets::text_line(
        ui,
        pos2(rect.left() + 2.0, text_top + title_h + 4.0),
        &meta,
        font(13.0, Weight::Regular),
        theme::TEXT_3,
        width - 4.0,
    );

    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    if response.clicked() {
        if over_play {
            actions.push(Action::Continue(course.id));
        } else {
            actions.push(Action::OpenCourse(course.id));
        }
    }
    response.context_menu(|ui| {
        course_menu(ui, course, actions);
    });
}

/// Context menu shared by cards and the course header.
pub(super) fn course_menu_items(ui: &mut Ui, course: &CourseCard) -> Option<CourseMenuChoice> {
    let mut choice = None;
    ui.set_min_width(230.0);
    if course.is_available && widgets::menu_item(ui, icons::PLAY, "Continuar", false).clicked() {
        choice = Some(CourseMenuChoice::Continue);
    }
    let favorite_label = if course.is_favorite {
        "Quitar de favoritos"
    } else {
        "Agregar a favoritos"
    };
    if widgets::menu_item(ui, icons::HEART, favorite_label, false).clicked() {
        choice = Some(CourseMenuChoice::Favorite);
    }
    if widgets::menu_item(ui, icons::IMAGE, "Cambiar portada…", false).clicked() {
        choice = Some(CourseMenuChoice::Cover);
    }
    if course.custom_cover
        && widgets::menu_item(ui, icons::SPARKLE, "Portada automática", false)
            .on_hover_text("Quita la portada que elegiste y deja que la app escoja un fotograma representativo.")
            .clicked()
    {
        choice = Some(CourseMenuChoice::AutoCover);
    }
    if widgets::menu_item(ui, icons::PENCIL_SIMPLE, "Renombrar…", false).clicked() {
        choice = Some(CourseMenuChoice::Rename);
    }
    if widgets::menu_item(ui, icons::FOLDER_OPEN, "Abrir carpeta", false).clicked() {
        choice = Some(CourseMenuChoice::OpenFolder);
    }
    if course.is_available
        && widgets::menu_item(ui, icons::ARROWS_CLOCKWISE, "Reanalizar este contenido", false)
            .on_hover_text("Vuelve a leer sus archivos: ordena los capítulos, busca títulos y descripciones nuevos. Tu avance se conserva.")
            .clicked()
    {
        choice = Some(CourseMenuChoice::Reindex);
    }
    ui.separator();
    if course.progress_percent >= 99.5 {
        if widgets::menu_item(ui, icons::ARROW_COUNTER_CLOCKWISE, "Reiniciar progreso", false).clicked() {
            choice = Some(CourseMenuChoice::MarkCourse(false));
        }
    } else if widgets::menu_item(ui, icons::CHECK_CIRCLE, "Marcar todo como visto", false).clicked() {
        choice = Some(CourseMenuChoice::MarkCourse(true));
    }
    if choice.is_some() {
        ui.close_menu();
    }
    choice
}

#[derive(Clone, Copy)]
pub(super) enum CourseMenuChoice {
    Continue,
    Favorite,
    Cover,
    AutoCover,
    Reindex,
    Rename,
    OpenFolder,
    MarkCourse(bool),
}

fn course_menu(ui: &mut Ui, course: &CourseCard, actions: &mut Vec<Action>) {
    if let Some(choice) = course_menu_items(ui, course) {
        actions.push(match choice {
            CourseMenuChoice::Continue => Action::Continue(course.id),
            CourseMenuChoice::Favorite => Action::ToggleFavorite(course.id),
            CourseMenuChoice::Cover => Action::PickCover(course.id),
            CourseMenuChoice::AutoCover => Action::AutoCover(course.id),
            CourseMenuChoice::Reindex => Action::Reindex(course.id),
            CourseMenuChoice::Rename => Action::Rename(course.id, course.title.clone()),
            CourseMenuChoice::OpenFolder => Action::OpenFolder(course.root_path.clone()),
            CourseMenuChoice::MarkCourse(done) => Action::MarkCourse(course.id, done),
        });
    }
}

fn onboarding(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let width = ui.available_width();
    let height = ui.ctx().screen_rect().height();
    ui.add_space((height * 0.10).max(20.0));
    let column_w = 620.0_f32.min(width - 48.0);
    let logo = app.logo(ui.ctx());
    ui.vertical_centered(|ui| {
        ui.set_max_width(column_w);
        let (logo_rect, _) = ui.allocate_exact_size(vec2(84.0, 84.0), Sense::hover());
        widgets::soft_shadow(ui.painter(), logo_rect, 20, 0.8);
        ui.painter().add(
            egui::epaint::RectShape::filled(logo_rect, CornerRadius::same(20), Color32::WHITE)
                .with_texture(logo.id(), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))),
        );
        ui.add_space(28.0);
        let title = widgets::galley_wrapped(
            ui,
            "Tus cursos, listos para continuar",
            font(34.0, Weight::Display),
            theme::TEXT,
            column_w,
            2,
        );
        let (r, _) = ui.allocate_exact_size(vec2(column_w, title.size().y), Sense::hover());
        ui.painter().galley(pos2(r.center().x - title.size().x / 2.0, r.top()), title, theme::TEXT);
        ui.add_space(14.0);
        let body = "Elige la carpeta donde guardas tus cursos: en tu equipo, en un disco externo o en una memoria USB. Los ordenamos, les ponemos portada y recordamos dónde te quedaste.";
        let job = egui::text::LayoutJob {
            halign: Align::Center,
            ..egui::text::LayoutJob::simple(
                body.to_string(),
                font(16.0, Weight::Regular),
                theme::TEXT_2,
                column_w,
            )
        };
        let galley = ui.fonts(|f| f.layout_job(job));
        let (r, _) = ui.allocate_exact_size(vec2(column_w, galley.size().y), Sense::hover());
        ui.painter().galley(pos2(r.center().x, r.top()), galley, theme::TEXT_2);
        ui.add_space(30.0);
        if widgets::pill_sized(ui, Some(icons::FOLDER_OPEN), "Elegir carpeta", ButtonKind::Primary, 50.0).clicked() {
            actions.push(Action::PickFolder);
        }
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new("o arrastra una carpeta a esta ventana")
                .font(font(13.0, Weight::Regular))
                .color(theme::TEXT_3),
        );

        let drives: Vec<_> = app.volumes.iter().filter(|v| v.is_removable).cloned().collect();
        let unmounted: Vec<_> = app
            .devices
            .iter()
            .filter(|d| d.mount_point.is_none() && d.removable)
            .cloned()
            .collect();
        if !drives.is_empty() || !unmounted.is_empty() {
            ui.add_space(40.0);
            ui.label(
                egui::RichText::new("UNIDADES CONECTADAS")
                    .font(font(12.0, Weight::Semibold))
                    .color(theme::TEXT_3),
            );
            ui.add_space(10.0);
            for drive in drives {
                drive_row(
                    ui,
                    column_w,
                    &drive.name,
                    &format!("{} · {}", human_size(drive.total_bytes), drive.file_system.to_uppercase()),
                    "Usar esta unidad",
                    || actions.push(Action::AddFolder(drive.mount_point.clone())),
                );
            }
            for device in unmounted {
                drive_row(
                    ui,
                    column_w,
                    &device.display_name(),
                    &format!("{} · {} · sin abrir", human_size(device.size_bytes), device.fs_type.to_uppercase()),
                    "Abrir",
                    || actions.push(Action::Mount(device.device.clone())),
                );
            }
        }
    });
    ui.add_space(60.0);
}

fn drive_row(ui: &mut Ui, width: f32, name: &str, detail: &str, button: &str, mut on_click: impl FnMut()) {
    Frame::new()
        .fill(theme::SURFACE)
        .stroke(Stroke::new(1.0_f32, theme::STROKE))
        .corner_radius(CornerRadius::same(theme::RADIUS_MD))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(width - 32.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(icons::USB).font(font(22.0, Weight::Regular)).color(theme::ACCENT));
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(egui::RichText::new(name).font(font(15.0, Weight::Semibold)).color(theme::TEXT));
                    ui.label(egui::RichText::new(detail).font(font(12.5, Weight::Regular)).color(theme::TEXT_3));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::pill_sized(ui, None, button, ButtonKind::Secondary, 34.0).clicked() {
                        on_click();
                    }
                });
            });
        });
    ui.add_space(6.0);
}

fn drop_overlay(ctx: &egui::Context) {
    let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
    if !hovering {
        return;
    }
    let screen = ctx.screen_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("drop")));
    painter.rect_filled(screen, CornerRadius::ZERO, alpha(theme::BG, 0.82));
    let zone = screen.shrink(28.0);
    painter.rect_stroke(
        zone,
        CornerRadius::same(24),
        Stroke::new(2.0_f32, alpha(theme::ACCENT, 0.8)),
        StrokeKind::Inside,
    );
    painter.text(
        zone.center() - vec2(0.0, 28.0),
        Align2::CENTER_CENTER,
        icons::FOLDER_SIMPLE_PLUS,
        font(54.0, Weight::Regular),
        theme::ACCENT,
    );
    painter.text(
        zone.center() + vec2(0.0, 30.0),
        Align2::CENTER_CENTER,
        "Suelta la carpeta para agregarla",
        font(20.0, Weight::Semibold),
        theme::TEXT,
    );
}

fn apply(app: &mut OrganiCursosApp, actions: Vec<Action>) {
    for action in actions {
        match action {
            Action::OpenCourse(id) => app.open_course(id),
            Action::Continue(id) => app.continue_course(id),
            Action::ToggleFavorite(id) => app.toggle_favorite(id),
            Action::PickCover(id) => app.pick_cover(id),
            Action::AutoCover(id) => app.restore_automatic_cover(id),
            Action::Reindex(id) => app.reindex_course(id),
            Action::Rename(id, title) => app.rename = Some((id, title)),
            Action::OpenFolder(path) => app.open_in_file_manager(&path),
            Action::MarkCourse(id, done) => app.set_course_completed(id, done),
            Action::AddFolder(path) => app.add_folder(path.into()),
            Action::PickFolderIn(path) => app.pick_folder_in(&path),
            Action::PickFolder => app.pick_folder(),
            Action::Dismiss(key) => app.dismiss_banner(&key),
            Action::Donate => app.donate(),
            Action::SupportLater => app.snooze_support(14),
            Action::ResolveAmbiguity(id, guessed_collection) => {
                app.resolve_ambiguity(id, guessed_collection)
            }
            Action::KeepGuess(id) => app.keep_ambiguity_guess(id),
            Action::Mount(device) => app.mount_device(device),
            Action::Filter(filter) => app.home_filter = filter,
            Action::OpenSearch => app.search.open(),
            Action::OpenSettings => app.settings_open = true,
        }
    }
}

/// Toast stack: bottom-center on library screens, top-center over the player.
pub(super) fn show_toasts(app: &mut OrganiCursosApp, ctx: &egui::Context) {
    let now = Instant::now();
    app.toasts.retain(|t| now.duration_since(t.born) < t.ttl);
    if app.toasts.is_empty() {
        return;
    }
    let screen = ctx.screen_rect();
    let over_player = app.route == super::Route::Player;
    let mut y = if over_player {
        screen.top() + 84.0
    } else {
        screen.bottom() - 28.0
    };
    let mut clicked_action = None;
    let mut hovered_ids = Vec::new();
    let toasts: Vec<_> = app
        .toasts
        .iter()
        .map(|t| (t.id, t.icon, t.color, t.text.clone(), t.action.clone(), t.born, t.ttl))
        .collect();
    for (id, icon, color, text, action, born, ttl) in toasts.iter().rev() {
        let age = now.duration_since(*born).as_secs_f32();
        let remaining = (ttl.as_secs_f32() - age).max(0.0);
        let fade = (age / 0.18).min(1.0).min(remaining / 0.35).clamp(0.0, 1.0);
        let text_g = ctx.fonts(|f| f.layout_no_wrap(text.clone(), font(14.0, Weight::Medium), theme::TEXT));
        let action_g = action.as_ref().map(|(label, _)| {
            ctx.fonts(|f| f.layout_no_wrap(label.clone(), font(14.0, Weight::Semibold), theme::ACCENT))
        });
        let width = 52.0 + text_g.size().x + action_g.as_ref().map_or(0.0, |g| g.size().x + 28.0) + 18.0;
        let height = 46.0;
        let top = if over_player { y } else { y - height };
        let rect = Rect::from_min_size(pos2(screen.center().x - width / 2.0, top + (1.0 - fade) * 8.0), vec2(width, height));
        let area = egui::Area::new(egui::Id::new(("toast", *id)))
            .order(egui::Order::Tooltip)
            .fixed_pos(rect.min)
            .interactable(true);
        area.show(ctx, |ui| {
            let (r, response) = ui.allocate_exact_size(rect.size(), Sense::hover());
            if response.hovered() {
                hovered_ids.push(*id);
            }
            let painter = ui.painter();
            widgets::soft_shadow(painter, r, 23, 0.7 * fade);
            painter.rect(
                r,
                CornerRadius::same(23),
                mix(theme::BG_RAISED, theme::SURFACE, 0.6).gamma_multiply(fade.max(0.01)),
                Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.09 * fade)),
                StrokeKind::Inside,
            );
            painter.text(
                pos2(r.left() + 24.0, r.center().y),
                Align2::CENTER_CENTER,
                *icon,
                font(18.0, Weight::Regular),
                color.gamma_multiply(fade),
            );
            painter.galley(
                pos2(r.left() + 42.0, r.center().y - text_g.size().y / 2.0),
                text_g.clone(),
                theme::TEXT.gamma_multiply(fade),
            );
            if let (Some((_, kind)), Some(g)) = (action, action_g) {
                let button = Rect::from_min_max(
                    pos2(r.right() - g.size().x - 34.0, r.top() + 7.0),
                    pos2(r.right() - 7.0, r.bottom() - 7.0),
                );
                let b = ui.interact(button, egui::Id::new(("toast-action", *id)), Sense::click());
                let bg = if b.hovered() { 0.16 } else { 0.10 };
                ui.painter().rect_filled(button, CornerRadius::same(16), alpha(theme::ACCENT, bg * fade));
                ui.painter().galley(
                    pos2(button.center().x - g.size().x / 2.0, button.center().y - g.size().y / 2.0),
                    g,
                    theme::ACCENT.gamma_multiply(fade),
                );
                if b.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    clicked_action = Some((*id, kind.clone()));
                }
            }
        });
        if over_player {
            y += height + 10.0;
        } else {
            y -= height + 10.0;
        }
    }
    for toast in &mut app.toasts {
        if hovered_ids.contains(&toast.id) {
            let keep = toast.ttl.saturating_sub(Duration::from_millis(1200));
            if now.duration_since(toast.born) > keep {
                toast.born = now - keep;
            }
        }
    }
    if let Some((id, action)) = clicked_action {
        app.toasts.retain(|t| t.id != id);
        match action {
            ToastAction::RestartLesson => {
                app.player.seek(0.0);
            }
        }
    }
    ctx.request_repaint_after(Duration::from_millis(60));
}
