//! Portable mode: when `portable.txt` sits next to the launcher executable, all
//! mutable files live under `portable-data\` beside it instead of the per-user
//! app-data folders. In that mode the launcher must not write to `%LOCALAPPDATA%`,
//! `%APPDATA%`, the registry, or the user's temp folder.
//!
//! Windows itself still keeps a few things outside our control (WebView2's shared
//! runtime install, crash dumps, prefetch, the single-instance mutex). Setting
//! `WEBVIEW2_USER_DATA_FOLDER` / the window builder's data directory keeps
//! WebView2's profile in `portable-data\webview`; the updater is disabled because
//! an NSIS install cannot replace a file the running process holds.

use std::io;
use std::path::{Path, PathBuf};

use tauri::path::PathResolver;
use tauri::Runtime;

/// The marker file name, checked case-insensitively by NTFS.
pub const MARKER: &str = "portable.txt";

/// The folder, next to the executable, that holds every portable write.
pub const DATA_DIR: &str = "portable-data";

/// Resolved writable locations for one launcher run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// True when [`MARKER`] was found next to the executable.
    pub portable: bool,
    /// Preferences, installed-release records, metadata cache, logs and diagnostics.
    pub state_dir: PathBuf,
    /// Notice/position files and downloaded launcher updates.
    pub data_dir: PathBuf,
    /// Scratch space for extraction and downloads.
    pub temp_dir: PathBuf,
    /// WebView2 profile, only used in portable mode.
    pub webview_dir: Option<PathBuf>,
}

impl Paths {
    /// Creates every directory this run may write to. A portable folder that
    /// cannot be created is a startup error, never a silent fallback to app data.
    pub fn prepare(&self) -> io::Result<()> {
        for dir in [&self.state_dir, &self.data_dir, &self.temp_dir] {
            std::fs::create_dir_all(dir)?;
        }
        if let Some(dir) = &self.webview_dir {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    /// Points child processes and the WebView2 runtime at the portable temp
    /// folder. Only called in portable mode; installed mode keeps the user's
    /// normal temp folder.
    pub fn export_process_temp(&self) {
        if !self.portable {
            return;
        }
        std::env::set_var("TMP", &self.temp_dir);
        std::env::set_var("TEMP", &self.temp_dir);
        std::env::set_var("TMPDIR", &self.temp_dir);
    }
}

/// The pure layout decision, separated so tests never read the real executable's
/// folder or the user's app data.
fn portable_paths(install_root: &Path) -> Paths {
    let root = install_root.join(DATA_DIR);
    Paths {
        portable: true,
        state_dir: root.join("state"),
        data_dir: root.join("data"),
        temp_dir: root.join("temp"),
        webview_dir: Some(root.join("webview")),
    }
}

fn layout(install_root: &Path, app_local: PathBuf) -> Paths {
    if install_root.join(MARKER).is_file() {
        portable_paths(install_root)
    } else {
        Paths {
            portable: false,
            state_dir: app_local.clone(),
            data_dir: app_local,
            temp_dir: std::env::temp_dir(),
            webview_dir: None,
        }
    }
}

/// Creates the portable folders before Tauri starts, so a folder that is not
/// writable fails with one clear native message instead of exiting half-ready.
/// Returns `None` when this is a normal installed run.
pub fn preflight() -> io::Result<Option<PathBuf>> {
    let exe = std::env::current_exe()?;
    let root = exe
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "launcher has no parent folder"))?;
    if !root.join(MARKER).is_file() {
        return Ok(None);
    }
    let paths = portable_paths(root);
    paths.prepare()?;
    paths.export_process_temp();
    Ok(Some(paths.data_dir))
}

/// Shows a startup error without writing anything. Portable mode must never
/// fall back to AppData or fail silently.
pub fn fatal(message: &str) {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, kind: u32) -> i32;
        }
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let text = wide(message);
        let caption = wide("Project Resurrected");
        // MB_ICONERROR | MB_OK; no files, no registry.
        unsafe {
            MessageBoxW(0, text.as_ptr(), caption.as_ptr(), 0x0000_0010);
        }
    }
    #[cfg(not(windows))]
    {
        eprintln!("{message}");
    }
}

/// The portable data root next to the running executable, when `portable.txt` is
/// there. Used by code that only has an app handle (notice, window position).
pub fn data_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let root = exe.parent()?;
    root.join(MARKER).is_file().then_some(root.join(DATA_DIR))
}

/// `portable-data\data`, where notice/position files go, when portable.
pub fn data_dir() -> Option<PathBuf> {
    data_root().map(|root| root.join("data"))
}

/// Resolves and prepares this run's writable locations from the executable's
/// folder and the installed-mode Tauri paths.
pub fn resolve<R: Runtime>(paths: &PathResolver<R>) -> io::Result<Paths> {
    let exe = std::env::current_exe()?;
    let root = exe
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "launcher has no parent folder"))?;
    // Portable mode must not even need the user's app-data paths.
    let resolved = if root.join(MARKER).is_file() {
        portable_paths(root)
    } else {
        let app_local = paths
            .app_local_data_dir()
            .map_err(|e| io::Error::other(format!("app local data: {e}")))?;
        layout(root, app_local)
    };
    resolved.prepare()?;
    resolved.export_process_temp();
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "resurrected-portable-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn marker_selects_portable_data_next_to_the_launcher() {
        let root = temp("marker");
        std::fs::write(root.join(MARKER), b"").unwrap();
        let paths = layout(&root, PathBuf::from("ignored"));
        assert!(paths.portable);
        assert_eq!(paths.state_dir, root.join(DATA_DIR).join("state"));
        assert_eq!(paths.data_dir, root.join(DATA_DIR).join("data"));
        assert_eq!(paths.webview_dir, Some(root.join(DATA_DIR).join("webview")));
        paths.prepare().unwrap();
        assert!(paths.state_dir.is_dir());
        assert!(paths.webview_dir.unwrap().is_dir());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn no_marker_keeps_installed_app_data() {
        let root = temp("installed");
        let paths = layout(&root, PathBuf::from(r"C:\Users\me\AppData\Local"));
        assert!(!paths.portable);
        assert_eq!(paths.state_dir, PathBuf::from(r"C:\Users\me\AppData\Local"));
        assert_eq!(paths.webview_dir, None);
        assert_ne!(paths.temp_dir, root.join(DATA_DIR).join("temp"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn marker_must_be_a_file_not_a_folder() {
        let root = temp("folder-marker");
        std::fs::create_dir_all(root.join(MARKER)).unwrap();
        let paths = layout(&root, PathBuf::from("local"));
        assert!(!paths.portable);
        std::fs::remove_dir_all(root).unwrap();
    }
}
