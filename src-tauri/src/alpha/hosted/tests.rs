//! Hosted multiplayer (#445) against the loopback account service with an invented
//! character store, and temporary folders. No real service, game or account.

use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::local::{Run, Service, HANDOVER};
use super::*;
use crate::account::tests::{samples, Answer, Hit};
use crate::alpha::sync::tests::{sample_world, World, SAMPLE_ACCOUNT};
use crate::alpha::tests::snapshot;

pub(crate) const DIRECTORY: &str = "https://rooms.example.test";
const BUILD: &str = "pd2r-alpha-0.8.1";

struct Character {
    account: String,
    id: String,
    name: String,
    mode: Mode,
    files: Files,
    /// The pair it was made with.
    first: Files,
}

/// The servers' side: characters by account, and answers that replace the real one.
#[derive(Default)]
pub(crate) struct Servers {
    characters: Vec<Character>,
    /// (`<method> <leaf>` prefix, status, body) until it is taken out again.
    pub(crate) refuse: Vec<(&'static str, u16, Value)>,
    /// Every grant asked for.
    pub(crate) grants: Vec<Value>,
}

impl Servers {
    pub(crate) fn on(world: &World) -> Arc<Mutex<Self>> {
        let servers = Arc::new(Mutex::new(Self::default()));
        let s = Arc::clone(&servers);
        world.league.lock().unwrap().hosted = Some(Box::new(move |account, leaf, hit| {
            s.lock().unwrap().reply(account, leaf, hit)
        }));
        servers
    }

    pub(crate) fn reply(&mut self, account: &str, leaf: &str, hit: &Hit) -> Answer {
        let (status, body) = self.answer(account, leaf, &hit.method, &hit.body);
        Answer::new(status, body.to_string())
    }

    /// Commits `files` as `account`'s character `name`, new or not.
    pub(crate) fn commit(&mut self, account: &str, name: &str, mode: Mode, files: Files) {
        let mine = |c: &&mut Character| c.account == account && c.name == name && c.mode == mode;
        if let Some(c) = self.characters.iter_mut().find(mine) {
            c.files = files;
            return;
        }
        let id = format!("id-{}", self.characters.len() + 1);
        let (account, name) = (account.to_owned(), name.to_owned());
        let first = files.clone();
        self.characters.push(Character {
            account,
            id,
            name,
            mode,
            files,
            first,
        });
    }

    pub(crate) fn names(&self, account: &str) -> Vec<&str> {
        let mine = self.characters.iter().filter(|c| c.account == account);
        mine.map(|c| c.name.as_str()).collect()
    }

    fn answer(&mut self, account: &str, leaf: &str, method: &str, sent: &Value) -> (u16, Value) {
        let asked = format!("{method} {leaf}");
        if let Some((_, status, body)) = self.refuse.iter().find(|(p, ..)| asked.starts_with(p)) {
            return (*status, body.clone());
        }
        let mut mine = self.characters.iter().filter(|c| c.account == account);
        match (method, leaf.strip_prefix("characters/")) {
            ("GET", None) => {
                let row = |c: &Character| {
                    json!({"id": c.id, "name": c.name, "mode": c.mode, "class": "Amazon",
                        "level": 1, "state": "ready"})
                };
                let rows: Vec<_> = mine.map(row).collect();
                (
                    200,
                    json!({"realm": "test-1", "season": "s1", "characters": rows}),
                )
            }
            ("GET", Some(id)) => match mine.find(|c| c.id == id) {
                Some(c) => {
                    let body = json!({"character": c.id, "name": c.name, "mode": c.mode,
                        "revision": 1, "content_digest": wire::content_digest(&c.files),
                        "files": wire::encode(&c.files)});
                    (200, body)
                }
                None => (404, json!({"error": "unknown_character"})),
            },
            ("POST", _) if leaf == "characters" => {
                let files: Files = (sent["files"].as_object().unwrap().iter())
                    .map(|(n, t)| (n.clone(), wire::decode(t.as_str().unwrap()).unwrap()))
                    .collect();
                let mode: Mode = serde_json::from_value(sent["mode"].clone()).unwrap();
                let file = files.keys().next().unwrap();
                let name = file.split_once('.').unwrap().0.to_owned();
                if let Some(c) = mine.find(|c| c.name == name && c.mode == mode) {
                    let (id, known) = (c.id.clone(), c.first == files);
                    return match known {
                        true => (200, json!({"character": id})),
                        false => (409, json!({"error": "name_taken"})),
                    };
                }
                self.commit(account, &name, mode, files);
                (
                    200,
                    json!({"character": self.characters.last().unwrap().id}),
                )
            }
            ("POST", _) if leaf == "grants" => {
                if !mine.any(|c| sent["character"] == c.id.as_str()) {
                    return (404, json!({"error": "unknown_character"}));
                }
                self.grants.push(sent.clone());
                (
                    200,
                    json!({"grant": "grant-0123456789abcdef", "expires_in": 60}),
                )
            }
            _ => (404, json!({"error": "not_found"})),
        }
    }
}

/// A character pair; `tag` makes saves differ.
pub(crate) fn pair(name: &str, mode: Mode, tag: u8) -> Files {
    let mut save = vec![tag; 0x40];
    save[0x14] = if mode == Mode::Hardcore { 4 } else { 0 };
    Files::from([
        (format!("{name}.d2s"), save),
        (format!("{name}.d2rl"), vec![tag; 8]),
    ])
}

fn with_stash(mut files: Files, mode: Mode, tag: u8) -> Files {
    files.insert(mode.stashes()[0].to_owned(), vec![b'J', b'M', tag]);
    files
}

struct Rig {
    world: World,
    servers: Arc<Mutex<Servers>>,
    hosted: Arc<Hosted>,
    notified: Arc<AtomicUsize>,
    dir: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        Self::on(World::new())
    }

