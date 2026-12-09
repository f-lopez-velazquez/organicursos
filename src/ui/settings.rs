//! Settings: one calm sheet with only what people actually change — their folders, their
//! drives, a handful of playback preferences, backups and the about box.

use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, Frame, Id, Layout, Margin, Rect, Sense,
    Stroke, Ui,
};
use egui_phosphor::regular as icons;

use crate::config::{APP_VERSION, CREATOR_NAME, DONATION_URL, PRODUCT_NAME, REPO_URL, WEBSITE_URL};
use crate::models::LibraryRecord;
use crate::storage::automount::{self, human_size};
use crate::ui::theme::{self, alpha, font, Weight};
use crate::ui::widgets::{self, ButtonKind};
use crate::ui::{Confirm, OrganiCursosApp};

#[derive(Clone, Copy)]
enum Setting {
    AutoplayNext,
    RestoreLast,
    Subtitles,
    AutoDrives,
    PortableSync,
    ReducedMotion,
    LowResource,
    AutoSync,
}

enum Action {
    Close,
    AddFolder,
    Reindex(i64),
    Remove(i64, String),
    Relink(i64),
    OpenFolder(String),
    Eject(String, String),
    Mount(String),
    Rescan,
    Export,
    Import,
    OpenUrl(&'static str),
    Set(Setting, bool),
    ForgetSyncAdjustments,
}

pub(super) fn show(app: &mut OrganiCursosApp, ctx: &egui::Context) {
    if !app.settings_open {
        return;
    }
    let mut actions = Vec::new();
    let screen = ctx.screen_rect();
    let width = (screen.width() - 48.0).min(680.0);
    let height = (screen.height() - 96.0).min(760.0);
    let modal = egui::Modal::new(Id::new("settings-sheet"))
        .frame(super::course::modal_frame().inner_margin(Margin::same(0)))
        .backdrop_color(Color32::from_black_alpha(150))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.set_max_height(height);
            // Header.
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.set_min_height(40.0);
                ui.add_space(28.0);
                ui.label(egui::RichText::new("Ajustes").font(font(22.0, Weight::Display)).color(theme::TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(16.0);
                    if widgets::icon_button(ui, icons::X, 38.0, "Cerrar (Esc)").clicked() {
                        actions.push(Action::Close);
                    }
                });
            });
            ui.add_space(12.0);
            let line_y = ui.cursor().top();
            ui.painter().hline(ui.max_rect().x_range(), line_y, Stroke::new(1.0_f32, theme::STROKE));
            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .max_height(height - 88.0)
                .show(ui, |ui| {
                    Frame::NONE.inner_margin(Margin::symmetric(28, 20)).show(ui, |ui| {
                        ui.set_width(width - 56.0);
                        libraries_section(app, ui, &mut actions);
                        drives_section(app, ui, &mut actions);
                        playback_section(app, ui, &mut actions);
                        data_section(ui, &mut actions);
                        shortcuts_section(ui);
                        about_section(app, ui, &mut actions);
                    });
                });
        });
    // A confirmation dialog on top must not close the sheet underneath.
    if modal.should_close() && app.confirm.is_none() {
        actions.push(Action::Close);
    }
    apply(app, ctx, actions);
}

fn section_title(ui: &mut Ui, title: &str, add_right: impl FnOnce(&mut Ui)) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        ui.label(
            egui::RichText::new(title.to_uppercase())
                .font(font(11.5, Weight::Semibold))
                .color(theme::TEXT_3),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), add_right);
    });
    ui.add_space(6.0);
}

fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(alpha(Color32::WHITE, 0.035))
        .stroke(Stroke::new(1.0_f32, alpha(Color32::WHITE, 0.06)))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

/// Leading round icon + two lines of text; returns the remaining Ui for trailing buttons.
fn row_text(ui: &mut Ui, icon: &str, icon_color: Color32, title: &str, detail: &str, reserve: f32) {
    let (disc, _) = ui.allocate_exact_size(vec2(38.0, 38.0), Sense::hover());
    ui.painter().circle_filled(disc.center(), 19.0, alpha(icon_color, 0.14));
    ui.painter().text(disc.center(), Align2::CENTER_CENTER, icon, font(18.0, Weight::Regular), icon_color);
    ui.add_space(10.0);
    let text_w = (ui.available_width() - reserve).max(80.0);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        let t = widgets::galley_wrapped(ui, title, font(14.5, Weight::Semibold), theme::TEXT, text_w, 1);
        let (r, _) = ui.allocate_exact_size(vec2(text_w, t.size().y), Sense::hover());
        ui.painter().galley(r.min, t, theme::TEXT);
        if !detail.is_empty() {
            let d = widgets::galley_wrapped(ui, detail, font(12.5, Weight::Regular), theme::TEXT_3, text_w, 2);
            let (r, _) = ui.allocate_exact_size(vec2(text_w, d.size().y), Sense::hover());
            ui.painter().galley(r.min, d, theme::TEXT_3);
        }
    });
}

