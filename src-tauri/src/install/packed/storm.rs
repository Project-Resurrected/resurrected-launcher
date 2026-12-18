use std::{
    collections::{BTreeSet, HashMap},
    ffi::{c_char, c_void, CString},
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

use sha2::{Digest as _, Sha256};

use super::{entry, failure, name as archive_name, Metrics, Source, V1_LIMIT};
use crate::{
    contract::{ErrorCode, ExpectedFile, LauncherError, Sha256Digest},
    install::{download::hash_file, journal::io_error, paths::under, preflight::Host},
    state::PackedArchive,
};

type Handle = *mut c_void;
const CREATE_LISTFILE_AND_ATTRIBUTES: u32 = 0x0030_0000;
const READ_ONLY: u32 = 0x100;
const COMPRESS: u32 = 0x200;
const ZLIB: u32 = 2;
// Look up manifest names directly. We explicitly read both internal files
// because StormLib skips attributes on v1 archives with high table offsets.
const SKIP_INTERNAL_FILES: u32 = 0x0003_0000;

extern "system" {
    fn SFileCreateArchive(path: *const u16, flags: u32, count: u32, out: *mut Handle) -> bool;
    fn SFileOpenArchive(path: *const u16, priority: u32, flags: u32, out: *mut Handle) -> bool;
    fn SFileCloseArchive(archive: Handle) -> bool;
    fn SFileAddFileEx(
        archive: Handle,
        path: *const u16,
        name: *const c_char,
        flags: u32,
        first: u32,
        rest: u32,
    ) -> bool;
    fn LoadPackedAttributes(src: Handle) -> bool;
    fn CopyPackedMember(
        src: Handle,
        dst: Handle,
        name: *const c_char,
        size: u64,
        buffer: *mut u8,
        capacity: u32,
    ) -> i32;
    fn SFileOpenFileEx(archive: Handle, name: *const c_char, scope: u32, out: *mut Handle) -> bool;
    fn SFileGetFileSize(file: Handle, high: *mut u32) -> u32;
    fn SFileReadFile(
        file: Handle,
        buf: *mut u8,
        n: u32,
        read: *mut u32,
        overlapped: Handle,
    ) -> bool;
    fn SFileCloseFile(file: Handle) -> bool;
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn name(entry: &str) -> CString {
    CString::new(entry.replace('/', "\\")).expect("validated MPQ member has no NUL")
}

fn ok(status: bool, operation: impl FnOnce() -> String) -> Result<(), LauncherError> {
    if status {
        Ok(())
    } else {
        Err(failure(format!(
            "{}: {}",
            operation(),
            io::Error::last_os_error()
        )))
    }
}

struct Archive(Handle);

impl Archive {
    fn create(path: &Path, count: u32) -> Result<Self, LauncherError> {
        let mut archive = ptr::null_mut();
        // SAFETY: the NUL-terminated path and the handle out-pointer live through the call.
        ok(
            unsafe {
                SFileCreateArchive(
                    wide(path).as_ptr(),
                    CREATE_LISTFILE_AND_ATTRIBUTES,
                    count,
                    &mut archive,
                )
            },
            || format!("creating MPQ {}", path.display()),
        )?;
        Ok(Self(archive))
    }

    fn open(path: &Path) -> Result<Self, LauncherError> {
        let mut archive = ptr::null_mut();
        let flags = READ_ONLY | SKIP_INTERNAL_FILES;
        // SAFETY: the NUL-terminated path and the handle out-pointer live through the call.
        ok(
            unsafe { SFileOpenArchive(wide(path).as_ptr(), 0, flags, &mut archive) },
            || format!("opening MPQ {}", path.display()),
        )?;
        Ok(Self(archive))
    }

    fn close(mut self) -> Result<(), LauncherError> {
        let handle = std::mem::replace(&mut self.0, ptr::null_mut());
        // SAFETY: handle is owned by self and is released exactly once.
        ok(unsafe { SFileCloseArchive(handle) }, || {
            "closing the MPQ".into()
        })
    }

    fn add(&self, path: &Path, member: &str) -> Result<(), LauncherError> {
        // SAFETY: the archive handle and both terminated strings live through the call.
        ok(
            unsafe {
                SFileAddFileEx(
                    self.0,
                    wide(path).as_ptr(),
                    name(member).as_ptr(),
                    COMPRESS,
                    ZLIB,
                    ZLIB,
                )
            },
            || format!("adding {member} to the MPQ"),
        )
    }

    fn load_attributes(&self) -> bool {
        // SAFETY: this read-only handle is exclusively owned here. Loading
        // attributes updates only its in-memory file table.
        unsafe { LoadPackedAttributes(self.0) }
    }

    fn reuse(
        &self,
        old: &Archive,
        member: &str,
        size: u64,
        buffer: &mut [u8],
    ) -> Result<bool, LauncherError> {
        // SAFETY: distinct live handles, a terminated name and a writable
        // scratch buffer. The bridge retains no pointers after the copy.
        match unsafe {
            CopyPackedMember(
                old.0,
                self.0,
                name(member).as_ptr(),
                size,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
            )
        } {
            1 => Ok(true),
            0 => Ok(false),
            _ => Err(failure(format!("copying compressed MPQ entry {member}"))),
        }
    }

    fn member(&self, member: &str) -> Result<Member<'_>, LauncherError> {
        let mut handle = ptr::null_mut();
        // SAFETY: handle, name and out-pointer are valid for this call. The member borrows the archive.
        ok(
            unsafe { SFileOpenFileEx(self.0, name(member).as_ptr(), 0, &mut handle) },
            || format!("opening MPQ entry {member}"),
        )?;
        Ok(Member {
            handle,
            _archive: self,
        })
    }
}

impl Drop for Archive {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the archive still owns this handle.
            unsafe { SFileCloseArchive(self.0) };
        }
    }
}

