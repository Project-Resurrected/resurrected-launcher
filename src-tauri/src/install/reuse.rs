//! Seeding an install from another product's installation (#352): Alpha League
//! (`mods/PD2RLeague`) is the Standard build under another folder, so a fresh
//! install takes every release file Standard already has with the release's bytes
//! from `mods/PD2Resurrected`, loose or inside its packed MPQ, and downloads only the
//! packs holding the rest.
//!
//! Standard is only read. Nothing but files the target release lists is taken, and
//! only when their bytes hash to the target release's: player plugins, edited
//! settings and unknown files never qualify, and saves live outside the mod folder.
//! Standard's installed-file record is never trusted across products; every loose
//! file is hashed, and the packed MPQ is hashed whole against its receipt. Staging
//! then hashes every seeded byte again ([`super::extract::verify_staging`]).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use super::journal::io_error;
use super::packed;
use super::paths::under;
use super::plan::product_root;
use super::preserve::{at, is, Files, OnDisk};
use crate::catalog::ReleaseManifest;
use crate::contract::{ErrorCode, LauncherError};
use crate::state::{PackedArchive, StateStore};

/// A verified installation of another product to seed an install from.
#[derive(Debug, Clone)]
pub struct Seed<'a> {
    /// Its product root, read only.
    pub root: PathBuf,
    /// Its installed release's manifest.
    pub manifest: &'a ReleaseManifest,
    /// Its packed MPQ's receipt, when it is installed packed.
    pub packed: Option<PackedArchive>,
    /// Target release paths staged with these bytes instead, such as Alpha's two
    /// `modinfo.json` files. Verified against the target release like every file.
    pub fixed: Vec<(String, &'a [u8])>,
}

impl<'a> Seed<'a> {
    /// `manifest`'s installation in `d2r`, when State records that release there
    /// as installed and verified; `None` otherwise.
    pub fn installed(
        state: &Mutex<StateStore>,
        d2r: &Path,
        manifest: &'a ReleaseManifest,
        fixed: Vec<(String, &'a [u8])>,
    ) -> Result<Option<Self>, LauncherError> {
        let record = state
            .lock()
            .map_err(|_| LauncherError::new(ErrorCode::Internal, "state lock poisoned"))?
            .installed_release(&manifest.product_id)
            .cloned();
        Ok(record
            .filter(|r| r.verified && r.is_at(d2r) && r.release_id == manifest.release_id)
            .map(|r| Self {
                root: product_root(d2r, manifest),
                manifest,
                packed: r.packed_archive,
                fixed,
            }))
    }

    /// The source path of target path `path`: `<target>.mpq/…` is `<source>.mpq/…`.
    fn source_path(&self, target: &ReleaseManifest, path: &str) -> String {
        let from = format!("{}/", packed::name(target.mod_folder()));
        match path.get(..from.len()) {
            Some(head) if head.eq_ignore_ascii_case(&from) => {
                format!(
                    "{}/{}",
                    packed::name(self.manifest.mod_folder()),
                    &path[from.len()..]
                )
            }
            _ => path.to_owned(),
        }
    }

    fn fixed(&self, path: &str) -> Option<&'a [u8]> {
        (self.fixed.iter())
            .find(|(p, _)| p.eq_ignore_ascii_case(path))
            .map(|(_, b)| *b)
    }

    fn mpq(&self) -> PathBuf {
        self.root.join(packed::name(self.manifest.mod_folder()))
    }

    /// Upper-cased target paths staging can take from this seed: fixed files, and
    /// files the seed has with exactly the target release's size and SHA-256.
    pub(crate) fn reusable(
        &self,
        target: &ReleaseManifest,
        cancel: &AtomicBool,
    ) -> Result<BTreeSet<String>, LauncherError> {
        let mut files = Files::default();
        // The MPQ's members are vouched for only by hashing the whole archive
        // against the receipt written when it was built and verified member by member.
        let packed = match self.packed {
            Some(r) => {
                let mpq = packed::name(self.manifest.mod_folder());
                files.on_disk(&self.mpq(), &mpq)? == OnDisk::File(packed::digest(r))
            }
            None => false,
        };
        let members: std::collections::HashMap<_, _> = (self.manifest.inventory.files().iter())
            .map(|f| (f.path.as_str().to_uppercase(), f))
            .collect();
        let loose: Vec<_> = (target.inventory.files().iter())
            .map(|f| self.source_path(target, f.path.as_str()))
            .filter(|p| self.packed.is_none() || packed::entry(p).is_none())
            .map(|p| (at(&self.root, &p), p))
            .collect();
        files.prefetch(&loose, cancel, &mut |_| {});
        let mut out = BTreeSet::new();
        for f in target.inventory.files() {
            let key = f.path.as_str().to_uppercase();
            if self.fixed(f.path.as_str()).is_some() {
                out.insert(key);
                continue;
            }
            let src = self.source_path(target, f.path.as_str());
            let ok = if self.packed.is_some() && packed::entry(&src).is_some() {
                packed
                    && members
                        .get(&src.to_uppercase())
                        .is_some_and(|m| m.size == f.size && m.sha256 == f.sha256)
            } else {
                let path = at(&self.root, &src);
                matches!(files.on_disk(&path, &src)?, OnDisk::File(d) if is(&d, f))
            };
            if ok {
                out.insert(key);
            }
        }
        Ok(out)
    }

    /// Stages every `target` file still missing from `staging` that `reusable`
    /// (from [`Self::reusable`]) names, and writes every fixed file over whatever a
    /// pack put there.
    pub(crate) fn fill(
        &self,
        target: &ReleaseManifest,
        staging: &Path,
        reusable: &BTreeSet<String>,
        cancel: &AtomicBool,
    ) -> Result<(), LauncherError> {
        let mut from_mpq = Vec::new();
        for f in target.inventory.files() {
            let to = under(staging, &f.path);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).map_err(|e| io_error("creating", parent, e))?;
            }
            if let Some(bytes) = self.fixed(f.path.as_str()) {
                fs::write(&to, bytes).map_err(|e| io_error("writing", &to, e))?;
                continue;
            }
            if fs::symlink_metadata(&to).is_ok()
                || !reusable.contains(&f.path.as_str().to_uppercase())
            {
                // Present from a pack, or verify_staging reports it missing.
                continue;
            }
            let src = self.source_path(target, f.path.as_str());
            match packed::entry(&src).filter(|_| self.packed.is_some()) {
                Some(entry) => from_mpq.push((entry.to_owned(), to, f.size)),
                None => {
                    let from = at(&self.root, &src);
                    fs::copy(&from, &to).map_err(|e| io_error("copying", &from, e))?;
                }
            }
        }
        if !from_mpq.is_empty() {
            let members: Vec<_> = (from_mpq.iter())
                .map(|(e, to, size)| (e.as_str(), to.clone(), *size))
                .collect();
            packed::unpack(&self.mpq(), &members, cancel)?;
        }
        Ok(())
    }
}
