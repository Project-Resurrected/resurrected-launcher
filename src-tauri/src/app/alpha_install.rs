//! First eligible Alpha Play provisions (or, on a new pin, updates) the hidden
//! `pd2r-alpha` profile (#338) from private staging inputs in the launcher's own data, with the ordinary
//! install transaction. Builds without a pinned manifest hash provision nothing.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use super::operations::{locked, GameAware, Launcher, Reservation};
use crate::account::Account;
use crate::alpha::sync::AlphaSync;
use crate::alpha::{self, Refusal, ALPHA_PRODUCT, STANDARD_PRODUCT};
use crate::catalog::{manifest_identity, ReleaseManifest};
use crate::contract::{ErrorCode, LauncherError, NoFaults, OperationKind, ProductId, Sha256Digest};
use crate::install::download::Downloader;
use crate::install::ops::{self, Env};
use crate::install::plan::Request;

/// SHA-256 of the one staged Alpha manifest this build may install. Unset in
/// every shipped build.
pub const ALPHA_MANIFEST_SHA256: Option<&str> = option_env!("PROJECT_ALPHA_MANIFEST_SHA256");
/// Staged inputs in [`AlphaSync::staging_dir`].
pub const STAGED_MANIFEST: &str = "manifest.json";
pub const STAGED_ARCHIVE: &str = "archive.7z";
/// A staged manifest is a few MiB (0.8.1: 32558 files); anything larger is refused unread.
const MAX_MANIFEST: u64 = 64 << 20;

/// The pinned manifest hash; a malformed pin provisions nothing.
#[cfg_attr(test, allow(dead_code))]
pub fn pinned() -> Option<Sha256Digest> {
    ALPHA_MANIFEST_SHA256.and_then(|h| h.parse().ok())
}

fn not_installed(why: &str) -> LauncherError {
    LauncherError::new(
        ErrorCode::ProductNotInstalled,
        format!("Alpha League is not installed: {why}"),
    )
}

fn refused(r: Refusal) -> LauncherError {
    LauncherError::new(
        ErrorCode::InventoryMismatch,
        format!("Alpha League staging refused: {r:?}"),
    )
}

/// The staged manifest's bytes, only if they are the pinned ones; never followed
/// through a link.
fn read_manifest(path: &Path, pin: &Sha256Digest) -> Result<Vec<u8>, LauncherError> {
    let meta = fs::symlink_metadata(path).map_err(|_| not_installed("no staged manifest"))?;
    if !meta.is_file() || meta.len() > MAX_MANIFEST {
        return Err(not_installed("the staged manifest is not a file"));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(MAX_MANIFEST + 1).read_to_end(&mut bytes))
        .map_err(|e| crate::install::download::io_error("reading", path, e))?;
    if Sha256::digest(&bytes).as_slice() != pin.as_bytes() {
        return Err(LauncherError::new(
            ErrorCode::VerificationFailed,
            "the staged Alpha manifest is not the one this build pins",
        ));
    }
    Ok(bytes)
}

impl Launcher {
    /// Installs `pd2r-alpha` beside the verified Standard when it has no record,
    /// or updates it when its record is not the pinned manifest. Before any write: the pinned manifest, the matching Standard release, the
    /// Alpha game build and the account's eligibility for that release. Then,
    /// with no other operation (Standard's included) and no game running: the
    /// hidden product's journal is recovered and the ordinary install or update
    /// runs from the staged archive, copied and verified before extraction. No
    /// download.
    pub(super) fn provision_alpha(
        self: &Arc<Self>,
        pin: Option<Sha256Digest>,
        account: &Account,
        sync: &AlphaSync,
        account_id: &str,
    ) -> Result<(), LauncherError> {
        let product = ProductId(ALPHA_PRODUCT.to_owned());
        let Some(pin) = pin else {
            return Err(not_installed("this build provisions nothing"));
        };
        let staging = sync.staging_dir();
        let bytes = read_manifest(&staging.join(STAGED_MANIFEST), &pin)?;
        let manifest = ReleaseManifest::parse(&bytes)?;
        if manifest.product_id != product {
            return Err(refused(Refusal::NotReady("not an Alpha manifest".into())));
        }
        let (d2r, standard) = {
            let mut state = locked(&self.state)?;
            let d2r = self.d2r_root(&state)?;
            let record = state
                .installed_release(&ProductId(STANDARD_PRODUCT.to_owned()))
                .filter(|r| r.verified && r.d2r_location.as_deref() == Some(d2r.as_path()))
                .cloned()
                .ok_or_else(|| not_installed("Standard is not installed here"))?;
            (d2r, self.releases.installed(&mut state, &record)?.manifest)
        };
        alpha::check_release(&manifest, &standard).map_err(refused)?;
        alpha::check_game_build(&d2r, &manifest).map_err(refused)?;
        sync.check_access(account, account_id, &manifest.release_id)?;
        let archive = staging.join(STAGED_ARCHIVE);
        if !fs::symlink_metadata(&archive).is_ok_and(|m| m.is_file()) {
            return Err(not_installed("no staged archive"));
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let _reserved = {
            let mut running = self.running();
            running.refuse_any()?;
            self.refuse_running_game(&d2r)?;
            running
                .ops
                .insert(product.clone(), (cancel.clone(), OperationKind::Install));
            Reservation {
                launcher: Arc::clone(self),
                product_id: product.clone(),
            }
        };
        let host = GameAware {
            host: &*self.host,
            game: &*self.game,
            d2r: &d2r,
        };
        let downloader = Downloader::local(archive);
        let env = Env {
            downloader: &downloader,
            seven_zip: &self.seven_zip,
            state: &self.state,
            host: &host,
            injector: &NoFaults,
            cancel: &cancel,
        };
        // The hidden product has no startup recovery: an interrupted earlier
        // provisioning is resolved here, before anything else moves.
        ops::recover(&env, &d2r, &manifest)?;
        // Readiness and preflight read the installed manifest from the cache.
        locked(&self.state)?
            .put_cached(&manifest_identity(&product, &manifest.release_id), &bytes)?;
        // Read after recovery: an interrupted update rolls back to the old record
        // or forward to the pinned one.
        let installed = {
            let mut state = locked(&self.state)?;
            match state.installed_release(&product).cloned() {
                Some(r) if r.manifest_sha256 == pin => return Ok(()), // rolled forward
                Some(r) => Some(self.releases.installed(&mut state, &r)?.manifest),
                None => None,
            }
        };
        ops::run(
            &env,
            &Request {
                kind: if installed.is_some() {
                    OperationKind::Update
                } else {
                    OperationKind::Install
                },
                d2r: &d2r,
                release: &manifest,
                release_sha256: pin,
                installed: installed.as_ref(),
                earlier: &[],
                history: &[],
                acknowledge_save_breaking: false,
                consent_clean_install: false,
            },
        )
        .map(drop)
    }
}
