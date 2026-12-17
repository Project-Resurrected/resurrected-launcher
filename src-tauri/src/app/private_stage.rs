//! Private matched Standard staging (#340): an operator-only, offline route that
//! installs one unpublished Standard release, pinned at build time beside its
//! matching Alpha release, through the ordinary verified install transaction into
//! a clean D2R folder recorded in an isolated launcher data folder. The private
//! launcher built with the same pins then reads that record and provisions the
//! matching Alpha on its first eligible Play (#338).
//!
//! Every shipped build pins nothing: the flag then refuses before reading or
//! writing anything, and the launcher keeps its ordinary data folder.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::alpha::refused;
use super::alpha_install::{not_installed, read_manifest, release_changed, STAGED_ARCHIVE};
use super::alpha_install::{ALPHA_MANIFEST_SHA256, STAGED_MANIFEST};
use super::operations::{locked, GameAware, Launcher};
use crate::alpha::{self, STANDARD_PRODUCT};
use crate::catalog::{manifest_identity, ReleaseManifest};
use crate::contract::{ErrorCode, LauncherError, NoFaults, OperationKind, ProductId, Sha256Digest};
use crate::install::download::Downloader;
use crate::install::journal::refuse_pending_journal;
use crate::install::ops::{self, Env};
use crate::install::plan::{self, Request};

/// The command-line flag: stage, log the outcome, exit. Nothing else starts.
pub const FLAG: &str = "--stage-private-standard";
/// SHA-256 of the one staged Standard manifest this build may install.
pub const STANDARD_MANIFEST_SHA256: Option<&str> = option_env!("PROJECT_STANDARD_MANIFEST_SHA256");
/// Absolute launcher data folder of a private build, used instead of the
/// per-user one so staging and the private launcher never touch personal state.
pub const DATA_DIR: Option<&str> = option_env!("PROJECT_PRIVATE_DATA_DIR");
/// Staged Standard inputs, `manifest.json` and `archive.7z`, in the data folder.
pub const STAGING_DIR: &str = "standard-staging";

/// The launcher data folder: [`DATA_DIR`] when pinned, else `default`. A pin that
/// is not absolute fails startup rather than fall back to personal state.
pub fn data_dir(default: PathBuf) -> Result<PathBuf, String> {
    match DATA_DIR {
        None => Ok(default),
        Some(d) if Path::new(d).is_absolute() => Ok(PathBuf::from(d)),
        Some(d) => Err(format!("PROJECT_PRIVATE_DATA_DIR {d} is not absolute")),
    }
}

/// Whether this process was started to stage.
pub fn requested() -> bool {
    std::env::args().skip(1).any(|a| a == FLAG)
}

/// Both manifest pins and the private data folder, or `None` (every shipped build).
fn pins() -> Option<(Sha256Digest, Sha256Digest)> {
    DATA_DIR?;
    Some((
        STANDARD_MANIFEST_SHA256?.parse().ok()?,
        ALPHA_MANIFEST_SHA256?.parse().ok()?,
    ))
}

/// Runs the stage for the started process and returns its exit code: 0 staged,
/// 1 refused, 2 not a private staging build. The outcome goes to the private
/// data folder's log; an unpinned build writes nothing.
pub fn run(launcher: &Arc<Launcher>, data: &Path) -> i32 {
    let Some((standard, alpha)) = pins() else {
        eprintln!("{FLAG}: this build stages nothing");
        return 2;
    };
    let outcome = launcher.stage_private_standard(
        standard,
        alpha,
        &data.join(STAGING_DIR),
        &data.join("alpha").join("staging"),
    );
    let (line, code) = match &outcome {
        Ok(release) => (
            format!("private stage: {release} installed and verified"),
            0,
        ),
        Err(e) => (
            format!("private stage refused ({:?}): {}", e.code, e.message),
            1,
        ),
    };
    eprintln!("{line}");
    if let Ok(state) = locked(&launcher.state) {
        state.log(&line);
    }
    code
}

fn refuse(code: ErrorCode, why: impl Into<String>) -> LauncherError {
    LauncherError::new(code, why)
}

