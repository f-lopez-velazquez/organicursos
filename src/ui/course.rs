//! Course page: header with the one action that matters ("Continue"), the outline and the
//! course materials. Also hosts the small dialogs (rename, confirmations).

use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Layout, Margin, Rect,
    Sense, Stroke, StrokeKind, Ui, UiBuilder,
};
use egui_phosphor::{fill as icons_fill, regular as icons};

use crate::models::{CourseCard, CourseDetail, LessonAssetRecord, LessonSummary};
use crate::ui::artwork::ArtKind;
use crate::ui::home::{course_menu_items, paint_cover, CourseMenuChoice};
use crate::ui::theme::{self, alpha, font, Weight};
use crate::ui::vocab::Vocab;
use crate::ui::widgets::{self, ButtonKind};
use crate::ui::{Confirm, OrganiCursosApp, StartMode};

enum Action {
    Back,
    Continue(i64),
    Play(i64, StartMode),
    ToggleFavorite(i64),
    PickCover(i64),
    AutoCover(i64),
    Reindex(i64),
    Rename(i64, String),
    OpenFolder(String),
    OpenFile(String),
    MarkCourse(i64, bool),
    MarkLesson(i64, i64, bool),
    ExternalPlayer(String, f64),
}

pub(super) fn show(app: &mut OrganiCursosApp, ctx: &egui::Context, course_id: i64) {
    if app.course.as_ref().map(|c| c.card.id) != Some(course_id) {
        app.load_course(course_id);
    }
    let Some(detail) = app.course.clone() else {
        app.go_home();
        return;
    };
    // Prefer the fresher card from the library list (availability, progress).
    let card = app.course_card(course_id).cloned().unwrap_or_else(|| detail.card.clone());

    let mut actions = Vec::new();
    egui::CentralPanel::default()
        .frame(Frame::NONE.fill(theme::BG))
        .show(ctx, |ui| {
            let panel = ui.max_rect();
            let output = egui::ScrollArea::vertical()
                .id_salt(("course-scroll", course_id))
                .auto_shrink(false)
                .show(ui, |ui| {
                    header(app, ui, &card, &detail, &mut actions);
                    body(app, ui, &card, &detail, &mut actions);
                });
            sticky_bar(ui, panel, output.state.offset.y, &card, &mut actions);
        });
    apply(app, actions);
}

fn margin_for(width: f32) -> f32 {
    if width > 1400.0 {
        56.0
    } else if width > 900.0 {
        40.0
    } else {
        24.0
    }
}

fn sticky_bar(ui: &mut Ui, panel: Rect, offset: f32, card: &CourseCard, actions: &mut Vec<Action>) {
    let rect = Rect::from_min_size(panel.min, vec2(panel.width(), 60.0));
    let t = ((offset - 140.0) / 80.0).clamp(0.0, 1.0);
    let painter = ui.painter();
    if t > 0.0 {
        painter.rect_filled(rect, CornerRadius::ZERO, alpha(theme::BG, 0.95 * t));
        painter.hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.06 * t)),
        );
        let title_w = (panel.width() - 400.0).max(120.0);
        let galley = widgets::galley_wrapped(
            ui,
            &card.title,
            font(15.0, Weight::Semibold),
            theme::TEXT.gamma_multiply(t),
            title_w,
            1,
        );
        painter.galley(
            pos2(rect.center().x - galley.size().x / 2.0, rect.center().y - galley.size().y / 2.0),
            galley,
            theme::TEXT,
        );
    }
    let margin = margin_for(panel.width());
    let mut bar = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(rect.left() + margin - 14.0, rect.top()),
                pos2(rect.right() - margin, rect.bottom()),
            ))
            .layout(Layout::left_to_right(Align::Center)),
    );
    if widgets::pill_sized(&mut bar, Some(icons::ARROW_LEFT), "Biblioteca", ButtonKind::Ghost, 36.0)
        .on_hover_text("Volver (Esc)")
        .clicked()
    {
        actions.push(Action::Back);
    }
}

