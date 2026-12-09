//! Mounting and ejecting external drives.
//!
//! Windows and macOS mount every supported drive on their own. Many Linux setups (window
//! managers without an automounter, minimal distros) leave USB drives unmounted, so on Linux we
//! enumerate block devices with `lsblk` and mount them through UDisks2 (`udisksctl`), which works
//! for the logged-in user without root on removable media. Dirty NTFS volumes (unplugged without
//! "safely remove" on Windows) are retried read-only so their videos still play.

use std::path::Path;
use std::process::Command;

use anyhow::{anyhow, Result};

/// A block device that holds a mountable file system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockDevice {
    pub device: String,
    pub label: Option<String>,
    pub model: Option<String>,
    pub fs_type: String,
    pub size_bytes: u64,
    pub removable: bool,
    pub mount_point: Option<String>,
}

impl BlockDevice {
    pub fn display_name(&self) -> String {
        if let Some(label) = self.label.as_deref().filter(|v| !v.trim().is_empty()) {
            return label.trim().to_string();
        }
        if let Some(model) = self.model.as_deref().filter(|v| !v.trim().is_empty()) {
            return format!("{} ({})", model.trim(), human_size(self.size_bytes));
        }
        format!("Unidad de {}", human_size(self.size_bytes))
    }
}

#[derive(Debug, Clone)]
pub struct MountOutcome {
    pub mount_point: String,
    pub read_only: bool,
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

const MOUNTABLE_FS: &[&str] = &[
    "vfat", "fat", "fat12", "fat16", "fat32", "msdos", "exfat", "ntfs", "ntfs3", "ext2", "ext3",
    "ext4", "btrfs", "xfs", "f2fs", "hfsplus", "hfs", "udf", "iso9660", "jfs", "nilfs2",
    "reiserfs",
];

fn is_mountable_fs(fs_type: &str) -> bool {
    MOUNTABLE_FS.contains(&fs_type.to_ascii_lowercase().as_str())
}

/// True when this system can mount drives for the user (Linux with UDisks2).
pub fn can_mount() -> bool {
    cfg!(target_os = "linux") && which("udisksctl").is_some()
}

fn which(tool: &str) -> Option<std::path::PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(tool))
        .find(|candidate| candidate.is_file())
}

/// Lists block devices with a mountable file system (Linux only; empty elsewhere).
pub fn list_block_devices() -> Vec<BlockDevice> {
    if !cfg!(target_os = "linux") {
        return Vec::new();
    }
    let output = Command::new("lsblk")
        .args([
            "-J",
            "-b",
            "-p",
            "-o",
            "NAME,LABEL,FSTYPE,SIZE,RM,HOTPLUG,TYPE,MOUNTPOINT,MODEL",
        ])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_lsblk(&String::from_utf8_lossy(&output.stdout))
}

fn json_bool(value: Option<&serde_json::Value>) -> bool {
    match value {
        Some(serde_json::Value::Bool(v)) => *v,
        Some(serde_json::Value::String(v)) => v == "1" || v.eq_ignore_ascii_case("true"),
        Some(serde_json::Value::Number(v)) => v.as_i64() == Some(1),
        _ => false,
    }
}

