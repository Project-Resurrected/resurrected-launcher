//! App-level Alpha League play (#330): verified Alpha and Standard install records
//! in one disposable root and state store, the loopback league mock, a fake game
//! host, and the real `Launcher::play_alpha` path from readiness and preflight to
//! publish, spawn, departure and exit. The only substitutes are the injected game
//! host and fixture loader bytes; no real game, loader, service or account.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::sync::Mutex;

use tauri::test::{mock_app, MockRuntime};

use super::*;
use crate::account::AccountStatus;
use crate::alpha::sync::tests::{session, World};
use crate::alpha::tests::{playable, snapshot, trusted, Install};
use crate::app::{Desktop, Release, Releases};
use crate::catalog::ReleaseManifest;
use crate::contract::Sha256Digest;
use crate::install::download::Downloader;
use crate::install::extract::SevenZip;
use crate::install::preflight::SystemHost;
use crate::state::{InstalledRelease, Preferences, StateStore};

/// A pid no process can have, so the exit watch follows the root listing only.
const PID: u32 = u32::MAX - 1;

type Spawned = (PathBuf, Vec<String>, Vec<(String, String)>);

/// Processes, versions and spawning in memory: D2R 3.4.95032 and loader 1.4.0-beta.
#[derive(Clone, Default)]
struct Host {
    processes: Arc<Mutex<Vec<RunningGame>>>,
    spawned: Arc<Mutex<Vec<Spawned>>>,
}

