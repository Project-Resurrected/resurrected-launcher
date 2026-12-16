//! Alpha League profile (#326): the separate `mods/PD2RLeague` mod folder beside an
//! untouched `mods/PD2Resurrected` on the same D2R installation.
//!
//! Staging uses the ordinary install transaction with the Alpha release manifest
//! ([`check_release`] first), so it writes only under `mods/PD2RLeague` and keeps
//! every [`crate::contract::WriteGuard`] rule. [`preflight`] then checks, read-only,
//! that a launch would load only release-approved extensions with debug tools off,
//! and returns the [`AlphaProfile`] Play (#328, #329) starts. Nothing here writes,
//! changes the loader's global configuration or starts a process. Every check fails
//! closed: anything unread, unexpected or ambiguous refuses Alpha. Passing preflight is
//! not runtime proof of isolation (see `docs/specs/alpha-profile.md`).
//!
//! D2RLoader facts this relies on (PluginSDK README; the 1.4.0-beta binary's
//! default `d2rloader/config/d2rloader.toml`), trusted only for [`ALPHA_LOADER`]:
//! - `<game>/d2rloader/plugins/*.dll` and `<game>/d2rloader/patches/*.json` load with
//!   every mod and never prompt. Their exclusion by `allow_global_extensions = false`
//!   or a mod's `suppress_global_extensions` is not verified in a real game, so any
//!   of them refuses Alpha whatever those settings say.
//! - A mod loads only the `*.dll` files directly in `mods/<mod>/d2rloader/plugins`
//!   and the `*.json` files directly in `mods/<mod>/d2rloader/patches`. With
//!   `ask_before_mod_extensions = true` (the default) the loader checks their hashes;
//!   a mod in `trusted_mods` skips that check; `allow_mod_extensions = false` loads none.
//! - A mod's own `d2rloader.toml` overrides `[d2rcore.*]` and some
//!   `[d2rloader.advanced]` keys; Alpha ships it as a managed file and allows only the
//!   keys listed in [`check_mod_config`].
//! - Debug tools need `[d2rloader.developer] enable_console = true` or the
//!   `-debug_mode` argument.
//! - Saves go to `Saved Games\Diablo II Resurrected\mods\<savepath>` from the mod's
//!   `modinfo.json`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use toml::{Table, Value};

use crate::catalog::{Ownership, ReleaseManifest};
use crate::contract::{ExpectedFile, LauncherError, Readiness};
use crate::install::download::hash_file;
use crate::install::journal::real_dir;
use crate::install::preserve::at;

/// The Alpha League mod folder and save folder.
pub const ALPHA_FOLDER: &str = "PD2RLeague";
/// The Standard mod folder, which Alpha never shares.
pub const STANDARD_FOLDER: &str = "PD2Resurrected";

/// One file of a trusted D2RLoader build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoaderFile {
    /// Relative to the D2R installation root.
    pub file: &'static str,
    pub size: u64,
    /// Lowercase hex SHA-256.
    pub sha256: &'static str,
}

/// The one D2RLoader build whose loading rules Alpha relies on, pinned by bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustedLoader {
    pub version: &'static str,
    pub files: [LoaderFile; 2],
}

/// D2RLoader 1.4.0-beta, the build PD2R pins (`release.toml` `[d2rloader]`); sizes and
/// hashes of the official files from PD2R's loader 1.4.0 binary research. Any other
/// build, 1.4 patches included, refuses Alpha until its rules are checked.
pub const ALPHA_LOADER: TrustedLoader = TrustedLoader {
    version: "1.4.0-beta",
    files: [
        LoaderFile {
            file: "D2RLoader.exe",
            size: 22_834_520,
            sha256: "ebca4731f2a9e0115b50efe397b0c4028c40d1f0da9f4d75905c0350ce2d12a5",
        },
        LoaderFile {
            file: "D2RCore.dll",
            size: 23_290_712,
            sha256: "ee2ad5b74b4c2bd2bb76b7dbcf3a6c24e7bb5bad005987995655ccd8e4517d2a",
        },
    ],
};

