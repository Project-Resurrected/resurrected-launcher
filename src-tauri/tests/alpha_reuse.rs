//! Alpha League from Standard's verified files (#352): `alpha::derive_manifest`
//! turns the installed Standard release into the Alpha release, and a fresh Alpha
//! install takes every file Standard has with the release's bytes, loose or from its
//! packed MPQ, downloading only the packs holding the rest. Standard stays untouched
//! and its player files never reach Alpha.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use resurrected_launcher_lib::alpha::{self, check_release, preflight, Refusal, ALPHA_MODINFO};
use resurrected_launcher_lib::catalog::ReleaseManifest;
use resurrected_launcher_lib::contract::{NoFaults, OperationKind, ProductId, Readiness};
use resurrected_launcher_lib::install::download::Downloader;
use resurrected_launcher_lib::install::ops::{self, Env};
use resurrected_launcher_lib::install::plan::Request;
use resurrected_launcher_lib::install::preflight::SystemHost;
use resurrected_launcher_lib::state::{InstalledRelease, StateStore};
use support::*;

fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn go(dir: &Path, prefix: &str, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let rel = format!("{prefix}/{}", e.file_name().to_string_lossy());
            if e.file_type().unwrap().is_dir() {
                go(&e.path(), &rel, out);
            } else {
                out.insert(rel, fs::read(e.path()).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    go(dir, "", &mut out);
    out
}

#[test]
fn derived_alpha_release_passes_check_release_for_schema_3_and_4() {
    let mut three: serde_json::Value =
        serde_json::from_slice(&release(PD2R_REAL_LAYOUT).manifest_json).unwrap();
    three["display_version"] = serde_json::json!("0.8.1");
    let three = serde_json::to_vec(&three).unwrap();
    for standard in [
        three,
        real_layout_packs(false).manifest_json,
        real_layout_packs(true).manifest_json,
    ] {
        let source = ReleaseManifest::parse(&standard).unwrap();
        let (derived, bytes) = alpha::derive_manifest(&standard).unwrap();
        check_release(&derived, &source).unwrap();
        assert_eq!(derived.release_id, "pd2r-alpha-0.8.1");
        assert_eq!(derived.saves.folder.as_str(), "PD2RLeague");
        assert!(derived.compatibility.required_settings.is_empty());
        assert_eq!(
            alpha::derive_manifest(&standard).unwrap().1,
            bytes,
            "deterministic"
        );
        // Every download is Standard's own asset.
        assert_eq!(
            derived.packs.iter().map(|p| &p.archive).collect::<Vec<_>>(),
            source.packs.iter().map(|p| &p.archive).collect::<Vec<_>>()
        );
    }
    let league = release(PD2R_LEAGUE_1).manifest_json;
    assert!(
        alpha::derive_manifest(&league).is_err(),
        "not a Standard release"
    );
}

struct Rig {
    game: DisposableGame,
    server: FixtureServer,
    state: Mutex<StateStore>,
    _state_dir: tempfile::TempDir,
    downloader: Downloader,
    seven_zip: resurrected_launcher_lib::install::extract::SevenZip,
    cancel: AtomicBool,
}

impl Rig {
    fn new() -> Self {
        let server = FixtureServer::start();
        let state_dir = tempfile::tempdir().unwrap();
        Rig {
            game: DisposableGame::new(),
            downloader: Downloader::with_tls(server.tls_config()),
            server,
            state: Mutex::new(StateStore::open(state_dir.path())),
            _state_dir: state_dir,
            seven_zip: seven_zip(),
            cancel: AtomicBool::new(false),
        }
    }

    fn env(&self) -> Env<'_> {
        Env {
            downloader: &self.downloader,
            seven_zip: &self.seven_zip,
            state: &self.state,
            host: &SystemHost,
            injector: &NoFaults,
            cancel: &self.cancel,
        }
    }

    fn record(&self, id: &str) -> Option<InstalledRelease> {
        self.state
            .lock()
            .unwrap()
            .installed_release(&ProductId(id.into()))
            .cloned()
    }

    /// Installs `standard` and returns its served manifest and root.
    fn standard(&self, standard: &FixtureRelease) -> (ReleaseManifest, std::path::PathBuf) {
        let manifest = self.server.serve_packs(standard);
        self.game.product_root(standard);
        ops::run(
            &self.env(),
            &Request {
                kind: OperationKind::Install,
                d2r: self.game.d2r(),
                release: &manifest,
                release_sha256: sha256(&standard.manifest_json),
                installed: None,
                earlier: &[],
                consent_clean_install: false,
            },
        )
        .unwrap();
        (
            manifest,
            self.game.d2r().join("mods").join("PD2Resurrected"),
        )
    }

    /// Installs the Alpha release derived from `standard`, seeded from its
    /// installation, and returns the Alpha manifest and the pack paths fetched.
    fn alpha(
        &self,
        standard: &FixtureRelease,
        served: &ReleaseManifest,
    ) -> (ReleaseManifest, Vec<String>) {
        let (mut manifest, bytes) = alpha::derive_manifest(&standard.manifest_json).unwrap();
        for (a, s) in manifest.packs.iter_mut().zip(&served.packs) {
            a.archive = s.archive.clone();
        }
        let seed = alpha::seed(&self.state, self.game.d2r(), served)
            .unwrap()
            .expect("Standard is installed and verified");
        let root = self.game.d2r().join(manifest.install_root.as_str());
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join(resurrected_launcher_lib::contract::DISPOSABLE_SENTINEL),
            b"",
        )
        .unwrap();
        let before = self.server.hits().len();
        ops::run_seeded(
            &self.env(),
            &Request {
                kind: OperationKind::Install,
                d2r: self.game.d2r(),
                release: &manifest,
                release_sha256: sha256(&bytes),
                installed: None,
                earlier: &[],
                consent_clean_install: false,
            },
            Some(&seed),
        )
        .unwrap();
        (manifest, self.server.hits()[before..].to_vec())
    }

    /// The production preflight passes every check up to the loader identity,
    /// which the fixture's loader files fail.
    fn preflight(&self, alpha: &ReleaseManifest, standard: &ReleaseManifest) -> Refusal {
        let d2r = self.game.d2r();
        fs::write(d2r.join("D2RLoader.exe"), b"fixture loader exe").unwrap();
        fs::write(d2r.join("D2RCore.dll"), b"fixture loader core").unwrap();
        let config = d2r.join("d2rloader").join("config");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("d2rloader.toml"), "[d2rloader]\n").unwrap();
        preflight(d2r, alpha, standard, &Readiness::Ready, &self.state).unwrap_err()
    }
}