/// Lesson that "Continue" will open, mirroring `Database::course_resume_target`.
fn resume_target<'a>(card: &CourseCard, detail: &'a CourseDetail) -> Option<&'a LessonSummary> {
    let lessons: Vec<&LessonSummary> = detail.sections.iter().flat_map(|s| s.lessons.iter()).collect();
    if lessons.is_empty() {
        return None;
    }
    if let Some(index) = card
        .last_lesson_id
        .and_then(|id| lessons.iter().position(|l| l.id == id))
    {
        if !lessons[index].completed {
            return Some(lessons[index]);
        }
        return lessons[index + 1..]
            .iter()
            .chain(lessons[..index].iter())
            .find(|l| !l.completed)
            .copied()
            .or(Some(lessons[0]));
    }
    lessons.iter().find(|l| !l.completed).copied().or(Some(lessons[0]))
}

fn header(app: &mut OrganiCursosApp, ui: &mut Ui, card: &CourseCard, detail: &CourseDetail, actions: &mut Vec<Action>) {
    let width = ui.available_width();
    let margin = margin_for(width);
    let narrow = width < 860.0;
    let cover_w = if narrow { 0.0 } else { (width * 0.30).clamp(300.0, 440.0) };
    let cover_h = cover_w * 9.0 / 16.0;
    let top = 76.0;
    let vocab = Vocab::of(card);
    let info_w_for_text = (width - margin * 2.0 - if narrow { 0.0 } else { cover_w + 36.0 }).max(260.0);
    // What the files say about the content (synopsis, notes of the author…), shown under the title.
    let description = detail.description.as_deref().map(str::trim).filter(|d| !d.is_empty());
    let description_galley = description.map(|text| {
        widgets::galley_wrapped(ui, text, font(14.5, Weight::Regular), theme::TEXT_2, info_w_for_text.min(720.0), 4)
    });
    let description_h = description_galley.as_ref().map_or(0.0, |g| g.size().y + 16.0);
    let height = (top + cover_h.max(250.0) + 56.0).max(360.0) + description_h;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter().clone();

    let path = card.cover_path.clone().unwrap_or_default();
    let backdrop = app
        .artwork
        .get(&path, ArtKind::Backdrop)
        .unwrap_or_else(|| app.artwork.fallback(ui.ctx(), &card.title));
    let glow_rect = Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom()));
    widgets::paint_image_cover(
        &painter,
        glow_rect,
        backdrop.id(),
        backdrop.size_vec2(),
        CornerRadius::ZERO,
        Color32::from_gray(120),
    );
    // Darken towards the text without any visible seam: one even veil plus a fade that
    // reaches zero exactly at the right edge.
    painter.rect_filled(glow_rect, CornerRadius::ZERO, alpha(theme::BG, 0.22));
    widgets::horizontal_gradient(
        &painter,
        glow_rect,
        alpha(theme::BG, 0.72),
        alpha(theme::BG, 0.0),
    );
    widgets::vertical_gradient(
        &painter,
        Rect::from_min_max(pos2(rect.left(), rect.bottom() - 170.0), rect.max),
        alpha(theme::BG, 0.0),
        theme::BG,
    );

    let mut x = rect.left() + margin;
    if !narrow {
        let cover_rect = Rect::from_min_size(pos2(x, rect.top() + top), vec2(cover_w, cover_h));
        widgets::soft_shadow(&painter, cover_rect, theme::RADIUS_LG, 1.0);
        paint_cover(app, ui, &painter, cover_rect, card, theme::RADIUS_LG, 0.0, ArtKind::CoverLarge);
        painter.rect_stroke(
            cover_rect,
            CornerRadius::same(theme::RADIUS_LG),
            Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.10)),
            StrokeKind::Inside,
        );
        x += cover_w + 36.0;
    }

    let info_w = (rect.right() - margin - x).max(260.0);
    let mut col = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_size(pos2(x, rect.top() + top + 4.0), vec2(info_w, height - top)))
            .layout(Layout::top_down(Align::Min)),
    );
    col.spacing_mut().item_spacing.y = 0.0;

    let title = widgets::galley_wrapped(&col, &card.title, font(34.0, Weight::Display), theme::TEXT, info_w, 3);
    let (r, _) = col.allocate_exact_size(title.size(), Sense::hover());
    col.painter().galley(r.min, title, theme::TEXT);
    col.add_space(12.0);

    let lessons: Vec<&LessonSummary> = detail.sections.iter().flat_map(|s| s.lessons.iter()).collect();
    let done = lessons.iter().filter(|l| l.completed).count();
    let mut meta = format!(
        "{} · {}",
        vocab.count(lessons.len() as i64),
        widgets::format_duration_long(card.total_duration_seconds)
    );
    if detail.sections.len() > 1 && vocab.is_series() {
        meta = format!("{} · {meta}", widgets::plural(detail.sections.len() as i64, "temporada", "temporadas"));
    }
    if let Some(label) = app
        .library_for_course(card)
        .and_then(|l| crate::storage::volumes::display_label(l.volume_label.as_deref()))
    {
        meta.push_str(&format!(" · {label}"));
    }
    col.label(egui::RichText::new(meta).font(font(15.0, Weight::Medium)).color(theme::TEXT_2));
    col.add_space(if description_galley.is_some() { 10.0 } else { 18.0 });
    if let (Some(galley), Some(text)) = (description_galley, description) {
        let (r, response) = col.allocate_exact_size(galley.size(), Sense::hover());
        col.painter().galley(r.min, galley.clone(), theme::TEXT_2);
        // Long synopses are cut at four lines: the whole text is one hover away.
        if galley.rows.len() >= 4 {
            response.on_hover_ui(|ui| {
                ui.set_max_width(520.0);
                ui.label(egui::RichText::new(text).font(font(13.5, Weight::Regular)).color(theme::TEXT));
            });
        }
        col.add_space(16.0);
    }

    if done > 0 {
        col.horizontal(|ui| {
            let (bar, _) = ui.allocate_exact_size(vec2(260.0_f32.min(info_w * 0.5), 14.0), Sense::hover());
            let bar = Rect::from_center_size(bar.center(), vec2(bar.width(), 4.0));
            let fraction = done as f32 / lessons.len().max(1) as f32;
            widgets::progress_bar(ui.painter(), bar, fraction, theme::ACCENT, alpha(Color32::WHITE, 0.14));
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(vocab.seen(done, lessons.len()))
                    .font(font(13.0, Weight::Medium))
                    .color(theme::TEXT_2),
            );
        });
        col.add_space(22.0);
    } else {
        col.add_space(4.0);
    }

    let target = resume_target(card, detail);
    let all_done = !lessons.is_empty() && done == lessons.len();
    let started = done > 0 || lessons.iter().any(|l| l.progress_seconds > 0);
    col.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if card.is_available {
            let label = if all_done {
                "Ver de nuevo"
            } else if started {
                "Continuar"
            } else {
                "Empezar"
            };
            let icon = if all_done { icons::ARROW_COUNTER_CLOCKWISE } else { icons_fill::PLAY };
            if widgets::pill_sized(ui, Some(icon), label, ButtonKind::Primary, 46.0).clicked() {
                if all_done {
                    if let Some(first) = lessons.first() {
                        actions.push(Action::Play(first.id, StartMode::FromStart));
                    }
                } else {
                    actions.push(Action::Continue(card.id));
                }
            }
        } else {
            let label = app.connect_label(card);
            widgets::pill_sized(ui, Some(icons::PLUG), &label, ButtonKind::Secondary, 46.0)
                .on_hover_text("Cuando la conectes, todo estará donde lo dejaste.");
        }
        let heart = if card.is_favorite { icons_fill::HEART } else { icons::HEART };
        let favorite_color = if card.is_favorite { Color32::from_rgb(255, 120, 140) } else { theme::TEXT_2 };
        if widgets::icon_button_ex(ui, heart, 46.0, if card.is_favorite { "Quitar de favoritos" } else { "Favorito" }, false, favorite_color)
            .clicked()
        {
            actions.push(Action::ToggleFavorite(card.id));
        }
        let more = widgets::icon_button(ui, icons::DOTS_THREE, 46.0, "Más opciones");
        let popup_id = Id::new(("course-more", card.id));
        if more.clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup_id));
        }
        egui::popup::popup_below_widget(ui, popup_id, &more, egui::PopupCloseBehavior::CloseOnClick, |ui| {
            if let Some(choice) = course_menu_items(ui, card) {
                actions.push(match choice {
                    CourseMenuChoice::Continue => Action::Continue(card.id),
                    CourseMenuChoice::Favorite => Action::ToggleFavorite(card.id),
                    CourseMenuChoice::Cover => Action::PickCover(card.id),
                    CourseMenuChoice::AutoCover => Action::AutoCover(card.id),
                    CourseMenuChoice::Reindex => Action::Reindex(card.id),
                    CourseMenuChoice::Rename => Action::Rename(card.id, card.title.clone()),
                    CourseMenuChoice::OpenFolder => Action::OpenFolder(card.root_path.clone()),
                    CourseMenuChoice::MarkCourse(done) => Action::MarkCourse(card.id, done),
                });
            }
        });
    });

    if card.is_available && !all_done {
        if let Some(target) = target {
            col.add_space(14.0);
            let prefix = if started { "Sigue".to_string() } else { vocab.first().to_string() };
            let text = format!("{prefix}: {}", target.title);
            let g = widgets::galley_wrapped(&col, &text, font(13.5, Weight::Regular), theme::TEXT_3, info_w, 1);
            let (r, _) = col.allocate_exact_size(g.size(), Sense::hover());
            col.painter().galley(r.min, g, theme::TEXT_3);
        }
    } else if !card.is_available {
        col.add_space(14.0);
        col.label(
            egui::RichText::new("Puedes ver el temario y tus notas mientras tanto.")
                .font(font(13.5, Weight::Regular))
                .color(theme::TEXT_3),
        );
    }
}