const PLUGINS: &str = "d2rloader/plugins";
const PATCHES: &str = "d2rloader/patches";
/// The loader configuration, relative to the game root (global) or a mod root (the mod's).
const CONFIG: &str = "d2rloader/config/d2rloader.toml";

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
    /// The release is not an Alpha League release (folder, saves, file ownership).
    NotAlphaRelease(String),
    /// The Alpha release is not the same PD2R build as the installed Standard release.
    NotSameBuild(String),
    /// Alpha's readiness (`game::readiness::assess`) does not allow Play.
    NotReady(String),
    /// The release pin or the installed loader files are not [`ALPHA_LOADER`].
    LoaderUnsupported(String),
    /// The global loader configuration is missing, unreadable, malformed or ambiguous.
    ConfigInvalid(String),
    /// The global loader configuration turns debug tools on.
    DebugEnabled(String),
    /// Global plugins or patches are present (relative paths).
    GlobalExtensions(Vec<String>),
    /// The loader would not check or not load Alpha's own extensions.
    ModExtensionsUnchecked(String),
    /// Alpha's own `d2rloader.toml` sets something other than the allowed keys.
    ModConfigUnsafe(String),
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

/// `path` without `prefix`, compared ignoring ASCII case as Windows does.
fn strip_ci<'p>(path: &'p str, prefix: &str) -> Option<&'p str> {
    path.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &path[prefix.len()..])
}

fn under(path: &str, dir: &str) -> bool {
    strip_ci(path, &format!("{dir}/")).is_some_and(|rest| !rest.is_empty())
}

/// Checks the trusted Alpha release manifest before it is staged: it installs to
/// `mods/PD2RLeague`, keeps saves in their own folder apart from Standard's, ships
/// `modinfo.json` and its own `d2rloader.toml` as managed files, every plugin or
/// patch it ships is managed (release-approved, never player-edited), and it is the
/// same PD2R build as the installed Standard release.
pub fn check_release(alpha: &ReleaseManifest, standard: &ReleaseManifest) -> Result<(), Refusal> {
    let refuse = |s: String| Err(Refusal::NotAlphaRelease(s));
    if alpha.mod_folder() != ALPHA_FOLDER {
        return refuse(format!("installs to {}", alpha.install_root.as_str()));
    }
    let saves = alpha.saves.folder.as_str().trim_end_matches('/');
    let shared = |other: &str| saves.eq_ignore_ascii_case(other.trim_end_matches('/'));
    if !shared(ALPHA_FOLDER)
        || shared(standard.saves.folder.as_str())
        || standard.mod_folder().eq_ignore_ascii_case(ALPHA_FOLDER)
    {
        return refuse(format!("save folder {saves} is not Alpha's own"));
    }
    for rel in [modinfo_path(alpha), CONFIG.to_owned()] {
        match find(alpha, &rel) {
            None => return refuse(format!("{rel} is not a release file")),
            Some(f) if alpha.ownership_of(&f.path) != Ownership::Managed => {
                return refuse(format!("{rel} is player-editable"))
            }
            Some(_) => {}
        }
    }
    for f in extensions(alpha) {
        if alpha.ownership_of(&f.path) != Ownership::Managed {
            return refuse(format!("{} is player-editable", f.path.as_str()));
        }
    }
    check_same_build(alpha, standard)
}

