use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use sysinfo::Disks;

use crate::config::{COURSE_VAULT_FILE, LIBRARY_VAULT_FILE, VAULT_DIR_NAME};
use crate::models::{DetectedVolume, DiscoveredPortableVault};
use crate::sync::{read_course_vault, read_library_vault};

const IGNORED_DIR_NAMES: &[&str] = &[
    "$RECYCLE.BIN",
    "System Volume Information",
    "Windows",
    "Program Files",
    "Program Files (x86)",
    "ProgramData",
    "Recovery",
    "node_modules",
    ".git",
    ".Trash",
    ".Trashes",
    ".Spotlight-V100",
    ".fseventsd",
    "lost+found",
    "proc",
    "sys",
    "dev",
    "run",
    "tmp",
    "var",
    "usr",
    "etc",
    "boot",
];

pub fn list_mounted_volumes() -> Vec<DetectedVolume> {
    let disks = Disks::new_with_refreshed_list();
    let mut seen_mounts = HashSet::new();
    let mut volumes = Vec::new();

    for disk in disks.list() {
        let mount = disk.mount_point().to_string_lossy().to_string();
        if mount.is_empty() || !seen_mounts.insert(mount.clone()) {
            continue;
        }
        if is_virtual_mount(&mount) {
            continue;
        }

        let fs_name = disk.file_system().to_string_lossy().to_string();
        if is_virtual_fs(&fs_name) {
            continue;
        }

        let raw_name = disk.name().to_string_lossy().trim().to_string();
        let name = friendly_volume_name(&raw_name, &mount);

        let is_removable = disk.is_removable() || looks_like_external_mount(&mount);

        volumes.push(DetectedVolume {
            name,
            mount_point: mount,
            file_system: fs_name,
            is_removable,
            total_bytes: disk.total_space(),
            available_bytes: disk.available_space(),
        });
    }

    volumes.sort_by(|a, b| {
        b.is_removable
            .cmp(&a.is_removable)
            .then_with(|| a.mount_point.cmp(&b.mount_point))
    });
    volumes
}

/// What people call a drive: its label ("MEDIA", "KINGSTON"), never "/dev/sda1".
fn friendly_volume_name(raw: &str, mount: &str) -> String {
    let from_mount = || {
        Path::new(mount)
            .file_name()
            .map(|v| v.to_string_lossy().to_string())
            .filter(|v| !v.is_empty())
    };
    if raw.starts_with("/dev/") {
        #[cfg(target_os = "linux")]
        if let Some(label) = linux_label_for_device(raw) {
            return label;
        }
        if let Some(name) = from_mount() {
            return name;
        }
        return raw.trim_start_matches("/dev/").to_string();
    }
    if !raw.is_empty() {
        return raw.to_string();
    }
    from_mount().unwrap_or_else(|| mount.to_string())
}

/// Filesystem label of a block device, from the `/dev/disk/by-label` symlinks.
#[cfg(target_os = "linux")]
fn linux_label_for_device(device: &str) -> Option<String> {
    let target = fs::canonicalize(device).ok()?;
    for entry in fs::read_dir("/dev/disk/by-label").ok()?.flatten() {
        if fs::canonicalize(entry.path()).ok().as_ref() == Some(&target) {
            let label = decode_udev_escape(&entry.file_name().to_string_lossy());
            if !label.trim().is_empty() {
                return Some(label);
            }
        }
    }
    None
}