fn body(app: &mut OrganiCursosApp, ui: &mut Ui, card: &CourseCard, detail: &CourseDetail, actions: &mut Vec<Action>) {
    let width = ui.available_width();
    let margin = margin_for(width);
    let materials: Vec<LessonAssetRecord> = detail
        .assets
        .iter()
        .filter(|a| is_material(a))
        .cloned()
        .collect();
    let two_columns = width >= 1180.0 && !materials.is_empty();
    let inner = width - margin * 2.0;
    let side_w = if two_columns { 340.0 } else { 0.0 };
    let outline_w = if two_columns { inner - side_w - 32.0 } else { inner.min(980.0) };

    ui.add_space(8.0);
    ui.horizontal_top(|ui| {
        ui.add_space(margin);
        ui.vertical(|ui| {
            ui.set_width(outline_w);
            outline(app, ui, card, detail, actions);
            if !two_columns && !materials.is_empty() {
                ui.add_space(28.0);
                materials_panel(ui, &materials, actions);
            }
        });
        if two_columns {
            ui.add_space(32.0);
            ui.vertical(|ui| {
                ui.set_width(side_w);
                materials_panel(ui, &materials, actions);
            });
        }
    });
    ui.add_space(64.0);
}

pub(super) fn is_material(asset: &LessonAssetRecord) -> bool {
    matches!(
        asset.asset_kind.as_str(),
        "pdf" | "docx" | "text" | "html" | "presentation" | "spreadsheet" | "ebook" | "archive"
    )
}

