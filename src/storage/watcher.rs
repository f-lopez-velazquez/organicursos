//! Drive watcher: a background thread that notices drives coming and going.
//!
//! Every ~2 s it
//! * probes each library root and updates the availability registry (never on the UI thread),
//! * on Linux, mounts newly plugged USB drives through UDisks2 when the desktop did not,
//! * when a drive appears, relinks libraries whose drive came back under another path
//!   (portable vault UUID, then matching folder structure) and syncs portable progress,
//! * reports drives that hold videos but are not in the library yet.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{is_audio_extension, is_video_extension};
use crate::db::Database;
use crate::models::RelinkReport;
use crate::storage::automount::{self, BlockDevice};
use crate::storage::availability;
use crate::storage::volumes::{list_mounted_volumes, volume_label_for_path};
use crate::sync::{read_library_vault, reconcile_external_drives};

const TICK: Duration = Duration::from_secs(2);
const AUTOMOUNT_GRACE: Duration = Duration::from_millis(2500);

#[derive(Debug, Clone)]
pub enum DriveEvent {
    /// Libraries whose root became reachable / unreachable.
    Availability { online: Vec<i64>, offline: Vec<i64> },
    /// Drives were reconciled: libraries relinked, progress restored, portable vaults found.
    Reconciled(RelinkReport),
    /// We mounted a drive ourselves (Linux without an automounter).
    Mounted {
        name: String,
        mount_point: String,
        read_only: bool,
    },
    MountFailed { name: String, reason: String },
    /// Mountable block devices (Linux), for the drives list in settings.
    Devices(Vec<BlockDevice>),
    /// A newly mounted drive holds videos and is not part of any library.
    NewDriveWithVideos { name: String, mount_point: String },
    Ejected { name: String, error: Option<String> },
}

#[derive(Debug, Clone)]
pub enum DriveCommand {
    Rescan,
    Mount { device: String },
    Eject { mount_point: String, name: String },
}

pub struct DriveWatcher {
    events: Receiver<DriveEvent>,
    commands: Sender<DriveCommand>,
}

impl DriveWatcher {
    pub fn spawn(database: Arc<Database>, wake: impl Fn() + Send + 'static) -> Self {
        let (event_tx, events) = mpsc::channel();
        let (commands, command_rx) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("organicursos-drives".into())
            .spawn(move || {
                let mut worker = Worker::new(database, event_tx, Box::new(wake));
                worker.run(command_rx);
            });
        if let Err(err) = spawned {
            tracing::error!("No se pudo iniciar la vigilancia de unidades: {err}");
        }
        Self { events, commands }
    }

    pub fn try_recv(&self) -> Option<DriveEvent> {
        self.events.try_recv().ok()
    }

    pub fn send(&self, command: DriveCommand) {
        let _ = self.commands.send(command);
    }
}

struct Worker {
    database: Arc<Database>,
    events: Sender<DriveEvent>,
    wake: Box<dyn Fn() + Send>,
    initialized: bool,
    mounts: BTreeSet<String>,
    block_signature: String,
    block_refresh_at: Instant,
    devices: Vec<BlockDevice>,
    first_seen_unmounted: HashMap<String, Instant>,
    seen_mounted: HashSet<String>,
    no_automount: HashSet<String>,
    announced_drives: HashSet<String>,
}

impl Worker {
    fn new(database: Arc<Database>, events: Sender<DriveEvent>, wake: Box<dyn Fn() + Send>) -> Self {
        Self {
            database,
            events,
            wake,
            initialized: false,
            mounts: BTreeSet::new(),
            block_signature: String::new(),
            block_refresh_at: Instant::now(),
            devices: Vec::new(),
            first_seen_unmounted: HashMap::new(),
            seen_mounted: HashSet::new(),
            no_automount: HashSet::new(),
            announced_drives: HashSet::new(),
        }
    }

    fn emit(&self, event: DriveEvent) {
        let _ = self.events.send(event);
        (self.wake)();
    }

