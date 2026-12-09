//! Hand-painted controls. egui's stock widgets look generic; these give the app its own feel:
//! pill buttons, round icon buttons, chips, switches, progress rings and menus.

use std::f32::consts::TAU;
use std::sync::Arc;

use egui::epaint::{PathShape, PathStroke, RectShape};
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, FontId, Galley, Id, Painter, Pos2,
    Rect, Response, Sense, Shape, Stroke, StrokeKind, TextureId, Ui, Vec2,
};

use crate::ui::theme::{self, alpha, font, mix, Weight};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// Bright pill with dark text: the one action that matters on a screen.
    Primary,
    /// Glassy translucent pill.
    Secondary,
    /// Text-only until hovered.
    Ghost,
    Danger,
}

fn hover_t(ui: &Ui, response: &Response) -> f32 {
    ui.ctx()
        .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12)
}

pub fn galley(ui: &Ui, text: impl Into<String>, font_id: FontId, color: Color32) -> Arc<Galley> {
    ui.painter().layout_no_wrap(text.into(), font_id, color)
}

/// Text laid out to `max_width`, at most `max_rows` rows, ending with "…" when cut.
pub fn galley_wrapped(
    ui: &Ui,
    text: &str,
    font_id: FontId,
    color: Color32,
    max_width: f32,
    max_rows: usize,
) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(
        text.to_string(),
        TextFormat {
            font_id,
            color,
            ..Default::default()
        },
    );
    job.wrap = TextWrapping {
        max_width: max_width.max(10.0),
        max_rows,
        break_anywhere: false,
        overflow_character: Some('…'),
    };
    ui.fonts(|fonts| fonts.layout_job(job))
}

/// Paints text clipped to one line with an ellipsis.
pub fn text_line(
    ui: &Ui,
    pos: Pos2,
    text: &str,
    font_id: FontId,
    color: Color32,
    max_width: f32,
) -> Rect {
    let g = galley_wrapped(ui, text, font_id, color, max_width, 1);
    let rect = Rect::from_min_size(pos, g.size());
    ui.painter().galley(pos, g, color);
    rect
}

pub fn pill_sized(
    ui: &mut Ui,
    icon: Option<&str>,
    label: &str,
    kind: ButtonKind,
    height: f32,
) -> Response {
    let font_size = if height >= 46.0 {
        15.5
    } else if height >= 38.0 {
        14.0
    } else {
        13.0
    };
    let fg = match kind {
        ButtonKind::Primary => theme::PRIMARY_TEXT,
        ButtonKind::Danger => theme::DANGER,
        _ => theme::TEXT,
    };
    let text_galley = (!label.is_empty())
        .then(|| galley(ui, label, font(font_size, Weight::Semibold), fg));
    let icon_galley = icon.map(|icon| {
        galley(
            ui,
            icon,
            theme_icon(font_size + 4.0, kind == ButtonKind::Primary),
            fg,
        )
    });
    let gap = if text_galley.is_some() && icon_galley.is_some() {
        8.0
    } else {
        0.0
    };
    let content_w = text_galley.as_ref().map_or(0.0, |g| g.size().x)
        + icon_galley.as_ref().map_or(0.0, |g| g.size().x)
        + gap;
    let pad_x = if text_galley.is_some() {
        height * 0.48
    } else {
        0.0
    };
    let width = (content_w + pad_x * 2.0).max(height);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if ui.is_rect_visible(rect) {
        let t = hover_t(ui, &response);
        let pressed = response.is_pointer_button_down_on();
        let draw = if pressed { rect.shrink(1.0) } else { rect };
        let radius = CornerRadius::same((height / 2.0).min(255.0) as u8);
        let painter = ui.painter();
        match kind {
            ButtonKind::Primary => {
                if t > 0.0 {
                    painter.add(
                        RectShape::filled(draw.expand(3.0), radius, alpha(Color32::WHITE, 0.10 * t))
                            .with_blur_width(10.0),
                    );
                }
                painter.rect_filled(draw, radius, mix(theme::PRIMARY_FILL, Color32::WHITE, t));
            }
            ButtonKind::Secondary => {
                painter.rect(
                    draw,
                    radius,
                    alpha(Color32::WHITE, 0.09 + 0.07 * t),
                    Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.08 + 0.06 * t)),
                    StrokeKind::Inside,
                );
            }
            ButtonKind::Ghost => {
                painter.rect_filled(draw, radius, alpha(Color32::WHITE, 0.07 * t));
            }
            ButtonKind::Danger => {
                painter.rect_filled(draw, radius, alpha(theme::DANGER, 0.12 + 0.08 * t));
            }
        }
        let mut x = rect.center().x - content_w / 2.0;
        if let Some(g) = icon_galley {
            let size = g.size();
            painter.galley(pos2(x, rect.center().y - size.y / 2.0), g, fg);
            x += size.x + gap;
        }
        if let Some(g) = text_galley {
            let size = g.size();
            painter.galley(pos2(x, rect.center().y - size.y / 2.0), g, fg);
        }
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