/// The two releases carry the same PD2R build: the same version and game builds, and
/// the same files with the same bytes, apart from each one's `modinfo.json` and
/// `d2rloader.toml` (Alpha's is checked by [`check_mod_config`]). Data files compare
/// across the two `.mpq` folder names.
fn check_same_build(alpha: &ReleaseManifest, standard: &ReleaseManifest) -> Result<(), Refusal> {
    let refuse = |s: String| Err(Refusal::NotSameBuild(s));
    if alpha.display_version != standard.display_version {
        return refuse(format!(
            "version {} is not Standard's {}",
            alpha.display_version, standard.display_version
        ));
    }
    if alpha.compatibility.game_builds != standard.compatibility.game_builds {
        return refuse("game builds differ from Standard's".into());
    }
    let build = |m: &ReleaseManifest| {
        let data = format!("{}.mpq/", m.mod_folder());
        let mut files: Vec<_> = m
            .inventory
            .files()
            .iter()
            .filter_map(|f| {
                let p = f.path.as_str();
                let rel = match strip_ci(p, &data) {
                    Some(rest) => format!("<data>/{rest}"),
                    None => p.to_owned(),
                }
                .to_ascii_uppercase();
                let own = rel == "<DATA>/MODINFO.JSON" || rel.eq_ignore_ascii_case(CONFIG);
                (!own).then_some((rel, f.size, f.sha256))
            })
            .collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        files
    };
    let (a, s) = (build(alpha), build(standard));
    if let Some(f) = a.iter().find(|f| !s.contains(f)) {
        return refuse(format!("{} differs from Standard", f.0));
    }
    if let Some(f) = s.iter().find(|f| !a.contains(f)) {
        return refuse(format!("{} of Standard is missing", f.0));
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

/// Whether `path` is a regular file of exactly `size` bytes and SHA-256 `sha256`.
fn file_is(path: &Path, size: u64, sha256: &str) -> Result<bool, Refusal> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && m.len() == size => {}
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(io("reading a pinned file", e)),
    }
    let (len, sha) = hash_file(path, &AtomicBool::new(false))?;
    let hex: String = sha.iter().map(|b| format!("{b:02x}")).collect();
    Ok(len == size && hex == sha256)
}

fn file_matches(path: &Path, f: &ExpectedFile) -> Result<bool, Refusal> {
    file_is(path, f.size, &f.sha256.to_string())
}

/// Read-only Alpha preflight on the D2R installation at `d2r`, with the installed
/// Alpha and Standard releases' manifests and Alpha's `readiness`, as
/// `game::readiness::assess` gave it for the Alpha manifest just before.
///
/// Refuses unless all of these hold:
/// 1. [`check_release`], including the same PD2R build as Standard.
/// 2. `readiness` is `ready` or `update_available` (game build, loader version and
///    installed release verified by the existing readiness boundary).
/// 3. The release pins exactly [`ALPHA_LOADER`], and the installed `D2RLoader.exe` and
///    `D2RCore.dll` have its bytes.
/// 4. The global loader configuration parses as TOML, unambiguously, and leaves debug
///    tools off, loads and checks mod extensions, and does not trust `PD2RLeague`.
/// 5. No global plugin or patch is present, whatever the loader's settings.
/// 6. `mods/PD2RLeague` is a real folder whose loadable plugins and patches are
///    exactly the release's, byte for byte; its `d2rloader.toml` is the release's and
///    sets only allowed keys; its `modinfo.json` is the release's with savepath
///    `PD2RLeague`.
/// 7. Nothing the release does not list lies in its `PD2RLeague.mpq` data folder.
pub fn preflight(
    d2r: &Path,
    alpha: &ReleaseManifest,
    standard: &ReleaseManifest,
    readiness: &Readiness,
) -> Result<AlphaProfile, Refusal> {
    preflight_against(d2r, alpha, standard, readiness, &ALPHA_LOADER)
}

/// [`preflight`] against another loader build. Only for tests, whose fixtures cannot
/// carry the official loader files; Play calls [`preflight`].
#[doc(hidden)]
pub fn preflight_against(
    d2r: &Path,
    alpha: &ReleaseManifest,
    standard: &ReleaseManifest,
    readiness: &Readiness,
    trusted: &TrustedLoader,
) -> Result<AlphaProfile, Refusal> {
    check_release(alpha, standard)?;
    if !matches!(readiness, Readiness::Ready | Readiness::UpdateAvailable) {
        return Err(Refusal::NotReady(format!("{readiness:?}")));
    }
    check_loader(d2r, alpha, trusted)?;
    check_global_config(&global_config(d2r)?)?;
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
    check_mod_config(&root, alpha)?;
    check_modinfo(&root, alpha)?;
    check_data_folder(&root, alpha)?;
    Ok(AlphaProfile {
        root,
        save_folder: ALPHA_FOLDER.to_owned(),
        args: ["-mod".to_owned(), ALPHA_FOLDER.to_owned()],
    })
}