    fn run(&mut self, commands: Receiver<DriveCommand>) {
        loop {
            let mut force_reconcile = false;
            if self.initialized {
                match commands.recv_timeout(TICK) {
                    Ok(command) => force_reconcile |= self.handle(command),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                while let Ok(command) = commands.try_recv() {
                    force_reconcile |= self.handle(command);
                }
            }
            self.tick(force_reconcile);
        }
    }

    /// Returns true when the command requires a full reconcile.
    fn handle(&mut self, command: DriveCommand) -> bool {
        match command {
            DriveCommand::Rescan => {
                self.block_signature.clear();
                true
            }
            DriveCommand::Mount { device } => {
                let name = self
                    .devices
                    .iter()
                    .find(|d| d.device == device)
                    .map(|d| d.display_name())
                    .unwrap_or_else(|| device.clone());
                match automount::mount_device(&device, true) {
                    Ok(outcome) => {
                        self.no_automount.remove(&device);
                        self.emit(DriveEvent::Mounted {
                            name,
                            mount_point: outcome.mount_point,
                            read_only: outcome.read_only,
                        });
                    }
                    Err(err) => self.emit(DriveEvent::MountFailed {
                        name,
                        reason: err.to_string(),
                    }),
                }
                self.block_signature.clear();
                true
            }
            DriveCommand::Eject { mount_point, name } => {
                let result = automount::eject(&mount_point);
                if result.is_ok() {
                    // The user removed it on purpose: never mount it back by ourselves.
                    if let Some(device) = self
                        .devices
                        .iter()
                        .find(|d| d.mount_point.as_deref() == Some(mount_point.as_str()))
                    {
                        self.no_automount.insert(device.device.clone());
                    }
                }
                self.emit(DriveEvent::Ejected {
                    name,
                    error: result.err().map(|err| err.to_string()),
                });
                self.block_signature.clear();
                true
            }
        }
    }

    fn tick(&mut self, force_reconcile: bool) {
        let first_run = !self.initialized;
        self.initialized = true;

        if cfg!(target_os = "linux") {
            self.refresh_block_devices(first_run);
        }

        let current_mounts = current_mount_points();
        let new_mounts: Vec<String> = current_mounts
            .iter()
            .filter(|mount| !self.mounts.contains(*mount))
            .cloned()
            .collect();
        let mounts_changed = current_mounts != self.mounts;
        self.mounts = current_mounts;

        let (mut online, mut offline) = self.probe_libraries();

        if first_run || force_reconcile || !new_mounts.is_empty() || !online.is_empty() {
            let relinked_by_structure = self.relink_by_structure(&new_mounts, first_run);
            let mut report = reconcile_external_drives(&self.database, None).unwrap_or_default();
            report.relinked_libraries.extend(relinked_by_structure);
            let (online_after, offline_after) = self.probe_libraries();
            merge_changes(&mut online, &mut offline, online_after, offline_after);
            let interesting = !report.relinked_libraries.is_empty()
                || report.restored_lessons > 0
                || !report.discovered_new_vaults.is_empty();
            if interesting {
                self.emit(DriveEvent::Reconciled(report));
            }
            self.announce_unknown_drives(if first_run {
                self.mounts.iter().cloned().collect()
            } else {
                new_mounts
            });
        } else if mounts_changed {
            // A drive went away: availability already reflects it.
        }

        if !online.is_empty() || !offline.is_empty() {
            self.emit(DriveEvent::Availability { online, offline });
        }
    }

    /// Probes every library root; returns the ids that changed state.
    fn probe_libraries(&self) -> (Vec<i64>, Vec<i64>) {
        let Ok(roots) = self.database.get_all_library_root_paths() else {
            return (Vec::new(), Vec::new());
        };
        let mut online = Vec::new();
        let mut offline = Vec::new();
        let keep: Vec<String> = roots.iter().map(|(_, root)| root.clone()).collect();
        availability::retain_roots(&keep);
        for (library_id, root) in roots {
            let before = availability::root_state(&root);
            let available = availability::probe_dir(Path::new(&root));
            availability::set_root(&root, available);
            if before.is_some() && before != Some(available) {
                if available {
                    online.push(library_id);
                } else {
                    offline.push(library_id);
                }
            } else if before.is_none() && !available {
                offline.push(library_id);
            }
        }
        (online, offline)
    }

    /// Relinks offline libraries whose folder structure reappears under a new mount point
    /// (covers libraries deeper than the vault discovery depth and drives without a vault).
    fn relink_by_structure(
        &self,
        new_mounts: &[String],
        first_run: bool,
    ) -> Vec<(String, String, String)> {
        let mut relinked = Vec::new();
        let Ok(libraries) = self.database.list_libraries() else {
            return relinked;
        };
        let candidates_mounts: Vec<String> = if first_run {
            self.mounts.iter().cloned().collect()
        } else {
            new_mounts.to_vec()
        };
        if candidates_mounts.is_empty() {
            return relinked;
        }
        for library in libraries.iter().filter(|l| !l.is_available) {
            let samples = self
                .database
                .sample_library_lesson_paths(library.id, 4)
                .unwrap_or_default();
            let old_root = library.root_path.replace('\\', "/");
            let components: Vec<&str> = old_root.split('/').filter(|c| !c.is_empty()).collect();
            'mounts: for mount in &candidates_mounts {
                // Try the longest suffix first: ".../OLD/Cursos/Python" → "OLD/Cursos/Python",
                // "Cursos/Python", "Python", then the mount itself.
                for skip in 0..=components.len() {
                    let suffix = components[skip..].join("/");
                    let candidate = if suffix.is_empty() {
                        PathBuf::from(mount)
                    } else {
                        Path::new(mount).join(&suffix)
                    };
                    if !candidate.is_dir() {
                        continue;
                    }
                    if !looks_like_same_library(&candidate, &library.library_uuid, &samples) {
                        continue;
                    }
                    let new_root = candidate.to_string_lossy().to_string();
                    if libraries.iter().any(|other| {
                        availability::normalize(&other.root_path) == availability::normalize(&new_root)
                    }) {
                        continue;
                    }
                    let label = volume_label_for_path(&candidate);
                    if self
                        .database
                        .relink_library_root(library.id, &new_root, label.as_deref())
                        .is_ok()
                    {
                        relinked.push((library.name.clone(), library.root_path.clone(), new_root));
                        break 'mounts;
                    }
                }
            }
        }
        relinked
    }