fn theme_icon(size: f32, filled: bool) -> FontId {
    if filled {
        theme::icon_font(size, true)
    } else {
        font(size, Weight::Regular)
    }
}

/// Round icon button with a soft hover disc.
pub fn icon_button(ui: &mut Ui, icon: &str, size: f32, tooltip: &str) -> Response {
    icon_button_ex(ui, icon, size, tooltip, false, theme::TEXT_2)
}

pub fn icon_button_ex(
    ui: &mut Ui,
    icon: &str,
    size: f32,
    tooltip: &str,
    active: bool,
    color: Color32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let t = hover_t(ui, &response);
        let pressed = response.is_pointer_button_down_on();
        let painter = ui.painter();
        let base = if active { 0.12 } else { 0.0 };
        let disc = alpha(Color32::WHITE, base + 0.09 * t + if pressed { 0.05 } else { 0.0 });
        if disc.a() > 0 {
            painter.circle_filled(rect.center(), size / 2.0, disc);
        }
        let fg = if active {
            theme::TEXT
        } else {
            mix(color, theme::TEXT, t)
        };
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            icon,
            font(size * 0.52, Weight::Regular),
            fg,
        );
    }
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

/// Filter chip.
pub fn chip(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let height = 32.0;
    let g = galley(
        ui,
        label,
        font(13.5, Weight::Medium),
        if selected {
            theme::PRIMARY_TEXT
        } else {
            theme::TEXT_2
        },
    );
    let width = g.size().x + 28.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if ui.is_rect_visible(rect) {
        let t = hover_t(ui, &response);
        let sel = ui
            .ctx()
            .animate_bool_with_time(response.id.with("sel"), selected, 0.15);
        let painter = ui.painter();
        let radius = CornerRadius::same(16);
        let fill = mix(alpha(Color32::WHITE, 0.06 * t), theme::PRIMARY_FILL, sel);
        painter.rect(
            rect,
            radius,
            fill,
            Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.10 * (1.0 - sel))),
            StrokeKind::Inside,
        );
        let color = mix(mix(theme::TEXT_2, theme::TEXT, t), theme::PRIMARY_TEXT, sel);
        let size = g.size();
        painter.galley(rect.center() - size / 2.0, g, color);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Segmented control (tabs). Returns the newly selected index if it changed.
