//! Alpha League profile (#326): the separate `mods/PD2RLeague` mod folder beside an
//! untouched `mods/PD2Resurrected` on the same D2R installation.
//!
//! Staging uses the ordinary install transaction with the Alpha release manifest
//! ([`check_release`] first), so it writes only under `mods/PD2RLeague` and keeps
//! every [`crate::contract::WriteGuard`] rule. [`preflight`] then proves, read-only,
//! that a launch would load only release-approved extensions with debug tools off,
//! and returns the [`AlphaProfile`] Play (#328, #329) starts. Nothing here writes,
//! changes the loader's global configuration or starts a process.
//!
//! D2RLoader facts this relies on (PluginSDK README; the loader 1.4 default
//! `d2rloader/config/d2rloader.toml`):
//! - `<game>/d2rloader/plugins/*.dll` and `<game>/d2rloader/patches/*.json` load with
//!   every mod, without a trust prompt, unless `[d2rloader.advanced]
//!   allow_global_extensions = false`.
//! - A mod loads only the `*.dll` files directly in `mods/<mod>/d2rloader/plugins`
//!   and the `*.json` files directly in `mods/<mod>/d2rloader/patches`; a mod in
//!   `trusted_mods` skips the loader's own check of those files, and
//!   `allow_mod_extensions = false` loads none of them.
//! - A mod's own `d2rloader.toml` overrides only `[d2rcore.*]` and the plugin load
//!   order, so these switches are read from the global file alone.
//! - Debug tools need `[d2rloader.developer] enable_console = true` or the
//!   `-debug_mode` argument.
//! - Saves go to `Saved Games\Diablo II Resurrected\mods\<savepath>` from the mod's
//!   `modinfo.json`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::catalog::{Ownership, ReleaseManifest};
use crate::contract::{ExpectedFile, LauncherError};
use crate::install::download::hash_file;
use crate::install::journal::real_dir;
use crate::install::preserve::{at, setting_value};

/// The Alpha League mod folder and save folder.
pub const ALPHA_FOLDER: &str = "PD2RLeague";
/// The Standard mod folder, which Alpha never shares.
pub const STANDARD_FOLDER: &str = "PD2Resurrected";
/// The D2RLoader series whose loading rules (above) were verified for Alpha.
pub const ALPHA_LOADER_SERIES: (u64, u64) = (1, 4);

const PLUGINS: &str = "d2rloader/plugins";
const PATCHES: &str = "d2rloader/patches";

/// A verified Alpha launch: `D2RLoader.exe` with exactly `args`, from the D2R root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlphaProfile {
    /// `<d2r>/mods/PD2RLeague`.
    pub root: PathBuf,
    /// The folder under D2R's per-user mod save directory.
    pub save_folder: String,
    /// `["-mod", "PD2RLeague"]`: no debug or other argument.
    pub args: [String; 2],
}

/// Why Alpha is refused. Standard play is never affected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The release is not an Alpha League release (folder, saves, extension ownership).
    NotAlphaRelease(String),
    /// The installed loader is outside the verified series or the release's pin.
    LoaderUnsupported(String),
    /// The global loader configuration turns debug tools on.
    DebugEnabled(String),
    /// Global plugins or patches would load with Alpha (relative paths).
    GlobalExtensions(Vec<String>),
    /// The loader would not check or not load Alpha's own extensions.
    ModExtensionsUnchecked(String),
    /// A file the release does not approve would load (relative to the Alpha root).
    UnapprovedFile(String),
    /// A release file is missing or differs (relative to the Alpha root).
    MissingFile(String),
    /// Reading the installation failed.
    Io(String),
}

impl From<LauncherError> for Refusal {
    fn from(e: LauncherError) -> Self {
        Refusal::Io(e.message)
    }
}

fn io(what: &str, e: io::Error) -> Refusal {
    Refusal::Io(format!("{what}: {e}"))
}

/// The manifest path of the mod's `modinfo.json`.
fn modinfo_path(m: &ReleaseManifest) -> String {
    format!("{}.mpq/modinfo.json", m.mod_folder())
}

fn under(path: &str, dir: &str) -> bool {
    path.len() > dir.len()
        && path.as_bytes()[dir.len()] == b'/'
        && path[..dir.len()].eq_ignore_ascii_case(dir)
}