struct Member<'a> {
    handle: Handle,
    _archive: &'a Archive,
}

impl Member<'_> {
    fn size(&self) -> Result<u64, LauncherError> {
        let mut high = 0;
        // SAFETY: this member handle is valid and high is writable.
        let low = unsafe { SFileGetFileSize(self.handle, &mut high) };
        if high != 0 || low == u32::MAX {
            return Err(failure("invalid MPQ member size"));
        }
        Ok(u64::from(low))
    }

    fn read_exact(&self, data: &mut [u8]) -> Result<(), LauncherError> {
        let len = u32::try_from(data.len()).map_err(|e| failure(e.to_string()))?;
        let mut got = 0;
        // SAFETY: data is writable for len bytes, got is a valid out-pointer, and this is synchronous.
        ok(
            unsafe {
                SFileReadFile(
                    self.handle,
                    data.as_mut_ptr(),
                    len,
                    &mut got,
                    ptr::null_mut(),
                )
            },
            || "reading an MPQ entry".into(),
        )?;
        if got != len {
            return Err(failure("short MPQ entry"));
        }
        Ok(())
    }
}

impl Drop for Member<'_> {
    fn drop(&mut self) {
        // SAFETY: the member owns this handle and outlives no archive it borrows.
        unsafe { SFileCloseFile(self.handle) };
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), LauncherError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(LauncherError::new(
            ErrorCode::Cancelled,
            "cancelled while packing the MPQ",
        ));
    }
    Ok(())
}

fn bytes(path: &Path) -> Result<u64, LauncherError> {
    let size = fs::metadata(path)
        .map_err(|e| io_error("measuring", path, e))?
        .len();
    if size >= V1_LIMIT {
        return Err(failure(format!(
            "MPQ v1 exceeds its 4 GiB limit ({size} bytes)"
        )));
    }
    Ok(size)
}

fn header_matches(header: &[u8; 32], size: u64) -> bool {
    size < V1_LIMIT
        && &header[..4] == b"MPQ\x1a"
        && header[4..8] == 32u32.to_le_bytes()
        && u64::from(u32::from_le_bytes(header[8..12].try_into().unwrap())) == size
        && header[12..14] == [0, 0]
}