/// A folder as people recognise it: `~` for home and only the last few folders.
fn friendly_path(path: &str) -> String {
    let mut shown = path.replace('\\', "/");
    if let Some(dirs) = directories::BaseDirs::new() {
        let home = dirs.home_dir().to_string_lossy().replace('\\', "/");
        if !home.is_empty() && crate::storage::availability::contains(&home, &shown) {
            if let Some(rest) = shown.get(home.len()..) {
                shown = format!("~{rest}");
            }
        }
    }
    let parts: Vec<&str> = shown.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() > 3 {
        format!("…/{}", parts[parts.len() - 3..].join("/"))
    } else {
        shown
    }
}

fn libraries_section(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    section_title(ui, "Tus carpetas", |ui| {
        if widgets::pill_sized(ui, Some(icons::PLUS), "Agregar", ButtonKind::Secondary, 32.0).clicked() {
            actions.push(Action::AddFolder);
        }
    });
    if app.libraries.is_empty() {
        card(ui, |ui| {
            ui.label(
                egui::RichText::new("Aún no agregas carpetas. Elige la carpeta donde guardas tus cursos o series y OrganiCursos los ordena por ti.")
                    .font(font(13.5, Weight::Regular))
                    .color(theme::TEXT_2),
            );
        });
    }
    let libraries: Vec<LibraryRecord> = app.libraries.clone();
    for library in &libraries {
        let (courses, series) = app
            .courses
            .iter()
            .filter(|c| c.library_id == library.id)
            .fold((0usize, 0usize), |(all, shows), c| (all + 1, shows + usize::from(c.is_series())));
        let contents = crate::ui::vocab::Vocab::contents(courses, series);
        let indexing = app.jobs.iter().any(|j| crate::storage::availability::normalize(&j.root) == crate::storage::availability::normalize(&library.root_path));
        card(ui, |ui| {
            ui.horizontal(|ui| {
                let on_drive = crate::storage::volumes::display_label(library.volume_label.as_deref()).is_some();
                let (icon, color) = match (library.is_available, on_drive) {
                    (false, _) => (icons::PLUG, theme::WARNING),
                    (true, true) => (icons::HARD_DRIVES, theme::ACCENT),
                    (true, false) => (icons::FOLDER_SIMPLE, theme::ACCENT),
                };
                let status = if indexing {
                    "Analizando…".to_string()
                } else if library.is_available {
                    contents
                } else {
                    format!("{contents} · desconectada")
                };
                let detail = format!("{status} · {}", friendly_path(&library.root_path));
                row_text(ui, icon, color, &library.name, &detail, 128.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if widgets::icon_button(ui, icons::TRASH, 34.0, "Quitar de la biblioteca (no borra archivos)").clicked() {
                        actions.push(Action::Remove(library.id, library.name.clone()));
                    }
                    if library.is_available {
                        if widgets::icon_button(ui, icons::FOLDER_OPEN, 34.0, "Abrir la carpeta").clicked() {
                            actions.push(Action::OpenFolder(library.root_path.clone()));
                        }
                        if !indexing
                            && widgets::icon_button(ui, icons::ARROWS_CLOCKWISE, 34.0, "Volver a analizar (busca clases nuevas)").clicked()
                        {
                            actions.push(Action::Reindex(library.id));
                        }
                    } else if widgets::icon_button(ui, icons::MAGNIFYING_GLASS, 34.0, "¿La moviste? Indica dónde está ahora").clicked() {
                        actions.push(Action::Relink(library.id));
                    }
                });
            });
        });
        ui.add_space(8.0);
    }
    ui.add_space(14.0);
}