/// Checks the trusted Alpha release manifest before it is staged: it installs to
/// `mods/PD2RLeague`, keeps saves in their own folder apart from Standard's, ships
/// `modinfo.json`, and every plugin or patch it ships is a managed (release-approved,
/// never player-edited) file.
pub fn check_release(
    alpha: &ReleaseManifest,
    standard: Option<&ReleaseManifest>,
) -> Result<(), Refusal> {
    let refuse = |s: String| Err(Refusal::NotAlphaRelease(s));
    if alpha.mod_folder() != ALPHA_FOLDER {
        return refuse(format!("installs to {}", alpha.install_root.as_str()));
    }
    let saves = alpha.saves.folder.as_str().trim_end_matches('/');
    let shared = |other: &str| saves.eq_ignore_ascii_case(other.trim_end_matches('/'));
    if !shared(ALPHA_FOLDER)
        || standard.is_some_and(|s| {
            shared(s.saves.folder.as_str()) || s.mod_folder().eq_ignore_ascii_case(ALPHA_FOLDER)
        })
    {
        return refuse(format!("save folder {saves} is not Alpha's own"));
    }
    let modinfo = modinfo_path(alpha);
    if !alpha
        .inventory
        .files()
        .iter()
        .any(|f| f.path.as_str().eq_ignore_ascii_case(&modinfo))
    {
        return refuse(format!("{modinfo} is not a release file"));
    }
    for f in extensions(alpha) {
        if alpha.ownership_of(&f.path) != Ownership::Managed {
            return refuse(format!("{} is player-editable", f.path.as_str()));
        }
    }
    Ok(())
}

/// The release's plugins and patches: every file under the two extension folders.
fn extensions(m: &ReleaseManifest) -> impl Iterator<Item = &ExpectedFile> {
    m.inventory
        .files()
        .iter()
        .filter(|f| under(f.path.as_str(), PLUGINS) || under(f.path.as_str(), PATCHES))
}

/// The files the loader loads from `dir`: regular `*.<ext>` files directly in it.
/// A missing folder holds none.
fn loadable(dir: &Path, ext: &str) -> Result<Vec<String>, Refusal> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io("reading an extension folder", e)),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| io("reading an extension folder", e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_file = entry.file_type().is_ok_and(|t| !t.is_dir());
        let matches = Path::new(&name)
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case(ext));
        if is_file && matches {
            out.push(name);
        }
    }
    out.sort();
    Ok(out)
}

fn file_matches(path: &Path, f: &ExpectedFile) -> Result<bool, Refusal> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(io("reading a release file", e)),
    }
    let (size, sha) = hash_file(path, &AtomicBool::new(false))?;
    Ok(size == f.size && &sha == f.sha256.as_bytes())
}

/// Read-only Alpha preflight on the D2R installation at `d2r`, with the installed
/// Alpha release's manifest and, when installed, Standard's. `loader_version` is the
/// installed loader's ProductVersion, as readiness read it.
///
/// Refuses unless all of these hold:
/// 1. [`check_release`].
/// 2. The loader is in [`ALPHA_LOADER_SERIES`] and allowed by the release.
/// 3. The global loader config leaves debug tools off, loads and checks mod
///    extensions, and does not trust `PD2RLeague`.
/// 4. No global plugin or patch would load (or `allow_global_extensions = false`).
/// 5. `mods/PD2RLeague` is a real folder whose loadable plugins and patches are
///    exactly the release's, byte for byte, and whose `modinfo.json` is the
///    release's with savepath `PD2RLeague`.
/// 6. Nothing the release does not list lies in its `PD2RLeague.mpq` data folder.
pub fn preflight(
    d2r: &Path,
    alpha: &ReleaseManifest,
    standard: Option<&ReleaseManifest>,
    loader_version: &str,
) -> Result<AlphaProfile, Refusal> {
    check_release(alpha, standard)?;
    check_loader(alpha, loader_version)?;
    let global = global_config(d2r)?;
    check_global_config(&global)?;
    if setting_value(&global, "d2rloader.advanced.allow_global_extensions") != Some("false") {
        let found: Vec<_> = [(PLUGINS, "dll"), (PATCHES, "json")]
            .into_iter()
            .map(|(dir, ext)| {
                loadable(&at(d2r, dir), ext).map(|v| {
                    v.into_iter()
                        .map(|n| format!("{dir}/{n}"))
                        .collect::<Vec<_>>()
                })
            })
            .collect::<Result<Vec<_>, _>>()?
            .concat();
        if !found.is_empty() {
            return Err(Refusal::GlobalExtensions(found));
        }
    }
    let root = at(d2r, alpha.install_root.as_str());
    match fs::symlink_metadata(&root) {
        Ok(m) if real_dir(&m) => {}
        Ok(_) => {
            return Err(Refusal::NotAlphaRelease(format!(
                "{} is not a real folder",
                alpha.install_root.as_str()
            )))
        }
        Err(e) => return Err(io("reading the Alpha folder", e)),
    }
    check_extensions(&root, alpha)?;
    check_modinfo(&root, alpha)?;
    check_data_folder(&root, alpha)?;
    Ok(AlphaProfile {
        root,
        save_folder: ALPHA_FOLDER.to_owned(),
        args: ["-mod".to_owned(), ALPHA_FOLDER.to_owned()],
    })
}

fn check_loader(alpha: &ReleaseManifest, version: &str) -> Result<(), Refusal> {
    let mut parts = version.split(['.', '-']).map(|p| p.parse::<u64>().ok());
    let series = (parts.next().flatten(), parts.next().flatten());
    let (major, minor) = ALPHA_LOADER_SERIES;
    if series != (Some(major), Some(minor)) || !alpha.compatibility.allows_loader(version) {
        return Err(Refusal::LoaderUnsupported(version.to_owned()));
    }
    Ok(())
}

