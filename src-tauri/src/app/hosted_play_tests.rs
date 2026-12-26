//! App-level hosted Play (#445): a throwaway Standard release that ships invented
//! hosted-rooms files, the loopback service, and the real `Launcher::play_hosted`. No
//! real game, plugin, service or account.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::json;

use super::super::alpha::play_tests::{wait_until, Regular, PID};
use super::*;
use crate::alpha::hosted::local::HANDOVER;
use crate::alpha::hosted::tests::{pair, Servers, DIRECTORY};
use crate::alpha::sync::wire::Mode;
use crate::alpha::tests::snapshot;
use crate::alpha::{HOSTED, LEAGUE};
use crate::contract::ProductId;

const PLUGIN: &str = "d2rloader/plugins/pd2r-hosted-rooms.dll";

type Tree = BTreeMap<PathBuf, Vec<u8>>;

struct Rig {
    g: Regular,
    hosted: Arc<Hosted>,
    servers: Arc<Mutex<Servers>>,
    live: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let rig = Self::without_rooms();
        let mut g = rig.g;
        let old = g.standard_bytes();
        let old = crate::catalog::ReleaseManifest::parse(&old).unwrap();
        for file in HOSTED.required {
            let file = file.replace("<data>", "PD2Resurrected.mpq");
            g.payload
                .insert(file.clone(), format!("invented {file}").into_bytes());
        }
        g.standard("0.8.2", Some(&old));
        g.derived();
        Self { g, ..rig }
    }

    /// Its Standard release has no hosted-rooms files.
    fn without_rooms() -> Self {
        let g = Regular::new(false);
        g.derived();
        let servers = Servers::on(&g.r.world);
        let live = g.r.world.live().with_file_name(HOSTED.folder);
        let hosted = hosted(&live, Some(DIRECTORY));
        Self {
            g,
            hosted,
            servers,
            live,
        }
    }

    fn play(&self) -> Result<RunningGame, LauncherError> {
        let r = &self.g.r;
        r.launcher
            .play_hosted(r.app.handle(), &r.account, &r.sync, &self.hosted)
    }

    fn commit(&self, name: &str, tag: u8) {
        let files = pair(name, Mode::Softcore, tag);
        self.servers
            .lock()
            .unwrap()
            .commit("a", name, Mode::Softcore, files);
    }

    fn holds(&self, name: &str, tag: u8) -> bool {
        let files = pair(name, Mode::Softcore, tag);
        files
            .iter()
            .all(|(n, b)| fs::read(self.live.join(n)).is_ok_and(|have| have == *b))
    }

    fn folder(&self) -> Tree {
        if self.live.exists() {
            snapshot(&self.live)
        } else {
            Tree::new()
        }
    }

    fn installed(&self) -> PathBuf {
        self.g.r.root.join("mods").join(HOSTED.folder)
    }

    fn handover(&self) -> PathBuf {
        self.g.r.root.join(HANDOVER)
    }

    fn spawned(&self) -> usize {
        self.g.r.host.spawned.lock().unwrap().len()
    }

    fn end_game(&self) {
        self.g.r.host.processes.lock().unwrap().clear();
        wait_until("the exit watch", || {
            self.g.r.launcher.exit_watches.lock().unwrap().is_empty()
        });
    }

    fn foreign(&self) -> RunningGame {
        RunningGame {
            pid: PID - 4,
            image: self.g.r.root.join("D2R.exe"),
            since: 1_700_000_001,
        }
    }
}

fn hosted(live: &std::path::Path, rooms: Option<&str>) -> Arc<Hosted> {
    let rooms = rooms.map(str::to_owned);
    Arc::new(Hosted::new(
        live.to_owned(),
        rooms,
        Box::new(|| {}),
        Box::new(|_| {}),
    ))
}