fn alpha_root(rig: &Rig) -> std::path::PathBuf {
    rig.game.d2r().join("mods").join("PD2RLeague")
}

#[cfg(all(windows, feature = "packed-mpq"))]
#[test]
fn packed_standard_seeds_packed_alpha_without_a_download() {
    let rig = Rig::new();
    let standard = real_layout_packs(true);
    let (served, standard_root) = rig.standard(&standard);
    assert!(standard_root.join("PD2Resurrected.mpq").is_file());
    let player = add_unknown_plugin(&standard_root);
    let standard_before = tree(&standard_root);
    let standard_record = rig.record("pd2r");

    let (manifest, fetched) = rig.alpha(&standard, &served);
    assert_eq!(
        fetched,
        Vec::<String>::new(),
        "every byte came from Standard"
    );
    let root = alpha_root(&rig);
    assert!(root.join("PD2RLeague.mpq").is_file(), "packed");
    assert!(!root.join("PD2Resurrected.mpq").exists());
    assert_eq!(fs::read(root.join("modinfo.json")).unwrap(), ALPHA_MODINFO);
    assert!(
        !root.join(UNKNOWN_PLUGIN).exists(),
        "{player:?} stays Standard's"
    );
    assert!(rig.record("pd2r-alpha").unwrap().packed_archive.is_some());
    assert_eq!(tree(&standard_root), standard_before, "Standard untouched");
    assert_eq!(rig.record("pd2r"), standard_record);

    // Preflight reads modinfo.json from inside PD2RLeague.mpq.
    let refusal = rig.preflight(&manifest, &served);
    assert!(
        matches!(refusal, Refusal::LoaderUnsupported(_)),
        "{refusal:?}"
    );

    // A changed MPQ refuses Alpha before the loader is looked at.
    let mpq = root.join("PD2RLeague.mpq");
    let original = fs::read(&mpq).unwrap();
    let mut changed = original.clone();
    *changed.last_mut().unwrap() ^= 1;
    fs::write(&mpq, &changed).unwrap();
    assert_eq!(
        preflight(
            rig.game.d2r(),
            &manifest,
            &served,
            &Readiness::Ready,
            &rig.state
        ),
        Err(Refusal::MissingFile("PD2RLeague.mpq".into()))
    );
}

