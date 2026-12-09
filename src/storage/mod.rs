pub mod automount;
pub mod availability;
pub mod volumes;
pub mod watcher;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use directories::ProjectDirs;

const PORTABLE_ENV: &str = "ORGANICURSOS_PORTABLE";
const PORTABLE_MARKER: &str = ".organicursos-portable";
const PORTABLE_ROOT_DIR: &str = "portable-data";

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub database_path: PathBuf,
    pub covers_dir: PathBuf,
    pub thumbnails_dir: PathBuf,
    pub backups_dir: PathBuf,
    pub portable_mode: bool,
}

impl AppPaths {
    pub fn resolve(force_portable: bool) -> Result<Self> {
        if let Some(portable_root) = detect_portable_root(force_portable)? {
            return Self::from_portable_root(&portable_root);
        }

        let project_dirs = ProjectDirs::from("mx", "zolvek", "OrganiCursos")
            .context("no se pudo resolver el directorio de datos del sistema")?;
        let data_dir = project_dirs.data_dir().to_path_buf();
        let cache_dir = project_dirs.cache_dir().to_path_buf();

        Self::finalize(data_dir, cache_dir, false, true)
    }

    pub fn from_portable_root(root: &Path) -> Result<Self> {
        let data_dir = root.join("data");
        let cache_dir = root.join("cache");
        Self::finalize(data_dir, cache_dir, true, false)
    }

    pub fn from_custom_root(root: &Path) -> Result<Self> {
        let data_dir = root.join("data");
        let cache_dir = root.join("cache");
        Self::finalize(data_dir, cache_dir, false, false)
    }

    fn finalize(
        data_dir: PathBuf,
        cache_dir: PathBuf,
        portable_mode: bool,
        allow_legacy_migration: bool,
    ) -> Result<Self> {
        let covers_dir = data_dir.join("covers");
        let backups_dir = data_dir.join("backups");
        let thumbnails_dir = cache_dir.join("thumbnails");

        fs::create_dir_all(&data_dir)?;
        fs::create_dir_all(&cache_dir)?;
        fs::create_dir_all(&covers_dir)?;
        fs::create_dir_all(&backups_dir)?;
        fs::create_dir_all(&thumbnails_dir)?;

        let preferred_db = data_dir.join("organicursos.db");
        let legacy_db = data_dir.join("atlas-courses.db");
        let database_path = if preferred_db.exists() {
            preferred_db
        } else if legacy_db.exists() {
            // Preserve seamless upgrade if a previous atlas-courses.db (and its WAL/SHM) already exists here
            let _ = copy_sqlite_with_wal(&legacy_db, &preferred_db);
            if preferred_db.exists() {
                preferred_db
            } else {
                legacy_db
            }
        } else if allow_legacy_migration {
            // Also check legacy Tauri data dir on Linux/macOS/Windows for automatic one-time migration
            if let Some(migrated) = try_migrate_legacy_tauri_db(&preferred_db, &covers_dir) {
                migrated
            } else {
                preferred_db
            }
        } else {
            preferred_db
        };

        Ok(Self {
            data_dir,
            cache_dir,
            database_path,
            covers_dir,
            thumbnails_dir,
            backups_dir,
            portable_mode,
        })
    }
}

fn detect_portable_root(force_portable: bool) -> Result<Option<PathBuf>> {
    let executable = std::env::current_exe().context("no se pudo resolver el ejecutable actual")?;
    let executable_dir = executable
        .parent()
        .map(PathBuf::from)
        .context("no se pudo resolver la carpeta del ejecutable")?;

    let marker_path = executable_dir.join(PORTABLE_MARKER);
    let env_enabled = std::env::var(PORTABLE_ENV)
        .map(|value| matches!(value.as_str(), "1" | "true" | "TRUE" | "yes" | "YES"))
        .unwrap_or(false);

    if force_portable || env_enabled || marker_path.exists() {
        let portable_root = executable_dir.join(PORTABLE_ROOT_DIR);
        fs::create_dir_all(&portable_root)?;
        return Ok(Some(portable_root));
    }

    let sibling_root = executable_dir.join(PORTABLE_ROOT_DIR);
    if sibling_root.exists() {
        fs::create_dir_all(&sibling_root)?;
        return Ok(Some(sibling_root));
    }

    Ok(None)
}

fn copy_sqlite_with_wal(src: &Path, dst: &Path) -> Result<()> {
    fs::copy(src, dst)?;
    for suffix in ["-wal", "-shm"] {
        let mut src_side = src.as_os_str().to_os_string();
        src_side.push(suffix);
        let src_side_path = PathBuf::from(src_side);
        if src_side_path.is_file() {
            let mut dst_side = dst.as_os_str().to_os_string();
            dst_side.push(suffix);
            let _ = fs::copy(&src_side_path, PathBuf::from(dst_side));
        }
    }
    Ok(())
}

fn try_migrate_legacy_tauri_db(destination: &Path, covers_dst: &Path) -> Option<PathBuf> {
    let legacy_dirs = legacy_tauri_data_dirs();
    for dir in legacy_dirs {
        let candidate = dir.join("atlas-courses.db");
        if candidate.is_file() && copy_sqlite_with_wal(&candidate, destination).is_ok() {
            let legacy_covers = dir.join("covers");
            if legacy_covers.is_dir() {
                if let Ok(entries) = fs::read_dir(&legacy_covers) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p.is_file() {
                            if let Some(name) = p.file_name() {
                                let target = covers_dst.join(name);
                                if !target.exists() {
                                    let _ = fs::copy(&p, &target);
                                }
                            }
                        }
                    }
                }
            }
            return Some(destination.to_path_buf());
        }
    }
    None
}

fn legacy_tauri_data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(base) = directories::BaseDirs::new() {
        for root in [base.data_dir(), base.data_local_dir()] {
            for name in [
                "app.web.zolvek.organicursos",
                "mx.web.zolvek.organicursos",
                "OrganiCursos",
            ] {
                let candidate = root.join(name);
                if !dirs.contains(&candidate) {
                    dirs.push(candidate);
                }
            }
        }
    }
    dirs
}

pub fn enable_portable_mode_at(target_dir: &Path) -> Result<PathBuf> {
    let marker = target_dir.join(PORTABLE_MARKER);
    let portable_root = target_dir.join(PORTABLE_ROOT_DIR);
    fs::create_dir_all(portable_root.join("data"))?;
    fs::create_dir_all(portable_root.join("cache"))?;
    fs::write(&marker, "portable-mode=1\n")?;
    Ok(portable_root)
}
