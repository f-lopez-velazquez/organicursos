//! Visual language: palette, typography and global egui style.

use std::sync::Arc;

use egui::epaint::Shadow;
use egui::style::{ScrollStyle, TextCursorStyle};
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Vec2,
};

// ── Palette ────────────────────────────────────────────────────────────────────────────────
pub const BG: Color32 = Color32::from_rgb(10, 11, 14);
pub const BG_RAISED: Color32 = Color32::from_rgb(16, 18, 23);
pub const SURFACE: Color32 = Color32::from_rgb(23, 26, 32);
pub const SURFACE_HOVER: Color32 = Color32::from_rgb(31, 35, 43);
pub const SURFACE_ACTIVE: Color32 = Color32::from_rgb(40, 45, 55);
pub const STROKE: Color32 = Color32::from_rgba_premultiplied(18, 18, 18, 18);
pub const STROKE_STRONG: Color32 = Color32::from_rgba_premultiplied(32, 32, 32, 32);

pub const TEXT: Color32 = Color32::from_rgb(242, 243, 245);
pub const TEXT_2: Color32 = Color32::from_rgb(163, 168, 179);
pub const TEXT_3: Color32 = Color32::from_rgb(108, 114, 128);

pub const ACCENT: Color32 = Color32::from_rgb(139, 124, 255);
pub const SUCCESS: Color32 = Color32::from_rgb(61, 214, 140);
pub const WARNING: Color32 = Color32::from_rgb(245, 181, 68);
pub const DANGER: Color32 = Color32::from_rgb(242, 109, 109);

/// Primary buttons are bright pills with dark text.
pub const PRIMARY_FILL: Color32 = Color32::from_rgb(245, 246, 248);
pub const PRIMARY_TEXT: Color32 = Color32::from_rgb(12, 13, 16);

pub const RADIUS_LG: u8 = 16;
pub const RADIUS_MD: u8 = 12;
pub const RADIUS_SM: u8 = 8;

/// `color` at opacity `a`, blended like CSS (in gamma space). egui 0.31's
/// `from_rgba_unmultiplied` premultiplies in linear space, which makes light tints far
/// brighter than intended (white at 5% would render at ~25%).
pub fn alpha(color: Color32, a: f32) -> Color32 {
    color.gamma_multiply(a.clamp(0.0, 1.0))
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(
        lerp(a.r(), b.r()),
        lerp(a.g(), b.g()),
        lerp(a.b(), b.b()),
        lerp(a.a(), b.a()),
    )
}

// ── Typography ─────────────────────────────────────────────────────────────────────────────
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
    Display,
}

pub fn font(size: f32, weight: Weight) -> FontId {
    let family = match weight {
        Weight::Regular => FontFamily::Proportional,
        Weight::Medium => FontFamily::Name("medium".into()),
        Weight::Semibold => FontFamily::Name("semibold".into()),
        Weight::Display => FontFamily::Name("display".into()),
    };
    FontId::new(size, family)
}

/// Phosphor icon font: regular glyphs come with every text family; these select other cuts.
pub fn icon_font(size: f32, filled: bool) -> FontId {
    if filled {
        FontId::new(size, FontFamily::Name("ph-fill".into()))
    } else {
        FontId::new(size, FontFamily::Name("ph-bold".into()))
    }
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let add = |fonts: &mut FontDefinitions, name: &str, bytes: &'static [u8]| {
        fonts
            .font_data
            .insert(name.to_string(), Arc::new(FontData::from_static(bytes)));
    };
    add(&mut fonts, "inter", include_bytes!("../../assets/fonts/Inter-Regular.ttf"));
    add(&mut fonts, "inter-medium", include_bytes!("../../assets/fonts/Inter-Medium.ttf"));
    add(&mut fonts, "inter-semibold", include_bytes!("../../assets/fonts/Inter-SemiBold.ttf"));
    add(&mut fonts, "inter-display", include_bytes!("../../assets/fonts/InterDisplay-Bold.ttf"));
    add(&mut fonts, "phosphor", egui_phosphor::Variant::Regular.font_bytes());
    add(&mut fonts, "phosphor-fill", egui_phosphor::Variant::Fill.font_bytes());
    add(&mut fonts, "phosphor-bold", egui_phosphor::Variant::Bold.font_bytes());

    // Keep egui's bundled fonts as the last fallback (emoji, symbols, CJK coverage).
    let fallbacks: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    let family = |primary: &str| {
        let mut list = vec![primary.to_string(), "phosphor".to_string()];
        list.extend(fallbacks.iter().cloned());
        list
    };
    fonts.families.insert(FontFamily::Proportional, family("inter"));
    fonts
        .families
        .insert(FontFamily::Name("medium".into()), family("inter-medium"));
    fonts
        .families
        .insert(FontFamily::Name("semibold".into()), family("inter-semibold"));
    fonts
        .families
        .insert(FontFamily::Name("display".into()), family("inter-display"));
    fonts.families.insert(
        FontFamily::Name("ph-fill".into()),
        vec!["phosphor-fill".into(), "inter".into()],
    );
    fonts.families.insert(
        FontFamily::Name("ph-bold".into()),
        vec!["phosphor-bold".into(), "inter".into()],
    );
    if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
        mono.push("inter".into());
        mono.push("phosphor".into());
    }
    ctx.set_fonts(fonts);
}