fn verify(
    candidate: &Path,
    files: &[(&str, &ExpectedFile)],
    cancel: &AtomicBool,
    progress: &dyn crate::contract::FaultInjector,
) -> Result<PackedArchive, LauncherError> {
    let size = bytes(candidate)?;
    let mut header = [0; 32];
    File::open(candidate)
        .and_then(|mut f| f.read_exact(&mut header))
        .map_err(|e| io_error("reading MPQ header", candidate, e))?;
    if !header_matches(&header, size) {
        return Err(failure(
            "MPQ header is not v1 or disagrees with the physical size",
        ));
    }
    let archive = Archive::open(candidate)?;
    let list = archive.member("(listfile)")?;
    let list_size = list.size()?;
    let max_list_size: usize = files.iter().map(|(p, _)| p.len() + 2).sum();
    if list_size > max_list_size as u64 {
        return Err(failure(
            "MPQ listfile is larger than its manifest inventory",
        ));
    }
    let mut listing = vec![0; list_size as usize];
    list.read_exact(&mut listing)?;
    let text = std::str::from_utf8(&listing).map_err(|e| failure(e.to_string()))?;
    let recorded: BTreeSet<_> = text
        .lines()
        .map(|n| n.replace('\\', "/").to_ascii_lowercase())
        .collect();
    let expected: BTreeSet<_> = files.iter().map(|(n, _)| n.to_ascii_lowercase()).collect();
    if recorded != expected || recorded.len() != text.lines().count() {
        return Err(failure("MPQ listfile differs from its manifest inventory"));
    }
    drop(list);
    if !archive.load_attributes() {
        return Err(failure("invalid MPQ file attributes"));
    }
    // StormLib streams have a mutable seek position. Each reader owns its
    // handle and buffer. Keep progress ordered even for uneven member sizes.
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(16)
        .min(files.len().div_ceil(64));
    let pending = std::sync::Mutex::new(files.iter().enumerate());
    let (size, digest) = std::thread::scope(|scope| {
        let mut readers = Vec::new();
        for _ in 0..workers {
            readers.push(
                std::thread::Builder::new()
                    .spawn_scoped(scope, || {
                        let reader = Archive::open(candidate)?;
                        let mut buffer = vec![0; 1024 * 1024];
                        loop {
                            check_cancel(cancel)?;
                            let (name, expected) = {
                                let mut queue = pending.lock().unwrap();
                                let Some((index, &file)) = queue.next() else {
                                    break;
                                };
                                progress.packing(index as u64, files.len() as u64, true);
                                file
                            };
                            verify_member(&reader, name, expected, &mut buffer, cancel)?;
                        }
                        reader.close()
                    })
                    .map_err(|e| failure(format!("starting MPQ verification: {e}")))?,
            );
        }
        let digest = hash_file(candidate, cancel)?;
        for reader in readers {
            reader
                .join()
                .map_err(|_| failure("MPQ verification worker failed"))??;
        }
        Ok::<_, LauncherError>(digest)
    })?;
    progress.packing(files.len() as u64, files.len() as u64, true);
    archive.close()?;
    File::options()
        .write(true)
        .open(candidate)
        .and_then(|f| f.sync_all())
        .map_err(|e| io_error("flushing", candidate, e))?;
    let sha256 =
        Sha256Digest::from_bytes(digest).ok_or_else(|| failure("invalid physical MPQ hash"))?;
    Ok(PackedArchive { size, sha256 })
}

fn verify_member(
    archive: &Archive,
    name: &str,
    expected: &ExpectedFile,
    buffer: &mut [u8],
    cancel: &AtomicBool,
) -> Result<(), LauncherError> {
    let member = archive.member(name)?;
    let mut remaining = member.size()?;
    if remaining != expected.size {
        return Err(failure(format!(
            "MPQ entry {name} differs in size from the manifest"
        )));
    }
    let mut hash = Sha256::new();
    while remaining != 0 {
        check_cancel(cancel)?;
        let n = remaining.min(buffer.len() as u64) as usize;
        member.read_exact(&mut buffer[..n])?;
        hash.update(&buffer[..n]);
        remaining -= n as u64;
    }
    let actual: [u8; 32] = hash.finalize().into();
    if &actual != expected.sha256.as_bytes() {
        return Err(failure(format!(
            "MPQ entry {name} differs in SHA-256 from the manifest"
        )));
    }
    Ok(())
}

fn members(m: &crate::catalog::ReleaseManifest) -> impl Iterator<Item = (&str, &ExpectedFile)> {
    m.inventory
        .files()
        .iter()
        .filter_map(|f| entry(f.path.as_str()).map(|n| (n, f)))
}