pub(super) fn material_icon(kind: &str) -> &'static str {
    match kind {
        "pdf" => icons::FILE_PDF,
        "docx" => icons::FILE_DOC,
        "presentation" => icons::PRESENTATION,
        "spreadsheet" => icons::TABLE,
        "archive" => icons::FILE_ZIP,
        "html" => icons::GLOBE,
        "ebook" => icons::BOOK_OPEN,
        _ => icons::FILE_TEXT,
    }
}

fn outline(app: &mut OrganiCursosApp, ui: &mut Ui, card: &CourseCard, detail: &CourseDetail, actions: &mut Vec<Action>) {
    let total: usize = detail.sections.iter().map(|s| s.lessons.len()).sum();
    let vocab = Vocab::of(card);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(if vocab.is_series() { "Episodios" } else { "Contenido" }).font(font(22.0, Weight::Display)).color(theme::TEXT));
        ui.add_space(6.0);
        let summary = if detail.sections.len() > 1 {
            let (one, many) = if vocab.is_series() { ("temporada", "temporadas") } else { ("sección", "secciones") };
            format!("{} · {}", widgets::plural(detail.sections.len() as i64, one, many), vocab.count(total as i64))
        } else {
            vocab.count(total as i64)
        };
        ui.label(egui::RichText::new(summary).font(font(14.0, Weight::Regular)).color(theme::TEXT_3));
    });
    ui.add_space(14.0);

    let target_id = resume_target(card, detail).map(|l| l.id);
    let flat = detail.sections.len() == 1;
    let mut number = 0usize;
    for section in &detail.sections {
        let section_done = section.lessons.iter().all(|l| l.completed);
        let contains_target = section.lessons.iter().any(|l| Some(l.id) == target_id);
        let id = Id::new(("section-open", section.id));
        let default_open = flat || !section_done || contains_target;
        let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(default_open);

        if !flat {
            let done = section.lessons.iter().filter(|l| l.completed).count();
            let duration: i64 = section.lessons.iter().map(|l| l.duration_seconds.unwrap_or(0)).sum();
            let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::click());
            let hover = ui.ctx().animate_bool_with_time(response.id.with("h"), response.hovered(), 0.12);
            let painter = ui.painter();
            if hover > 0.0 {
                painter.rect_filled(rect, CornerRadius::same(10), alpha(Color32::WHITE, 0.04 * hover));
            }
            let arrow = if open { icons::CARET_DOWN } else { icons::CARET_RIGHT };
            painter.text(pos2(rect.left() + 12.0, rect.center().y), Align2::LEFT_CENTER, arrow, font(15.0, Weight::Regular), theme::TEXT_3);
            let right = format!(
                "{done}/{} · {}",
                section.lessons.len(),
                widgets::format_duration_long(duration)
            );
            let right_g = widgets::galley(ui, right, font(13.0, Weight::Regular), theme::TEXT_3);
            let title_w = rect.width() - right_g.size().x - 70.0;
            widgets::text_line(
                ui,
                pos2(rect.left() + 36.0, rect.center().y - 10.0),
                &section.title,
                font(16.0, Weight::Semibold),
                if section_done { theme::TEXT_2 } else { theme::TEXT },
                title_w,
            );
            let painter = ui.painter();
            if section_done {
                painter.text(
                    pos2(rect.right() - right_g.size().x - 30.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    icons_fill::CHECK_CIRCLE,
                    theme::icon_font(14.0, true),
                    theme::SUCCESS,
                );
            }
            painter.galley(
                pos2(rect.right() - right_g.size().x - 10.0, rect.center().y - right_g.size().y / 2.0),
                right_g,
                theme::TEXT_3,
            );
            if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                open = !open;
                ui.data_mut(|d| d.insert_temp(id, open));
            }
        }

        if open {
            for lesson in &section.lessons {
                number += 1;
                lesson_row(app, ui, card, lesson, number, Some(lesson.id) == target_id, actions);
            }
        } else {
            number += section.lessons.len();
        }
        if !flat {
            ui.add_space(6.0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn lesson_row(
    _app: &mut OrganiCursosApp,
    ui: &mut Ui,
    card: &CourseCard,
    lesson: &LessonSummary,
    number: usize,
    is_target: bool,
    actions: &mut Vec<Action>,
) {
    let height = 58.0;
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let hover = ui.ctx().animate_bool_with_time(response.id.with("h"), response.hovered(), 0.12);
    let painter = ui.painter().clone();
    let fill = if is_target {
        alpha(theme::ACCENT, 0.08 + 0.04 * hover)
    } else {
        alpha(Color32::WHITE, 0.045 * hover)
    };
    if fill.a() > 0 {
        painter.rect_filled(rect, CornerRadius::same(12), fill);
    }
    if is_target {
        painter.rect_filled(
            Rect::from_min_size(pos2(rect.left(), rect.top() + 14.0), vec2(3.0, height - 28.0)),
            CornerRadius::same(2),
            theme::ACCENT,
        );
    }

    let available = card.is_available;
    let duration = lesson.duration_seconds.unwrap_or(0);
    let fraction = if duration > 0 {
        (lesson.progress_seconds as f32 / duration as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let in_progress = !lesson.completed && lesson.progress_seconds > 5;

    // Status column.
    let status = pos2(rect.left() + 30.0, rect.center().y);
    if hover > 0.5 && available {
        painter.circle_filled(status, 15.0, Color32::WHITE);
        painter.text(status + vec2(1.0, 0.0), Align2::CENTER_CENTER, icons_fill::PLAY, theme::icon_font(13.0, true), theme::PRIMARY_TEXT);
    } else if lesson.completed {
        painter.text(status, Align2::CENTER_CENTER, icons_fill::CHECK_CIRCLE, theme::icon_font(24.0, true), theme::SUCCESS);
    } else if in_progress {
        widgets::ring(&painter, status, 11.0, 2.5, fraction, theme::ACCENT, alpha(Color32::WHITE, 0.14));
    } else {
        painter.text(status, Align2::CENTER_CENTER, number.to_string(), font(13.5, Weight::Medium), theme::TEXT_3);
    }

    let title_color = if lesson.completed && !is_target {
        theme::TEXT_2
    } else {
        theme::TEXT
    };
    let right_text = if duration > 0 {
        widgets::format_clock(duration as f64)
    } else {
        String::new()
    };
    let right_g = widgets::galley(ui, right_text, font(13.0, Weight::Regular), theme::TEXT_3);
    let text_x = rect.left() + 60.0;
    let text_w = rect.right() - text_x - right_g.size().x - 28.0;
    let has_sub = in_progress || is_target;
    let title_y = if has_sub { rect.center().y - 19.0 } else { rect.center().y - 10.0 };
    widgets::text_line(ui, pos2(text_x, title_y), &lesson.title, font(15.0, Weight::Medium), title_color, text_w);
    if has_sub {
        let sub = if in_progress {
            let remaining = (duration - lesson.progress_seconds).max(0);
            format!("Vas en {} · quedan {}", widgets::format_clock(lesson.progress_seconds as f64), widgets::format_duration_long(remaining))
        } else {
            "Siguiente".to_string()
        };
        widgets::text_line(
            ui,
            pos2(text_x, rect.center().y + 3.0),
            &sub,
            font(12.5, Weight::Regular),
            if is_target { theme::ACCENT } else { theme::TEXT_3 },
            text_w,
        );
    }
    painter.galley(
        pos2(rect.right() - right_g.size().x - 16.0, rect.center().y - right_g.size().y / 2.0),
        right_g,
        theme::TEXT_3,
    );

    let response = response.on_hover_cursor(if available { CursorIcon::PointingHand } else { CursorIcon::Default });
    // What the file says about the episode (its synopsis), without crowding the row.
    let response = match lesson.media_info.as_ref().and_then(|m| m.tags.description.as_deref()).map(str::trim) {
        Some(text) if !text.is_empty() => response.on_hover_ui(|ui| {
            ui.set_max_width(440.0);
            ui.label(egui::RichText::new(&lesson.title).font(font(14.0, Weight::Semibold)).color(theme::TEXT));
            ui.add_space(4.0);
            ui.label(egui::RichText::new(text).font(font(13.0, Weight::Regular)).color(theme::TEXT_2));
        }),
        _ => response,
    };
    if response.clicked() && available {
        actions.push(Action::Play(lesson.id, StartMode::Resume));
    }
    response.context_menu(|ui| {
        ui.set_min_width(240.0);
        if available && widgets::menu_item(ui, icons::PLAY, "Reproducir", false).clicked() {
            actions.push(Action::Play(lesson.id, StartMode::Resume));
            ui.close_menu();
        }
        if available && lesson.progress_seconds > 5 && widgets::menu_item(ui, icons::ARROW_COUNTER_CLOCKWISE, "Reproducir desde el inicio", false).clicked() {
            actions.push(Action::Play(lesson.id, StartMode::FromStart));
            ui.close_menu();
        }
        if lesson.completed {
            if widgets::menu_item(ui, icons::CIRCLE, "Marcar como no vista", false).clicked() {
                actions.push(Action::MarkLesson(lesson.id, lesson.course_id, false));
                ui.close_menu();
            }
        } else if widgets::menu_item(ui, icons::CHECK_CIRCLE, "Marcar como vista", false).clicked() {
            actions.push(Action::MarkLesson(lesson.id, lesson.course_id, true));
            ui.close_menu();
        }
        if available {
            ui.separator();
            if widgets::menu_item(ui, icons::ARROW_SQUARE_OUT, "Abrir con otro reproductor", false).clicked() {
                actions.push(Action::ExternalPlayer(lesson.absolute_path.clone(), lesson.progress_seconds as f64));
                ui.close_menu();
            }
            if widgets::menu_item(ui, icons::FOLDER_OPEN, "Mostrar en la carpeta", false).clicked() {
                actions.push(Action::OpenFolder(lesson.absolute_path.clone()));
                ui.close_menu();
            }
        }
    });
}

fn materials_panel(ui: &mut Ui, materials: &[LessonAssetRecord], actions: &mut Vec<Action>) {
    ui.label(egui::RichText::new("Materiales").font(font(18.0, Weight::Semibold)).color(theme::TEXT));
    ui.add_space(8.0);
    Frame::new()
        .fill(theme::SURFACE)
        .stroke(Stroke::new(1.0_f32, theme::STROKE))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(Margin::same(6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            for asset in materials.iter().take(60) {
                material_row(ui, asset, actions);
            }
            if materials.len() > 60 {
                ui.label(
                    egui::RichText::new(format!("y {} más en la carpeta", materials.len() - 60))
                        .font(font(12.5, Weight::Regular))
                        .color(theme::TEXT_3),
                );
            }
        });
}

fn material_row(ui: &mut Ui, asset: &LessonAssetRecord, actions: &mut Vec<Action>) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(response.id.with("h"), response.hovered(), 0.12);
    let painter = ui.painter();
    if hover > 0.0 {
        painter.rect_filled(rect, CornerRadius::same(10), alpha(Color32::WHITE, 0.06 * hover));
    }
    painter.text(
        pos2(rect.left() + 18.0, rect.center().y),
        Align2::CENTER_CENTER,
        material_icon(&asset.asset_kind),
        font(18.0, Weight::Regular),
        theme::ACCENT,
    );
    let size = crate::storage::automount::human_size(asset.file_size_bytes.max(0) as u64);
    let size_g = widgets::galley(ui, size, font(12.0, Weight::Regular), theme::TEXT_3);
    let text_w = rect.width() - 56.0 - size_g.size().x - 14.0;
    widgets::text_line(
        ui,
        pos2(rect.left() + 38.0, rect.center().y - 9.0),
        &asset.title,
        font(14.0, Weight::Regular),
        theme::TEXT,
        text_w,
    );
    ui.painter().galley(
        pos2(rect.right() - size_g.size().x - 10.0, rect.center().y - size_g.size().y / 2.0),
        size_g,
        theme::TEXT_3,
    );
    if response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(&asset.relative_path)
        .clicked()
    {
        actions.push(Action::OpenFile(asset.absolute_path.clone()));
    }
}

fn apply(app: &mut OrganiCursosApp, actions: Vec<Action>) {
    for action in actions {
        match action {
            Action::Back => app.go_home(),
            Action::Continue(id) => app.continue_course(id),
            Action::Play(lesson_id, mode) => app.play_lesson(lesson_id, mode),
            Action::ToggleFavorite(id) => app.toggle_favorite(id),
            Action::PickCover(id) => app.pick_cover(id),
            Action::AutoCover(id) => app.restore_automatic_cover(id),
            Action::Reindex(id) => app.reindex_course(id),
            Action::Rename(id, title) => app.rename = Some((id, title)),
            Action::OpenFolder(path) => app.open_in_file_manager(&path),
            Action::OpenFile(path) => app.open_file(&path),
            Action::MarkCourse(id, done) => app.set_course_completed(id, done),
            Action::MarkLesson(lesson_id, course_id, done) => {
                app.set_lesson_completed(lesson_id, course_id, done)
            }
            Action::ExternalPlayer(path, at) => {
                if let Err(err) = app.player.open_in_external_player(std::path::Path::new(&path), at) {
                    app.toast(icons::WARNING, theme::DANGER, format!("No se pudo abrir: {err}"));
                }
            }
        }
    }
}

pub(super) fn modal_frame() -> Frame {
    Frame::new()
        .fill(theme::BG_RAISED)
        .stroke(Stroke::new(1.0_f32, theme::STROKE_STRONG))
        .corner_radius(CornerRadius::same(20))
        .shadow(egui::epaint::Shadow {
            offset: [0, 24],
            blur: 60,
            spread: 0,
            color: Color32::from_black_alpha(170),
        })
        .inner_margin(Margin::same(26))
}

/// Rename and confirmation dialogs.
pub(super) fn show_dialogs(app: &mut OrganiCursosApp, ctx: &egui::Context) {
    if let Some((course_id, mut title)) = app.rename.take() {
        let rename_title = app.course_card(course_id).map_or_else(Vocab::course, Vocab::of).rename_title();
        let mut keep = true;
        let mut save = false;
        let modal = egui::Modal::new(Id::new("rename-course"))
            .frame(modal_frame())
            .backdrop_color(Color32::from_black_alpha(150))
            .show(ctx, |ui| {
                ui.set_width(440.0);
                ui.label(egui::RichText::new(rename_title).font(font(20.0, Weight::Display)).color(theme::TEXT));
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new("Déjalo vacío para usar el nombre automático.")
                        .font(font(13.5, Weight::Regular))
                        .color(theme::TEXT_2),
                );
                ui.add_space(16.0);
                let response = ui.add(
                    egui::TextEdit::singleline(&mut title)
                        .font(font(16.0, Weight::Regular))
                        .margin(Margin::symmetric(12, 10))
                        .desired_width(f32::INFINITY),
                );
                if !response.has_focus() && !response.lost_focus() && ui.memory(|m| m.focused().is_none()) {
                    response.request_focus();
                }
                if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    save = true;
                }
                ui.add_space(22.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::pill_sized(ui, None, "Guardar", ButtonKind::Primary, 38.0).clicked() {
                        save = true;
                    }
                    if widgets::pill_sized(ui, None, "Cancelar", ButtonKind::Ghost, 38.0).clicked() {
                        keep = false;
                    }
                });
            });
        if modal.should_close() {
            keep = false;
        }
        if save {
            app.rename_course(course_id, &title);
        } else if keep {
            app.rename = Some((course_id, title));
        }
    }

    if let Some(confirm) = app.confirm.take() {
        let mut keep = true;
        let mut accepted = false;
        let (title, body, button) = match &confirm {
            Confirm::RemoveLibrary { name, .. } => (
                format!("¿Quitar «{name}»?"),
                "Sus cursos dejarán de aparecer en tu biblioteca. Tus archivos y el progreso guardado en la unidad no se borran.".to_string(),
                "Quitar",
            ),
        };
        let modal = egui::Modal::new(Id::new("confirm-dialog"))
            .frame(modal_frame())
            .backdrop_color(Color32::from_black_alpha(150))
            .show(ctx, |ui| {
                ui.set_width(420.0);
                ui.label(egui::RichText::new(title).font(font(20.0, Weight::Display)).color(theme::TEXT));
                ui.add_space(8.0);
                ui.label(egui::RichText::new(body).font(font(14.0, Weight::Regular)).color(theme::TEXT_2));
                ui.add_space(22.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::pill_sized(ui, None, button, ButtonKind::Danger, 38.0).clicked() {
                        accepted = true;
                    }
                    if widgets::pill_sized(ui, None, "Cancelar", ButtonKind::Ghost, 38.0).clicked() {
                        keep = false;
                    }
                });
            });
        if modal.should_close() {
            keep = false;
        }
        if accepted {
            match confirm {
                Confirm::RemoveLibrary { id, .. } => app.remove_library(id),
            }
        } else if keep {
            app.confirm = Some(confirm);
        }
    }
}