fn drives_section(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    section_title(ui, "Unidades externas", |ui| {
        if widgets::icon_button(ui, icons::ARROWS_CLOCKWISE, 32.0, "Buscar unidades").clicked() {
            actions.push(Action::Rescan);
        }
    });
    let volumes: Vec<_> = app.volumes.iter().filter(|v| v.is_removable).cloned().collect();
    let unmounted: Vec<_> = app
        .devices
        .iter()
        .filter(|d| d.mount_point.is_none() && !d.fs_type.trim().is_empty())
        .cloned()
        .collect();
    if volumes.is_empty() && unmounted.is_empty() {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                row_text(
                    ui,
                    icons::USB,
                    theme::TEXT_3,
                    "No hay unidades conectadas",
                    "Conecta una memoria o disco externo: aparecerá aquí y tus cursos y series se abrirán solos.",
                    0.0,
                );
            });
        });
    }
    for volume in &volumes {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                let free = if volume.total_bytes > 0 {
                    format!(
                        "{} libres de {}",
                        human_size(volume.available_bytes),
                        human_size(volume.total_bytes)
                    )
                } else {
                    String::new()
                };
                let fs = volume.file_system.to_uppercase();
                let detail = [fs, free].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                row_text(ui, icons::USB, theme::SUCCESS, &volume.name, &detail, 120.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::pill_sized(ui, Some(icons::EJECT), "Expulsar", ButtonKind::Secondary, 32.0)
                        .on_hover_text("Guarda tu progreso y prepara la unidad para retirarla")
                        .clicked()
                    {
                        actions.push(Action::Eject(volume.mount_point.clone(), volume.name.clone()));
                    }
                });
            });
        });
        ui.add_space(8.0);
    }
    if automount::can_mount() {
        for device in &unmounted {
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    let detail = format!("{} · {} · sin abrir", device.fs_type.to_uppercase(), human_size(device.size_bytes));
                    row_text(ui, icons::USB, theme::TEXT_2, &device.display_name(), &detail, 120.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::pill_sized(ui, None, "Abrir", ButtonKind::Primary, 32.0).clicked() {
                            actions.push(Action::Mount(device.device.clone()));
                        }
                    });
                });
            });
            ui.add_space(8.0);
        }
    }
    ui.add_space(8.0);
    switch_row(
        ui,
        "Abrir las unidades automáticamente",
        "Al conectar una memoria o disco, OrganiCursos lo abre y retoma donde ibas.",
        app.settings.auto_detect_external_drives,
        Setting::AutoDrives,
        actions,
    );
    switch_row(
        ui,
        "Guardar el progreso también en la unidad",
        "Tu avance viaja con el disco y se recupera en cualquier computadora.",
        app.settings.portable_vault_sync_enabled,
        Setting::PortableSync,
        actions,
    );
    ui.add_space(18.0);
}

fn switch_row(ui: &mut Ui, title: &str, detail: &str, value: bool, setting: Setting, actions: &mut Vec<Action>) {
    let width = ui.available_width();
    ui.horizontal(|ui| {
        ui.set_min_height(48.0);
        let text_w = width - 70.0;
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let t = widgets::galley_wrapped(ui, title, font(14.0, Weight::Medium), theme::TEXT, text_w, 1);
            let (r, _) = ui.allocate_exact_size(vec2(text_w, t.size().y), Sense::hover());
            ui.painter().galley(r.min, t, theme::TEXT);
            if !detail.is_empty() {
                let d = widgets::galley_wrapped(ui, detail, font(12.5, Weight::Regular), theme::TEXT_3, text_w, 2);
                let (r, _) = ui.allocate_exact_size(vec2(text_w, d.size().y), Sense::hover());
                ui.painter().galley(r.min, d, theme::TEXT_3);
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut on = value;
            widgets::switch(ui, &mut on);
            if on != value {
                actions.push(Action::Set(setting, on));
            }
        });
    });
    ui.add_space(6.0);
}

