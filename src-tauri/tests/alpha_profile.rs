//! Alpha League profile on a disposable installation (#326): the ordinary install
//! transaction stages the Alpha release, the same PD2R build as the installed
//! Standard, into `mods/PD2RLeague`, and the preflight then passes against the
//! fixture loader build without touching Standard. Against the real trusted loader
//! build the fixture is refused: no official loader file is in the fixture.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use resurrected_launcher_lib::alpha::{
    check_release, preflight, preflight_against, LoaderFile, Refusal, TrustedLoader,
};
use resurrected_launcher_lib::contract::{NoFaults, OperationKind, Readiness};
use resurrected_launcher_lib::install::download::Downloader;
use resurrected_launcher_lib::install::ops::{self, Env};
use resurrected_launcher_lib::install::plan::Request;
use resurrected_launcher_lib::install::preflight::SystemHost;
use resurrected_launcher_lib::state::StateStore;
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

/// The fixture loader build `pd2r-league-fixture-1` pins.
const FIXTURE_LOADER: TrustedLoader = TrustedLoader {
    version: "1.4.0-beta",
    files: [
        LoaderFile {
            file: "D2RLoader.exe",
            size: 18,
            sha256: "7ad60bd18ee2257e0ad82670453c27ca38910b88147ebd6d260e03fa2a1b2585",
        },
        LoaderFile {
            file: "D2RCore.dll",
            size: 19,
            sha256: "c900374c82920cc8aa9f4205515cbd9e733d3650cfcf27f12370b16174ea9721",
        },
    ],
};

#[test]
fn alpha_stages_beside_untouched_standard_and_passes_preflight() {
    let game = DisposableGame::new();
    let standard = release(PD2R_REAL_LAYOUT);
    let standard_root = game.installed(&standard);
    // ADR 0004: Standard keeps the player's own plugin.
    add_unknown_plugin(&standard_root);
    let standard_before = tree(&standard_root);

    let league = release(PD2R_LEAGUE_1);
    check_release(&league.manifest, &standard.manifest).unwrap();
    let server = FixtureServer::start();
    let mut manifest = league.manifest.clone();
    manifest.archive = server.serve(&league);
    let state_dir = tempfile::tempdir().unwrap();
    let state = Mutex::new(StateStore::open(state_dir.path()));
    let downloader = Downloader::with_tls(server.tls_config());
    let env = Env {
        downloader: &downloader,
        seven_zip: &seven_zip(),
        state: &state,
        host: &SystemHost,
        injector: &NoFaults,
        cancel: &AtomicBool::new(false),
    };
    game.product_root(&league);
    ops::run(
        &env,
        &Request {
            kind: OperationKind::Install,
            d2r: game.d2r(),
            release: &manifest,
            release_sha256: sha256(&league.manifest_json),
            installed: None,
            earlier: &[],
            history: &[],
            acknowledge_save_breaking: false,
            consent_clean_install: false,
        },
    )
    .unwrap();

    let d2r = game.d2r();
    fs::write(d2r.join("D2RLoader.exe"), b"fixture loader exe").unwrap();
    fs::write(d2r.join("D2RCore.dll"), b"fixture loader core").unwrap();
    let config = d2r.join("d2rloader").join("config");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("d2rloader.toml"),
        "[d2rloader]\ndefault_mod = \"PD2Resurrected\"\n",
    )
    .unwrap();
    let run = || {
        preflight_against(
            d2r,
            &manifest,
            &standard.manifest,
            &Readiness::Ready,
            &FIXTURE_LOADER,
        )
    };
    let profile = run().unwrap();
    assert_eq!(profile.args, ["-mod", "PD2RLeague"]);
    assert_eq!(profile.save_folder, "PD2RLeague");
    assert_eq!(tree(&standard_root), standard_before, "Standard untouched");
    assert!(matches!(
        preflight(d2r, &manifest, &standard.manifest, &Readiness::Ready),
        Err(Refusal::LoaderUnsupported(_))
    ));

    // A global plugin loads with every mod, so it refuses Alpha, not Standard, even
    // with the loader's switch off.
    fs::write(
        config.join("d2rloader.toml"),
        "[d2rloader.advanced]\nallow_global_extensions = false\n",
    )
    .unwrap();
    let global = d2r.join("d2rloader").join("plugins");
    fs::create_dir_all(&global).unwrap();
    fs::write(global.join("overlay.dll"), b"x").unwrap();
    assert_eq!(
        run(),
        Err(Refusal::GlobalExtensions(vec![
            "d2rloader/plugins/overlay.dll".into()
        ]))
    );
    assert_eq!(tree(&standard_root), standard_before, "Standard untouched");
}