#[test]
fn loose_standard_seeds_alpha_without_a_download() {
    let rig = Rig::new();
    let standard = real_layout_packs(false);
    let (served, standard_root) = rig.standard(&standard);
    assert!(standard_root.join("PD2Resurrected.mpq").is_dir());
    add_unknown_plugin(&standard_root);
    let standard_before = tree(&standard_root);

    let (manifest, fetched) = rig.alpha(&standard, &served);
    assert_eq!(fetched, Vec::<String>::new());
    let root = alpha_root(&rig);
    for f in manifest.inventory.files() {
        let rel = f.path.as_str();
        let want = match rel {
            "modinfo.json" | "PD2RLeague.mpq/modinfo.json" => ALPHA_MODINFO.to_vec(),
            _ => standard.payload[&rel.replace("PD2RLeague.mpq/", "PD2Resurrected.mpq/")].clone(),
        };
        assert_eq!(fs::read(root.join(rel)).unwrap(), want, "{rel}");
    }
    assert!(!root.join(UNKNOWN_PLUGIN).exists());
    assert_eq!(tree(&standard_root), standard_before, "Standard untouched");
    let refusal = rig.preflight(&manifest, &served);
    assert!(
        matches!(refusal, Refusal::LoaderUnsupported(_)),
        "{refusal:?}"
    );
}

#[test]
fn changed_or_missing_standard_files_are_fetched_not_copied() {
    let rig = Rig::new();
    let standard = real_layout_packs(false);
    let (served, standard_root) = rig.standard(&standard);
    let config = "d2rloader/config/d2rloader.toml";
    let edited = b"[d2rcore.save_format]\nmode = \"extended\"\n# player edit\n";
    fs::write(standard_root.join(config), edited).unwrap();
    let armor = "PD2Resurrected.mpq/data/global/excel/armor.txt";
    fs::remove_file(standard_root.join(armor)).unwrap();

    let (manifest, mut fetched) = rig.alpha(&standard, &served);
    fetched.sort();
    let mut expected = vec![
        FixtureServer::pack_path(&standard, "config"),
        FixtureServer::pack_path(&standard, "data"),
    ];
    expected.sort();
    assert_eq!(fetched, expected, "core came from Standard");
    let root = alpha_root(&rig);
    assert_eq!(
        fs::read(root.join(config)).unwrap(),
        standard.payload[config]
    );
    assert_eq!(
        fs::read(root.join("PD2RLeague.mpq/data/global/excel/armor.txt")).unwrap(),
        standard.payload[armor]
    );
    assert_eq!(
        fs::read(standard_root.join(config)).unwrap(),
        edited,
        "Standard untouched"
    );
    assert!(!standard_root.join(armor).exists());
    let refusal = rig.preflight(&manifest, &served);
    assert!(
        matches!(refusal, Refusal::LoaderUnsupported(_)),
        "{refusal:?}"
    );
}