pub fn segmented(ui: &mut Ui, id: Id, labels: &[&str], selected: usize) -> Option<usize> {
    let height = 34.0;
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(rect, CornerRadius::same(10), alpha(Color32::WHITE, 0.05));
    let count = labels.len().max(1) as f32;
    let seg_w = (rect.width() - 6.0) / count;
    let target = selected as f32;
    let pos = ui.ctx().animate_value_with_time(id.with("seg"), target, 0.18);
    let knob = Rect::from_min_size(
        pos2(rect.left() + 3.0 + pos * seg_w, rect.top() + 3.0),
        vec2(seg_w, height - 6.0),
    );
    painter.rect_filled(knob, CornerRadius::same(8), alpha(Color32::WHITE, 0.12));
    let mut changed = None;
    for (index, label) in labels.iter().enumerate() {
        let seg = Rect::from_min_size(
            pos2(rect.left() + 3.0 + index as f32 * seg_w, rect.top() + 3.0),
            vec2(seg_w, height - 6.0),
        );
        let response = ui
            .interact(seg, id.with(index), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if response.clicked() && index != selected {
            changed = Some(index);
        }
        let color = if index == selected {
            theme::TEXT
        } else if response.hovered() {
            mix(theme::TEXT_2, theme::TEXT, 0.5)
        } else {
            theme::TEXT_2
        };
        painter.text(
            seg.center(),
            Align2::CENTER_CENTER,
            *label,
            font(13.0, Weight::Medium),
            color,
        );
    }
    changed
}

/// iOS-style switch.
pub fn switch(ui: &mut Ui, on: &mut bool) -> Response {
    let size = vec2(42.0, 24.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let t = ui
            .ctx()
            .animate_bool_with_time(response.id.with("switch"), *on, 0.16);
        let painter = ui.painter();
        let track = mix(alpha(Color32::WHITE, 0.16), theme::ACCENT, t);
        painter.rect_filled(rect, CornerRadius::same(12), track);
        let knob_x = egui::lerp((rect.left() + 12.0)..=(rect.right() - 12.0), t);
        painter.circle_filled(
            pos2(knob_x, rect.center().y + 1.0),
            9.5,
            Color32::from_black_alpha(60),
        );
        painter.circle_filled(pos2(knob_x, rect.center().y), 9.0, Color32::WHITE);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Thin rounded progress bar.
pub fn progress_bar(painter: &Painter, rect: Rect, fraction: f32, color: Color32, track: Color32) {
    let radius = CornerRadius::same((rect.height() / 2.0).min(255.0) as u8);
    if track.a() > 0 {
        painter.rect_filled(rect, radius, track);
    }
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction <= 0.0 {
        return;
    }
    let width = (rect.width() * fraction).max(rect.height());
    let fill = Rect::from_min_size(rect.min, vec2(width.min(rect.width()), rect.height()));
    painter.rect_filled(fill, radius, color);
}

/// Progress ring (status of a lesson, countdowns).
pub fn ring(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    width: f32,
    fraction: f32,
    color: Color32,
    track: Color32,
) {
    if track.a() > 0 {
        painter.circle_stroke(center, radius, Stroke::new(width, track));
    }
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction <= 0.001 {
        return;
    }
    if fraction >= 0.999 {
        painter.circle_stroke(center, radius, Stroke::new(width, color));
        return;
    }
    let start = -TAU / 4.0;
    arc(painter, center, radius, start, start + TAU * fraction, width, color);
}

pub fn arc(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    from: f32,
    to: f32,
    width: f32,
    color: Color32,
) {
    let steps = (((to - from).abs() / TAU) * 64.0).ceil().max(4.0) as usize;
    let points: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let a = from + (to - from) * i as f32 / steps as f32;
            center + vec2(a.cos(), a.sin()) * radius
        })
        .collect();
    painter.add(Shape::Path(PathShape {
        points,
        closed: false,
        fill: Color32::TRANSPARENT,
        stroke: PathStroke::new(width, color),
    }));
}

/// Rotating arc spinner. Keeps requesting repaints while visible.
pub fn spinner(ui: &Ui, center: Pos2, radius: f32, color: Color32) {
    let time = ui.input(|i| i.time) as f32;
    let start = time * 5.0;
    let sweep = TAU * (0.25 + 0.18 * (time * 1.6).sin().abs());
    let painter = ui.painter();
    painter.circle_stroke(center, radius, Stroke::new(3.0_f32, alpha(color, 0.15)));
    arc(painter, center, radius, start, start + sweep, 3.0, color);
    ui.ctx().request_repaint();
}

/// Image painted into a rounded rect, cropped to fill it ("object-fit: cover").
pub fn paint_image_cover(
    painter: &Painter,
    rect: Rect,
    texture: TextureId,
    texture_size: Vec2,
    radius: CornerRadius,
    tint: Color32,
) {
    let uv = cover_uv(texture_size, rect.size());
    painter.add(RectShape::filled(rect, radius, tint).with_texture(texture, uv));
}

pub fn cover_uv(texture_size: Vec2, target: Vec2) -> Rect {
    if texture_size.x <= 0.0 || texture_size.y <= 0.0 || target.x <= 0.0 || target.y <= 0.0 {
        return Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    }
    let tex_aspect = texture_size.x / texture_size.y;
    let target_aspect = target.x / target.y;
    if tex_aspect > target_aspect {
        let w = target_aspect / tex_aspect;
        let x0 = (1.0 - w) / 2.0;
        Rect::from_min_max(pos2(x0, 0.0), pos2(x0 + w, 1.0))
    } else {
        let h = tex_aspect / target_aspect;
        // Slightly above center: faces and titles usually sit in the upper half.
        let y0 = (1.0 - h) * 0.4;
        Rect::from_min_max(pos2(0.0, y0), pos2(1.0, y0 + h))
    }
}

/// Vertical gradient (top color → bottom color) over a rectangle.
pub fn vertical_gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// Horizontal gradient (left color → right color) over a rectangle.
pub fn horizontal_gradient(painter: &Painter, rect: Rect, left: Color32, right: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), left);
    mesh.colored_vertex(rect.right_top(), right);
    mesh.colored_vertex(rect.left_bottom(), left);
    mesh.colored_vertex(rect.right_bottom(), right);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// Soft drop shadow under a rounded rect.