    fn on(world: World) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let notified = Arc::new(AtomicUsize::new(0));
        let n = Arc::clone(&notified);
        let hosted = Hosted::new(
            dir.path().join("saves").join(HOSTED.folder),
            Some(DIRECTORY.into()),
            Box::new(move || {
                n.fetch_add(1, Ordering::SeqCst);
            }),
            Box::new(|_| {}),
        );
        let servers = Servers::on(&world);
        Self {
            world,
            servers,
            hosted: Arc::new(hosted),
            notified,
            dir,
        }
    }

    fn live(&self) -> PathBuf {
        self.hosted.live.clone()
    }

    fn put(&self, files: &Files) {
        saves::write_files(&self.live(), files).unwrap();
    }

    fn refuse(&self, asked: &'static str, status: u16, body: Value) {
        self.servers.lock().unwrap().refuse = vec![(asked, status, body)];
    }

    fn accept(&self) {
        self.servers.lock().unwrap().refuse.clear();
    }

    /// What a Play does to the folder.
    fn play(&self, account: &Account, me: &str) -> Result<(), LauncherError> {
        let fetched = self.hosted.fetch(account, me)?;
        self.hosted.handoff().publish(&fetched)
    }

    fn has(&self, files: &Files) -> bool {
        (files.iter()).all(|(n, b)| fs::read(self.live().join(n)).is_ok_and(|have| have == *b))
    }

    /// The contents of the backup folder, in any order of the backups.
    fn backups(&self) -> Vec<Vec<u8>> {
        let dir = self.live().join(BACKUP);
        if !dir.exists() {
            return Vec::new();
        }
        snapshot(&dir).into_values().collect()
    }

    fn refused(&self, me: &str) -> Vec<RefusedCharacter> {
        self.hosted.status(Some(me)).unwrap().refused
    }

    fn serve(&self, account: &Arc<Account>, me: &str) -> Service {
        let run = Run {
            hosted: Arc::clone(&self.hosted),
            account: Arc::clone(account),
            account_id: me.into(),
            sessions: account.ended_sessions(),
            build: BUILD.into(),
            d2r: self.dir.path().to_path_buf(),
        };
        local::start(run, Vec::new()).unwrap()
    }

    /// The address and token from line 2 of the handover.
    fn handover(&self) -> (SocketAddr, String) {
        let text = fs::read_to_string(self.dir.path().join(HANDOVER)).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!((lines.len(), lines[0]), (2, DIRECTORY));
        let (url, token) = lines[1].split_once(' ').unwrap();
        (
            url.strip_prefix("http://").unwrap().parse().unwrap(),
            token.to_owned(),
        )
    }

    fn stopped(&self, addr: SocketAddr) {
        let until = Instant::now() + Duration::from_secs(10);
        while self.dir.path().join(HANDOVER).exists() || TcpStream::connect(addr).is_ok() {
            assert!(Instant::now() < until, "the service still answers");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Status and body of the answer to exactly these bytes.
fn raw(addr: SocketAddr, request: &str) -> (u16, String) {
    use std::io::{Read, Write};
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let _ = s.write_all(request.as_bytes());
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or(("HTTP/1.1 0", ""));
    (
        head.split(' ').nth(1).unwrap().parse().unwrap(),
        body.trim_end_matches('\n').to_owned(),
    )
}

fn ask(addr: SocketAddr, token: &str, form: &str) -> (u16, String) {
    let n = form.len();
    let head = format!("POST /v1/grant HTTP/1.1\r\nHost: {addr}\r\nX-PD2R-Helper: {token}");
    raw(
        addr,
        &format!("{head}\r\nContent-Length: {n}\r\n\r\n{form}"),
    )
}

const JOIN: &str = "character=Amazona&room=ROOM-AB12CD34&generation=1798194000123&mod=PD2RHosted";

#[test]
fn an_ordinary_build_has_no_hosted_multiplayer() {
    assert_eq!(
        (ROOMS, rooms()),
        (None, None),
        "tests are built like a release"
    );
    let none = Hosted::new("saves".into(), None, Box::new(|| {}), Box::new(|_| {}));
    assert!(!none.available());
    assert_eq!(none.status(Some("a")), None);
}

#[test]
fn play_makes_the_folder_match_the_servers_and_keeps_what_gives_way() {
    let r = Rig::new();
    let a = r.world.account("a");
    // Somebody's old files: nobody owns this folder yet.
    let stray = pair("Stray", Mode::Softcore, 9);
    r.put(&stray);
    fs::write(r.live().join("Settings.json"), b"mine").unwrap();
    let sc = with_stash(pair("Amazona", Mode::Softcore, 1), Mode::Softcore, 1);
    let hc = pair("Bolt", Mode::Hardcore, 2);
    r.servers
        .lock()
        .unwrap()
        .commit("a", "Amazona", Mode::Softcore, sc.clone());
    r.servers
        .lock()
        .unwrap()
        .commit("a", "Bolt", Mode::Hardcore, hc.clone());
    r.play(&a, "a").unwrap();
    assert!(r.has(&sc) && r.has(&hc));
    assert_eq!(
        r.servers.lock().unwrap().names("a"),
        ["Amazona", "Bolt"],
        "Stray not sent"
    );
    assert!(!r.live().join("Stray.d2s").exists());
    let mut moved: Vec<_> = stray.values().cloned().collect();
    moved.sort();
    assert_eq!(r.backups(), moved);
    assert_eq!(fs::read(r.live().join("Settings.json")).unwrap(), b"mine");
    let marker = fs::read_to_string(r.live().join(MARKER)).unwrap();
    assert!(
        !marker.contains("\"a\""),
        "the folder does not name the account: {marker}"
    );

    // The local copy was played outside a room; the servers' has moved on.
    r.put(&pair("Amazona", Mode::Softcore, 7));
    let next = with_stash(pair("Amazona", Mode::Softcore, 3), Mode::Softcore, 3);
    r.servers
        .lock()
        .unwrap()
        .commit("a", "Amazona", Mode::Softcore, next.clone());
    r.play(&a, "a").unwrap();
    assert!(r.has(&next) && r.has(&hc));
    let backups = r.backups();
    assert!(pair("Amazona", Mode::Softcore, 7)
        .values()
        .all(|b| backups.contains(b)));
    // Nothing changed since: nothing is moved or written.
    let before = snapshot(&r.live());
    r.play(&a, "a").unwrap();
    assert_eq!(snapshot(&r.live()), before);
}

#[test]
fn an_unreachable_or_broken_service_changes_nothing() {
    let r = Rig::new();
    let a = r.world.account("a");
    let commit = |tag| {
        let files = pair("Amazona", Mode::Softcore, tag);
        r.servers
            .lock()
            .unwrap()
            .commit("a", "Amazona", Mode::Softcore, files);
    };
    commit(1);
    r.play(&a, "a").unwrap();
    commit(2);
    let before = snapshot(&r.live());
    let outage = json!({"error": "unavailable"});
    let good = pair("Amazona", Mode::Softcore, 2);
    let answer = |files: &Files, digest: &Files| {
        json!({"character": "id-1", "name": "Amazona", "mode": "softcore", "revision": 1,
            "content_digest": wire::content_digest(digest), "files": wire::encode(files)})
    };
    let mut extra = good.clone();
    extra.extend(pair("Other", Mode::Softcore, 2));
    let hardcore = pair("Amazona", Mode::Hardcore, 2);
    for (asked, status, body) in [
        ("GET characters", 503, outage.clone()),
        ("GET characters/", 503, outage),
        (
            "GET characters",
            200,
            json!({"characters": [{"id": "../x", "name": "Ab", "mode": "softcore"}]}),
        ),
        (
            "GET characters",
            200,
            json!({"characters": [{"id": "x", "name": "a/../b", "mode": "softcore"}]}),
        ),
        ("GET characters/", 200, answer(&good, &extra)),
        ("GET characters/", 200, answer(&extra, &extra)),
        ("GET characters/", 200, answer(&hardcore, &hardcore)),
    ] {
        r.refuse(asked, status, body.clone());
        let e = r.play(&a, "a").unwrap_err();
        assert_eq!(e.code, ErrorCode::AccountUnavailable, "{asked} {body}");
        assert_eq!(snapshot(&r.live()), before, "{asked} {body}");
    }
    r.accept();
    r.play(&a, "a").unwrap();
    assert!(r.has(&good));
}

#[test]
fn two_accounts_never_share_a_folder_or_a_character() {
    let r = Rig::new();
    let (a, b) = (r.world.account("a"), r.world.account("b"));
    r.servers.lock().unwrap().commit(
        "a",
        "Amazona",
        Mode::Softcore,
        pair("Amazona", Mode::Softcore, 1),
    );
    r.servers
        .lock()
        .unwrap()
        .commit("b", "Bolt", Mode::Softcore, pair("Bolt", Mode::Softcore, 2));
    r.play(&a, "a").unwrap();
    // A makes a character; the launcher never got to register it.
    let new = pair("Newbie", Mode::Softcore, 5);
    r.put(&new);
    r.play(&b, "b").unwrap();
    assert!(r.has(&pair("Bolt", Mode::Softcore, 2)));
    for name in ["Amazona.d2s", "Newbie.d2s"] {
        assert!(!r.live().join(name).exists(), "{name} is A's");
    }
    r.hosted.register_new(&b, "b");
    assert_eq!(r.servers.lock().unwrap().names("b"), ["Bolt"]);
    // Nothing of B's folder is registered as A, whoever asks.
    r.put(&pair("Bnew", Mode::Softcore, 6));
    r.hosted.register_new(&a, "a");
    assert_eq!(r.servers.lock().unwrap().names("a"), ["Amazona"]);
    r.play(&a, "a").unwrap();
    assert!(r.has(&new), "A's own new character is back");
    assert_eq!(r.servers.lock().unwrap().names("a"), ["Amazona", "Newbie"]);
    assert!(!r.live().join("Bolt.d2s").exists());
    r.play(&b, "b").unwrap();
    assert_eq!(r.servers.lock().unwrap().names("b"), ["Bolt", "Bnew"]);
}

#[test]
fn a_new_character_is_registered_once_and_a_refused_one_is_told_and_kept_aside() {
    let r = Rig::new();
    let a = r.world.account("a");
    r.play(&a, "a").unwrap();
    let sent = || r.world.mock.hits("/v1/projects/pd2r/hosted/characters");
    let created = || sent().iter().filter(|h| h.method == "POST").count();
    // Still in its first game: only one file is there.
    fs::write(
        r.live().join("Amazona.d2s"),
        &pair("Amazona", Mode::Hardcore, 1)["Amazona.d2s"],
    )
    .unwrap();
    r.hosted.register_new(&a, "a");
    assert_eq!(created(), 0);
    r.put(&pair("Amazona", Mode::Hardcore, 1));
    r.hosted.register_new(&a, "a");
    r.hosted.register_new(&a, "a");
    assert_eq!(created(), 1);
    assert_eq!(sent().last().unwrap().body["mode"], "hardcore");

    r.refuse(
        "POST characters",
        422,
        json!({"error": "rejected", "reason": "gold\t\r\nfound"}),
    );
    let played = pair("Rusher", Mode::Softcore, 2);
    r.put(&played);
    r.hosted.register_new(&a, "a");
    r.hosted.register_new(&a, "a");
    assert_eq!(created(), 2, "the same bytes are not sent again");
    let refused = r.refused("a");
    assert_eq!(refused[0].character, "Rusher");
    assert!(
        refused[0].text.ends_with("The servers say: goldfound"),
        "{refused:?}"
    );
    assert!(r.refused("b").is_empty(), "only for its account");
    assert_eq!(r.notified.load(Ordering::SeqCst), 2, "one per change");
    r.play(&a, "a").unwrap();
    assert!(!r.live().join("Rusher.d2s").exists());
    assert_eq!(r.backups().len(), 2);
    assert!(r.has(&pair("Amazona", Mode::Hardcore, 1)));

    // A refusal that passes leaves the character where it is, for the next time.
    r.refuse("POST characters", 409, json!({"error": "under_review"}));
    r.put(&pair("Waiter", Mode::Softcore, 3));
    r.play(&a, "a").unwrap();
    assert!(r.refused("a")[0].text.contains("held for review"));
    assert!(r.has(&pair("Waiter", Mode::Softcore, 3)));
    r.accept();
    r.play(&a, "a").unwrap();
    assert!(r.refused("a").is_empty());

    // The name is free in this mode only, and one folder holds a name once.
    let backups = r.backups().len();
    r.servers
        .lock()
        .unwrap()
        .commit("a", "Twin", Mode::Hardcore, pair("Twin", Mode::Hardcore, 4));
    r.put(&pair("Twin", Mode::Softcore, 5));
    r.play(&a, "a").unwrap();
    assert!(r.refused("a")[0].text.contains("already have"));
    assert!(r.has(&pair("Twin", Mode::Hardcore, 4)));
    assert_eq!(r.backups().len(), backups + 2);
}

/// A registration whose answer was lost, or whose note was: the same files are known.
#[test]
fn a_character_registered_without_a_note_is_not_refused() {
    let r = Rig::new();
    let a = r.world.account("a");
    r.play(&a, "a").unwrap();
    let new = pair("Amazona", Mode::Softcore, 1);
    r.put(&new);
    r.servers
        .lock()
        .unwrap()
        .commit("a", "Amazona", Mode::Softcore, new.clone());
    r.play(&a, "a").unwrap();
    assert!(r.refused("a").is_empty() && r.backups().is_empty() && r.has(&new));
}

#[test]
fn a_refusal_of_the_account_or_season_stops_play_with_its_reason() {
    let r = Rig::new();
    let a = r.world.account("a");
    r.play(&a, "a").unwrap();
    r.put(&pair("Amazona", Mode::Softcore, 1));
    let before = snapshot(&r.live());
    for (status, error, code) in [
        (403, "suspended", ErrorCode::HostedRefused),
        (403, "not_eligible", ErrorCode::SignInRefused),
        (409, "season_ended", ErrorCode::AlphaSeasonClosed),
        (409, "season_frozen", ErrorCode::AlphaSeasonClosed),
        (500, "server_error", ErrorCode::AccountUnavailable),
    ] {
        r.refuse("POST characters", status, json!({"error": error}));
        let e = r.play(&a, "a").unwrap_err();
        assert_eq!(e.code, code, "{error}");
        assert!(error == "server_error" || e.message.starts_with(&format!("{error}:")));
        assert_eq!(snapshot(&r.live()), before, "{error}");
    }
    a.sign_out().unwrap();
    assert_eq!(r.play(&a, "a").unwrap_err().code, ErrorCode::NotSignedIn);
}

fn link(at: &Path, to: &Path) {
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([at, to])
        .output()
        .unwrap();
    assert!(made.status.success());
}

#[test]
fn a_link_in_place_of_the_save_folder_is_refused() {
    let r = Rig::new();
    let a = r.world.account("a");
    let other = r.dir.path().join("elsewhere");
    fs::create_dir_all(&other).unwrap();
    fs::create_dir_all(r.live().parent().unwrap()).unwrap();
    link(&r.live(), &other);
    let e = r.play(&a, "a").unwrap_err();
    assert_eq!(e.code, ErrorCode::HostedRefused);
    assert!(e.message.starts_with("save_folder:"));
    assert!(snapshot(&other).is_empty());
}

/// Neither the account that comes back nor the one that makes room follows a link.
#[test]
fn a_link_in_place_of_a_folder_set_aside_is_refused() {
    for mine in [true, false] {
        let r = Rig::new();
        let (a, b) = (r.world.account("a"), r.world.account("b"));
        r.play(&a, "a").unwrap();
        r.put(&pair("Newbie", Mode::Softcore, 5));
        let aside = r.hosted.aside(&owner("a"));
        let other = r.dir.path().join("elsewhere");
        // A's folder lies elsewhere, with a new character that must not be registered.
        if mine {
            fs::rename(r.live(), &other).unwrap();
        } else {
            fs::create_dir_all(&other).unwrap();
        }
        link(&aside, &other);
        let before = snapshot(&r.dir.path().join("elsewhere"));
        let played = if mine {
            r.play(&a, "a")
        } else {
            r.play(&b, "b")
        };
        let e = played.unwrap_err();
        assert!(e.message.starts_with("save_folder:"), "{}", e.message);
        assert_eq!(snapshot(&other), before);
        assert!(r.servers.lock().unwrap().names("a").is_empty());
        assert!(
            !real_dir(&fs::symlink_metadata(&aside).unwrap()),
            "still there"
        );
        assert_eq!(r.live().exists(), !mine);
    }
}

/// A's folder is set aside and nothing is in place: a crash between the two renames, or
/// the folder was deleted. A game started outside the launcher then makes a new one.
#[test]
fn a_folder_set_aside_comes_back_over_one_that_nobody_owns() {
    for first in ["a", "b"] {
        let r = Rig::new();
        let (a, b) = (r.world.account("a"), r.world.account("b"));
        r.play(&a, "a").unwrap();
        let new = pair("Newbie", Mode::Softcore, 5);
        r.put(&new);
        fs::rename(r.live(), r.hosted.aside(&owner("a"))).unwrap();
        let stray = pair("Stray", Mode::Softcore, 9);
        r.put(&stray);
        if first == "b" {
            r.play(&b, "b").unwrap();
        }
        r.play(&a, "a").unwrap();
        assert!(r.has(&new), "{first}");
        assert_eq!(r.servers.lock().unwrap().names("a"), ["Newbie"]);
        r.play(&b, "b").unwrap();
        r.play(&a, "a").unwrap();
        assert!(r.has(&new) && !r.live().join("Stray.d2s").exists());
        assert!(r.servers.lock().unwrap().names("b").is_empty());
        let kept = snapshot(r.live().parent().unwrap());
        assert!(stray.values().all(|b| kept.values().any(|have| have == b)));
    }
}

/// Two folders of one account, for example copied back by hand: both are kept.
#[test]
fn a_second_folder_of_an_account_never_locks_another_one_out() {
    let r = Rig::new();
    let (a, b) = (r.world.account("a"), r.world.account("b"));
    r.play(&a, "a").unwrap();
    r.put(&pair("Newbie", Mode::Softcore, 5));
    let aside = r.hosted.aside(&owner("a"));
    fs::create_dir_all(&aside).unwrap();
    fs::write(aside.join("Old.d2s"), b"old").unwrap();
    r.play(&b, "b").unwrap();
    r.play(&a, "a").unwrap();
    assert!(r.has(&pair("Newbie", Mode::Softcore, 5)));
    let kept = snapshot(r.live().parent().unwrap());
    assert!(kept.values().any(|have| have == b"old"));
}

/// The last game's exit registers a character after the next Play has downloaded.
#[test]
fn a_character_registered_after_the_download_stays_in_place() {
    let r = Rig::new();
    let a = r.world.account("a");
    r.play(&a, "a").unwrap();
    let new = pair("Newbie", Mode::Softcore, 5);
    r.put(&new);
    r.refuse("POST characters", 409, json!({"error": "in_use"}));
    let fetched = r.hosted.fetch(&a, "a").unwrap();
    r.accept();
    r.hosted.register_new(&a, "a");
    assert_eq!(r.servers.lock().unwrap().names("a"), ["Newbie"]);
    r.hosted.handoff().publish(&fetched).unwrap();
    assert!(r.has(&new) && r.backups().is_empty());
}

#[test]
fn the_plugin_gets_characters_and_grants_and_nothing_secret() {
    let r = Rig::new();
    let a = Arc::new(r.world.account("a"));
    r.servers.lock().unwrap().commit(
        "a",
        "Amazona",
        Mode::Softcore,
        pair("Amazona", Mode::Softcore, 1),
    );
    r.play(&a, "a").unwrap();
    let service = r.serve(&a, "a");
    let (addr, token) = r.handover();
    assert!(addr.ip().is_loopback());
    assert_eq!(token.len(), 64);
    // Save and Exit of a new character while the game runs.
    r.put(&pair("Bolt", Mode::Hardcore, 2));
    let get =
        format!("GET /v1/characters HTTP/1.1\r\nHost: {addr}\r\nX-PD2R-Helper: {token}\r\n\r\n");
    assert_eq!(raw(addr, &get), (200, "Amazona\t0\nBolt\t1".into()));
    assert_eq!(
        ask(addr, &token, JOIN),
        (200, "grant-0123456789abcdef".into())
    );
    assert_eq!(
        r.servers.lock().unwrap().grants,
        [
            json!({"character": "id-1", "room": "ROOM-AB12CD34", "generation": 1798194000123u64, "build": BUILD})
        ]
    );
    assert_eq!(
        ask(addr, &token, &JOIN.replace("Amazona", "bolt")).0,
        200,
        "registered by then"
    );
    let text = fs::read_to_string(r.dir.path().join(HANDOVER)).unwrap();
    assert!(
        !text.contains("at-a") && !text.contains("rt-a"),
        "never the session"
    );

    for (form, status, code) in [
        (JOIN.replace("Amazona", "Nobody"), 404, "unknown_character"),
        (
            JOIN.replace("PD2RHosted", "PD2Resurrected"),
            409,
            "wrong_folder",
        ),
        (
            JOIN.replace("Amazona", "..%2FAmazona"),
            400,
            "invalid_request",
        ),
        (
            JOIN.replace("ROOM-AB12CD34", "a%2Fb"),
            400,
            "invalid_request",
        ),
        (JOIN.replace("1798194000123", "0"), 400, "invalid_request"),
        (
            JOIN.replace("1798194000123", "%2B5"),
            400,
            "invalid_request",
        ),
        (
            JOIN.replace("1798194000123", "1234567890123456"),
            400,
            "invalid_request",
        ),
        ("character=Amazona".into(), 400, "invalid_request"),
    ] {
        let (got, body) = ask(addr, &token, &form);
        assert_eq!(
            (got, body.split('\t').next().unwrap()),
            (status, code),
            "{form}"
        );
    }
    // Dropped unread, so its answer may be lost.
    let long = format!("{JOIN}&x={}", "y".repeat(1024));
    assert_ne!(ask(addr, &token, &long).0, 200);
    drop(service);
    r.stopped(addr);
}

#[test]
fn every_refusal_of_a_join_has_its_own_words() {
    let r = Rig::new();
    let a = Arc::new(r.world.account("a"));
    r.servers.lock().unwrap().commit(
        "a",
        "Amazona",
        Mode::Softcore,
        pair("Amazona", Mode::Softcore, 1),
    );
    r.play(&a, "a").unwrap();
    let _service = r.serve(&a, "a");
    let (addr, token) = r.handover();
    let mut seen = BTreeSet::new();
    for (status, error, words) in [
        (409, "wrong_build", "They need pd2r-alpha-0.9.0."),
        (409, "season_ended", "season is over"),
        (409, "season_frozen", "season is closed"),
        (403, "suspended", "suspended"),
        (409, "under_review", "held for review"),
        (409, "in_use", "still in a room"),
        (409, "fallen", "fallen"),
        (403, "not_eligible", "no access"),
        (503, "unavailable", "doesn't answer"),
    ] {
        r.refuse(
            "POST grants",
            status,
            json!({"error": error, "build": "pd2r-alpha-0.9.0"}),
        );
        let (got, body) = ask(addr, &token, JOIN);
        let (code, text) = body.split_once('\t').unwrap();
        assert_eq!((got, code), (status, error));
        assert!(text.contains(words), "{error}: {text}");
        assert!(seen.insert(text.to_owned()), "{text}");
    }
    // A code this launcher does not know is no reason to guess one.
    r.refuse("POST grants", 409, json!({"error": "brand_new"}));
    assert!(ask(addr, &token, JOIN).1.starts_with("unavailable\t"));
}

#[test]
fn only_this_games_plugin_is_answered() {
    let r = Rig::new();
    let a = Arc::new(r.world.account("a"));
    r.play(&a, "a").unwrap();
    let _service = r.serve(&a, "a");
    let (addr, token) = r.handover();
    let get = |head: String| {
        raw(
            addr,
            &format!("GET /v1/characters HTTP/1.1\r\n{head}\r\n\r\n"),
        )
        .0
    };
    let (host, key) = (format!("Host: {addr}"), format!("X-PD2R-Helper: {token}"));
    assert_eq!(get(format!("{host}\r\n{key}")), 200);
    let other = format!("X-PD2R-Helper: {}", "0".repeat(64));
    let port = addr.port();
    for head in [
        host.clone(),
        key.clone(),
        format!("{host}\r\n{other}"),
        format!("{host}\r\n{}", &key[..key.len() - 1]),
        format!("{host}\r\n{key}\r\n{key}"),
        format!("{host}\r\n{key}\r\nOrigin: http://{addr}"),
        format!("{host}\r\n{key}\r\norigin: null"),
        format!("Host: localhost:{port}\r\n{key}"),
        format!("Host: evil.example:{port}\r\n{key}"),
        format!("{host}\r\nHost: evil.example\r\n{key}"),
    ] {
        assert_eq!(get(head.clone()), 403, "{head}");
    }
    let trusted = format!("HTTP/1.1\r\n{host}\r\n{key}");
    assert_eq!(
        raw(addr, &format!("GET /v1/other {trusted}\r\n\r\n")).0,
        404
    );
    assert_eq!(
        raw(addr, &format!("GET /v1/grant {trusted}\r\n\r\n")).0,
        404
    );
    assert_eq!(
        raw(addr, &format!("POST /v1/grant {trusted}\r\n\r\n")).0,
        400,
        "no length"
    );
    // Too much, or never finished: dropped without holding up the next request for long.
    assert_ne!(
        raw(
            addr,
            &format!("GET / {trusted}\r\nX: {}\r\n\r\n", "y".repeat(20_000))
        )
        .0,
        200
    );
    let _silent = TcpStream::connect(addr).unwrap();
    let started = Instant::now();
    assert_eq!(get(format!("{host}\r\n{key}")), 200);
    assert!(started.elapsed() < Duration::from_secs(15));
}

#[test]
fn a_sign_out_or_switch_ends_the_service_and_a_new_character_waits_for_its_account() {
    for switch in [false, true] {
        let r = Rig::new();
        let a = Arc::new(r.world.account("a"));
        r.servers.lock().unwrap().commit(
            "a",
            "Amazona",
            Mode::Softcore,
            pair("Amazona", Mode::Softcore, 1),
        );
        r.play(&a, "a").unwrap();
        let service = r.serve(&a, "a");
        let (addr, _) = r.handover();
        a.sign_out().unwrap();
        if switch {
            a.sign_in().unwrap();
        }
        r.stopped(addr);
        // The game still runs and saves a new character.
        r.put(&pair("Later", Mode::Softcore, 2));
        r.hosted.register_new(&a, "a");
        drop(service);
        let servers = r.servers.lock().unwrap();
        assert_eq!(
            (servers.names("a"), servers.names("b").len()),
            (vec!["Amazona"], 0)
        );
    }
}

#[test]
fn a_leftover_handover_is_removed_only_when_it_is_this_builds() {
    let r = Rig::new();
    let path = r.dir.path().join(HANDOVER);
    fs::write(&path, "https://other.example.test\n").unwrap();
    local::clear_stale(&r.hosted, r.dir.path());
    assert!(path.exists());
    fs::write(&path, format!("{DIRECTORY}\nhttp://127.0.0.1:1 gone\n")).unwrap();
    let off = Hosted::new(r.live(), None, Box::new(|| {}), Box::new(|_| {}));
    local::clear_stale(&off, r.dir.path());
    assert!(path.exists(), "an ordinary build touches nothing");
    local::clear_stale(&r.hosted, r.dir.path());
    assert!(!path.exists());
}

/// The service's own answers, each to the very request the launcher sends.
#[test]
fn the_hosted_service_samples_are_read() {
    const ME: &str = SAMPLE_ACCOUNT;
    let hero = |id: &str| Listed {
        id: id.into(),
        name: "Hero".into(),
        mode: Mode::Softcore,
    };
    let code = |d: Denied| d.code;
    samples("hosted.json", |s| {
        // The boards are for the website.
        for board in ["standings-empty", "standings", "standings-frozen"] {
            s.take(board);
        }
        let all = ["Hero softcore", "Sage softcore", "Grim hardcore"];
        for (name, want) in [
            ("characters-none", Ok(vec![])),
            ("characters", Ok(all.to_vec())),
            ("characters-review", Ok(vec!["Mate softcore"])),
            ("characters-frozen", Ok(all.to_vec())),
            ("characters-unavailable", Err(UNAVAILABLE)),
            ("characters-not-eligible", Err("not_eligible")),
        ] {
            let (w, _, a) = sample_world();
            w.sample(&s.take(name));
            let got = Hosted::list(&a, ME).map_err(code).map(|list| {
                list.iter()
                    .map(|c| format!("{} {}", c.name, c.mode.as_str()))
                    .collect::<Vec<_>>()
            });
            assert_eq!(
                got,
                want.map(|v| v.into_iter().map(String::from).collect()),
                "{name}"
            );
            w.all_sent();
        }
        for (name, want) in [
            ("download", None),
            ("download-unknown-character", Some("unknown_character")),
        ] {
            let (s, (w, _, a)) = (s.take(name), sample_world());
            w.sample(&s);
            let id = s.request.rsplit('/').next().unwrap();
            let got = Hosted::download(&a, ME, &hero(id));
            assert_eq!(got.as_ref().err().map(|d| d.code), want, "{name}");
            if let Ok(files) = got {
                assert_eq!(json!(wire::encode(&files)), s.body["files"]);
            }
            w.all_sent();
        }
        for (name, want) in [
            ("created", None),
            ("created-second", None),
            ("created-hardcore", None),
            ("create-name-taken", Some("name_taken")),
            ("create-rejected", Some("rejected")),
            ("create-invalid-snapshot", Some("rejected")),
            ("create-too-large", Some("rejected")),
            ("create-too-many-characters", Some("too_many_characters")),
            ("create-in-use", Some("in_use")),
            ("create-under-review", Some("under_review")),
            ("create-suspended", Some("suspended")),
            ("create-not-eligible", Some("not_eligible")),
            ("create-ended", Some("season_ended")),
            ("create-frozen", Some("season_frozen")),
            ("create-unauthenticated", Some("unauthenticated")),
        ] {
            let (s, (w, _, a)) = (s.take(name), sample_world());
            w.sample(&s);
            let (mode, files) = match s.sent["files"].as_object() {
                Some(sent) => (
                    serde_json::from_value(s.sent["mode"].clone()).unwrap(),
                    sent.iter()
                        .map(|(n, t)| (n.clone(), wire::decode(t.as_str().unwrap()).unwrap()))
                        .collect(),
                ),
                None => (Mode::Softcore, pair("Hero", Mode::Softcore, 1)),
            };
            match Hosted::create(&a, ME, mode, &files) {
                Ok(id) => assert_eq!(
                    (want, json!(id)),
                    (None, s.body["character"].clone()),
                    "{name}"
                ),
                Err(why) => {
                    assert_eq!(Some(why.code), want, "{name}");
                    let reason = s.body["reason"].as_str().unwrap_or_default();
                    assert!(why.text.ends_with(reason), "{name}: {}", why.text);
                }
            }
            if !s.sent.is_null() {
                let path = s.request.split(' ').nth(1).unwrap();
                assert_eq!(w.mock.hits(path)[0].body, s.sent, "{name}");
            }
            w.all_sent();
        }
        for (name, want) in [
            ("granted", None),
            ("grant-wrong-build", Some("wrong_build")),
            ("grant-unknown-character", Some("unknown_character")),
            ("grant-invalid-request", Some(UNAVAILABLE)),
            ("grant-fallen", Some("fallen")),
            ("grant-under-review", Some("under_review")),
            ("grant-suspended", Some("suspended")),
            ("grant-not-eligible", Some("not_eligible")),
            ("grant-ended", Some("season_ended")),
            ("grant-frozen", Some("season_frozen")),
            ("grant-unavailable", Some(UNAVAILABLE)),
            ("grant-rate-limited", Some(UNAVAILABLE)),
            ("grant-unauthenticated", Some("unauthenticated")),
        ] {
            let (s, (w, _, a)) = (s.take(name), sample_world());
            w.sample(&s);
            let r = Rig::on(w);
            let files = pair("Hero", Mode::Softcore, 1);
            let id = s.sent["character"].as_str().unwrap().to_owned();
            r.hosted
                .inner()
                .roster
                .insert("hero".into(), (id, Mode::Softcore));
            let fetched = Fetched {
                account_id: ME.into(),
                files,
            };
            r.hosted.handoff().publish(&fetched).unwrap();
            let ask = Ask {
                character: "Hero",
                room: s.sent["room"].as_str().unwrap(),
                generation: s.sent["generation"].as_u64().unwrap(),
                game_mod: HOSTED.folder,
                build: s.sent["build"].as_str().unwrap(),
            };
            match r.hosted.grant(&a, ME, &ask) {
                Ok(grant) => assert_eq!((want, json!(grant)), (None, s.body["grant"].clone())),
                Err(why) => assert_eq!(Some(why.code), want, "{name}"),
            }
            let path = s.request.split(' ').nth(1).unwrap();
            assert_eq!(r.world.mock.hits(path)[0].body, s.sent, "{name}");
            r.world.all_sent();
        }
    });
}

/// Windows itself refuses to start either program while they are held, and starts it
/// again afterwards.
#[cfg(windows)]
#[test]
fn windows_starts_no_game_while_its_programs_are_held() {
    let dir = tempfile::tempdir().unwrap();
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    let programs = ["D2RLoader.exe", "D2R.exe"].map(|exe| dir.path().join(exe));
    for program in &programs {
        fs::copy(system.join("whoami.exe"), program).unwrap();
    }
    let start = |program: &PathBuf| std::process::Command::new(program).output();
    let held = keep_closed(dir.path()).unwrap();
    for program in &programs {
        assert_eq!(
            start(program).unwrap_err().raw_os_error(),
            Some(32),
            "{program:?}"
        );
    }
    drop(held);
    for program in &programs {
        assert!(start(program).unwrap().status.success(), "{program:?}");
    }
    // Something else has one open: the launcher can't be sure, so it refuses.
    let _open = fs::File::open(&programs[1]).unwrap();
    assert_eq!(
        keep_closed(dir.path()).unwrap_err().code,
        ErrorCode::GameRunning
    );
}

#[test]
fn modinfo_cannot_change_while_it_is_held() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("mods").join(HOSTED.folder);
    let data = root.join(format!("{}.mpq", HOSTED.folder));
    fs::create_dir_all(&data).unwrap();
    fs::write(root.join("modinfo.json"), HOSTED.modinfo).unwrap();
    assert!(
        hold_modinfo(dir.path()).is_err(),
        "the data folder's is missing"
    );
    fs::write(data.join("modinfo.json"), HOSTED.modinfo).unwrap();
    let held = hold_modinfo(dir.path()).unwrap();
    assert_eq!(held.len(), 2);
    assert_eq!(fs::read(root.join("modinfo.json")).unwrap(), HOSTED.modinfo);
    assert!(fs::write(root.join("modinfo.json"), b"{}").is_err());
    assert!(fs::remove_file(data.join("modinfo.json")).is_err());
    drop(held);
    fs::write(root.join("modinfo.json"), super::super::ALPHA_MODINFO).unwrap();
    assert!(
        hold_modinfo(dir.path()).is_err(),
        "it names another save folder"
    );
}