pub fn apply_style(ctx: &egui::Context, reduced_motion: bool) {
    ctx.all_styles_mut(|style| {
        let mut visuals = egui::Visuals::dark();
        visuals.dark_mode = true;
        visuals.override_text_color = None;
        visuals.panel_fill = BG;
        visuals.window_fill = BG_RAISED;
        visuals.extreme_bg_color = Color32::from_rgb(14, 16, 20);
        visuals.faint_bg_color = SURFACE;
        visuals.code_bg_color = SURFACE;
        visuals.hyperlink_color = ACCENT;
        visuals.window_corner_radius = CornerRadius::same(RADIUS_LG);
        visuals.menu_corner_radius = CornerRadius::same(RADIUS_MD);
        visuals.window_stroke = Stroke::new(1.0_f32, STROKE_STRONG);
        visuals.window_shadow = Shadow {
            offset: [0, 18],
            blur: 48,
            spread: 0,
            color: Color32::from_black_alpha(150),
        };
        visuals.popup_shadow = Shadow {
            offset: [0, 10],
            blur: 28,
            spread: 0,
            color: Color32::from_black_alpha(140),
        };
        visuals.selection.bg_fill = alpha(ACCENT, 0.35);
        visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
        visuals.text_cursor = TextCursorStyle {
            stroke: Stroke::new(2.0_f32, ACCENT),
            ..Default::default()
        };
        visuals.striped = false;
        visuals.slider_trailing_fill = true;
        visuals.collapsing_header_frame = false;
        visuals.indent_has_left_vline = false;
        visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);

        let radius = CornerRadius::same(RADIUS_SM + 2);
        let widgets = &mut visuals.widgets;
        widgets.noninteractive.bg_fill = SURFACE;
        widgets.noninteractive.weak_bg_fill = SURFACE;
        widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, STROKE);
        widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_2);
        widgets.noninteractive.corner_radius = radius;
        widgets.inactive.bg_fill = SURFACE;
        widgets.inactive.weak_bg_fill = SURFACE;
        widgets.inactive.bg_stroke = Stroke::new(1.0_f32, STROKE);
        widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
        widgets.inactive.corner_radius = radius;
        widgets.hovered.bg_fill = SURFACE_HOVER;
        widgets.hovered.weak_bg_fill = SURFACE_HOVER;
        widgets.hovered.bg_stroke = Stroke::new(1.0_f32, STROKE_STRONG);
        widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT);
        widgets.hovered.corner_radius = radius;
        widgets.hovered.expansion = 0.0;
        widgets.active.bg_fill = SURFACE_ACTIVE;
        widgets.active.weak_bg_fill = SURFACE_ACTIVE;
        widgets.active.bg_stroke = Stroke::new(1.0_f32, alpha(ACCENT, 0.6));
        widgets.active.fg_stroke = Stroke::new(1.0_f32, TEXT);
        widgets.active.corner_radius = radius;
        widgets.active.expansion = 0.0;
        widgets.open = widgets.active;
        style.visuals = visuals;

        style.text_styles = [
            (TextStyle::Small, font(12.0, Weight::Regular)),
            (TextStyle::Body, font(14.5, Weight::Regular)),
            (TextStyle::Button, font(14.0, Weight::Medium)),
            (TextStyle::Heading, font(22.0, Weight::Display)),
            (
                TextStyle::Monospace,
                FontId::new(13.0, FontFamily::Monospace),
            ),
        ]
        .into();

        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(14.0, 8.0);
        style.spacing.interact_size = Vec2::new(36.0, 30.0);
        style.spacing.menu_margin = egui::Margin::same(8);
        style.spacing.window_margin = egui::Margin::same(20);
        style.spacing.text_edit_width = 260.0;
        let mut scroll = ScrollStyle::floating();
        scroll.bar_width = 8.0;
        scroll.floating_width = 3.0;
        scroll.floating_allocated_width = 0.0;
        style.spacing.scroll = scroll;
        style.animation_time = if reduced_motion { 0.0 } else { 0.16 };
        style.interaction.tooltip_delay = 0.45;
        style.interaction.selectable_labels = false;
        style.url_in_tooltip = false;
    });
}