fn playback_section(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    section_title(ui, "Reproducción", |_| {});
    switch_row(
        ui,
        "Pasar a la siguiente clase sola",
        "Al terminar una clase, la siguiente empieza tras una cuenta regresiva que puedes cancelar.",
        app.settings.autoplay_next,
        Setting::AutoplayNext,
        actions,
    );
    switch_row(
        ui,
        "Al abrir, retomar la última clase",
        "OrganiCursos arranca directamente donde te quedaste.",
        app.settings.auto_restore_last_lesson,
        Setting::RestoreLast,
        actions,
    );
    switch_row(
        ui,
        "Sincronizar voz e imagen automáticamente",
        "Con audífonos Bluetooth o barras de sonido la voz llega tarde. La imagen espera lo necesario para coincidir; puedes afinarlo en el reproductor.",
        app.settings.auto_audio_sync,
        Setting::AutoSync,
        actions,
    );
    if !app.settings.audio_sync_trims.is_empty() {
        let count = app.settings.audio_sync_trims.len() as i64;
        ui.horizontal(|ui| {
            let text = format!(
                "{} guardado{} en este equipo",
                widgets::plural(count, "ajuste fino", "ajustes finos"),
                if count == 1 { "" } else { "s" }
            );
            let g = widgets::galley(ui, text, font(12.5, Weight::Regular), theme::TEXT_3);
            let (r, _) = ui.allocate_exact_size(vec2(g.size().x + 8.0, 30.0), Sense::hover());
            ui.painter().galley(pos2(r.left(), r.center().y - g.size().y / 2.0), g, theme::TEXT_3);
            if widgets::pill_sized(ui, None, "Olvidar", ButtonKind::Ghost, 30.0).clicked() {
                actions.push(Action::ForgetSyncAdjustments);
            }
        });
        ui.add_space(6.0);
    }
    switch_row(
        ui,
        "Mostrar subtítulos cuando existan",
        "",
        app.settings.subtitles_enabled,
        Setting::Subtitles,
        actions,
    );
    switch_row(
        ui,
        "Modo ligero",
        "Reduce la resolución del video para equipos modestos o discos lentos.",
        app.settings.low_resource_mode,
        Setting::LowResource,
        actions,
    );
    switch_row(
        ui,
        "Reducir animaciones",
        "",
        app.settings.reduced_motion,
        Setting::ReducedMotion,
        actions,
    );
    ui.add_space(18.0);
}

fn data_section(ui: &mut Ui, actions: &mut Vec<Action>) {
    section_title(ui, "Copia de seguridad", |_| {});
    card(ui, |ui| {
        ui.horizontal(|ui| {
            row_text(
                ui,
                icons::ARCHIVE,
                theme::ACCENT,
                "Tu progreso, notas y portadas en un solo archivo",
                "Úsalo para cambiar de computadora o por tranquilidad.",
                250.0,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::pill_sized(ui, None, "Restaurar", ButtonKind::Ghost, 32.0).clicked() {
                    actions.push(Action::Import);
                }
                if widgets::pill_sized(ui, None, "Guardar copia", ButtonKind::Secondary, 32.0).clicked() {
                    actions.push(Action::Export);
                }
            });
        });
    });
    ui.add_space(22.0);
}

fn shortcuts_section(ui: &mut Ui) {
    section_title(ui, "Atajos de teclado", |_| {});
    let shortcuts = [
        ("Espacio", "Reproducir o pausar"),
        ("← →", "5 segundos"),
        ("J  L", "10 segundos"),
        ("F", "Pantalla completa"),
        ("N  P", "Clase siguiente / anterior"),
        ("[  ]", "Velocidad"),
        ("B", "Marcador en este momento"),
        ("C", "Subtítulos"),
        (",  .", "Sincronía voz e imagen"),
        ("Ctrl K", "Buscar"),
        ("Esc", "Volver"),
    ];
    let col_w = (ui.available_width() - 16.0) / 2.0;
    for pair in shortcuts.chunks(2) {
        ui.horizontal(|ui| {
            for (key, label) in pair {
                let (cell, _) = ui.allocate_exact_size(vec2(col_w, 30.0), Sense::hover());
                let painter = ui.painter();
                let key_g = widgets::galley(ui, *key, font(12.0, Weight::Semibold), theme::TEXT);
                let key_rect = Rect::from_min_size(
                    pos2(cell.left(), cell.center().y - 11.0),
                    vec2((key_g.size().x + 14.0).max(30.0), 22.0),
                );
                painter.rect_filled(key_rect, CornerRadius::same(6), alpha(Color32::WHITE, 0.07));
                painter.galley(key_rect.center() - key_g.size() / 2.0, key_g, theme::TEXT);
                painter.text(
                    pos2(cell.left() + 84.0, cell.center().y),
                    Align2::LEFT_CENTER,
                    *label,
                    font(13.0, Weight::Regular),
                    theme::TEXT_2,
                );
            }
        });
    }
    ui.add_space(22.0);
}

