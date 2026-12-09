use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone)]
pub struct MediaToolchain {
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    pub mpv: Option<PathBuf>,
}

impl MediaToolchain {
    pub fn discover() -> Self {
        Self {
            ffmpeg: find_tool("ffmpeg", "ORGANICURSOS_FFMPEG", "-version"),
            ffprobe: find_tool("ffprobe", "ORGANICURSOS_FFPROBE", "-version"),
            mpv: find_tool("mpv", "ORGANICURSOS_MPV", "--version"),
        }
    }
}

#[allow(unused_mut)]
pub fn command_no_window(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Verifies a candidate binary can actually launch on this host OS/distro
/// (prevents a stale dynamically-linked binary with missing `.so` libraries from
/// shadowing a working system `ffmpeg`/`ffprobe`).
fn is_runnable_tool(path: &Path, version_arg: &str) -> bool {
    if !path.is_file() {
        return false;
    }
    command_no_window(path)
        .arg(version_arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn find_tool(base_name: &str, env_var: &str, version_arg: &str) -> Option<PathBuf> {
    // 1. Explicit environment variable override
    if let Ok(explicit) = std::env::var(env_var) {
        let p = PathBuf::from(explicit);
        if is_runnable_tool(&p, version_arg) {
            return Some(p);
        }
    }

    let candidate_names = platform_binary_names(base_name);

    // 2. Shipped with the app: beside the executable, in its `bin/`, and wherever each
    //    installer puts it (`/usr/lib/organicursos/bin` for Linux packages and AppImages,
    //    `Contents/Resources/bin` inside a macOS bundle).
    for dir in bundled_dirs() {
        for name in &candidate_names {
            let p = dir.join(name);
            if is_runnable_tool(&p, version_arg) {
                return Some(p);
            }
        }
    }

    // 3. Workspace `bin/` (development only: a release build never runs programs found in
    //    whatever folder it happened to be launched from).
    #[cfg(debug_assertions)]
    if let Ok(cwd) = std::env::current_dir() {
        let local_bin = cwd.join("bin");
        for name in &candidate_names {
            let p = local_bin.join(name);
            if is_runnable_tool(&p, version_arg) {
                return Some(p);
            }
        }
    }

    let plain_name = if cfg!(windows) {
        format!("{base_name}.exe")
    } else {
        base_name.to_string()
    };

    // 4. System PATH lookup
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let p = dir.join(&plain_name);
            if is_runnable_tool(&p, version_arg) {
                return Some(p);
            }
        }
    }

    // 5. Common macOS package-manager locations (GUI apps start with a minimal PATH)
    #[cfg(target_os = "macos")]
    {
        for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"] {
            let p = Path::new(dir).join(&plain_name);
            if is_runnable_tool(&p, version_arg) {
                return Some(p);
            }
        }
    }

    None
}

/// Folders where installers place the bundled ffmpeg/ffprobe, relative to the executable.
fn bundled_dirs() -> Vec<PathBuf> {
    let Some(exe_dir) = std::env::current_exe()
        .ok()
        .map(|exe| exe.canonicalize().unwrap_or(exe))
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        return Vec::new();
    };
    let mut dirs = vec![exe_dir.join("bin"), exe_dir.clone()];
    if let Some(prefix) = exe_dir.parent() {
        dirs.push(prefix.join("lib").join("organicursos").join("bin"));
        dirs.push(prefix.join("Resources").join("bin"));
    }
    dirs
}

fn platform_binary_names(base: &str) -> Vec<String> {
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let target_suffix = if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "x86_64-pc-windows-msvc"
    } else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
        "aarch64-pc-windows-msvc"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-gnu"
    } else {
        "x86_64-unknown-linux-gnu"
    };

    vec![
        format!("organicursos-{base}-{target_suffix}{ext}"),
        format!("{base}-{target_suffix}{ext}"),
        format!("organicursos-{base}{ext}"),
        format!("{base}{ext}"),
    ]
}

#[cfg(test)]
mod tests {
    use super::is_runnable_tool;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn rejects_non_executable_or_corrupt_sidecar() {
        let dir = tempdir().unwrap();
        let fake = dir.path().join("ffmpeg");
        fs::write(&fake, b"not-a-valid-binary").unwrap();
        assert!(!is_runnable_tool(&fake, "-version"));
    }
}
