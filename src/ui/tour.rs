//! Development-only guided tour (debug builds). With `ORGANICURSOS_TOUR=<folder>` the app drives
//! itself through its main screens — library, course, player, up next, an unplugged drive and
//! its recovery, search, settings, the support note, a series with seasons, re-analysing one
//! content and a cover chosen by the person — and saves a screenshot of each. It exercises the
//! real code paths, so it doubles as an end-to-end smoke test of the interface.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{ColorImage, ViewportCommand};

use crate::media::player::PlayerStatus;
use crate::ui::{Banner, OrganiCursosApp, Route, StartMode};

pub(crate) struct Tour {
    dir: PathBuf,
    step: u32,
    since: Instant,
    shooting: Option<String>,
    /// Times the current screenshot was asked for again (the first request can arrive before
    /// the window is ready to answer it).
    resends: u8,
    /// A lesson file moved aside to simulate an unplugged drive: (original, temporary).
    hidden: Option<(PathBuf, PathBuf)>,
    log: Vec<String>,
    /// The demo lessons carry a test tone: the tour mutes it before anything plays.
    silenced: bool,
}

impl Tour {
    pub(crate) fn from_env() -> Option<Self> {
        let dir = PathBuf::from(std::env::var_os("ORGANICURSOS_TOUR")?);
        fs::create_dir_all(&dir).ok()?;
        Some(Self {
            dir,
            step: 0,
            since: Instant::now(),
            shooting: None,
            resends: 0,
            hidden: None,
            log: Vec::new(),
            silenced: false,
        })
    }

    fn next(&mut self) {
        self.step += 1;
        self.since = Instant::now();
    }

    fn shot(&mut self, ctx: &egui::Context, name: &str) {
        ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::UserData::default()));
        self.shooting = Some(name.to_string());
        self.resends = 0;
        // The wait for the answer counts from the request, not from the start of the step
        // (the first shot is asked for only after the whole library was indexed).
        self.since = Instant::now();
    }

    fn note(&mut self, text: impl Into<String>) {
        let text = text.into();
        eprintln!("[tour] {text}");
        self.log.push(text);
    }

    fn restore_hidden(&mut self) {
        if let Some((original, moved)) = self.hidden.take() {
            let _ = fs::rename(moved, original);
        }
    }
}

impl Drop for Tour {
    fn drop(&mut self) {
        self.restore_hidden();
        let _ = fs::write(self.dir.join("tour.log"), self.log.join("\n"));
    }
}

fn save_png(path: &Path, image: &Arc<ColorImage>) {
    let [w, h] = image.size;
    let bytes: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
    if let Err(err) = image::save_buffer(path, &bytes, w as u32, h as u32, image::ColorType::Rgba8) {
        eprintln!("[tour] no se pudo guardar {path:?}: {err}");
    }
}

pub(super) fn tick(app: &mut OrganiCursosApp, ctx: &egui::Context) {
    let Some(mut tour) = app.tour.take() else {
        return;
    };
    ctx.request_repaint_after(Duration::from_millis(50));
    if advance(&mut tour, app, ctx) {
        app.tour = Some(tour);
    }
}

fn course_named(app: &OrganiCursosApp, needle: &str) -> Option<i64> {
    app.courses
        .iter()
        .find(|c| c.title.to_lowercase().contains(needle))
        .map(|c| c.id)
}