fn about_section(app: &mut OrganiCursosApp, ui: &mut Ui, actions: &mut Vec<Action>) {
    let logo = app.logo(ui.ctx());
    let engine_ok = app.toolchain.ffmpeg.is_some() && app.toolchain.ffprobe.is_some();
    card(ui, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
            ui.painter().image(
                logo.id(),
                r,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(
                    egui::RichText::new(format!("{PRODUCT_NAME} {APP_VERSION}"))
                        .font(font(15.0, Weight::Semibold))
                        .color(theme::TEXT),
                );
                ui.label(
                    egui::RichText::new(format!("Hecho por {CREATOR_NAME}"))
                        .font(font(12.5, Weight::Regular))
                        .color(theme::TEXT_3),
                );
                let (engine_icon, engine_text, engine_color) = if engine_ok {
                    (icons::CHECK_CIRCLE, "Motor de video listo", theme::SUCCESS)
                } else {
                    (icons::WARNING, "Falta el motor de video: reinstala la app", theme::WARNING)
                };
                ui.label(
                    egui::RichText::new(format!("{engine_icon} {engine_text}"))
                        .font(font(12.5, Weight::Medium))
                        .color(engine_color),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // Right to left: the first one added sits farthest right, so the invitation
                // to support the project ends up last when reading.
                if widgets::pill_sized(ui, Some(icons::HEART), "Apoyar", ButtonKind::Secondary, 32.0)
                    .on_hover_text("Un donativo por PayPal ayuda a mantener y mejorar la app")
                    .clicked()
                {
                    actions.push(Action::OpenUrl(DONATION_URL));
                }
                if widgets::pill_sized(ui, Some(icons::GLOBE), "Sitio", ButtonKind::Ghost, 32.0).clicked() {
                    actions.push(Action::OpenUrl(WEBSITE_URL));
                }
                if widgets::pill_sized(ui, Some(icons::GITHUB_LOGO), "Código", ButtonKind::Ghost, 32.0).clicked() {
                    actions.push(Action::OpenUrl(REPO_URL));
                }
            });
        });
    });
    ui.add_space(4.0);
}

fn apply(app: &mut OrganiCursosApp, ctx: &egui::Context, actions: Vec<Action>) {
    for action in actions {
        match action {
            Action::Close => app.settings_open = false,
            Action::AddFolder => app.pick_folder(),
            Action::Reindex(id) => app.reindex_library(id),
            Action::Remove(id, name) => app.confirm = Some(Confirm::RemoveLibrary { id, name }),
            Action::Relink(id) => app.relink_library(id),
            Action::OpenFolder(path) => app.open_in_file_manager(&path),
            Action::Eject(mount_point, name) => app.eject_drive(mount_point, name),
            Action::Mount(device) => app.mount_device(device),
            Action::Rescan => app.rescan_drives(),
            Action::Export => app.export_backup(),
            Action::Import => app.import_backup(),
            Action::OpenUrl(url) => {
                let _ = open::that_detached(url);
            }
            Action::ForgetSyncAdjustments => {
                app.sync.clear_trims(&mut app.settings, &mut app.player);
                app.persist_settings_now();
            }
            Action::Set(setting, value) => {
                match setting {
                    Setting::AutoplayNext => app.settings.autoplay_next = value,
                    Setting::RestoreLast => app.settings.auto_restore_last_lesson = value,
                    Setting::Subtitles => {
                        app.settings.subtitles_enabled = value;
                        app.player.subtitles_enabled = value;
                    }
                    Setting::AutoDrives => app.settings.auto_detect_external_drives = value,
                    Setting::PortableSync => app.settings.portable_vault_sync_enabled = value,
                    Setting::ReducedMotion => {
                        app.settings.reduced_motion = value;
                        theme::apply_style(ctx, value);
                    }
                    Setting::LowResource => {
                        app.settings.low_resource_mode = value;
                        app.player.set_low_resource_mode(value);
                    }
                    Setting::AutoSync => {
                        app.settings.auto_audio_sync = value;
                        app.sync.apply_now(&app.settings, &mut app.player);
                    }
                }
                // Saved right away: the drive watcher and the saver read these from the DB.
                app.persist_settings_now();
            }
        }
    }
}