    fn announce_unknown_drives(&mut self, mounts: Vec<String>) {
        if mounts.is_empty() {
            return;
        }
        let volumes = list_mounted_volumes();
        let library_roots: Vec<String> = self
            .database
            .get_all_library_root_paths()
            .map(|roots| roots.into_iter().map(|(_, root)| root).collect())
            .unwrap_or_default();
        for mount in mounts {
            let Some(volume) = volumes.iter().find(|v| v.mount_point == mount) else {
                continue;
            };
            if !volume.is_removable || self.announced_drives.contains(&mount) {
                continue;
            }
            let mount_norm = availability::normalize(&mount);
            let already_known = library_roots.iter().any(|root| {
                let root = availability::normalize(root);
                root == mount_norm
                    || root.starts_with(&format!("{mount_norm}/"))
                    || mount_norm.starts_with(&format!("{root}/"))
            });
            if already_known {
                continue;
            }
            if contains_media(Path::new(&mount)) {
                self.announced_drives.insert(mount.clone());
                self.emit(DriveEvent::NewDriveWithVideos {
                    name: volume.name.clone(),
                    mount_point: mount,
                });
            }
        }
    }

    fn refresh_block_devices(&mut self, first_run: bool) {
        let signature = block_signature();
        let pending = self
            .devices
            .iter()
            .any(|d| d.mount_point.is_none() && d.removable && !self.no_automount.contains(&d.device));
        let stale = self.block_refresh_at.elapsed() > Duration::from_secs(20);
        if signature == self.block_signature && !pending && !stale && !first_run {
            return;
        }
        self.block_signature = signature;
        self.block_refresh_at = Instant::now();

        let devices = automount::list_block_devices();
        let present: HashSet<String> = devices.iter().map(|d| d.device.clone()).collect();
        self.first_seen_unmounted.retain(|device, _| present.contains(device));
        self.seen_mounted.retain(|device| present.contains(device));
        self.no_automount.retain(|device| present.contains(device));

        let auto_mount = self
            .database
            .get_settings()
            .map(|s| s.auto_detect_external_drives)
            .unwrap_or(true)
            && automount::can_mount();

        for device in &devices {
            if device.mount_point.is_some() {
                self.seen_mounted.insert(device.device.clone());
                self.first_seen_unmounted.remove(&device.device);
                continue;
            }
            if self.seen_mounted.contains(&device.device) {
                // It was mounted and someone unmounted it while plugged in: respect that.
                self.no_automount.insert(device.device.clone());
            }
            if !device.removable || !auto_mount || self.no_automount.contains(&device.device) {
                continue;
            }
            let first_seen = *self
                .first_seen_unmounted
                .entry(device.device.clone())
                .or_insert_with(Instant::now);
            // Give the desktop's own automounter a moment so we do not race it.
            if !first_run && first_seen.elapsed() < AUTOMOUNT_GRACE {
                continue;
            }
            match automount::mount_device(&device.device, false) {
                Ok(outcome) => {
                    self.seen_mounted.insert(device.device.clone());
                    self.emit(DriveEvent::Mounted {
                        name: device.display_name(),
                        mount_point: outcome.mount_point,
                        read_only: outcome.read_only,
                    });
                }
                Err(err) => {
                    self.no_automount.insert(device.device.clone());
                    tracing::info!("No se montó {}: {err}", device.device);
                }
            }
        }

        let refreshed = if devices.iter().any(|d| d.mount_point.is_none()) {
            automount::list_block_devices()
        } else {
            devices
        };
        if refreshed != self.devices {
            self.devices = refreshed.clone();
            self.emit(DriveEvent::Devices(refreshed));
        }
    }
}

