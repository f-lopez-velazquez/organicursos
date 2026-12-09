//! Process-wide registry of which library roots are reachable right now.
//!
//! The drive watcher probes every library root off the UI thread and records the result here.
//! Row mappers consult the registry first, so listing courses or lessons never touches a
//! disconnected (or hung) device from the UI thread: when a root is known to be offline every
//! path inside it is reported unavailable without any file-system access.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use parking_lot::RwLock;

#[derive(Default)]
struct Registry {
    /// (normalized root, available)
    roots: Vec<(String, bool)>,
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

fn registry() -> &'static RwLock<Registry> {
    static REGISTRY: OnceLock<RwLock<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(Registry::default()))
}

/// Normalizes a path for prefix comparisons (forward slashes, no trailing slash,
/// case-insensitive on Windows).
pub fn normalize(path: &str) -> String {
    let mut value = path.replace('\\', "/");
    while value.len() > 1 && value.ends_with('/') {
        value.pop();
    }
    if cfg!(target_os = "windows") {
        value = value.to_lowercase();
    }
    value
}

/// True when `path` is `root` itself or lies somewhere below it (paths in any form).
pub fn contains(root: &str, path: &str) -> bool {
    is_inside(&normalize(path), &normalize(root))
}

fn is_inside(path: &str, root: &str) -> bool {
    if path == root {
        return true;
    }
    if root == "/" {
        return path.starts_with('/');
    }
    path.len() > root.len() && path.starts_with(root) && path.as_bytes()[root.len()] == b'/'
}

/// Records whether `root` is reachable. Returns true when the state changed.
pub fn set_root(root: &str, available: bool) -> bool {
    let key = normalize(root);
    let mut reg = registry().write();
    let changed = match reg.roots.iter_mut().find(|(r, _)| *r == key) {
        Some(entry) if entry.1 == available => false,
        Some(entry) => {
            entry.1 = available;
            true
        }
        None => {
            reg.roots.push((key, available));
            true
        }
    };
    if changed {
        GENERATION.fetch_add(1, Ordering::Relaxed);
    }
    changed
}

/// Forgets every root that is not in `keep` (libraries removed or relinked elsewhere).
pub fn retain_roots(keep: &[String]) {
    let keep: Vec<String> = keep.iter().map(|r| normalize(r)).collect();
    let mut reg = registry().write();
    let before = reg.roots.len();
    reg.roots.retain(|(r, _)| keep.contains(r));
    if reg.roots.len() != before {
        GENERATION.fetch_add(1, Ordering::Relaxed);
    }
}

/// Availability of the registered root that contains `path` (longest match), if any.
pub fn root_state(path: &str) -> Option<bool> {
    let key = normalize(path);
    let reg = registry().read();
    reg.roots
        .iter()
        .filter(|(root, _)| is_inside(&key, root))
        .max_by_key(|(root, _)| root.len())
        .map(|(_, available)| *available)
}

/// Monotonic counter bumped whenever any root changes state: the UI compares it to know when
/// cached listings must be refreshed.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// Directory availability that skips the file system when the containing root is offline.
pub fn dir_available(path: &str) -> bool {
    match root_state(path) {
        Some(false) => false,
        _ => Path::new(path).is_dir(),
    }
}

/// File availability that skips the file system when the containing root is offline.
pub fn file_available(path: &str) -> bool {
    match root_state(path) {
        Some(false) => false,
        _ => Path::new(path).is_file(),
    }
}

/// Real probe used by the watcher: the directory must exist *and* be listable. A drive that was
/// yanked while mounted can still `stat` its root from cache, but listing it fails.
pub fn probe_dir(path: &Path) -> bool {
    match fs::read_dir(path) {
        Ok(mut entries) => match entries.next() {
            None => true,
            Some(Ok(_)) => true,
            Some(Err(_)) => false,
        },
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_matching_respects_component_boundaries() {
        assert!(is_inside("/media/a/disk/x.mp4", "/media/a/disk"));
        assert!(is_inside("/media/a/disk", "/media/a/disk"));
        assert!(!is_inside("/media/a/disk2/x.mp4", "/media/a/disk"));
        assert!(is_inside("/x", "/"));
    }

    #[test]
    fn offline_root_short_circuits_lookups() {
        let root = "/organicursos-test-root-offline";
        set_root(root, false);
        assert_eq!(root_state("/organicursos-test-root-offline/a/b.mp4"), Some(false));
        assert!(!file_available("/organicursos-test-root-offline/a/b.mp4"));
        assert_eq!(root_state("/organicursos-test-root-offline-other/a"), None);
        retain_roots(&[]);
    }
}