fn json_u64(value: Option<&serde_json::Value>) -> u64 {
    match value {
        Some(serde_json::Value::Number(v)) => v.as_u64().unwrap_or(0),
        Some(serde_json::Value::String(v)) => v.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn json_str(value: Option<&serde_json::Value>) -> Option<String> {
    match value {
        Some(serde_json::Value::String(v)) if !v.trim().is_empty() => Some(v.trim().to_string()),
        _ => None,
    }
}

pub(crate) fn parse_lsblk(raw: &str) -> Vec<BlockDevice> {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(devices) = root.get("blockdevices").and_then(|v| v.as_array()) {
        for device in devices {
            collect_devices(device, None, false, &mut out);
        }
    }
    out
}

fn collect_devices(
    node: &serde_json::Value,
    parent_model: Option<String>,
    parent_removable: bool,
    out: &mut Vec<BlockDevice>,
) {
    let model = json_str(node.get("model")).or(parent_model);
    let removable =
        parent_removable || json_bool(node.get("rm")) || json_bool(node.get("hotplug"));
    let kind = json_str(node.get("type")).unwrap_or_default();
    let fs_type = json_str(node.get("fstype")).unwrap_or_default();
    let device = json_str(node.get("name")).unwrap_or_default();

    if !device.is_empty()
        && is_mountable_fs(&fs_type)
        && matches!(kind.as_str(), "part" | "disk" | "rom")
        && !device.starts_with("/dev/loop")
        && !device.starts_with("/dev/zram")
    {
        out.push(BlockDevice {
            device: device.clone(),
            label: json_str(node.get("label")),
            model: model.clone(),
            fs_type,
            size_bytes: json_u64(node.get("size")),
            removable,
            mount_point: json_str(node.get("mountpoint"))
                .filter(|mp| mp != "[SWAP]"),
        });
    }

    if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
        for child in children {
            collect_devices(child, model.clone(), removable, out);
        }
    }
}

/// Mounts `device` through UDisks2. `interactive` allows a polkit password prompt (used when the
/// user explicitly asks to mount an internal disk); automatic mounts never prompt.
pub fn mount_device(device: &str, interactive: bool) -> Result<MountOutcome> {
    if !cfg!(target_os = "linux") {
        return Err(anyhow!("El sistema monta las unidades automáticamente."));
    }
    if which("udisksctl").is_none() {
        return Err(anyhow!(
            "Falta UDisks2 (udisksctl) para montar unidades. Instálalo con el gestor de paquetes."
        ));
    }

    match run_udisks_mount(device, interactive, false) {
        Ok(mount_point) => Ok(MountOutcome {
            mount_point,
            read_only: false,
        }),
        Err(first_error) => {
            let message = first_error.to_string().to_lowercase();
            if message.contains("already mounted") || message.contains("ya está montad") {
                if let Some(mount_point) = mount_point_of(device) {
                    return Ok(MountOutcome {
                        mount_point,
                        read_only: false,
                    });
                }
            }
            if message.contains("not authorized") || message.contains("notauthorized") {
                return Err(anyhow!(
                    "El sistema pidió permiso de administrador para montar esta unidad."
                ));
            }
            // Dirty NTFS / exFAT or a journal that needs replay: read-only still plays videos.
            match run_udisks_mount(device, interactive, true) {
                Ok(mount_point) => Ok(MountOutcome {
                    mount_point,
                    read_only: true,
                }),
                Err(_) => Err(first_error),
            }
        }
    }
}

fn run_udisks_mount(device: &str, interactive: bool, read_only: bool) -> Result<String> {
    let mut command = Command::new("udisksctl");
    command.args(["mount", "-b", device]);
    if read_only {
        command.args(["-o", "ro"]);
    }
    if !interactive {
        command.arg("--no-user-interaction");
    }
    let output = command.output()?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if !output.status.success() {
        let detail = stderr.trim();
        return Err(anyhow!(if detail.is_empty() {
            "No se pudo montar la unidad.".to_string()
        } else {
            detail.to_string()
        }));
    }
    if let Some(mount_point) = parse_mounted_at(&stdout) {
        return Ok(mount_point);
    }
    mount_point_of(device).ok_or_else(|| anyhow!("La unidad se montó pero no se encontró su ruta."))
}

/// Parses "Mounted /dev/sdb1 at /run/media/user/LABEL" (older versions add a trailing dot).
fn parse_mounted_at(stdout: &str) -> Option<String> {
    let line = stdout.lines().find(|line| line.contains(" at "))?;
    let (_, after) = line.split_once(" at ")?;
    let path = after.trim().trim_end_matches('.').trim();
    if path.starts_with('/') {
        Some(path.to_string())
    } else {
        None
    }
}

fn mount_point_of(device: &str) -> Option<String> {
    list_block_devices()
        .into_iter()
        .find(|d| d.device == device)
        .and_then(|d| d.mount_point)
}

/// Device that backs `mount_point` according to the kernel mount table (Linux).
fn device_for_mount_point(mount_point: &str) -> Option<String> {
    let mounts = std::fs::read_to_string("/proc/self/mounts").ok()?;
    let target = mount_point.trim_end_matches('/');
    mounts.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let device = fields.next()?;
        let mount = decode_mount_field(fields.next()?);
        (mount.trim_end_matches('/') == target && device.starts_with("/dev/"))
            .then(|| device.to_string())
    })
}