fn merge_changes(
    online: &mut Vec<i64>,
    offline: &mut Vec<i64>,
    online_after: Vec<i64>,
    offline_after: Vec<i64>,
) {
    for id in online_after {
        offline.retain(|other| *other != id);
        if !online.contains(&id) {
            online.push(id);
        }
    }
    for id in offline_after {
        online.retain(|other| *other != id);
        if !offline.contains(&id) {
            offline.push(id);
        }
    }
}

fn looks_like_same_library(candidate: &Path, library_uuid: &str, samples: &[String]) -> bool {
    if let Ok(Some(vault)) = read_library_vault(candidate) {
        return !library_uuid.is_empty() && vault.library_uuid == library_uuid;
    }
    if samples.is_empty() {
        return false;
    }
    let found = samples
        .iter()
        .filter(|rel| candidate.join(rel.as_str()).is_file())
        .count();
    found >= samples.len().min(2)
}

/// Mount points of real (device-backed or network) file systems.
fn current_mount_points() -> BTreeSet<String> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(raw) = std::fs::read_to_string("/proc/self/mounts") {
            return raw
                .lines()
                .filter_map(|line| {
                    let mut fields = line.split_whitespace();
                    let device = fields.next()?;
                    let mount = automount::decode_mount_field(fields.next()?);
                    let fs_type = fields.next().unwrap_or_default();
                    let network = matches!(
                        fs_type,
                        "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "fuse.sshfs" | "9p"
                    );
                    let real = device.starts_with("/dev/") && !device.starts_with("/dev/loop");
                    let system = mount == "/"
                        || mount.starts_with("/boot")
                        || mount.starts_with("/proc")
                        || mount.starts_with("/sys")
                        || mount.starts_with("/dev")
                        || mount.starts_with("/snap")
                        || mount.starts_with("/var/lib")
                        || mount == "/home"
                        || mount == "/var"
                        || mount == "/usr"
                        || mount == "/opt"
                        || mount == "/srv"
                        || mount == "/root";
                    ((real || network) && !system).then_some(mount)
                })
                .collect();
        }
    }
    list_mounted_volumes()
        .into_iter()
        .map(|volume| volume.mount_point)
        .collect()
}

/// Cheap fingerprint of the block devices present (Linux): changes when a drive is plugged in.
fn block_signature() -> String {
    let Ok(entries) = std::fs::read_dir("/sys/class/block") else {
        return String::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| !name.starts_with("loop") && !name.starts_with("ram") && !name.starts_with("zram"))
        .collect();
    names.sort();
    names.join(",")
}

/// Bounded search for media files near the top of a drive.
fn contains_media(root: &Path) -> bool {
    let mut visited = 0usize;
    for entry in walkdir::WalkDir::new(root)
        .max_depth(4)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            entry.depth() == 0
                || !(name.starts_with('.')
                    || name.starts_with('$')
                    || name.eq_ignore_ascii_case("System Volume Information"))
        })
        .flatten()
    {
        visited += 1;
        if visited > 4000 {
            break;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let ext = entry
            .path()
            .extension()
            .map(|v| v.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if is_video_extension(&ext) || is_audio_extension(&ext) {
            return true;
        }
    }
    false
}