/// Returns false when the tour is over.
fn advance(tour: &mut Tour, app: &mut OrganiCursosApp, ctx: &egui::Context) -> bool {
    if let Some(name) = tour.shooting.clone() {
        let image = ctx.input(|i| {
            i.raw.events.iter().find_map(|event| match event {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = image {
            save_png(&tour.dir.join(format!("{name}.png")), &image);
            tour.note(format!("captura {name} ({}x{})", image.size[0], image.size[1]));
            tour.shooting = None;
            tour.next();
        } else if tour.since.elapsed() > Duration::from_secs(10) {
            tour.note(format!("la captura {name} no llegó; sigo"));
            tour.shooting = None;
            tour.next();
        } else if tour.resends < 2 && tour.since.elapsed().as_secs() >= 3 * (u64::from(tour.resends) + 1) {
            tour.resends += 1;
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::UserData::default()));
        }
        return true;
    }

    if !tour.silenced {
        // Never make noise on someone's speakers, or their Bluetooth soundbar, for a test.
        app.settings.playback_volume = 0.0;
        app.player.set_volume(0.0);
        tour.silenced = true;
    }
    let t = tour.since.elapsed().as_secs_f32();
    // Generous global timeout per step so a stuck condition never hangs the tour.
    if t > 45.0 {
        tour.note(format!("paso {} excedió el tiempo; termino", tour.step));
        tour.step = 999;
    }
    let status = app.player.status();
    match tour.step {
        0 => {
            if !app.courses.is_empty() && app.jobs.is_empty() && t > 4.0 {
                tour.note(format!("{} cursos indexados", app.courses.len()));
                for course in &app.courses {
                    tour.log.push(format!("  · {} ({} clases)", course.title, course.lesson_count));
                }
                tour.shot(ctx, "01-home");
            }
        }
        1 => {
            match course_named(app, "fotograf") {
                Some(id) => app.open_course(id),
                None => tour.note("no encontré el curso de fotografía"),
            }
            tour.next();
        }
        2 => {
            if t > 2.0 {
                if let Some(detail) = &app.course {
                    let order: Vec<String> = detail
                        .sections
                        .iter()
                        .flat_map(|s| s.lessons.iter().map(move |l| format!("{} / {}", s.title, l.title)))
                        .collect();
                    tour.note(format!("orden del curso: {order:?}"));
                }
                tour.shot(ctx, "02-course");
            }
        }
        3 => {
            if let Some(id) = course_named(app, "fotograf") {
                app.continue_course(id);
            }
            tour.next();
        }
        4 => {
            if status == PlayerStatus::Playing && t > 3.0 {
                app.player_ui.poke();
                tour.shot(ctx, "03-player");
            }
        }
        5 => {
            if t > 4.0 {
                tour.shot(ctx, "04-player-clean");
            }
        }
        6 => {
            // The picture/voice panel, opened like a person would.
            app.sync.refresh();
            ctx.memory_mut(|m| m.open_popup(egui::Id::new("sync-menu")));
            app.player_ui.poke();
            tour.next();
        }
        7 => {
            if t > 1.8 {
                app.player_ui.poke();
                let output = app.sync.output().map(|o| {
                    format!(
                        "{} · {} · automático {} ms · informado por el servidor {:?}",
                        o.label,
                        o.transport_label(),
                        o.auto_ms,
                        o.reported_ms
                    )
                });
                tour.note(format!(
                    "salida de audio: {output:?}; imagen retrasada {} ms (motor: {} ms)",
                    app.sync.total_ms(&app.settings),
                    app.player.sync_offset_ms()
                ));
                tour.shot(ctx, "04b-player-sync");
            }
        }
        8 => {
            // Fine tuning by hand (+40 ms), remembered for this output.
            app.sync.nudge(&mut app.settings, &mut app.player, 40);
            app.player_ui.poke();
            tour.note(format!(
                "ajuste fino +40 ms: total {} ms (motor: {} ms), guardado: {:?}",
                app.sync.total_ms(&app.settings),
                app.player.sync_offset_ms(),
                app.settings.audio_sync_trims
            ));
            tour.next();
        }
        9 => {
            if t > 0.8 {
                app.player_ui.poke();
                tour.shot(ctx, "04c-player-sync-adjusted");
            }
        }
        10 => {
            ctx.memory_mut(|m| m.close_popup());
            tour.next();
        }
        11 => {
            let duration = app.player.duration_seconds();
            app.player.seek((duration - 1.0).max(0.0));
            tour.next();
        }
        12 => {
            if status == PlayerStatus::Ended && t > 1.5 {
                tour.shot(ctx, "05-up-next");
            }
        }
        13 => {
            // Simulate the drive disappearing before the next lesson opens.
            let next = app.playback.as_ref().and_then(|p| p.payload.next_lesson_id);
            if let Some(next) = next {
                if let Ok(lesson) = app.db.get_lesson(next) {
                    let original = PathBuf::from(&lesson.absolute_path);
                    let moved = original.with_extension("tour-hidden");
                    if fs::rename(&original, &moved).is_ok() {
                        tour.hidden = Some((original, moved));
                    }
                }
                app.play_lesson(next, StartMode::Resume);
            }
            tour.next();
        }
        14 => {
            // The library folder is still there, so after a moment this reads as a moved file.
            if matches!(status, PlayerStatus::MediaLost { .. }) && t > 4.2 {
                tour.shot(ctx, "06-media-lost");
            }
        }
        15 => {
            tour.restore_hidden();
            tour.note("archivo restaurado: debe reanudarse solo");
            tour.next();
        }
        16 => {
            if status == PlayerStatus::Playing && t > 2.5 {
                tour.note(format!("reanudado solo en {:.1} s", app.player.position()));
                app.player_ui.poke();
                tour.shot(ctx, "07-resumed");
            }
        }
        17 => {
            app.leave_player();
            app.search.open();
            app.search.set_query("exposicion");
            tour.next();
        }
        18 => {
            if t > 2.0 {
                tour.shot(ctx, "08-search");
            }
        }
        19 => {
            app.search.close();
            app.settings_open = true;
            tour.next();
        }
        20 => {
            if t > 1.2 {
                tour.shot(ctx, "09-settings");
            }
        }
        21 => {
            app.settings_open = false;
            app.go_home();
            tour.next();
        }
        22 => {
            if t > 2.5 {
                tour.shot(ctx, "10-home-progress");
            }
        }
        23 => {
            match course_named(app, "python") {
                Some(id) => app.open_course(id),
                None => tour.note("no encontré el curso de Python"),
            }
            tour.next();
        }
        24 => {
            if t > 2.0 {
                if let Some(detail) = &app.course {
                    let order: Vec<&str> = detail
                        .sections
                        .iter()
                        .flat_map(|s| s.lessons.iter().map(|l| l.title.as_str()))
                        .collect();
                    tour.note(format!("orden Python: {order:?}"));
                }
                tour.shot(ctx, "11-course-python");
            }
        }
        25 => {
            // Lesson with subtitles.
            let lesson = app.course.as_ref().and_then(|d| {
                d.sections
                    .iter()
                    .flat_map(|s| s.lessons.iter())
                    .find(|l| l.subtitle_path.is_some())
                    .map(|l| l.id)
            });
            match lesson {
                Some(id) => app.play_lesson(id, StartMode::At(6.0)),
                None => tour.note("ninguna clase con subtítulos"),
            }
            tour.next();
        }
        26 => {
            if status == PlayerStatus::Playing && t > 2.0 {
                tour.note(format!("subtítulo activo: {:?}", app.player.active_subtitle()));
                tour.shot(ctx, "12-subtitles");
            }
        }
        27 => {
            app.player_ui.fullscreen = true;
            tour.next();
        }
        28 => {
            if t > 2.0 {
                app.player_ui.poke();
                tour.shot(ctx, "13-fullscreen");
            }
        }
        29 => {
            app.player_ui.fullscreen = false;
            match course_named(app, "guitarra") {
                Some(id) => app.continue_course(id),
                None => tour.note("no encontré el curso de audio"),
            }
            tour.next();
        }
        30 => {
            if status == PlayerStatus::Playing && t > 2.5 {
                tour.shot(ctx, "14-audio");
            }
        }
        31 => {
            app.leave_player();
            app.route = Route::Home;
            app.go_home();
            tour.next();
        }
        32 => {
            if t > 1.5 {
                tour.shot(ctx, "15-home-final");
            }
        }
        33 => {
            // The support note, as it appears every few launches.
            if !app.banners.iter().any(|b| matches!(b, Banner::Support)) {
                app.banners.push(Banner::Support);
            }
            tour.next();
        }
        34 => {
            if t > 1.2 {
                tour.shot(ctx, "16-home-support");
            }
        }
        35 => {
            app.dismiss_banner("support");
            match course_named(app, "faro") {
                Some(id) => app.open_course(id),
                None => tour.note("no encontré la serie"),
            }
            tour.next();
        }
        36 => {
            if t > 2.5 {
                if let Some(detail) = &app.course {
                    let sections: Vec<String> = detail
                        .sections
                        .iter()
                        .map(|s| format!("{}: {:?}", s.title, s.lessons.iter().map(|l| l.title.as_str()).collect::<Vec<_>>()))
                        .collect();
                    tour.note(format!(
                        "serie: tipo {} · descripción {:?} · {sections:?}",
                        detail.card.kind, detail.description
                    ));
                }
                tour.shot(ctx, "17-series");
            }
        }
        37 => {
            // "More options" of the series, where re-analysing lives.
            if let Route::Course(id) = app.route {
                ctx.memory_mut(|m| m.open_popup(egui::Id::new(("course-more", id))));
            }
            tour.next();
        }
        38 => {
            if t > 1.0 {
                tour.shot(ctx, "18-series-menu");
            }
        }
        39 => {
            ctx.memory_mut(|m| m.close_popup());
            if let Route::Course(id) = app.route {
                app.reindex_course(id);
            }
            tour.next();
        }
        40 => {
            if app.jobs.is_empty() && t > 1.0 {
                tour.note("serie analizada otra vez");
                tour.shot(ctx, "19-series-reindexed");
            }
        }
        41 => {
            if let Some(id) = course_named(app, "faro") {
                app.continue_course(id);
            }
            tour.next();
        }
        42 => {
            if status == PlayerStatus::Playing && t > 3.0 {
                app.player_ui.poke();
                tour.shot(ctx, "20-series-player");
            }
        }
        43 => {
            // A cover chosen by the person: it is kept and can be given up from the menu.
            app.leave_player();
            let picture = app
                .courses
                .iter()
                .find(|c| c.title.to_lowercase().contains("dise"))
                .map(|c| PathBuf::from(&c.root_path).join("portada.png"));
            let python = course_named(app, "python");
            match (python, picture) {
                (Some(id), Some(picture)) if picture.is_file() => {
                    match crate::indexing::artwork::set_user_cover(&app.db, id, &picture) {
                        Ok(_) => {
                            app.artwork.invalidate_all();
                            app.refresh_data();
                            app.open_course(id);
                        }
                        Err(err) => tour.note(format!("no se pudo poner la portada: {err}")),
                    }
                }
                _ => tour.note("no encontré el curso de Python o la imagen de portada"),
            }
            tour.next();
        }
        44 => {
            if t > 2.0 {
                if let Route::Course(id) = app.route {
                    ctx.memory_mut(|m| m.open_popup(egui::Id::new(("course-more", id))));
                }
                tour.next();
            }
        }
        45 => {
            if t > 1.0 {
                tour.shot(ctx, "21-menu-custom-cover");
            }
        }
        46 => {
            ctx.memory_mut(|m| m.close_popup());
            app.go_home();
            tour.next();
        }
        47 => {
            if t > 2.0 {
                tour.shot(ctx, "22-home-series");
            }
        }
        _ => {
            tour.note("recorrido terminado");
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return false;
        }
    }
    true
}
