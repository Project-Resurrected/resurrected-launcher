//! Alpha sync against a disposable loopback HTTPS league mock (#329), with
//! temporary data and save folders. No real service, game or account.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};

use super::wire::*;
use super::*;
use crate::account::tests::{Answer, Hit, Memory, Mock};

const S1: &str = "s1";
const BUILD: &str = "pd2r-alpha-0.8.1-alpha";

#[derive(Clone)]
struct Rev {
    files: Files,
    content_digest: String,
    digest: String,
}

/// The service's snapshot store, enough of it to test the client.
#[derive(Default)]
struct League {
    lines: HashMap<(String, String, String), Vec<Rev>>,
    receipts: HashMap<String, (u64, String, Value)>,
    eligible: HashSet<String>,
    /// (method + " " + path prefix, answer) used once, before the real handler.
    forced: Vec<(String, Answer)>,
    rows: Vec<Value>,
    /// A single-season service: its season, and every other season's route is
    /// 404 (`None`: any season, access says `S1`).
    active: Option<String>,
    /// The build access confirms (`None`: `BUILD`).
    build: Option<String>,
    frozen: bool,
    /// Boards answer this season instead of the route's.
    board_season: Option<String>,
}

fn rev_digest(n: u64, c: &str) -> String {
    sha256_hex(format!("{n}:{c}").as_bytes())
}

fn snapshot_json(season: &str, mode: &str, n: u64, rev: &Rev) -> String {
    json!({
        "season": season, "mode": mode, "revision": n, "digest": rev.digest,
        "content_digest": rev.content_digest, "files": encode(&rev.files),
    })
    .to_string()
}