/// udev writes unsafe characters as `\xHH` ("MI\x20USB" → "MI USB").
#[cfg(target_os = "linux")]
fn decode_udev_escape(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() && bytes[i + 1] == b'x' {
            let hex = std::str::from_utf8(&bytes[i + 2..i + 4]).ok();
            if let Some(value) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(value);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// True when `path` is the root of a mounted volume (a whole drive was added as library).
pub fn is_mount_point(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(meta) = fs::metadata(path) else {
            return false;
        };
        let Some(parent) = path.parent() else {
            return true;
        };
        let Ok(parent_meta) = fs::metadata(parent) else {
            return false;
        };
        meta.dev() != parent_meta.dev() || meta.ino() == parent_meta.ino()
    }
    #[cfg(not(unix))]
    {
        path.is_dir() && path.parent().is_none()
    }
}

/// Label of the external drive holding `path`. Internal disks have no label worth showing.
pub fn volume_label_for_path(path: &Path) -> Option<String> {
    label_in(&list_mounted_volumes(), &path.to_string_lossy())
}

/// Same as [`volume_label_for_path`] against an already listed set of volumes.
pub fn label_in(volumes: &[DetectedVolume], path: &str) -> Option<String> {
    volumes
        .iter()
        .filter(|v| crate::storage::availability::contains(&v.mount_point, path))
        .max_by_key(|v| v.mount_point.len())
        .filter(|v| v.is_removable)
        .map(|v| v.name.clone())
        .and_then(|name| display_label(Some(&name)))
}

/// A stored drive label fit to show people: device paths and GUID volume names are noise.
pub fn display_label(label: Option<&str>) -> Option<String> {
    let label = label?.trim();
    let noise = label.is_empty()
        || label.starts_with("/dev/")
        || label.starts_with("\\\\?\\")
        || label.starts_with("\\\\.\\");
    (!noise).then(|| label.to_string())
}

/// Scans mounted external/removable volumes (plus user-provided extra roots) up to depth 2
/// for `.organicursos/state.json` (library vaults) and `.organicursos/course-state.json`
/// (single-course portable vaults).
pub fn discover_portable_vaults_on_system(extra_roots: &[PathBuf]) -> Vec<DiscoveredPortableVault> {
    let volumes = list_mounted_volumes();
    let mut search_roots: Vec<(PathBuf, String, bool)> = Vec::new();
    let mut seen_roots = HashSet::new();

    for volume in &volumes {
        // Scan all removable/external mounts plus non-root Windows drive letters and macOS /Volumes
        let should_scan = volume.is_removable
            || looks_like_external_mount(&volume.mount_point)
            || (cfg!(target_os = "windows") && !volume.mount_point.eq_ignore_ascii_case("C:\\"));
        if should_scan {
            let p = PathBuf::from(&volume.mount_point);
            if seen_roots.insert(p.clone()) {
                search_roots.push((p, volume.name.clone(), volume.is_removable));
            }
        }
    }

    for extra in extra_roots {
        if extra.is_dir() && seen_roots.insert(extra.clone()) {
            let label = volume_label_for_path(extra).unwrap_or_else(|| "Unidad local".to_string());
            search_roots.push((extra.clone(), label, false));
        }
    }

    let mut discovered = Vec::new();
    let mut seen_vault_paths = HashSet::new();

    for (root, volume_label, is_removable) in search_roots {
        scan_dir_for_vaults(
            &root,
            0,
            2,
            &volume_label,
            is_removable,
            &mut seen_vault_paths,
            &mut discovered,
        );
    }

    discovered.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    discovered
}

pub fn discover_portable_vaults_in_roots(roots: &[PathBuf]) -> Vec<DiscoveredPortableVault> {
    let mut discovered = Vec::new();
    let mut seen_vault_paths = HashSet::new();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let label = root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Unidad".to_string());
        scan_dir_for_vaults(
            root,
            0,
            2,
            &label,
            true,
            &mut seen_vault_paths,
            &mut discovered,
        );
    }
    discovered.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    discovered
}

fn scan_dir_for_vaults(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    volume_label: &str,
    is_removable: bool,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<DiscoveredPortableVault>,
) {
    let library_vault_path = dir.join(VAULT_DIR_NAME).join(LIBRARY_VAULT_FILE);
    if library_vault_path.is_file() {
        let canonical_key = dir.to_path_buf();
        if seen.insert(canonical_key) {
            if let Ok(Some(vault)) = read_library_vault(dir) {
                let lessons_with_progress = vault
                    .lessons
                    .values()
                    .filter(|l| l.current_time_seconds > 0 || l.completed)
                    .count();
                let (last_lesson_title, last_course_title, last_time_seconds) =
                    if let Some(ls) = &vault.last_session {
                        (
                            ls.lesson_title.clone(),
                            ls.course_title.clone(),
                            Some(ls.current_time_seconds),
                        )
                    } else {
                        (None, None, None)
                    };
                out.push(DiscoveredPortableVault {
                    root_path: dir.to_string_lossy().to_string(),
                    library_uuid: vault.library_uuid,
                    library_name: vault.library_name,
                    volume_label: volume_label.to_string(),
                    is_removable,
                    is_course_only: false,
                    lessons_with_progress,
                    last_lesson_title,
                    last_course_title,
                    last_time_seconds,
                    updated_at: vault.updated_at,
                    already_registered: false,
                    matches_disconnected_library_id: None,
                });
                // Do not descend into courses inside an already discovered library root
                return;
            }
        }
    }

    let course_vault_path = dir.join(VAULT_DIR_NAME).join(COURSE_VAULT_FILE);
    if course_vault_path.is_file() {
        let canonical_key = dir.to_path_buf();
        if seen.insert(canonical_key) {
            if let Ok(Some(cv)) = read_course_vault(dir) {
                let lessons_with_progress = cv
                    .lessons
                    .values()
                    .filter(|l| l.current_time_seconds > 0 || l.completed)
                    .count();
                let (last_lesson_title, last_time_seconds) = if let Some(ls) = &cv.last_session {
                    (ls.lesson_title.clone(), Some(ls.current_time_seconds))
                } else {
                    (None, None)
                };
                out.push(DiscoveredPortableVault {
                    root_path: dir.to_string_lossy().to_string(),
                    library_uuid: cv.course_uuid,
                    library_name: cv.course_title.clone(),
                    volume_label: volume_label.to_string(),
                    is_removable,
                    is_course_only: true,
                    lessons_with_progress,
                    last_lesson_title,
                    last_course_title: Some(cv.course_title),
                    last_time_seconds,
                    updated_at: cv.updated_at,
                    already_registered: false,
                    matches_disconnected_library_id: None,
                });
                return;
            }
        }
    }

    if depth >= max_depth {
        return;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || IGNORED_DIR_NAMES.iter().any(|ig| ig.eq_ignore_ascii_case(name))
        {
            continue;
        }
        scan_dir_for_vaults(
            &path,
            depth + 1,
            max_depth,
            volume_label,
            is_removable,
            seen,
            out,
        );
    }
}