impl Launcher {
    /// Installs the pinned Standard from `staging` into the selected D2R folder
    /// and returns its release id. Before any write: both staged manifests
    /// against their pins, the matching pair (`alpha::check_release`), a plain
    /// staged archive, then under the operation reservation the Alpha game build
    /// and no game running. Refuses a state with any installed record and a
    /// Standard folder with content, so it never replaces or adopts anything;
    /// only its own interrupted stage (a pending journal with this pin cached)
    /// is recovered first. The archive is only copied locally and checked against
    /// the manifest's size and SHA-256 before extraction: no network path.
    pub(super) fn stage_private_standard(
        self: &Arc<Self>,
        pin: Sha256Digest,
        alpha_pin: Sha256Digest,
        staging: &Path,
        alpha_staging: &Path,
    ) -> Result<String, LauncherError> {
        let product = ProductId(STANDARD_PRODUCT.to_owned());
        let bytes = read_manifest(&staging.join(STAGED_MANIFEST), &pin)?;
        let manifest = ReleaseManifest::parse(&bytes)?;
        let alpha_manifest = ReleaseManifest::parse(&read_manifest(
            &alpha_staging.join(STAGED_MANIFEST),
            &alpha_pin,
        )?)?;
        // Also refuses unless the products are Alpha and Standard.
        alpha::check_release(&alpha_manifest, &manifest).map_err(refused)?;
        let archive = staging.join(STAGED_ARCHIVE);
        if !fs::symlink_metadata(&archive).is_ok_and(|m| m.is_file()) {
            return Err(not_installed("no staged Standard archive"));
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let _reserved = self.reserve_alpha(&product, &cancel)?;
        let d2r = self.d2r_root(&*locked(&self.state)?)?;
        alpha::check_game_build(&d2r, &alpha_manifest).map_err(refused)?;
        self.refuse_running_game(&d2r)?;
        let host = GameAware {
            host: &*self.host,
            game: &*self.game,
            d2r: &d2r,
        };
        let root = plan::product_root(&d2r, &manifest);
        let identity = manifest_identity(&product, &manifest.release_id);

        // Only this pin's own interrupted stage is recovered; a journal of any
        // other install (a public Standard) is never touched.
        let own_cache = locked(&self.state)?
            .cached(&identity)
            .is_some_and(|c| c.sha256 == pin);
        if own_cache && refuse_pending_journal(&root).is_err() {
            let env = Env {
                downloader: &self.downloader,
                seven_zip: &self.seven_zip,
                state: &self.state,
                host: &host,
                injector: &NoFaults,
                cancel: &cancel,
            };
            ops::recover(&env, &d2r, &manifest)?;
        }
        {
            let state = locked(&self.state)?;
            if let [r] = state.installed_releases() {
                if r.product_id == product
                    && r.manifest_sha256 == pin
                    && r.verified
                    && r.is_at(&d2r)
                {
                    // Rolled forward: the interrupted stage finished.
                    return Ok(r.release_id.clone());
                }
            }
            if !state.installed_releases().is_empty() {
                return Err(refuse(
                    ErrorCode::InvalidRequest,
                    "the private launcher data already holds an installed release; stage only into fresh data",
                ));
            }
        }
        let has_content = match fs::symlink_metadata(&root) {
            Err(_) => false,
            Ok(m) if m.is_dir() => fs::read_dir(&root)
                .map_err(|e| crate::install::download::io_error("reading", &root, e))?
                .next()
                .is_some(),
            Ok(_) => true,
        };
        if has_content {
            return Err(refuse(
                ErrorCode::InventoryMismatch,
                format!(
                    "{} already has content; stage only into a D2R folder without Standard",
                    root.display()
                ),
            ));
        }

        // Readiness and Alpha preflight read the installed manifest from the cache.
        {
            let mut state = locked(&self.state)?;
            match state.cached(&identity) {
                Some(c) if c.sha256 == pin => {}
                Some(_) => return Err(release_changed(&manifest.release_id)),
                None => {
                    state.put_cached(&identity, &bytes)?;
                }
            }
        }
        let downloader = Downloader::local(archive);
        let env = Env {
            downloader: &downloader,
            seven_zip: &self.seven_zip,
            state: &self.state,
            host: &host,
            injector: &NoFaults,
            cancel: &cancel,
        };
        ops::run(
            &env,
            &Request {
                kind: OperationKind::Install,
                d2r: &d2r,
                release: &manifest,
                release_sha256: pin,
                installed: None,
                earlier: &[],
                history: &[],
                acknowledge_save_breaking: false,
                consent_clean_install: false,
            },
        )?;
        Ok(manifest.release_id)
    }
}