fn handle(league: &Mutex<League>, hit: &Hit) -> Answer {
    let mut l = league.lock().unwrap();
    let key = format!("{} {}", hit.method, hit.path);
    if let Some(i) = l
        .forced
        .iter()
        .position(|(p, _)| key.starts_with(p.as_str()))
    {
        return l.forced.remove(i).1;
    }
    if hit.path == "/v1/auth/refresh" {
        let rt = hit.body["refresh_token"].as_str().unwrap_or("");
        let acct = rt.strip_prefix("rt-").unwrap_or("");
        let body = json!({"account_id": acct, "access_token": format!("at-{acct}"),
            "refresh_token": rt, "expires_in": 900});
        return Answer::new(200, body.to_string());
    }
    let acct = hit
        .auth
        .as_deref()
        .and_then(|a| a.strip_prefix("Bearer at-"))
        .unwrap_or("")
        .to_owned();
    if hit.path == "/v1/alpha/access" {
        let body = if l.eligible.contains(&acct) {
            json!({"eligible": true, "season": l.active.as_deref().unwrap_or(S1),
                "build": l.build.as_deref().unwrap_or(BUILD), "tables": "t",
                "frozen": l.frozen, "modes": ["softcore", "hardcore"]})
        } else {
            json!({"eligible": false})
        };
        return Answer::new(200, body.to_string());
    }
    if !l.eligible.contains(&acct) {
        return Answer::new(403, r#"{"error":"not_eligible"}"#);
    }
    let parts: Vec<&str> = hit.path.split('/').collect();
    let (season, mode, what) = (parts[3].to_owned(), parts[4].to_owned(), parts[5]);
    if l.active.as_ref().is_some_and(|a| *a != season) {
        return Answer::new(404, r#"{"error":"not_found"}"#);
    }
    let line = (acct.clone(), season.clone(), mode.clone());
    match (hit.method.as_str(), what) {
        ("POST", "launch") => {
            let revs = l.lines.entry(line).or_default();
            if revs.is_empty() {
                revs.push(Rev {
                    files: Files::new(),
                    content_digest: EMPTY_DIGEST.into(),
                    digest: rev_digest(1, EMPTY_DIGEST),
                });
            }
            let n = revs.len() as u64;
            Answer::new(200, snapshot_json(&season, &mode, n, revs.last().unwrap()))
        }
        ("PUT", "snapshot") => {
            let b = &hit.body;
            let rid = b["request_id"].as_str().unwrap().to_owned();
            let base = b["base_revision"].as_u64().unwrap();
            if let Some((rb, rc, receipt)) = l.receipts.get(&rid) {
                return if *rb == base && rc == b["content_digest"].as_str().unwrap() {
                    Answer::new(200, receipt.to_string())
                } else {
                    Answer::new(409, r#"{"error":"conflict"}"#)
                };
            }
            let files: Files = b["files"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(n, t)| (n.clone(), STANDARD.decode(t.as_str().unwrap()).unwrap()))
                .collect();
            let c = content_digest(&files);
            if c != b["content_digest"] {
                return Answer::new(400, r#"{"error":"digest_mismatch"}"#);
            }
            let revs = l.lines.entry(line).or_default();
            if base != revs.len() as u64 {
                return Answer::new(409, r#"{"error":"conflict"}"#);
            }
            let n = base + 1;
            let digest = rev_digest(n, &c);
            revs.push(Rev {
                files,
                content_digest: c.clone(),
                digest: digest.clone(),
            });
            let receipt =
                json!({"revision": n, "request_id": rid, "digest": digest, "content_digest": c});
            l.receipts.insert(rid, (base, c, receipt.clone()));
            Answer::new(200, receipt.to_string())
        }
        ("GET", "standings") => {
            let season = l.board_season.clone().unwrap_or(season);
            let body =
                json!({"season": season, "mode": mode, "status": "provisional", "rows": l.rows});
            Answer::new(200, body.to_string())
        }
        _ => Answer::new(404, r#"{"error":"not_found"}"#),
    }
}

struct World {
    mock: Mock,
    league: Arc<Mutex<League>>,
    dir: tempfile::TempDir,
    notified: Arc<AtomicUsize>,
}

impl World {
    fn new() -> Self {
        let league = Arc::new(Mutex::new(League::default()));
        let l2 = league.clone();
        let mock = Mock::serve_with(move |hit| handle(&l2, hit));
        for a in ["a", "b"] {
            league.lock().unwrap().eligible.insert(a.into());
        }
        Self {
            mock,
            league,
            dir: tempfile::tempdir().unwrap(),
            notified: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn account(&self, id: &str) -> Account {
        Account::new(
            Some(self.mock.service()),
            Box::new(Memory::signed_in(id, &format!("rt-{id}"))),
            Box::new(|_| Ok(())),
        )
    }

    fn sync_for(&self, season: &str) -> AlphaSync {
        let n = self.notified.clone();
        AlphaSync::new(
            self.dir.path().join("data"),
            self.live(),
            Some(season.to_owned()),
            Box::new(move || {
                n.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .with_settle(Duration::from_millis(5))
    }

    fn sync(&self) -> AlphaSync {
        self.sync_for(S1)
    }

    fn live(&self) -> PathBuf {
        self.dir.path().join("saves").join("PD2RLeague")
    }

    fn launch(
        &self,
        sync: &AlphaSync,
        account: &Account,
        id: &str,
        build: &str,
    ) -> Result<(), LauncherError> {
        let pulled = sync.pull(account, id, build)?;
        sync.publish(&pulled)
    }

    fn puts(&self) -> Vec<Hit> {
        self.mock
            .hits_all()
            .into_iter()
            .filter(|h| h.method == "PUT")
            .collect()
    }

    fn force(&self, prefix: &str, answer: Answer) {
        self.league
            .lock()
            .unwrap()
            .forced
            .push((prefix.into(), answer));
    }

    fn server(&self, acct: &str, mode: &str) -> Vec<Rev> {
        self.league
            .lock()
            .unwrap()
            .lines
            .get(&(acct.into(), S1.into(), mode.into()))
            .cloned()
            .unwrap_or_default()
    }

    fn play(&self, files: &[(&str, Vec<u8>)]) {
        for (n, b) in files {
            fs::write(self.live().join(n), b).unwrap();
        }
    }

    fn live_files(&self) -> Vec<String> {
        saves::list(&self.live()).unwrap().into_keys().collect()
    }
}

/// A `.d2s` the mode check accepts; `tag` makes saves differ.
fn d2s(hardcore: bool, tag: u8) -> Vec<u8> {
    let mut b = vec![tag; 0x40];
    b[0x14] = if hardcore { 4 } else { 0 };
    b
}

fn pair(name: &str, hardcore: bool, tag: u8) -> [(String, Vec<u8>); 2] {
    [
        (format!("{name}.d2s"), d2s(hardcore, tag)),
        (format!("{name}.d2rl"), vec![tag; 8]),
    ]
}

fn session(tag: u8) -> Vec<(&'static str, Vec<u8>)> {
    let [s, r] = pair("Amazona", false, tag);
    vec![
        (Box::leak(s.0.into_boxed_str()), s.1),
        (Box::leak(r.0.into_boxed_str()), r.1),
        ("ModernSharedStashSoftCoreV2.d2i", vec![b'J', b'M', tag]),
    ]
}

fn sync_state(sync: &AlphaSync, me: &str) -> SyncState {
    match sync.status(Some(me)) {
        LeagueStatus::Available { sync, .. } => sync,
        LeagueStatus::Unavailable => panic!("unavailable"),
    }
}

impl Mock {
    fn hits_all(&self) -> Vec<Hit> {
        [
            "/v1/alpha/s1/softcore/snapshot",
            "/v1/alpha/s1/hardcore/snapshot",
        ]
        .iter()
        .flat_map(|p| self.hits(p))
        .collect()
    }
}

#[test]
fn content_digest_is_the_services_canonical_json() {
    assert_eq!(content_digest(&Files::new()), EMPTY_DIGEST);
    assert_eq!(sha256_hex(b"[]"), EMPTY_DIGEST);
    let files = Files::from([
        ("b.d2rl".into(), b"xy".to_vec()),
        ("A.d2s".into(), b"z".to_vec()),
    ]);
    let text = format!(
        r#"[["A.d2s",1,"{}"],["b.d2rl",2,"{}"]]"#,
        sha256_hex(b"z"),
        sha256_hex(b"xy")
    );
    assert_eq!(content_digest(&files), sha256_hex(text.as_bytes()));
}

#[test]
fn a_pull_is_refused_whole_on_any_bad_byte() {
    let ok = Files::from(pair("Amazona", false, 1));
    let good = |files: &Files, digest: &str| {
        json!({"season": S1, "mode": "softcore", "revision": 2, "digest": "a".repeat(64),
            "content_digest": digest, "files": encode(files)})
    };
    let body = good(&ok, &content_digest(&ok));
    assert!(snapshot(body.to_string().as_bytes(), S1, Mode::Softcore).is_ok());
    let mut cases = vec![
        good(&ok, EMPTY_DIGEST), // digest mismatch
        json!({"season": "s2"}), // malformed
    ];
    let mut v = body.clone();
    v["season"] = json!("s2");
    cases.push(v);
    let mut v = body.clone();
    v["files"]["Amazona.d2rl"] = json!("AQEBAQEBAQE"); // unpadded base64
    cases.push(v);
    let mut v = body.clone();
    v["files"]["Amazona.d2rl"] = json!("AQEBAQEBAQF="); // non-canonical trailing bits
    cases.push(v);
    let mut v = body.clone();
    v["files"]["../x.d2s"] = json!("AA==");
    cases.push(v);
    let mut v = body.clone();
    v["revision"] = json!(0);
    cases.push(v);
    let mut v = body.clone();
    v["extra"] = json!(1);
    cases.push(v);
    // Incomplete pair, mixed mode, too large: each with its own correct digest.
    for files in [
        Files::from([pair("Amazona", false, 1)[0].clone()]),
        Files::from(pair("Hardy", true, 1)),
        Files::from([(
            "SharedStashSoftCoreV2.d2i".to_owned(),
            vec![0; MAX_FILE + 1],
        )]),
    ] {
        cases.push(good(&files, &content_digest(&files)));
    }
    for (i, c) in cases.iter().enumerate() {
        assert!(
            snapshot(c.to_string().as_bytes(), S1, Mode::Softcore).is_err(),
            "case {i}"
        );
    }
}

#[test]
fn a_fresh_line_starts_empty_and_an_empty_profile_is_never_uploaded() {
    let w = World::new();
    let (sync, a) = (w.sync(), w.account("a"));
    w.launch(&sync, &a, "a", BUILD).unwrap();
    assert!(w.live().is_dir());
    assert!(w.live_files().is_empty(), "no game file is manufactured");
    assert_eq!(w.server("a", "softcore").len(), 1);
    sync.recover().unwrap();
    assert!(!sync.flush(&a));
    assert!(w.puts().is_empty());
    assert_eq!(sync_state(&sync, "a"), SyncState::None);
    // Launching again changes nothing and never resets the line.
    w.launch(&sync, &a, "a", BUILD).unwrap();
    assert_eq!(w.server("a", "softcore").len(), 1);
}

#[test]
fn a_first_session_uploads_once_and_counts_only_with_its_receipt() {
    let w = World::new();
    let (sync, a) = (w.sync(), w.account("a"));
    w.launch(&sync, &a, "a", BUILD).unwrap();
    w.play(&session(1));
    fs::write(w.live().join(saves::HINT), "{}").unwrap();
    sync.capture(None).unwrap();
    assert!(matches!(sync_state(&sync, "a"), SyncState::Pending { .. }));
    assert!(!sync.flush(&a));
    let puts = w.puts();
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].body["base_revision"], 1);
    assert!(
        puts[0].body["files"].get(saves::HINT).is_none(),
        "the hint never syncs"
    );
    assert_eq!(puts[0].body["files"].as_object().unwrap().len(), 3);
    assert!(matches!(
        sync_state(&sync, "a"),
        SyncState::Committed { .. }
    ));
    assert_eq!(w.server("a", "softcore").len(), 2);
    assert_eq!(
        w.server("a", "hardcore").len(),
        1,
        "an unchanged empty mode is skipped"
    );
    // Unchanged: nothing more is sent.
    sync.capture(None).unwrap();
    sync.flush(&a);
    assert_eq!(w.puts().len(), 1);
}

#[test]
fn a_lost_receipt_is_retried_with_the_identical_request_only() {
    let w = World::new();
    let (sync, a) = (w.sync(), w.account("a"));
    w.launch(&sync, &a, "a", BUILD).unwrap();
    w.play(&session(1));
    sync.capture(None).unwrap();
    // The server commits, but the receipt is cut off on the way back.
    let league = w.league.clone();
    w.force(
        "PUT /v1/alpha/s1/softcore/snapshot",
        Answer {
            declared_len: Some(500),
            ..Answer::new(200, "{\"revision\":")
        },
    );
    // Commit it server-side as the cut-off reply would have.
    assert!(sync.flush(&a), "still pending");
    let first = w.puts()[0].body.clone();
    league.lock().unwrap().forced.clear();
    handle(
        &league,
        &Hit {
            method: "PUT".into(),
            path: "/v1/alpha/s1/softcore/snapshot".into(),
            auth: Some("Bearer at-a".into()),
            body: first.clone(),
        },
    );
    // The player rejoins and saves again before the retry: queued after it.
    w.play(&session(2));
    sync.capture(None).unwrap();
    sync.due_now();
    assert!(!sync.flush(&a));
    let puts = w.puts();
    assert_eq!(puts.len(), 3);
    assert_eq!(puts[1].body, first, "exact retry");
    assert_eq!(
        puts[2].body["base_revision"], 2,
        "the later save builds on the receipt"
    );
    assert_ne!(puts[2].body["request_id"], first["request_id"]);
    assert_eq!(w.server("a", "softcore").len(), 3);
    assert!(matches!(
        sync_state(&sync, "a"),
        SyncState::Committed { .. }
    ));
}

#[test]
fn outages_and_rate_limits_keep_progress_and_honour_retry_hints() {
    let w = World::new();
    let (sync, a) = (w.sync(), w.account("a"));
    w.launch(&sync, &a, "a", BUILD).unwrap();
    w.play(&session(1));
    sync.capture(None).unwrap();
    for (status, hint) in [(503, 7), (429, 120)] {
        w.force(
            "PUT",
            Answer {
                retry_after: Some(hint),
                ..Answer::new(status, r#"{"error":"busy"}"#)
            },
        );
        assert!(sync.flush(&a));
        match sync_state(&sync, "a") {
            SyncState::Pending {
                retry_after: Some(s),
            } => assert!(s <= hint && s + 2 >= hint),
            s => panic!("{s:?}"),
        }
        assert!(sync.flush(&a), "not due yet: nothing sent");
        sync.due_now();
    }
    assert_eq!(w.puts().len(), 2);
    // An outage refuses a new launch and keeps the files.
    w.force("PUT", Answer::new(503, "{}"));
    assert_eq!(
        w.launch(&sync, &a, "a", BUILD).unwrap_err().code,
        ErrorCode::AccountUnavailable
    );
    assert_eq!(w.live_files().len(), 3);
    sync.due_now();
    assert!(!sync.flush(&a));
    assert_eq!(w.server("a", "softcore").len(), 2);
}

#[test]
fn a_conflict_keeps_both_copies_and_never_resends() {
    let w = World::new();
    let (sync, a) = (w.sync(), w.account("a"));
    w.launch(&sync, &a, "a", BUILD).unwrap();
    // Another PC commits first.
    let other = Files::from(pair("Other", false, 9));
    w.league
        .lock()
        .unwrap()
        .lines
        .get_mut(&("a".into(), S1.into(), "softcore".into()))
        .unwrap()
        .push(Rev {
            content_digest: content_digest(&other),
            digest: rev_digest(2, "x"),
            files: other.clone(),
        });
    w.play(&session(1));
    sync.capture(None).unwrap();
    assert!(!sync.flush(&a));
    assert_eq!(sync_state(&sync, "a"), SyncState::KeptLocal);
    let kept: Vec<_> = fs::read_dir(w.dir.path().join("data/kept"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        saves::read_mode(&kept[0].path(), Mode::Softcore).unwrap(),
        Files::from_iter(session(1).into_iter().map(|(n, b)| (n.to_owned(), b)))
    );
    sync.flush(&a);
    assert_eq!(w.puts().len(), 1, "never resent");
    // The next launch takes the server head; the local copy stays kept, unsent.
    w.launch(&sync, &a, "a", BUILD).unwrap();
    assert_eq!(w.puts().len(), 1);
    assert_eq!(
        fs::read_dir(w.dir.path().join("data/kept"))
            .unwrap()
            .count(),
        1
    );
    assert_eq!(saves::read_mode(&w.live(), Mode::Softcore).unwrap(), other);
    assert!(kept[0].path().join("Amazona.d2s").is_file());
}

#[test]
fn role_loss_keeps_pending_progress_and_refuses_alpha() {
    let w = World::new();
    let (sync, a) = (w.sync(), w.account("a"));
    sync.check_access(&a, "a", BUILD).unwrap();
    w.launch(&sync, &a, "a", BUILD).unwrap();
    w.play(&session(1));
    sync.capture(None).unwrap();
    w.league.lock().unwrap().eligible.remove("a");
    assert!(sync.flush(&a));
    assert_eq!(sync_state(&sync, "a"), SyncState::KeptLocal);
    assert_eq!(
        sync.check_access(&a, "a", BUILD).unwrap_err().code,
        ErrorCode::SignInRefused
    );
    assert!(w.launch(&sync, &a, "a", BUILD).is_err());
    assert_eq!(w.live_files().len(), 3);
    // The role comes back: the same upload commits.
    w.league.lock().unwrap().eligible.insert("a".into());
    sync.due_now();
    assert!(!sync.flush(&a));
    assert!(matches!(
        sync_state(&sync, "a"),
        SyncState::Committed { .. }
    ));
}

#[test]
fn access_must_match_the_pinned_season_and_installed_build() {
    let w = World::new();
    let a = w.account("a");
    assert_eq!(
        w.sync()
            .check_access(&a, "a", "pd2r-alpha-other")
            .unwrap_err()
            .code,
        ErrorCode::GameBuildUnsupported
    );
    assert!(w.sync_for("s2").check_access(&a, "a", BUILD).is_err());
    assert!(w.sync().check_access(&a, "a", BUILD).is_ok());
    assert_eq!(
        w.sync().check_access(&a, "b", BUILD).unwrap_err().code,
        ErrorCode::NotSignedIn,
        "bound to the signed-in account"
    );
}

#[test]
fn another_account_never_sends_sees_or_inherits_progress() {
    let w = World::new();
    let sync = w.sync();
    let a = w.account("a");
    w.launch(&sync, &a, "a", BUILD).unwrap();
    w.play(&session(1));
    w.force("PUT", Answer::new(503, "{}"));
    sync.capture(None).unwrap();
    assert!(sync.flush(&a));
    // Same PC, B signs in.
    let b = w.account("b");
    sync.due_now();
    assert!(!sync.flush(&b), "A's upload is not B's");
    assert_eq!(w.puts().len(), 1);
    match sync.status(Some("b")) {
        LeagueStatus::Available {
            account_id,
            sync,
            standings,
            ..
        } => {
            assert_eq!(account_id.as_deref(), Some("b"), "never A's id");
            assert_eq!(sync, SyncState::None);
            assert_eq!(standings, None);
        }
        s => panic!("{s:?}"),
    }
    // B's launch starts from nothing; A's files are parked, not adopted.
    w.launch(&sync, &b, "b", BUILD).unwrap();
    assert!(w.live_files().is_empty());
    w.play(&[("Bee.d2s", d2s(true, 5)), ("Bee.d2rl", vec![5; 8])]);
    sync.capture(None).unwrap();
    assert!(!sync.flush(&b));
    assert_eq!(w.server("b", "hardcore").len(), 2);
    assert!(
        w.server("b", "softcore").len() == 1,
        "Hardcore and Softcore stay apart"
    );
    // Back to A: its pending upload goes as A, then its own profile returns.
    w.launch(&sync, &a, "a", BUILD).unwrap();
    assert_eq!(w.server("a", "softcore").len(), 2);
    assert!(w.puts().iter().all(|p| {
        let s = p.auth.as_deref().unwrap_or("");
        let files = p.body["files"].as_object().unwrap();
        (s == "Bearer at-a") == files.contains_key("Amazona.d2s")
    }));
    assert_eq!(
        w.live_files(),
        [
            "Amazona.d2rl",
            "Amazona.d2s",
            "ModernSharedStashSoftCoreV2.d2i"
        ]
    );
}

#[test]
fn a_new_season_starts_fresh_and_the_old_one_comes_back_intact() {
    let w = World::new();
    let a = w.account("a");
    let s1 = w.sync();
    w.launch(&s1, &a, "a", BUILD).unwrap();
    w.play(&session(3));
    s1.capture(None).unwrap();
    s1.flush(&a);
    let s2 = w.sync_for("s2");
    w.launch(&s2, &a, "a", BUILD).unwrap();
    assert!(
        w.live_files().is_empty(),
        "no inherited characters or stash"
    );
    let s1 = w.sync();
    w.launch(&s1, &a, "a", BUILD).unwrap();
    assert_eq!(w.live_files().len(), 3);
    assert_eq!(w.puts().len(), 1, "switching uploads nothing");
}

#[test]
fn a_snapshot_over_64_kib_pulls_and_a_truncated_one_changes_nothing() {
    let w = World::new();
    let (sync, a) = (w.sync(), w.account("a"));
    w.launch(&sync, &a, "a", BUILD).unwrap();
    let big = Files::from([(
        "ModernSharedStashSoftCoreV2.d2i".to_owned(),
        vec![7u8; 700 * 1024],
    )]);
    w.league
        .lock()
        .unwrap()
        .lines
        .get_mut(&("a".into(), S1.into(), "softcore".into()))
        .unwrap()
        .push(Rev {
            content_digest: content_digest(&big),
            digest: rev_digest(2, "big"),
            files: big.clone(),
        });
    let before = w.live_files();
    w.force(
        "POST /v1/alpha/s1/softcore/launch",
        Answer {
            declared_len: Some(2_000_000),
            ..Answer::new(200, "{\"season\":\"s1\"")
        },
    );
    assert!(w.launch(&sync, &a, "a", BUILD).is_err());
    assert_eq!(w.live_files(), before);
    w.launch(&sync, &a, "a", BUILD).unwrap();
    assert_eq!(saves::read_mode(&w.live(), Mode::Softcore).unwrap(), big);
}

#[test]
fn a_restart_resumes_the_outbox_and_an_interrupted_swap() {
    let w = World::new();
    let a = w.account("a");
    {
        let sync = w.sync();
        w.launch(&sync, &a, "a", BUILD).unwrap();
        w.play(&session(1));
        w.force("PUT", Answer::new(503, "{}"));
        sync.capture(None).unwrap();
        assert!(sync.flush(&a));
    }
    // A crash mid-swap: the old folder renamed aside, the new one never arrived.
    let old = saves::suffixed(&w.live(), ".pd2r-old");
    fs::rename(w.live(), &old).unwrap();
    let sync = w.sync();
    sync.recover().unwrap();
    assert!(w.live().is_dir() && !old.exists());
    sync.due_now();
    assert!(!sync.flush(&a));
    assert_eq!(w.server("a", "softcore").len(), 2);
}

#[test]
fn a_tray_quit_after_play_is_captured_on_the_next_start() {
    let w = World::new();
    let a = w.account("a");
    w.launch(&w.sync(), &a, "a", BUILD).unwrap();
    // The game saved, then the launcher was gone before it captured anything.
    w.play(&session(4));
    let sync = w.sync();
    sync.recover().unwrap();
    assert!(!sync.flush(&a));
    assert_eq!(w.server("a", "softcore").len(), 2);
}

#[test]
fn loose_files_are_kept_aside_and_never_adopted() {
    let w = World::new();
    let (sync, a) = (w.sync(), w.account("a"));
    fs::create_dir_all(w.live()).unwrap();
    w.play(&session(1));
    w.launch(&sync, &a, "a", BUILD).unwrap();
    assert!(w.live_files().is_empty());
    let loose: Vec<_> = fs::read_dir(w.dir.path().join("data/loose"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(saves::list(&loose[0].path()).unwrap().len(), 3);
    sync.recover().unwrap();
    sync.flush(&a);
    assert!(w.puts().is_empty());
}

#[test]
fn committed_files_that_vanish_are_a_problem_not_a_deletion() {
    let w = World::new();
    let (sync, a) = (w.sync(), w.account("a"));
    w.launch(&sync, &a, "a", BUILD).unwrap();
    w.play(&session(1));
    sync.capture(None).unwrap();
    sync.flush(&a);
    for (n, _) in session(1) {
        fs::remove_file(w.live().join(n)).unwrap();
    }
    sync.recover().unwrap();
    sync.flush(&a);
    assert_eq!(w.puts().len(), 1);
    assert_eq!(sync_state(&sync, "a"), SyncState::KeptLocal);
    w.launch(&sync, &a, "a", BUILD).unwrap();
    assert_eq!(w.live_files().len(), 3, "the committed copy comes back");
}

#[test]
fn an_unsettled_or_rejoined_departure_uploads_nothing() {
    let w = World::new();
    let (sync, a) = (w.sync(), w.account("a"));
    w.launch(&sync, &a, "a", BUILD).unwrap();
    w.play(&session(1));
    sync.capture(Some(&|| false)).unwrap();
    // Half a pair mid-session: wait for exit.
    fs::write(w.live().join("Second.d2s"), d2s(false, 1)).unwrap();
    sync.capture(Some(&|| true)).unwrap();
    sync.flush(&a);
    assert!(w.puts().is_empty());
    assert_eq!(sync_state(&sync, "a"), SyncState::None);
    // At exit it is a problem: kept, not uploaded.
    sync.capture(None).unwrap();
    sync.flush(&a);
    assert!(w.puts().is_empty());
    assert_eq!(sync_state(&sync, "a"), SyncState::KeptLocal);
}

#[test]
fn the_departure_hint_must_be_this_runs() {
    let dir = tempfile::tempdir().unwrap();
    let run = "0123456789abcdef0123456789abcdef";
    let put = |v: &str| fs::write(dir.path().join(saves::HINT), v).unwrap();
    put(&format!(
        r#"{{"version":1,"run":"{run}","pid":7,"generation":2,"state":"left"}}"#
    ));
    let h = read_hint(dir.path(), run).unwrap();
    assert!(h.left() && h.pid == 7 && h.generation == 2);
    for bad in [
        format!(r#"{{"version":2,"run":"{run}","pid":7,"generation":2,"state":"left"}}"#),
        format!(
            r#"{{"version":1,"run":"{}","pid":7,"generation":2,"state":"left"}}"#,
            "f".repeat(32)
        ),
        format!(r#"{{"version":1,"run":"{run}","pid":7,"generation":2,"state":"gone"}}"#),
        format!(r#"{{"version":1,"run":"{run}","pid":7,"generation":0,"state":"left"}}"#),
        format!(r#"{{"version":1,"run":"{run}","pid":7,"generation":2,"state":"left","x":1}}"#),
        "{".to_owned(),
    ] {
        put(&bad);
        assert_eq!(read_hint(dir.path(), run), None, "{bad}");
    }
    let r = random_hex().unwrap();
    assert!(
        r.len() == 32
            && r.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
}

fn shown(sync: &AlphaSync, me: Option<&str>) -> (Option<String>, Option<Standings>) {
    match sync.status(me) {
        LeagueStatus::Available {
            season, standings, ..
        } => (season, standings),
        LeagueStatus::Unavailable => panic!("unavailable"),
    }
}

impl World {
    fn set(&self, f: impl FnOnce(&mut League)) {
        f(&mut self.league.lock().unwrap());
    }

    fn notes(&self) -> usize {
        self.notified.load(Ordering::SeqCst)
    }

    fn outbox_len(&self) -> usize {
        fs::read_dir(self.dir.path().join("data").join("outbox")).map_or(0, |d| d.count())
    }
}

#[test]
fn boards_show_before_any_play_and_mark_only_matching_local_progress() {
    let w = World::new();
    let (sync, a) = (w.sync(), w.account("a"));
    w.set(|l| {
        l.rows = vec![
            json!({"rank": 1, "name": "Amazona", "class": "Amazon", "level": 9, "experience": 9, "fallen": false}),
            json!({"rank": 2, "name": "Dead", "class": "Necromancer", "level": 3, "experience": 3, "fallen": true}),
        ]
    });
    // Signed in and eligible, Standard selected, never launched Alpha: no profile.
    assert_eq!(
        shown(&sync, Some("a")),
        (None, None),
        "nothing before a refresh"
    );
    sync.refresh_standings(&a);
    let (season, Some(s)) = shown(&sync, Some("a")) else {
        panic!("boards without a launch")
    };
    assert_eq!(season.as_deref(), Some(S1));
    assert!(s.softcore[1].fallen && s.softcore.iter().all(|r| !r.mine));
    assert_eq!(sync_state(&sync, "a"), SyncState::None);
    assert!(!w.live().exists(), "no save folder made");
    assert!(w.mock.hits_all().is_empty(), "no upload");
    // After a play, own characters of this season are marked.
    w.launch(&sync, &a, "a", BUILD).unwrap();
    w.play(&session(1));
    sync.refresh_standings(&a);
    let (_, Some(s)) = shown(&sync, Some("a")) else {
        panic!()
    };
    assert!(s.softcore[0].mine && !s.softcore[1].mine);
    // B on the same PC sees the boards, never A's characters or id.
    let b = w.account("b");
    sync.refresh_standings(&b);
    let LeagueStatus::Available {
        account_id,
        standings: Some(s),
        sync: st,
        ..
    } = sync.status(Some("b"))
    else {
        panic!()
    };
    assert_eq!(account_id.as_deref(), Some("b"));
    assert!(s.softcore.iter().all(|r| !r.mine) && st == SyncState::None);
    assert_eq!(
        shown(&sync, Some("a")),
        (None, None),
        "A's view needs A's answer"
    );
}

#[test]
fn every_loss_of_access_or_season_clears_the_boards_and_emits() {
    let w = World::new();
    let (sync, a) = (w.sync(), w.account("a"));
    let fresh = |sync: &AlphaSync| {
        sync.refresh_standings(&a);
        assert!(shown(sync, Some("a")).1.is_some());
    };
    let cleared = |sync: &AlphaSync, before: usize, why: &str| {
        assert_eq!(shown(sync, Some("a")).1, None, "{why}");
        assert!(w.notes() > before, "{why} emits");
    };
    // Switch, sign-out and expiry (the background loop's forget_unless).
    for (who, why) in [(Some("b"), "switch"), (None, "sign-out")] {
        fresh(&sync);
        let n = w.notes();
        sync.forget_unless(who);
        cleared(&sync, n, why);
    }
    fresh(&sync);
    let n = w.notes();
    sync.forget_unless(Some("a"));
    assert_eq!(w.notes(), n, "still current: nothing happens");
    sync.expire_now();
    assert_eq!(
        shown(&sync, Some("a")),
        (None, None),
        "the getter hides it at once"
    );
    sync.forget_unless(Some("a"));
    cleared(&sync, n, "expiry");
    // Role loss, outage, a lost board, a freeze.
    fresh(&sync);
    let n = w.notes();
    w.set(|l| {
        l.eligible.remove("a");
    });
    sync.refresh_standings(&a);
    cleared(&sync, n, "role loss");
    w.set(|l| {
        l.eligible.insert("a".into());
    });
    fresh(&sync);
    let n = w.notes();
    w.force("GET /v1/alpha/access", Answer::new(503, "{}"));
    sync.refresh_standings(&a);
    cleared(&sync, n, "outage");
    fresh(&sync);
    let n = w.notes();
    w.force(
        "GET /v1/alpha/s1/hardcore/standings",
        Answer::new(500, "{}"),
    );
    sync.refresh_standings(&a);
    cleared(&sync, n, "a failed board");
    fresh(&sync);
    let n = w.notes();
    w.set(|l| l.board_season = Some("s0".into()));
    sync.refresh_standings(&a);
    cleared(&sync, n, "a board of another season");
    w.set(|l| l.board_season = None);
    fresh(&sync);
    let n = w.notes();
    w.set(|l| l.frozen = true);
    sync.refresh_standings(&a);
    cleared(&sync, n, "freeze");
    w.set(|l| l.frozen = false);
    // The service moves to s2: its season and its boards, nothing of s1's.
    fresh(&sync);
    w.set(|l| l.active = Some("s2".into()));
    sync.refresh_standings(&a);
    assert_eq!(shown(&sync, Some("a")).0.as_deref(), Some("s2"));
    assert!(w.mock.hits("/v1/alpha/s2/softcore/standings").len() == 1);
    // The getter never calls the service.
    let hits = w.mock.hits("/v1/alpha/access").len();
    for _ in 0..3 {
        sync.status(Some("a"));
    }
    assert_eq!(w.mock.hits("/v1/alpha/access").len(), hits);
}

#[test]
fn old_season_uploads_never_block_a_rollover_on_a_single_season_server() {
    let w = World::new();
    let a = w.account("a");
    w.set(|l| l.active = Some("s0".into()));
    let s0 = w.sync_for("s0");
    w.launch(&s0, &a, "a", BUILD).unwrap();
    w.play(&session(1));
    s0.capture(None).unwrap();
    w.force("PUT", Answer::new(503, "{}"));
    assert!(s0.flush(&a), "s0 progress pending");
    let old_puts = || w.mock.hits("/v1/alpha/s0/softcore/snapshot").len();
    assert_eq!(old_puts(), 1);
    // A launcher pinned to s1 against a service that only serves s1.
    w.set(|l| l.active = Some(S1.into()));
    let s1 = w.sync();
    s0.due_now();
    s1.check_access(&a, "a", BUILD).unwrap();
    w.launch(&s1, &a, "a", BUILD).unwrap();
    assert!(w.live_files().is_empty(), "s1 starts fresh");
    assert!(!s1.flush(&a), "nothing of s1's pending");
    assert_eq!(old_puts(), 1, "s0's upload is never sent to the s1 service");
    assert_eq!(w.outbox_len(), 1, "and kept");
    assert_eq!(sync_state(&s1, "a"), SyncState::KeptLocal);
    // s1 progress, then the service rolls to s2 while the confirmation is cached.
    w.play(&session(2));
    s1.capture(None).unwrap();
    w.force("PUT /v1/alpha/s1", Answer::new(503, "{}"));
    assert!(s1.flush(&a));
    w.set(|l| l.active = Some("s2".into()));
    s1.due_now();
    let n = w.notes();
    assert!(s1.flush(&a), "404: kept pending");
    assert!(w.notes() > n, "the stale confirmation is dropped");
    let s1_puts = || w.mock.hits("/v1/alpha/s1/softcore/snapshot").len();
    assert_eq!(s1_puts(), 2);
    s1.due_now();
    assert!(!s1.flush(&a), "out of scope once s2 is confirmed");
    assert_eq!(s1_puts(), 2, "no retry loop against the old season");
    assert_eq!(w.outbox_len(), 2, "both seasons' progress kept");
    assert_eq!(sync_state(&s1, "a"), SyncState::KeptLocal);
    // The s1 build stays pinned; an s2 build launches past both old uploads.
    assert_eq!(
        s1.check_access(&a, "a", BUILD).unwrap_err().code,
        ErrorCode::GameBuildUnsupported
    );
    let s2 = w.sync_for("s2");
    w.launch(&s2, &a, "a", BUILD).unwrap();
    assert!(w.live_files().is_empty());
    assert_eq!(old_puts() + s1_puts(), 3);
}

#[test]
fn uploads_are_bound_to_the_build_they_were_played_on() {
    let w = World::new();
    let (sync, a) = (w.sync(), w.account("a"));
    w.launch(&sync, &a, "a", BUILD).unwrap();
    w.play(&session(1));
    sync.capture(None).unwrap();
    w.force("PUT", Answer::new(503, "{}"));
    assert!(sync.flush(&a));
    const NEXT: &str = "pd2r-alpha-0.8.2-alpha";
    w.set(|l| l.build = Some(NEXT.into()));
    sync.check_access(&a, "a", NEXT).unwrap();
    sync.due_now();
    assert!(!sync.flush(&a), "another build's upload is not sent");
    assert_eq!(w.puts().len(), 1);
    assert_eq!(sync_state(&sync, "a"), SyncState::KeptLocal);
    w.launch(&sync, &a, "a", NEXT).unwrap();
    assert_eq!(w.puts().len(), 1, "and does not block the new build");
    assert_eq!(w.outbox_len(), 1);
}

#[test]
fn without_a_pinned_season_alpha_is_unavailable_and_standard_untouched() {
    let w = World::new();
    let sync = AlphaSync::new(w.dir.path().join("data"), w.live(), None, Box::new(|| {}));
    assert_eq!(sync.status(Some("a")), LeagueStatus::Unavailable);
    assert_eq!(
        sync.pull(&w.account("a"), "a", BUILD).unwrap_err().code,
        ErrorCode::AccountUnavailable
    );
    assert!(!w.live().exists());
    assert!(w.mock.hits_all().is_empty());
}
