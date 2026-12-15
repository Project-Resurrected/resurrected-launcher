//! PD2R's local MPQ is a physical representation of the same release inventory.
//! Only the managed files under PD2Resurrected.mpq enter the archive. The journal
//! owns the candidate and activation just as it owns other staged entries.

use std::path::Path;

use super::journal::Paths;
use super::plan::{Inspection, Request, Want};
use super::preserve::Digest;
use super::transaction::RecordChange;
use crate::catalog::{Ownership, ReleaseManifest};
use crate::contract::{ErrorCode, LauncherError, OperationKind, RelativePath};
use crate::state::{InstalledRelease, PackedArchive};

#[cfg(all(windows, feature = "packed-mpq"))]
mod storm;

pub(crate) const ARCHIVE: &str = "PD2Resurrected.mpq";
const WORK: &str = ".resurrected-mpq-work";
#[cfg(all(windows, feature = "packed-mpq"))]
const V1_LIMIT: u64 = 1 << 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Source {
    pub digest: Option<Digest>,
    pub reusable: bool,
}

pub(super) fn entry(path: &str) -> Option<&str> {
    let (outer, entry) = path.split_once('/')?;
    outer.eq_ignore_ascii_case(ARCHIVE).then_some(entry)
}

pub(super) fn logical_manifest(m: &ReleaseManifest) -> bool {
    // Exclude player-editable defaults, custom directories, and settings that
    // must remain directly addressable by the launcher.
    m.product_id.0 == "pd2r"
        && m.mod_folder() == "PD2Resurrected"
        && !m.packs.is_empty()
        && m.inventory
            .files()
            .iter()
            .any(|f| entry(f.path.as_str()) == Some("modinfo.json"))
        && m.inventory.files().iter().all(|f| {
            entry(f.path.as_str()).is_none_or(|name| {
                f.path.as_str().starts_with("PD2Resurrected.mpq/")
                    && (name == "modinfo.json" || name.starts_with("data/"))
                    && name.is_ascii()
                    && m.ownership_of(&f.path) == Ownership::Managed
            }) && !f.path.as_str().eq_ignore_ascii_case(ARCHIVE)
        })
        && m.inventory
            .empty_dirs()
            .iter()
            .all(|p| !p.as_str().eq_ignore_ascii_case(ARCHIVE) && entry(p.as_str()).is_none())
        && super::preserve::mandatory_settings(m).all(|s| entry(s.file.as_str()).is_none())
}

pub(super) fn requested(req: &Request, root: &Path, source: Option<Source>) -> bool {
    if !logical_manifest(req.release) {
        return false;
    }
    match req.kind {
        OperationKind::Install => {
            cfg!(all(windows, feature = "packed-mpq"))
                && std::env::var("RESURRECTED_PD2R_PACKED").as_deref() == Ok("1")
                && std::fs::symlink_metadata(root.join(ARCHIVE))
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        }
        OperationKind::Update | OperationKind::Repair => source.is_some(),
        _ => false,
    }
}

pub(super) fn path() -> RelativePath {
    RelativePath::new(ARCHIVE).expect("fixed MPQ path")
}

pub(super) fn digest(archive: PackedArchive) -> Digest {
    (archive.size, *archive.sha256.as_bytes())
}

pub(super) fn failure(message: impl Into<String>) -> LauncherError {
    LauncherError::new(ErrorCode::InventoryMismatch, message)
}

pub(super) enum Preparation {
    Unchanged,
    Packed(Metrics),
    LooseFallback(LauncherError),
}

pub(super) fn prepare(
    req: &Request,
    paths: &Paths,
    inspection: &mut Inspection,
    cancel: &std::sync::atomic::AtomicBool,
    host: &dyn super::preflight::Host,
) -> Result<Preparation, LauncherError> {
    if !requested(req, &paths.root, inspection.packed_source) {
        return Ok(Preparation::Unchanged);
    }
    let scratch = paths.staging.join(WORK);
    // create_dir refuses a collision with any staged release entry.
    std::fs::create_dir(&scratch).map_err(|e| super::journal::io_error("creating", &scratch, e))?;
    let candidate = scratch.join(ARCHIVE);
    let built = build(
        req,
        paths,
        inspection.packed_source,
        &candidate,
        cancel,
        host,
    );
    let (receipt, metrics) = match built {
        Ok(result) => result,
        Err(error) => {
            std::fs::remove_dir_all(&scratch)
                .map_err(|e| super::journal::io_error("removing", &scratch, e))?;
            return if inspection.packed_source.is_none() && error.code != ErrorCode::Cancelled {
                Ok(Preparation::LooseFallback(error))
            } else {
                Err(error)
            };
        }
    };

    let RecordChange::Set(value) = &mut inspection.plan.record else {
        return Err(failure(
            "packed staging requires an installed-release record",
        ));
    };
    let mut record: InstalledRelease =
        serde_json::from_value(value.clone()).map_err(|e| failure(e.to_string()))?;
    record.packed_archive = Some(receipt);
    *value = serde_json::to_value(record).map_err(|e| failure(e.to_string()))?;

    let staged_content = paths.staging.join(ARCHIVE);
    if staged_content.is_dir() {
        // The staged inventory has already been verified and contains only pack members.
        std::fs::remove_dir_all(&staged_content)
            .map_err(|e| super::journal::io_error("removing", &staged_content, e))?;
    }
    std::fs::rename(&candidate, &staged_content)
        .map_err(|e| super::journal::io_error("activating in staging", &candidate, e))?;
    std::fs::remove_dir(&scratch).map_err(|e| super::journal::io_error("removing", &scratch, e))?;

    let plan = &mut inspection.plan;
    plan.to_live.retain(|p| entry(p.as_str()).is_none());
    plan.to_backup.retain(|p| entry(p.as_str()).is_none());
    plan.prune_if_empty
        .retain(|p| entry(p.as_str()).is_none() && p.as_str() != ARCHIVE);
    plan.to_live.push(path());
    inspection
        .expect
        .retain(|(p, _)| entry(p).is_none() && p != ARCHIVE);
    inspection
        .expect
        .push((ARCHIVE.into(), Want::File(digest(receipt))));
    inspection.expect_backup.retain(|(p, _)| entry(p).is_none());
    Ok(Preparation::Packed(metrics))
}

#[derive(Debug)]
pub(super) struct Metrics {
    pub bytes: u64,
    pub assembly: std::time::Duration,
    pub verification: std::time::Duration,
}

#[cfg(all(windows, feature = "packed-mpq"))]
use storm::build;

#[cfg(not(all(windows, feature = "packed-mpq")))]
fn build(
    _: &Request,
    _: &Paths,
    _: Option<Source>,
    _: &Path,
    _: &std::sync::atomic::AtomicBool,
    _: &dyn super::preflight::Host,
) -> Result<(PackedArchive, Metrics), LauncherError> {
    Err(failure(
        "this launcher build does not include local MPQ support",
    ))
}