pub fn soft_shadow(painter: &Painter, rect: Rect, radius: u8, strength: f32) {
    painter.add(
        RectShape::filled(
            rect.translate(vec2(0.0, 10.0)).expand(2.0),
            CornerRadius::same(radius),
            Color32::from_black_alpha((120.0 * strength) as u8),
        )
        .with_blur_width(28.0),
    );
}

/// Row inside popup menus.
pub fn menu_item(ui: &mut Ui, icon: &str, label: &str, danger: bool) -> Response {
    let width = ui.available_width().max(210.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 36.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let t = hover_t(ui, &response);
        let painter = ui.painter();
        if t > 0.0 {
            painter.rect_filled(rect, CornerRadius::same(8), alpha(Color32::WHITE, 0.08 * t));
        }
        let color = if danger { theme::DANGER } else { theme::TEXT };
        painter.text(
            pos2(rect.left() + 12.0, rect.center().y),
            Align2::LEFT_CENTER,
            icon,
            font(17.0, Weight::Regular),
            if danger { theme::DANGER } else { theme::TEXT_2 },
        );
        painter.text(
            pos2(rect.left() + 40.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font(14.0, Weight::Regular),
            color,
        );
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// A small rounded label ("Terminado", "Sin conexión").
pub fn badge(painter: &Painter, ui: &Ui, anchor: Pos2, text: &str, icon: Option<&str>, fg: Color32, bg: Color32) -> Rect {
    let label = match icon {
        Some(icon) => format!("{icon}  {text}"),
        None => text.to_string(),
    };
    let g = galley(ui, label, font(12.0, Weight::Semibold), fg);
    let rect = Rect::from_min_size(anchor, g.size() + vec2(16.0, 8.0));
    painter.rect_filled(rect, CornerRadius::same(10), bg);
    painter.galley(rect.min + vec2(8.0, 4.0), g, fg);
    rect
}

pub fn format_clock(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as i64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn format_duration_long(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let total_minutes = (seconds + 30) / 60;
    let h = total_minutes / 60;
    let m = total_minutes % 60;
    if total_minutes == 0 {
        return if seconds > 0 { "1 min".into() } else { "0 min".into() };
    }
    match (h, m) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

pub fn plural(count: i64, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_and_duration_formatting() {
        assert_eq!(format_clock(0.0), "0:00");
        assert_eq!(format_clock(75.9), "1:15");
        assert_eq!(format_clock(3725.0), "1:02:05");
        assert_eq!(format_duration_long(20), "1 min");
        assert_eq!(format_duration_long(90 * 60), "1 h 30 min");
        assert_eq!(format_duration_long(3600 * 2), "2 h");
        assert_eq!(plural(1, "clase", "clases"), "1 clase");
        assert_eq!(plural(3, "clase", "clases"), "3 clases");
    }

    #[test]
    fn cover_uv_crops_to_fill() {
        let uv = cover_uv(vec2(1000.0, 1000.0), vec2(160.0, 90.0));
        assert!((uv.height() - 0.5625).abs() < 1e-3);
        assert!((uv.width() - 1.0).abs() < 1e-6);
        let uv = cover_uv(vec2(2000.0, 500.0), vec2(160.0, 90.0));
        assert!((uv.width() - (16.0 / 9.0) / 4.0).abs() < 1e-3);
    }
}