#[test]
fn hosted_play_installs_downloads_starts_and_registers_at_exit() {
    let r = Rig::new();
    r.commit("Amazona", 1);
    let standard = snapshot(&r.g.r.root.join("mods/PD2Resurrected"));
    let league = r.g.r.world.live();
    fs::create_dir_all(&league).unwrap();
    fs::write(league.join("Leaguer.d2s"), b"league").unwrap();
    let saves = snapshot(&league);

    assert_eq!(r.play().unwrap().pid, PID);
    assert!(r.installed().join(PLUGIN).is_file());
    let modinfo = fs::read(r.installed().join("modinfo.json")).unwrap();
    assert_eq!(modinfo, HOSTED.modinfo);
    let (exe, args, env) = r.g.r.host.spawned.lock().unwrap()[0].clone();
    assert!(exe.ends_with("D2RLoader.exe"));
    let named = args.windows(2).any(|w| w == ["-mod", HOSTED.folder]);
    assert!(named, "{args:?}");
    assert!(
        env.iter()
            .all(|(k, v)| k != LEAGUE.run_env && !v.contains("at-a")),
        "{env:?}"
    );
    assert!(r.holds("Amazona", 1));
    let handover = fs::read_to_string(r.handover()).unwrap();
    assert!(handover.starts_with(&format!("{DIRECTORY}\nhttp://127.0.0.1:")));
    // The mod's save folder cannot be turned elsewhere while the game reads it.
    assert!(fs::write(r.installed().join("modinfo.json"), b"{}").is_err());
    assert_eq!(r.play().unwrap_err().code, ErrorCode::GameRunning);

    let id = ProductId(HOSTED.product.into());
    let known = r.g.r.launcher.known_products();
    assert!(!known.contains(&id), "it is no product of its own");
    let record = locked(&r.g.r.launcher.state)
        .unwrap()
        .installed_release(&id)
        .cloned();
    assert!(record.unwrap().verified);

    saves_as(&r, "Newbie", 5);
    r.end_game();
    wait_until("the new character", || {
        r.servers.lock().unwrap().names("a") == ["Amazona", "Newbie"]
    });
    assert!(!r.handover().exists());
    assert_eq!(snapshot(&league), saves);
    assert_eq!(snapshot(&r.g.r.root.join("mods/PD2Resurrected")), standard);
    for call in ["launch", "snapshots"] {
        let path = format!("/v1/projects/pd2r/seasons/s1/softcore/{call}");
        assert!(r.g.r.world.mock.hits(&path).is_empty(), "no League {call}");
    }
    // The second Play installs nothing and takes what the rooms saved.
    r.commit("Amazona", 2);
    r.play().unwrap();
    assert!(r.holds("Amazona", 2) && r.holds("Newbie", 5));
    r.end_game();
}

/// The window's Quit and the tray's go through the same gate.
#[test]
fn quitting_during_a_hosted_game_removes_the_handover() {
    use tauri::Manager;
    let r = Rig::new();
    r.play().unwrap();
    assert!(r.handover().exists());
    let app = r.g.r.app.handle();
    app.manage(Arc::clone(&r.g.r.launcher));
    app.manage(Arc::clone(&r.hosted));
    assert!(crate::app::begin_quit(app).is_ok());
    assert!(!r.handover().exists());
    assert_eq!(r.g.r.host.processes.lock().unwrap().len(), 1);
    r.end_game();
}

fn saves_as(r: &Rig, name: &str, tag: u8) {
    crate::alpha::sync::saves::write_files(&r.live, &pair(name, Mode::Softcore, tag)).unwrap();
}

#[test]
fn a_release_without_hosted_rooms_is_refused_and_writes_nothing() {
    let r = Rig::without_rooms();
    r.commit("Amazona", 1);
    let e = r.play().unwrap_err();
    assert_eq!(e.code, ErrorCode::HostedRefused);
    assert!(e.message.starts_with("no_rooms:"), "{}", e.message);
    assert!(!r.installed().exists() && !r.live.exists() && r.spawned() == 0);
    assert!(!r.handover().exists());
}

#[test]
fn a_build_without_the_setting_does_nothing_at_all() {
    let r = Rig::new();
    r.commit("Amazona", 1);
    let before = snapshot(&r.g.r.root);
    let hits = r.g.r.world.mock.hits("/v1/projects/pd2r/access").len();
    let off = hosted(&r.live, None);
    let g = &r.g.r;
    let e = g
        .launcher
        .play_hosted(g.app.handle(), &g.account, &g.sync, &off)
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::AccountUnavailable);
    off.register_new(&g.account, "a");
    g.launcher.clear_stale_rooms(&off);
    assert!(off.status(Some("a")).is_none());
    assert_eq!(snapshot(&r.g.r.root), before);
    assert!(!r.live.exists() && r.spawned() == 0);
    assert_eq!(g.world.mock.hits("/v1/projects/pd2r/access").len(), hits);
    assert!(g
        .world
        .mock
        .hits("/v1/projects/pd2r/hosted/characters")
        .is_empty());
}