/// The release allows exactly `trusted.version`, pins `D2RLoader.exe`, and pins only
/// `trusted`'s files; the installed loader files have `trusted`'s bytes.
fn check_loader(
    d2r: &Path,
    alpha: &ReleaseManifest,
    trusted: &TrustedLoader,
) -> Result<(), Refusal> {
    let unsupported = |s: String| Err(Refusal::LoaderUnsupported(s));
    let c = &alpha.compatibility;
    if !c.loader_series.is_empty() || c.loader_versions != [trusted.version] {
        return unsupported(format!(
            "the release must allow only loader {}",
            trusted.version
        ));
    }
    let is_trusted = |b: &crate::catalog::LoaderBuild| {
        b.version == trusted.version
            && trusted.files.iter().any(|t| {
                b.file.as_str().eq_ignore_ascii_case(t.file)
                    && b.size == t.size
                    && b.sha256.to_string() == t.sha256
            })
    };
    if let Some(b) = c.loader_builds.iter().find(|b| !is_trusted(b)) {
        return unsupported(format!("the release pins an untrusted {}", b.file.as_str()));
    }
    if !c
        .loader_builds
        .iter()
        .any(|b| b.file.as_str().eq_ignore_ascii_case(trusted.files[0].file))
    {
        return unsupported(format!(
            "the release does not pin {}",
            trusted.files[0].file
        ));
    }
    for t in &trusted.files {
        if !file_is(&at(d2r, t.file), t.size, t.sha256)? {
            return unsupported(format!("{} is not the trusted build", t.file));
        }
    }
    Ok(())
}

fn invalid<T>(s: String) -> Result<T, Refusal> {
    Err(Refusal::ConfigInvalid(s))
}

/// The global `d2rloader.toml`, parsed. Missing, unreadable, linked or malformed
/// (duplicate keys included) refuses; so does a second `d2rloader.toml` in the game
/// folder, as which file the loader reads then is not verified.
fn global_config(d2r: &Path) -> Result<Table, Refusal> {
    if fs::symlink_metadata(at(d2r, "d2rloader.toml")).is_ok() {
        return invalid(
            "d2rloader.toml in the game folder makes the configuration ambiguous".into(),
        );
    }
    let path = at(d2r, CONFIG);
    match fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return invalid(format!("{CONFIG} is not a regular file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return invalid(format!("{CONFIG} is missing; start D2RLoader once"))
        }
        Err(e) => return Err(io("reading the loader configuration", e)),
    }
    let text = fs::read_to_string(&path).map_err(|e| io("reading the loader configuration", e))?;
    text.parse::<Table>()
        .or_else(|e| invalid(format!("{CONFIG} is not valid TOML: {}", e.message())))
}

/// The value at `path` (keys compared ignoring ASCII case), `None` when absent. Two
/// keys that differ only in case, or a non-table on the way, are ambiguous.
fn lookup<'t>(table: &'t Table, path: &[&str]) -> Result<Option<&'t Value>, Refusal> {
    let mut cur = table;
    for (i, key) in path.iter().enumerate() {
        let name = path[..=i].join(".");
        let mut hits = cur.iter().filter(|(k, _)| k.eq_ignore_ascii_case(key));
        let Some((_, value)) = hits.next() else {
            return Ok(None);
        };
        if hits.next().is_some() {
            return invalid(format!("{name} is set twice"));
        }
        if i + 1 == path.len() {
            return Ok(Some(value));
        }
        match value {
            Value::Table(t) => cur = t,
            _ => return invalid(format!("{name} is not a table")),
        }
    }
    Ok(None)
}

fn flag(table: &Table, path: &[&str]) -> Result<Option<bool>, Refusal> {
    match lookup(table, path)? {
        None => Ok(None),
        Some(Value::Boolean(b)) => Ok(Some(*b)),
        Some(_) => invalid(format!("{} must be true or false", path.join("."))),
    }
}