fn stream_member(
    old: &Archive,
    name: &str,
    size: u64,
    path: &Path,
    buffer: &mut [u8],
    cancel: &AtomicBool,
) -> Result<(), LauncherError> {
    let member = old.member(name)?;
    let mut remaining = member.size()?;
    if remaining != size {
        return Err(failure(format!("installed MPQ entry {name} changed size")));
    }
    let mut file = File::create(path).map_err(|e| io_error("creating", path, e))?;
    while remaining > 0 {
        check_cancel(cancel)?;
        let n = remaining.min(buffer.len() as u64) as usize;
        member.read_exact(&mut buffer[..n])?;
        file.write_all(&buffer[..n])
            .map_err(|e| io_error("writing", path, e))?;
        remaining -= n as u64;
    }
    Ok(())
}

/// The bytes of member `entry` of the MPQ at `path`, opened read-only.
pub(crate) fn read_member(path: &Path, entry: &str) -> Result<Vec<u8>, LauncherError> {
    let archive = Archive::open(path)?;
    let member = archive.member(entry)?;
    let size = member.size()?;
    let mut data = vec![0; usize::try_from(size).map_err(|e| failure(e.to_string()))?];
    member.read_exact(&mut data)?;
    drop(member);
    archive.close()?;
    Ok(data)
}

/// Writes each `(entry, to, size)` member of the MPQ at `path`, opened read-only,
/// to a new file `to`. The caller verifies the bytes.
pub(crate) fn unpack(
    path: &Path,
    members: &[(&str, std::path::PathBuf, u64)],
    cancel: &AtomicBool,
) -> Result<(), LauncherError> {
    let archive = Archive::open(path)?;
    let mut buffer = vec![0; 1024 * 1024];
    for (entry, to, size) in members {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| io_error("creating", parent, e))?;
        }
        stream_member(&archive, entry, *size, to, &mut buffer, cancel)?;
    }
    archive.close()
}

