//! Alpha League profile on a disposable installation (#326): the ordinary install
//! transaction stages the Alpha release into `mods/PD2RLeague` beside an installed
//! Standard, and the preflight then passes without touching Standard.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use resurrected_launcher_lib::alpha::{check_release, preflight, Refusal};
use resurrected_launcher_lib::contract::{NoFaults, OperationKind};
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

#[test]
fn alpha_stages_beside_untouched_standard_and_passes_preflight() {
    let game = DisposableGame::new();
    let standard = release(PD2R_REAL_LAYOUT);
    let standard_root = game.installed(&standard);
    // ADR 0004: Standard keeps the player's own plugin.
    add_unknown_plugin(&standard_root);
    let standard_before = tree(&standard_root);

    let league = release(PD2R_LEAGUE_1);
    check_release(&league.manifest, Some(&standard.manifest)).unwrap();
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

    let profile = preflight(game.d2r(), &manifest, Some(&standard.manifest), "1.4.0").unwrap();
    assert_eq!(profile.args, ["-mod", "PD2RLeague"]);
    assert_eq!(profile.save_folder, "PD2RLeague");
    assert_eq!(tree(&standard_root), standard_before, "Standard untouched");

    // A global plugin loads with every mod, so it refuses Alpha, not Standard.
    let global = game.d2r().join("d2rloader").join("plugins");
    fs::create_dir_all(&global).unwrap();
    fs::write(global.join("overlay.dll"), b"x").unwrap();
    assert_eq!(
        preflight(game.d2r(), &manifest, Some(&standard.manifest), "1.4.0"),
        Err(Refusal::GlobalExtensions(vec![
            "d2rloader/plugins/overlay.dll".into()
        ]))
    );
}
