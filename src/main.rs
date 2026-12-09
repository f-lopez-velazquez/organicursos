#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;

use organicursos::config::{APP_VERSION, PRODUCT_NAME};
use organicursos::db::Database;
use organicursos::storage::AppPaths;
use organicursos::ui::OrganiCursosApp;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_target(false)
        .compact()
        .init();

    let mut force_portable = false;
    let mut open_path: Option<PathBuf> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--portable" | "-p" => force_portable = true,
            "--version" | "-V" => {
                println!("{PRODUCT_NAME} {APP_VERSION} (100% Rust)");
                return Ok(());
            }
            "--help" | "-h" => {
                println!("{PRODUCT_NAME} {APP_VERSION} — Biblioteca local y portable de cursos");
                println!("Uso: organicursos [--portable] [--open <CARPETA>] [--version]");
                return Ok(());
            }
            "--open" => {
                if let Some(p) = args.next() {
                    open_path = Some(PathBuf::from(p));
                }
            }
            other if !other.starts_with('-') => {
                open_path = Some(PathBuf::from(other));
            }
            _ => {}
        }
    }

    let paths = AppPaths::resolve(force_portable)?;
    let database = Arc::new(Database::open(paths)?);

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(PRODUCT_NAME)
        .with_app_id("organicursos")
        .with_inner_size([1380.0, 880.0])
        .with_min_inner_size([960.0, 640.0])
        .with_maximized(true);

    if let Some(icon) = load_embedded_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        PRODUCT_NAME,
        native_options,
        Box::new(move |cc| Ok(Box::new(OrganiCursosApp::new(cc, database, open_path)))),
    )
    .map_err(|err| anyhow::anyhow!("Error ejecutando OrganiCursos: {err}"))?;

    Ok(())
}

fn load_embedded_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../assets/icons/128x128.png");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}