pub(super) fn build(
    req: &super::Request,
    paths: &super::Paths,
    source: Option<Source>,
    candidate: &Path,
    cancel: &AtomicBool,
    host: &dyn Host,
    progress: &dyn crate::contract::FaultInjector,
) -> Result<(PackedArchive, Metrics), LauncherError> {
    let assembly_started = Instant::now();
    let target: Vec<_> = members(req.release).collect();
    let old: HashMap<_, _> = req
        .installed
        .into_iter()
        .flat_map(members)
        .map(|(n, f)| (n.to_ascii_lowercase(), f))
        .collect();
    let reusable = source.is_some_and(|s| s.reusable && s.digest.is_some());
    let live = paths.root.join(archive_name(&paths.root));
    let freespace = host
        .free_space(&paths.staging)
        .map_err(|e| io_error("measuring free space", &paths.staging, e))?;
    // Allow the streaming fallback one uncompressed member of scratch.
    let scratch = if reusable {
        target.iter().map(|(_, f)| f.size).max().unwrap_or_default()
    } else {
        0
    };
    if freespace < V1_LIMIT.saturating_add(scratch) {
        return Err(LauncherError::new(
            ErrorCode::InsufficientSpace,
            "not enough staging space for the MPQ and its scratch files",
        ));
    }
    // Reserve empty hash slots so misses for unmodified game assets stay cheap.
    let capacity = u32::try_from(2 * (target.len() + 2)).map_err(|e| failure(e.to_string()))?;
    let unchanged = |n: &str, f: &ExpectedFile| {
        old.get(&n.to_ascii_lowercase())
            .is_some_and(|o| o.size == f.size && o.sha256 == f.sha256)
    };
    check_cancel(cancel)?;
    let archive = Archive::create(candidate, capacity)?;
    let original = reusable.then(|| Archive::open(&live)).transpose()?;
    // Unknown attribute layouts must use the regular decompression/add path.
    let can_copy = original.as_ref().is_some_and(Archive::load_attributes);
    let scratch = candidate.with_extension("member");
    let mut buffer = if original.is_some() {
        vec![0; 1024 * 1024]
    } else {
        Vec::new()
    };
    for (index, (n, file)) in target.iter().enumerate() {
        progress.packing(index as u64, target.len() as u64, false);
        check_cancel(cancel)?;
        if let Some(old) = original.as_ref().filter(|_| unchanged(n, file)) {
            if !can_copy || !archive.reuse(old, n, file.size, &mut buffer)? {
                stream_member(old, n, file.size, &scratch, &mut buffer, cancel)?;
                archive.add(&scratch, n)?;
                bytes(candidate)?;
            }
            continue;
        }
        let staged = under(&paths.staging, &file.path);
        if source.is_none()
            && req.kind == crate::contract::OperationKind::Update
            && !staged.exists()
        {
            // Inspection hashed this loose member. Verification checks what StormLib actually read.
            let input = crate::install::journal::confined(&paths.root, &file.path)?;
            archive.add(&input, n)?;
        } else {
            archive.add(&staged, n)?;
        }
        bytes(candidate)?;
    }
    if scratch.exists() {
        fs::remove_file(&scratch).map_err(|e| io_error("removing", &scratch, e))?;
    }
    archive.close()?;
    let assembly = assembly_started.elapsed();
    let verification_started = Instant::now();
    progress.packing(target.len() as u64, target.len() as u64, false);
    let receipt = verify(candidate, &target, cancel, progress)?;
    Ok((
        receipt,
        Metrics {
            bytes: receipt.size,
            assembly,
            verification: verification_started.elapsed(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_header_must_represent_the_entire_physical_archive() {
        let mut header = [0; 32];
        header[..4].copy_from_slice(b"MPQ\x1a");
        header[4..8].copy_from_slice(&32u32.to_le_bytes());
        header[8..12].copy_from_slice(&1024u32.to_le_bytes());
        assert!(header_matches(&header, 1024));
        assert!(!header_matches(&header, V1_LIMIT + 1024));
        assert!(!header_matches(&header, 1025));
        header[12] = 3;
        assert!(!header_matches(&header, 1024));
    }

    #[test]
    fn copies_compressed_sectors_and_streams_unsupported_entries() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input");
        let source = dir.path().join("source.mpq");
        let candidate = dir.path().join("candidate.mpq");
        let payload = b"multi-sector payload".repeat(4096);
        let size = payload.len() as u64;
        fs::write(&input, &payload).unwrap();
        let archive = Archive::create(&source, 8).unwrap();
        archive.add(&input, "data/keep").unwrap();
        // SAFETY: create a stored (uncompressed) entry in this test archive.
        assert!(unsafe {
            SFileAddFileEx(
                archive.0,
                wide(&input).as_ptr(),
                name("data/stored").as_ptr(),
                0,
                0,
                0,
            )
        });
        archive.add(&input, "data/retired").unwrap();
        archive.close().unwrap();
        let before = fs::read(&source).unwrap();
        let old = Archive::open(&source).unwrap();
        assert!(old.load_attributes());
        let archive = Archive::create(&candidate, 8).unwrap();
        let cancel = AtomicBool::new(false);
        let mut buf = [0; 137];
        assert!(archive
            .reuse(&old, "data/keep", size + 1, &mut buf)
            .is_err());
        assert!(archive.reuse(&old, "data/keep", size, &mut buf).unwrap());
        assert!(!archive.reuse(&old, "data/stored", size, &mut buf).unwrap());
        let scratch = dir.path().join("scratch");
        stream_member(&old, "data/stored", size, &scratch, &mut buf, &cancel).unwrap();
        archive.add(&scratch, "data/stored").unwrap();
        archive.close().unwrap();
        old.close().unwrap();
        assert_eq!(fs::read(&source).unwrap(), before);

        // The first sector table ends with the compressed member's full length.
        let last = 32 + payload.len().div_ceil(4096) * 4;
        let len = u32::from_le_bytes(before[last..last + 4].try_into().unwrap()) as usize;
        assert!(len > buf.len() && len < payload.len());
        assert_eq!(
            &before[32..32 + len],
            &fs::read(&candidate).unwrap()[32..32 + len]
        );
        let mut file = ExpectedFile {
            path: crate::contract::RelativePath::new("data/keep").unwrap(),
            size,
            sha256: Sha256Digest::from_bytes(Sha256::digest(&payload).into()).unwrap(),
        };
        let check = |f: &ExpectedFile| {
            verify(
                &candidate,
                &[("data/keep", f), ("data/stored", f)],
                &cancel,
                &crate::contract::NoFaults,
            )
        };
        check(&file).unwrap();
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(check(&file).unwrap_err().code, ErrorCode::Cancelled);
        cancel.store(false, Ordering::Relaxed);
        file.sha256 = Sha256Digest::from_bytes([1; 32]).unwrap();
        assert!(check(&file).unwrap_err().message.contains("SHA-256"));
    }
}