/// Decodes the octal escapes used in /proc/self/mounts (`\040` for spaces and so on).
pub fn decode_mount_field(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let digits = &bytes[i + 1..i + 4];
            if digits.iter().all(|b| (b'0'..=b'7').contains(b)) {
                let digits = std::str::from_utf8(digits).unwrap_or("0");
                if let Ok(value) = u8::from_str_radix(digits, 8) {
                    out.push(value);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Safely removes the drive that holds `mount_point`: unmount and power off on Linux,
/// `diskutil eject` on macOS and the shell "Eject" verb on Windows.
pub fn eject(mount_point: &str) -> Result<()> {
    if cfg!(target_os = "linux") {
        let device = device_for_mount_point(mount_point)
            .ok_or_else(|| anyhow!("No se encontró el dispositivo de esta unidad."))?;
        let unmount = Command::new("udisksctl")
            .args(["unmount", "-b", &device, "--no-user-interaction"])
            .output()?;
        if !unmount.status.success() {
            let detail = String::from_utf8_lossy(&unmount.stderr).to_lowercase();
            if detail.contains("busy") || detail.contains("ocupad") {
                return Err(anyhow!(
                    "La unidad está en uso por otra aplicación. Ciérrala e inténtalo de nuevo."
                ));
            }
            return Err(anyhow!("No se pudo expulsar la unidad."));
        }
        // Power-off is best effort: some card readers do not support it.
        let _ = Command::new("udisksctl")
            .args(["power-off", "-b", &device, "--no-user-interaction"])
            .output();
        return Ok(());
    }
    if cfg!(target_os = "macos") {
        let output = Command::new("diskutil").args(["eject", mount_point]).output()?;
        if output.status.success() {
            return Ok(());
        }
        return Err(anyhow!("La unidad está en uso. Ciérrala en otras apps e inténtalo de nuevo."));
    }
    if cfg!(target_os = "windows") {
        let drive: String = Path::new(mount_point)
            .to_string_lossy()
            .chars()
            .take(2)
            .collect();
        let script = format!(
            "(New-Object -ComObject Shell.Application).Namespace(17).ParseName('{}').InvokeVerb('Eject')",
            drive.replace('\'', "")
        );
        let mut command = Command::new("powershell");
        command.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let output = command.output()?;
        if output.status.success() {
            return Ok(());
        }
        return Err(anyhow!("No se pudo expulsar la unidad."));
    }
    Err(anyhow!("Expulsar no está disponible en este sistema."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modern_and_legacy_lsblk_json() {
        let modern = r#"{"blockdevices":[
            {"name":"/dev/sda","label":null,"fstype":null,"size":500107862016,"rm":false,"hotplug":false,"type":"disk","mountpoint":null,"model":"Samsung SSD",
             "children":[{"name":"/dev/sda1","label":null,"fstype":"vfat","size":536870912,"rm":false,"hotplug":false,"type":"part","mountpoint":"/boot","model":null},
                         {"name":"/dev/sda2","label":null,"fstype":"swap","size":1,"rm":false,"hotplug":false,"type":"part","mountpoint":"[SWAP]","model":null}]},
            {"name":"/dev/sdb","label":null,"fstype":null,"size":32010928128,"rm":true,"hotplug":true,"type":"disk","mountpoint":null,"model":"Kingston DataTraveler",
             "children":[{"name":"/dev/sdb1","label":"CURSOS","fstype":"exfat","size":32009879552,"rm":true,"hotplug":true,"type":"part","mountpoint":null,"model":null}]}
        ]}"#;
        let devices = parse_lsblk(modern);
        assert_eq!(devices.len(), 2);
        let usb = devices.iter().find(|d| d.device == "/dev/sdb1").unwrap();
        assert!(usb.removable);
        assert_eq!(usb.mount_point, None);
        assert_eq!(usb.display_name(), "CURSOS");
        assert_eq!(usb.model.as_deref(), Some("Kingston DataTraveler"));

        let legacy = r#"{"blockdevices":[{"name":"/dev/sdc1","label":null,"fstype":"ntfs","size":"64000000000","rm":"1","hotplug":"1","type":"part","mountpoint":null,"model":null}]}"#;
        let devices = parse_lsblk(legacy);
        assert_eq!(devices.len(), 1);
        assert!(devices[0].removable);
        assert_eq!(devices[0].size_bytes, 64_000_000_000);
        assert_eq!(devices[0].display_name(), "Unidad de 64.0 GB");
    }

    #[test]
    fn parses_udisks_output_and_mount_escapes() {
        assert_eq!(
            parse_mounted_at("Mounted /dev/sdb1 at /run/media/ana/MI USB.\n").as_deref(),
            Some("/run/media/ana/MI USB")
        );
        assert_eq!(decode_mount_field("/run/media/ana/MI\\040USB"), "/run/media/ana/MI USB");
        assert_eq!(decode_mount_field("/plain"), "/plain");
    }
}