/// Absent keys take the [`ALPHA_LOADER`] defaults, which are safe: console off, mod
/// extensions loaded and asked about, `trusted_mods = []`.
fn check_global_config(t: &Table) -> Result<(), Refusal> {
    if flag(t, &["d2rloader", "developer", "enable_console"])? == Some(true) {
        return Err(Refusal::DebugEnabled("enable_console".into()));
    }
    let args = match lookup(t, &["d2rloader", "launch_arguments"])? {
        None => Vec::new(),
        Some(Value::String(s)) => vec![s.as_str()],
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| v.as_str())
            .collect::<Option<Vec<_>>>()
            .map_or_else(|| invalid("launch_arguments must be text".into()), Ok)?,
        Some(_) => return invalid("launch_arguments must be text".into()),
    };
    for token in args.iter().flat_map(|a| a.split_whitespace()) {
        let token = token.to_ascii_lowercase();
        if token.contains("debug") {
            return Err(Refusal::DebugEnabled("launch_arguments".into()));
        }
        if token.trim_start_matches(['-', '/']) == "mod" {
            return invalid("launch_arguments names a mod".into());
        }
    }
    for key in ["allow_mod_extensions", "ask_before_mod_extensions"] {
        if flag(t, &["d2rloader", "advanced", key])? == Some(false) {
            return Err(Refusal::ModExtensionsUnchecked(key.into()));
        }
    }
    match lookup(t, &["d2rloader", "advanced", "trusted_mods"])? {
        None => {}
        Some(Value::Array(names)) => {
            for name in names {
                let Some(name) = name.as_str() else {
                    return invalid("trusted_mods must list mod names".into());
                };
                // Windows ignores case and trailing dots and spaces in folder names.
                let name = name.trim().trim_end_matches(['.', ' ']);
                if name.eq_ignore_ascii_case(ALPHA_FOLDER) || name.contains(['*', '?']) {
                    return Err(Refusal::ModExtensionsUnchecked("trusted_mods".into()));
                }
            }
        }
        Some(_) => return invalid("trusted_mods must be a list".into()),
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

/// Alpha's own `d2rloader.toml` is the release's managed file and sets only
/// `[d2rcore.*]` tables and, in `[d2rloader.advanced]`, `entity_pool_mb` (integer) and
/// `suppress_global_extensions` (boolean; global extensions refuse Alpha anyway).
/// Anything else could override what [`check_global_config`] checked.
fn check_mod_config(root: &Path, alpha: &ReleaseManifest) -> Result<(), Refusal> {
    let f = find(alpha, CONFIG).ok_or_else(|| Refusal::MissingFile(CONFIG.into()))?;
    let path = at(root, f.path.as_str());
    if !file_matches(&path, f)? {
        return Err(Refusal::MissingFile(CONFIG.into()));
    }
    let unsafe_key = |k: String| Err(Refusal::ModConfigUnsafe(k));
    let text = fs::read_to_string(&path).map_err(|e| io("reading the mod configuration", e))?;
    let Ok(table) = text.parse::<Table>() else {
        return unsafe_key("not valid TOML".into());
    };
    for (key, value) in &table {
        match (key.to_ascii_lowercase().as_str(), value) {
            ("d2rcore", Value::Table(_)) => {}
            ("d2rloader", Value::Table(loader)) => {
                for (key2, value2) in loader {
                    let Value::Table(advanced) = value2 else {
                        return unsafe_key(format!("d2rloader.{key2}"));
                    };
                    if !key2.eq_ignore_ascii_case("advanced") {
                        return unsafe_key(format!("d2rloader.{key2}"));
                    }
                    for (key3, value3) in advanced {
                        let ok = match key3.as_str() {
                            "entity_pool_mb" => value3.is_integer(),
                            "suppress_global_extensions" => value3.is_bool(),
                            _ => false,
                        };
                        if !ok {
                            return unsafe_key(format!("d2rloader.advanced.{key3}"));
                        }
                    }
                }
            }
            _ => return unsafe_key(key.clone()),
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