fn looks_like_external_mount(mount: &str) -> bool {
    let lower = mount.to_ascii_lowercase();
    if cfg!(target_os = "linux") {
        return lower.starts_with("/run/media/")
            || lower.starts_with("/media/")
            || lower.starts_with("/mnt/");
    }
    if cfg!(target_os = "macos") {
        return lower.starts_with("/volumes/");
    }
    if cfg!(target_os = "windows") {
        return !lower.starts_with("c:\\");
    }
    false
}

fn is_virtual_mount(mount: &str) -> bool {
    if cfg!(target_os = "linux") {
        return mount.starts_with("/proc")
            || mount.starts_with("/sys")
            || mount.starts_with("/dev")
            || mount.starts_with("/snap")
            || mount.starts_with("/boot")
            || mount == "/run";
    }
    false
}

fn is_virtual_fs(fs_name: &str) -> bool {
    let lower = fs_name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "tmpfs"
            | "devtmpfs"
            | "proc"
            | "sysfs"
            | "squashfs"
            | "overlay"
            | "cgroup"
            | "cgroup2"
            | "efivarfs"
            | "ramfs"
            | "autofs"
            | "fuse.portal"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_paths_never_reach_the_ui() {
        assert_eq!(display_label(Some("/dev/sda1")), None);
        assert_eq!(display_label(Some("  ")), None);
        assert_eq!(display_label(None), None);
        assert_eq!(display_label(Some("\\\\?\\Volume{1234}")), None);
        assert_eq!(display_label(Some("MEDIA")), Some("MEDIA".to_string()));
    }

    #[test]
    fn friendly_names_fall_back_to_the_mount_folder() {
        assert_eq!(friendly_volume_name("KINGSTON", "/run/media/u/KINGSTON"), "KINGSTON");
        assert_eq!(friendly_volume_name("", "/media/u/CURSOS"), "CURSOS");
        let name = friendly_volume_name("/dev/does-not-exist9", "/run/media/u/Mi disco");
        assert_eq!(name, "Mi disco");
    }

    #[test]
    fn labels_come_from_the_innermost_removable_volume() {
        let volume = |name: &str, mount: &str, removable: bool| DetectedVolume {
            name: name.to_string(),
            mount_point: mount.to_string(),
            file_system: "exfat".to_string(),
            is_removable: removable,
            total_bytes: 0,
            available_bytes: 0,
        };
        let volumes = vec![
            volume("root", "/", false),
            volume("MEDIA", "/run/media/u/MEDIA", true),
            volume("/dev/sdb1", "/run/media/u/sdb1", true),
        ];
        assert_eq!(label_in(&volumes, "/run/media/u/MEDIA/Cursos"), Some("MEDIA".to_string()));
        assert_eq!(label_in(&volumes, "/run/media/u/MEDIA2/Cursos"), None);
        assert_eq!(label_in(&volumes, "/home/u/Cursos"), None);
        assert_eq!(label_in(&volumes, "/run/media/u/sdb1/x"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn udev_escapes_are_decoded() {
        assert_eq!(decode_udev_escape("MI\\x20USB"), "MI USB");
        assert_eq!(decode_udev_escape("A\\x2fB"), "A/B");
        assert_eq!(decode_udev_escape("\\x€€"), "\\x€€");
        assert_eq!(decode_udev_escape("plain"), "plain");
    }
}