/// The global `d2rloader.toml`; empty (loader defaults) when absent.
fn global_config(d2r: &Path) -> Result<String, Refusal> {
    match fs::read_to_string(at(d2r, "d2rloader/config/d2rloader.toml")) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(io("reading the loader configuration", e)),
    }
}

fn check_global_config(text: &str) -> Result<(), Refusal> {
    let get = |key| setting_value(text, key);
    if get("d2rloader.developer.enable_console") == Some("true") {
        return Err(Refusal::DebugEnabled("enable_console".into()));
    }
    if get("d2rloader.launch_arguments")
        .is_some_and(|a| a.to_ascii_lowercase().contains("-debug_mode"))
    {
        return Err(Refusal::DebugEnabled("launch_arguments".into()));
    }
    if get("d2rloader.advanced.allow_mod_extensions") == Some("false") {
        return Err(Refusal::ModExtensionsUnchecked(
            "allow_mod_extensions".into(),
        ));
    }
    if let Some(trusted) = get("d2rloader.advanced.trusted_mods") {
        // shortcut: setting_value reads one line, so a multi-line array is refused
        // as unreadable rather than parsed; swap in a TOML parser if players need it.
        let one_line = !trusted.starts_with('[') || trusted.contains(']');
        let names = trusted.to_ascii_lowercase();
        if !one_line || names.contains(&format!("\"{}\"", ALPHA_FOLDER.to_ascii_lowercase())) {
            return Err(Refusal::ModExtensionsUnchecked("trusted_mods".into()));
        }
    }
    Ok(())
}

fn find<'m>(m: &'m ReleaseManifest, rel: &str) -> Option<&'m ExpectedFile> {
    m.inventory
        .files()
        .iter()
        .find(|f| f.path.as_str().eq_ignore_ascii_case(rel))
}

/// Every loadable plugin and patch in the Alpha folder is a release file with the
/// release's bytes, and every release plugin and patch is present.
fn check_extensions(root: &Path, alpha: &ReleaseManifest) -> Result<(), Refusal> {
    for (dir, ext) in [(PLUGINS, "dll"), (PATCHES, "json")] {
        for name in loadable(&at(root, dir), ext)? {
            let rel = format!("{dir}/{name}");
            if find(alpha, &rel).is_none() {
                return Err(Refusal::UnapprovedFile(rel));
            }
        }
    }
    for f in extensions(alpha) {
        if !file_matches(&at(root, f.path.as_str()), f)? {
            return Err(Refusal::MissingFile(f.path.as_str().to_owned()));
        }
    }
    Ok(())
}

fn check_modinfo(root: &Path, alpha: &ReleaseManifest) -> Result<(), Refusal> {
    let rel = modinfo_path(alpha);
    let f = find(alpha, &rel).ok_or_else(|| Refusal::MissingFile(rel.clone()))?;
    let path = at(root, f.path.as_str());
    if !file_matches(&path, f)? {
        return Err(Refusal::MissingFile(rel));
    }
    let bytes = fs::read(&path).map_err(|e| io("reading modinfo.json", e))?;
    let savepath = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| v.get("savepath")?.as_str().map(str::to_owned))
        .unwrap_or_default();
    if !savepath
        .trim_end_matches('/')
        .eq_ignore_ascii_case(ALPHA_FOLDER)
    {
        return Err(Refusal::NotAlphaRelease(format!(
            "modinfo.json savepath {savepath:?}"
        )));
    }
    Ok(())
}

/// A file in the mod's data folder overrides game data, so only release files may be there.
fn check_data_folder(root: &Path, alpha: &ReleaseManifest) -> Result<(), Refusal> {
    let data = format!("{}.mpq", alpha.mod_folder());
    let dir = at(root, &data);
    match fs::symlink_metadata(&dir) {
        Ok(m) if real_dir(&m) => {}
        _ => return Err(Refusal::MissingFile(data)),
    }
    release_only(&dir, &data, alpha)
}

/// Refuses any entry under `dir` that is not a release file or a real folder; a link
/// or junction is refused, as the game would follow it.
fn release_only(dir: &Path, prefix: &str, alpha: &ReleaseManifest) -> Result<(), Refusal> {
    for entry in fs::read_dir(dir).map_err(|e| io("reading the data folder", e))? {
        let entry = entry.map_err(|e| io("reading the data folder", e))?;
        let rel = format!("{prefix}/{}", entry.file_name().to_string_lossy());
        let meta = entry
            .metadata()
            .map_err(|e| io("reading the data folder", e))?;
        if real_dir(&meta) {
            release_only(&entry.path(), &rel, alpha)?;
        } else if !meta.is_file() || find(alpha, &rel).is_none() {
            return Err(Refusal::UnapprovedFile(rel));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