#[test]
fn a_refusal_before_the_start_leaves_the_folder_as_it_was() {
    let r = Rig::new();
    r.commit("Amazona", 1);
    r.play().unwrap();
    r.end_game();
    r.commit("Amazona", 2);
    let before = r.folder();
    let league = &r.g.r.world.league;
    let build = league.lock().unwrap().build.clone();
    let refused = |code, reason: &str| {
        let e = r.play().unwrap_err();
        assert_eq!(e.code, code, "{}", e.message);
        assert!(e.message.starts_with(reason), "{}", e.message);
        assert_eq!(r.folder(), before, "{reason}");
        assert!(r.spawned() == 1 && !r.handover().exists(), "{reason}");
    };
    league.lock().unwrap().build = Some("pd2r-alpha-9.9.9".into());
    refused(ErrorCode::HostedRefused, "wrong_build:");
    league.lock().unwrap().build = build;
    league.lock().unwrap().frozen = true;
    refused(ErrorCode::AlphaSeasonClosed, "");
    league.lock().unwrap().frozen = false;
    let answer = |status, error| {
        let body = json!({"error": error});
        r.servers.lock().unwrap().refuse = vec![("GET characters", status, body)];
    };
    answer(503, "unavailable");
    refused(ErrorCode::AccountUnavailable, "");
    answer(403, "suspended");
    refused(ErrorCode::HostedRefused, "suspended:");
    r.servers.lock().unwrap().refuse.clear();
    r.play().unwrap();
    assert!(r.holds("Amazona", 2));
    r.end_game();
}

#[test]
fn a_sign_out_or_switch_during_the_download_publishes_and_starts_nothing() {
    for switch in [false, true] {
        let r = Rig::new();
        r.commit("Amazona", 1);
        r.play().unwrap();
        r.end_game();
        r.commit("Amazona", 2);
        let before = r.folder();
        let account = Arc::clone(&r.g.r.account);
        let servers = Arc::clone(&r.servers);
        let done = Mutex::new(false);
        r.g.r.world.league.lock().unwrap().hosted = Some(Box::new(move |me, leaf, hit| {
            let answer = servers.lock().unwrap().reply(me, leaf, hit);
            // After the download was answered for A, before the launcher uses it.
            if leaf.starts_with("characters/")
                && !std::mem::replace(&mut *done.lock().unwrap(), true)
            {
                let account = Arc::clone(&account);
                std::thread::spawn(move || {
                    account.sign_out().unwrap();
                    if switch {
                        account.sign_in().unwrap();
                    }
                })
                .join()
                .unwrap();
            }
            answer
        }));
        assert!(r.play().is_err());
        assert_eq!(r.folder(), before);
        assert!(r.spawned() == 1 && !r.handover().exists());
    }
}

/// A game started outside the launcher at any moment of Play: either nothing changed, or
/// everything was complete before it could read a file. Never a success.
#[test]
fn a_game_started_outside_never_runs_with_half_the_files() {
    let r = Rig::new();
    r.commit("Amazona", 1);
    r.commit("Bolt", 1);
    r.play().unwrap();
    r.end_game();
    let (mut early, mut late) = (0, 0);
    for n in 0.. {
        r.commit("Amazona", n + 2);
        r.commit("Bolt", n + 2);
        let (before, spawned) = (r.folder(), r.spawned());
        *r.g.r.host.appears.lock().unwrap() = Some((usize::from(n), r.foreign()));
        let answer = r.play();
        *r.g.r.host.appears.lock().unwrap() = None;
        let complete = r.holds("Amazona", n + 2) && r.holds("Bolt", n + 2);
        if r.spawned() == spawned {
            assert_eq!(
                answer.unwrap_err().code,
                ErrorCode::GameRunning,
                "listing {n}"
            );
            assert!(complete || r.folder() == before, "listing {n}");
            assert!(!r.handover().exists(), "listing {n}");
            early += u8::from(!complete);
        } else {
            assert!(complete, "listing {n}");
            if answer.is_ok() {
                // It came after Play had returned.
                assert!(late > 0, "listing {n}");
                r.end_game();
                break;
            }
            assert_eq!(
                answer.unwrap_err().code,
                ErrorCode::GameRunning,
                "listing {n}"
            );
            assert!(
                !r.handover().exists(),
                "listing {n}: no service for a game it doesn't know"
            );
            late += 1;
        }
        r.end_game();
        assert!(n < 40, "Play lists the games without end");
    }
    assert!(early >= 2, "{early}");
}
