# Local packed PD2R installs

The experimental Windows build uses Cargo feature `packed-mpq` and needs CMake 3.24 or later. Launch it with `RESURRECTED_PD2R_PACKED=1` to opt in on a fresh PD2R install. Existing loose installs continue on the loose path. Updates and repairs of a launcher-managed MPQ keep using the packed layout. Clean Install can replace a packed installation with a loose one.

Use a shorter `CARGO_TARGET_DIR` if a deeply nested worktree exceeds MSBuild's tracking-file path limit.

The release manifest and content-addressed pack format stay the same. The launcher downloads and verifies only the packs needed for the target inventory. It creates an MPQ v1 with zlib, a listfile and attributes from the managed files under `PD2Resurrected.mpq/`. Player files, optional plugins and loader configuration stay in the outer mod folder. A release with player-editable defaults or required empty directories inside the content root remains loose.

An update reuses unchanged entries from the verified old archive. For archives below 2 GiB, it copies the archive to staging, removes changed or retired entries, compacts it, and adds the changed entries. StormLib opens v1 archives with table offsets above 2 GiB read-only, so the launcher rebuilds larger ones from the staged entries and streams through the unchanged entries of the old MPQ. Both paths verify every target member's size and SHA-256 and check the listfile and physical v1 size before activation. The installed-release record binds the physical archive digest to the release manifest. The activation journal keeps a hard link to the old archive and atomically replaces the live filename. Recovery restores the old archive until live verification commits the update.

If a fresh install cannot build or verify an MPQ, it can activate the already verified loose files. If an update or repair of a packed install cannot pack, the transaction preserves the previous installation. MPQ v1 must be smaller than 4 GiB and its header must represent the whole file. All staging and rollback files use the install volume.

The ignored `release_scale_slot` test in `src-tauri/tests/packed_mpq.rs` takes a locked Slot2–5, locally cached 7z pack files, and private manifests with the slot's savepath. It serves the packs over local HTTPS and uses the launcher's normal operation and Play entry points. Its output reports request bytes, live archive size, sampled peak extra disk use, and operation time. The launcher log records MPQ assembly and verification separately.