impl crate::game::GameHost for Host {
    fn battle_net_install_locations(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    fn processes(&self) -> io::Result<Vec<RunningGame>> {
        Ok(self.processes.lock().unwrap().clone())
    }
    fn product_version(&self, file: &Path) -> io::Result<Option<String>> {
        let version = if file.ends_with("D2R.exe") {
            "3.4.95032"
        } else {
            "1.4.0-beta"
        };
        Ok(file.is_file().then(|| version.to_owned()))
    }
    fn spawn(&self, _: &Path, _: &[String], _: &Path) -> io::Result<u32> {
        panic!("an Alpha game never starts without its run id")
    }
    fn spawn_env(
        &self,
        exe: &Path,
        args: &[String],
        _: &Path,
        env: &[(String, String)],
    ) -> io::Result<u32> {
        self.spawned
            .lock()
            .unwrap()
            .push((exe.to_owned(), args.to_vec(), env.to_vec()));
        self.processes.lock().unwrap().push(RunningGame {
            pid: PID,
            image: exe.to_owned(),
            since: 1_700_000_000,
        });
        Ok(PID)
    }
}

struct NoDesktop;

impl Desktop for NoDesktop {
    fn pick_folder(&self) -> Option<PathBuf> {
        None
    }
    fn open_link(&self, _: &str) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn open_folder(&self, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn show_in_folder(&self, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn pick_save_file(&self, _: &str) -> Option<PathBuf> {
        None
    }
    fn saved_games(&self) -> io::Result<PathBuf> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn run_value(&self) -> io::Result<Option<String>> {
        Ok(None)
    }
    fn set_run_value(&self, _: Option<&str>) -> io::Result<()> {
        Ok(())
    }
}

/// The two installed manifests; nothing newer is published.
struct Installed(Vec<ReleaseManifest>);

impl Installed {
    fn find(&self, f: impl Fn(&ReleaseManifest) -> bool) -> Result<Release, LauncherError> {
        self.0
            .iter()
            .find(|m| f(m))
            .map(|m| Release {
                manifest: m.clone(),
                sha256: Sha256Digest::from_bytes([7; 32]).unwrap(),
            })
            .ok_or_else(|| LauncherError::new(ErrorCode::MetadataInvalid, "offline"))
    }
}

impl Releases for Installed {
    fn recommended(&self, _: &mut StateStore, p: &ProductId) -> Result<Release, LauncherError> {
        self.find(|m| &m.product_id == p)
    }
    fn installed(
        &self,
        _: &mut StateStore,
        r: &InstalledRelease,
    ) -> Result<Release, LauncherError> {
        self.find(|m| m.release_id == r.release_id)
    }
}

struct Rig {
    world: World,
    root: PathBuf,
    _install: (tempfile::TempDir, tempfile::TempDir),
    launcher: Arc<Launcher>,
    account: Arc<Account>,
    sync: Arc<AlphaSync>,
    host: Host,
    app: tauri::App<MockRuntime>,
}

fn rig() -> Rig {
    let Install {
        _dir,
        _state_dir,
        root,
        alpha,
        standard,
        state,
    } = playable();
    let world = World::new();
    world.league.lock().unwrap().build = Some(alpha.release_id.clone());
    let mut state = state.into_inner().unwrap();
    state
        .set_preferences(Preferences {
            d2r_location: Some(root.clone()),
            ..Preferences::default()
        })
        .unwrap();
    let host = Host::default();
    let seven_zip = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/7zip/7za.exe");
    let mut launcher = Launcher::new(
        state,
        Box::new(Installed(vec![alpha, standard])),
        Downloader::new(),
        SevenZip::bundled(&seven_zip).unwrap(),
        Box::new(SystemHost),
        Box::new(host.clone()),
        Box::new(NoDesktop),
    );
    launcher.recovered.store(true, Ordering::SeqCst);
    launcher.handoff_grace = Duration::from_millis(50);
    launcher.alpha_loader = Box::leak(Box::new(trusted()));
    Rig {
        sync: Arc::new(world.sync()),
        account: Arc::new(world.account("a")),
        world,
        root,
        _install: (_dir, _state_dir),
        launcher: Arc::new(launcher),
        host,
        app: mock_app(),
    }
}

impl Rig {
    fn play(&self) -> Result<RunningGame, LauncherError> {
        self.launcher
            .play_alpha(self.app.handle(), &self.account, &self.sync)
    }

    fn standard(&self) -> (BTreeMap<PathBuf, Vec<u8>>, Option<InstalledRelease>) {
        let record = locked(&self.launcher.state)
            .unwrap()
            .installed_release(&ProductId(STANDARD_PRODUCT.into()))
            .cloned();
        (snapshot(&self.root.join("mods/PD2Resurrected")), record)
    }

    fn launches(&self) -> usize {
        ["softcore", "hardcore"]
            .iter()
            .map(|m| {
                self.world
                    .mock
                    .hits(&format!("/v1/alpha/s1/{m}/launch"))
                    .len()
            })
            .sum()
    }
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn alpha_play_spawns_the_isolated_profile_and_syncs_on_departure_and_exit() {
    let r = rig();
    let standard = r.standard();
    assert!(standard.1.is_some(), "Standard is installed");

    let game = r.play().unwrap();
    assert_eq!(game.pid, PID);
    // The automatic pull ran as the signed-in account for both modes.
    assert_eq!(r.launches(), 2);
    let spawned = r.host.spawned.lock().unwrap().clone();
    assert_eq!(spawned.len(), 1, "one game, never a Standard fallback");
    let (exe, args, env) = &spawned[0];
    assert_eq!(exe, &r.root.join("D2RLoader.exe"));
    assert_eq!(args, &["-mod", ALPHA_FOLDER_NAME]);
    assert_eq!(env.len(), 1);
    assert_eq!(env[0].0, "PD2R_ALPHA_RUN");
    let run = env[0].1.clone();
    assert!(run.len() == 32 && run.bytes().all(|b| b.is_ascii_hexdigit()));
    // A second Alpha Play while this one runs is refused and spawns nothing.
    assert_eq!(r.play().unwrap_err().code, ErrorCode::GameRunning);
    assert_eq!(r.host.spawned.lock().unwrap().len(), 1);

    // Save and Exit: the game's departure hint of this run uploads the save set.
    let live = r.world.live();
    r.world.play(&session(1));
    let hint = |generation: u32| {
        let text = format!(
            r#"{{"version":1,"run":"{run}","pid":{PID},"generation":{generation},"state":"left"}}"#
        );
        fs::write(live.join("pd2r-session.json"), text).unwrap();
    };
    hint(1);
    wait_until("the departure upload", || {
        r.world.server("a", "softcore").len() == 2
    });

    // Process exit is the final departure.
    r.world.play(&session(2));
    r.host.processes.lock().unwrap().clear();
    wait_until("the exit upload", || {
        r.world.server("a", "softcore").len() == 3
    });
    wait_until("the exit watch", || {
        r.launcher.exit_watches.load(Ordering::SeqCst) == 0
    });
    assert!(matches!(
        r.sync.status(Some("a")),
        crate::alpha::sync::LeagueStatus::Available {
            sync: crate::alpha::sync::SyncState::Committed { .. },
            ..
        }
    ));
    assert_eq!(r.standard(), standard, "Standard untouched");
    assert!(r.world.server("a", "hardcore").len() == 1);
}

const ALPHA_FOLDER_NAME: &str = crate::alpha::ALPHA_FOLDER;

#[test]
fn signed_out_alpha_play_asks_for_a_sign_in_and_touches_nothing() {
    let r = rig();
    r.account.sign_out().unwrap();
    let before = snapshot(r.world.dir.path());
    assert_eq!(r.play().unwrap_err().code, ErrorCode::NotSignedIn);
    assert_eq!(r.launches(), 0);
    assert!(r.host.spawned.lock().unwrap().is_empty());
    assert_eq!(snapshot(r.world.dir.path()), before);
}

/// #330 comment 7793485021: the pull runs outside the operation lock; an account
/// that signs out or switches meanwhile gets nothing published or launched.
#[test]
fn an_account_change_during_the_pull_publishes_and_launches_nothing() {
    for switch in [false, true] {
        let r = rig();
        // A's earlier session, committed and live, so there is a profile to protect.
        r.play().unwrap();
        r.world.play(&session(1));
        r.host.processes.lock().unwrap().clear();
        wait_until("the first session", || {
            r.world.server("a", "softcore").len() == 2
                && r.launcher.exit_watches.load(Ordering::SeqCst) == 0
        });
        r.host.spawned.lock().unwrap().clear();

        let (entered, release) = r.world.hold("/v1/alpha/s1/hardcore/launch");
        let play = {
            let (launcher, account, sync) = (r.launcher.clone(), r.account.clone(), r.sync.clone());
            let app = r.app.handle().clone();
            std::thread::spawn(move || launcher.play_alpha(&app, &account, &sync))
        };
        entered.recv_timeout(Duration::from_secs(30)).unwrap();
        // Everything on disk as the pull leaves it, A's pending and live files included.
        let disk = snapshot(r.world.dir.path());
        r.account.sign_out().unwrap();
        if switch {
            r.account.sign_in().unwrap();
            assert_eq!(
                r.account.status(),
                AccountStatus::SignedIn {
                    account_id: "b".into()
                }
            );
        }
        release.send(()).unwrap();
        let e = play.join().unwrap().unwrap_err();
        assert_eq!(e.code, ErrorCode::NotSignedIn, "switch: {switch}");
        assert!(
            r.host.spawned.lock().unwrap().is_empty(),
            "nothing launched"
        );
        assert_eq!(snapshot(r.world.dir.path()), disk, "nothing published");
        assert!(r.world.server("b", "softcore").is_empty(), "B never pulled");
    }
}

impl Rig {
    /// A's first session, played, exited and committed (server revision 2).
    fn first_session(&self) {
        self.play().unwrap();
        self.world.play(&session(1));
        self.host.processes.lock().unwrap().clear();
        wait_until("the first session", || {
            self.world.server("a", "softcore").len() == 2
                && self.launcher.exit_watches.load(Ordering::SeqCst) == 0
        });
        self.host.spawned.lock().unwrap().clear();
    }

    fn play_in_background(&self) -> std::thread::JoinHandle<Result<RunningGame, LauncherError>> {
        let (launcher, account, sync) = (
            self.launcher.clone(),
            self.account.clone(),
            self.sync.clone(),
        );
        let app = self.app.handle().clone();
        std::thread::spawn(move || launcher.play_alpha(&app, &account, &sync))
    }
}

/// #337: an upload in flight (holding the sync lock, about to need the session)
/// while a new Play reaches its handoff never deadlocks: the Play waits for sync
/// before any account lock, so a sign-out lands at once. Signed in, the upload
/// that committed after the pull makes the pulled bytes stale and the Play
/// refuses; nothing is overwritten and the next Play gets the new progress.
#[test]
fn an_upload_overlapping_the_handoff_neither_deadlocks_nor_publishes_stale_bytes() {
    for sign_out in [true, false] {
        let r = rig();
        r.first_session();
        let (pulled, release_pull) = r.world.hold("/v1/alpha/s1/hardcore/launch");
        let play = r.play_in_background();
        pulled.recv_timeout(Duration::from_secs(30)).unwrap();
        // After the pull: the game's late save is captured and starts uploading.
        r.world.play(&session(2));
        r.sync.capture(None).unwrap();
        let (sending, release_put) = r.world.hold("/v1/alpha/s1/softcore/snapshot");
        let flush = {
            let (sync, account) = (r.sync.clone(), r.account.clone());
            std::thread::spawn(move || sync.flush(&account))
        };
        sending.recv_timeout(Duration::from_secs(30)).unwrap();
        release_pull.send(()).unwrap();
        // Let the Play reach the handoff and wait there on the upload's sync lock.
        std::thread::sleep(Duration::from_millis(300));
        if sign_out {
            let (done, signed_out) = std::sync::mpsc::channel();
            let account = r.account.clone();
            std::thread::spawn(move || done.send(account.sign_out().is_ok()).unwrap());
            let landed = signed_out.recv_timeout(Duration::from_secs(10));
            release_put.send(()).unwrap();
            assert_eq!(landed, Ok(true), "the sign-out never waits on the handoff");
        } else {
            release_put.send(()).unwrap();
        }
        assert!(!flush.join().unwrap(), "the upload committed");
        assert_eq!(r.world.server("a", "softcore").len(), 3);
        let live = snapshot(&r.world.live());
        let e = play.join().unwrap().unwrap_err();
        let want = if sign_out {
            ErrorCode::NotSignedIn
        } else {
            ErrorCode::AccountUnavailable
        };
        assert_eq!(e.code, want, "sign_out: {sign_out}");
        assert!(
            r.host.spawned.lock().unwrap().is_empty(),
            "nothing launched"
        );
        assert_eq!(snapshot(&r.world.live()), live, "nothing published");
        if !sign_out {
            // The retry pulls the committed revision: the late save is what plays.
            r.play().unwrap();
            assert_eq!(snapshot(&r.world.live()), live);
        }
    }
}

/// #337: a save written after the pull and never captured (an exit capture
/// still settling) is not overwritten by the pulled bytes: the handoff settles
/// it under the lock, finds it pending and refuses until it uploads.
#[test]
fn a_late_local_save_after_the_pull_is_never_overwritten() {
    let r = rig();
    r.first_session();
    let (pulled, release) = r.world.hold("/v1/alpha/s1/hardcore/launch");
    let play = r.play_in_background();
    pulled.recv_timeout(Duration::from_secs(30)).unwrap();
    r.world.play(&session(2));
    let live = snapshot(&r.world.live());
    release.send(()).unwrap();
    let e = play.join().unwrap().unwrap_err();
    assert_eq!(e.code, ErrorCode::AccountUnavailable);
    assert!(
        r.host.spawned.lock().unwrap().is_empty(),
        "nothing launched"
    );
    assert_eq!(snapshot(&r.world.live()), live, "the late save stays");
    // The next Play uploads it first, then plays it.
    r.play().unwrap();
    assert_eq!(r.world.server("a", "softcore").len(), 3);
    assert_eq!(snapshot(&r.world.live()), live);
}

/// Calls `cmd` the way the webview does, through the registered handler and the
/// capability ACL, with this rig's launcher, account and sync managed.
fn invoke(
    launcher: &Arc<Launcher>,
    account: &Arc<Account>,
    sync: &Arc<AlphaSync>,
    cmd: &str,
) -> Result<serde_json::Value, serde_json::Value> {
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{get_ipc_response, mock_builder, INVOKE_KEY};
    use tauri::webview::InvokeRequest;
    use tauri::Manager;
    let app = mock_builder()
        .invoke_handler(crate::app::invoke_handler())
        .build(tauri::generate_context!())
        .unwrap();
    app.manage(Arc::clone(launcher));
    app.manage(Arc::clone(account));
    app.manage(Arc::clone(sync));
    let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    get_ipc_response(
        &webview,
        InvokeRequest {
            cmd: cmd.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: "http://tauri.localhost".parse().unwrap(),
            body: InvokeBody::default(),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
    .map(|b| b.deserialize::<serde_json::Value>().unwrap()["data"].clone())
}

#[test]
fn the_alpha_commands_are_registered_and_allowed() {
    let r = rig();
    let call = |cmd| invoke(&r.launcher, &r.account, &r.sync, cmd);
    // The public board needs no account; this account's eligibility is unknown.
    r.sync.refresh_public(&r.account);
    let status = call("get_alpha_league_status").unwrap();
    assert_eq!(status["state"], "available");
    assert_eq!(status["season"], "s1");
    assert_eq!(status["account_id"], "a");
    assert_eq!(status["eligible_until"], serde_json::Value::Null);
    assert_eq!(status["public_standings"]["season"], "s1");
    // get_alpha_access is the noting role check: eligible sets the cache.
    assert_eq!(call("get_alpha_access").unwrap()["status"], "eligible");
    assert!(call("get_alpha_league_status").unwrap()["eligible_until"].is_u64());
    // Signed out: the board stays, eligibility goes, Alpha Play asks for a sign-in.
    r.account.sign_out().unwrap();
    r.sync.forget_unless(None);
    let status = call("get_alpha_league_status").unwrap();
    assert_eq!(status["account_id"], serde_json::Value::Null);
    assert_eq!(status["eligible_until"], serde_json::Value::Null);
    assert_eq!(status["public_standings"]["season"], "s1");
    assert_eq!(call("play_alpha").unwrap_err()["code"], "not_signed_in");
    assert!(r.host.spawned.lock().unwrap().is_empty());

    // A build without a pinned season is inert: unavailable, and Play refuses
    // before any account, network or disk step.
    let inert = Arc::new(AlphaSync::new(
        r.world.dir.path().join("inert"),
        r.world.dir.path().join("inert-live"),
        None,
        Box::new(|| {}),
    ));
    let call = |cmd| invoke(&r.launcher, &r.account, &inert, cmd);
    assert_eq!(
        call("get_alpha_league_status").unwrap(),
        serde_json::json!({"state": "unavailable"})
    );
    assert_eq!(
        call("play_alpha").unwrap_err()["code"],
        "account_unavailable"
    );
    assert!(!r.world.dir.path().join("inert").exists());
}
