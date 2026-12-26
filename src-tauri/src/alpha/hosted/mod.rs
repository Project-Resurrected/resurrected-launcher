//! Hosted multiplayer (#445): characters that the servers own, in a save folder of
//! their own. Spec: `docs/specs/hosted-play.md`.
//!
//! [`Hosted::fetch`] registers the characters the game made here and reads all of the
//! account's; [`Handoff::publish`] then makes the folder match, with the game closed
//! ([`keep_closed`]). While the game runs, [`local`] answers its hosted-rooms plugin.
//! The servers' copy always wins, and a file that gives way moves to a backup folder.
//! The folder names the account it belongs to; another account's is set aside whole.

pub mod local;
#[cfg(test)]
pub(crate) mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::sync::saves;
use super::sync::wire::{self, Files, Mode};
use super::{names_mod, HOSTED};
use crate::account::{Account, Limit, Method, Reply};
use crate::contract::{ErrorCode, LauncherError};
use crate::install::journal::real_dir;
use crate::install::preserve::at;

/// The room directory's public HTTPS address, fixed at build time. Unset, as in every
/// ordinary build, means that this build has no hosted multiplayer.
pub const ROOMS: Option<&str> = option_env!("PROJECT_HOSTED_ROOMS");

/// Names the folder's owner and the characters that came from the servers.
const MARKER: &str = "pd2r-hosted-profile.json";
const BACKUP: &str = "pd2r-hosted-backup";
/// How long the background look waits after a refusal that may pass.
const RETRY: Duration = Duration::from_secs(30);

/// [`ROOMS`], unless it is not a public HTTPS address.
pub fn rooms() -> Option<String> {
    let url = ROOMS?.trim_end_matches('/').to_owned();
    let checked = crate::catalog::public_https_host("room directory", url);
    checked.ok().map(|(url, _)| url)
}

/// A refusal in the words the player reads, in the game or here. `code` is part of
/// the local protocol with the plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Denied {
    pub code: &'static str,
    pub status: u16,
    pub text: String,
}

const UNAVAILABLE: &str = "unavailable";
const SAVE_FOLDER: &str = "save_folder";
const TEXTS: [(&str, &str); 16] = [
    (UNAVAILABLE, "The hosted service doesn't answer. Try again in a moment."),
    ("in_use", "One of your characters of this mode is still in a room. Wait until it has left."),
    ("under_review", "This character is held for review. You can play it again once the review is done."),
    ("fallen", "This Hardcore character has fallen."),
    ("unknown_character", "The servers don't know this character. Make one on the character screen, then Save and Exit."),
    ("rejected", "The servers didn't accept this new character. Make another one, then Save and Exit before you play it."),
    ("name_taken", "You already have a hosted character with this name. Make one with another name."),
    ("too_many_characters", "You have the most characters of this mode that the servers keep."),
    ("not_eligible", "This account has no access to hosted multiplayer."),
    ("suspended", "This account is suspended from hosted multiplayer."),
    ("season_ended", "The season is over."),
    ("season_frozen", "The season is closed at the moment."),
    ("wrong_build", "The servers run another version of PD2R. Quit the game and update PD2R in the launcher."),
    ("unauthenticated", "You are signed out. Sign in to the launcher, then start the game from there."),
    (SAVE_FOLDER, "A hosted save folder on this PC is a link or a file. Quit the game, then move it away."),
    ("wrong_folder", "The game doesn't use your hosted characters. Quit it, then start it from the launcher."),
];

/// Text from the service, fit for one line of an answer.
fn plain(text: &str) -> String {
    let line = text.chars().filter(|c| !c.is_control()).take(200);
    line.collect::<String>().trim().to_owned()
}

impl Denied {
    /// The refusal `code`; a code the launcher does not know reads as an outage.
    fn new(code: &str, status: u16) -> Self {
        let known = TEXTS.iter().find(|(c, _)| *c == code);
        let (code, text) = known.unwrap_or(&TEXTS[0]);
        let status = known.map_or(503, |_| status);
        Self {
            code,
            status,
            text: (*text).to_owned(),
        }
    }

    fn unavailable() -> Self {
        Self::new(UNAVAILABLE, 503)
    }

    /// `creating`: files were sent.
    fn answered(reply: &Reply, creating: bool) -> Self {
        let (code, reason) = wire::refusal(&reply.body);
        let known = TEXTS.iter().any(|(c, _)| *c == code);
        // Any other of these is about the very files sent: they stay refused.
        let code = match reply.status {
            400 | 413 | 422 if creating && !known => "rejected",
            _ => code.as_str(),
        };
        let mut denied = Self::new(code, reply.status);
        let reason = plain(&reason);
        if denied.code == "rejected" && !reason.is_empty() {
            denied.text = format!("{} The servers say: {reason}", denied.text);
        }
        let wanted = serde_json::from_slice::<Value>(&reply.body).unwrap_or_default();
        if let ("wrong_build", Some(build)) = (denied.code, wanted["build"].as_str()) {
            denied.text = format!("{} They need {}.", denied.text, plain(build));
        }
        denied
    }

    /// The servers never accept these bytes; any other refusal may pass.
    fn lasting(&self) -> bool {
        matches!(self.code, "rejected" | "name_taken" | "too_many_characters")
    }

    /// It is about the account or the service, so no other character fares better.
    fn general(&self) -> bool {
        let codes = [
            "unauthenticated",
            "not_eligible",
            "suspended",
            "season_ended",
            "season_frozen",
        ];
        self.code == UNAVAILABLE || codes.contains(&self.code)
    }
}

impl From<Denied> for LauncherError {
    fn from(d: Denied) -> Self {
        let code = match d.code {
            "unauthenticated" => ErrorCode::NotSignedIn,
            UNAVAILABLE => ErrorCode::AccountUnavailable,
            "season_ended" | "season_frozen" => ErrorCode::AlphaSeasonClosed,
            "not_eligible" => ErrorCode::SignInRefused,
            _ => ErrorCode::HostedRefused,
        };
        // The UI picks its words by the token before the colon.
        LauncherError::new(code, format!("{}: hosted multiplayer refused", d.code))
    }
}

fn io_err(what: &str, e: io::Error) -> LauncherError {
    let message = format!("hosted saves: {what}: {e}");
    LauncherError::new(ErrorCode::Internal, message)
}

/// Whose folder it is, without naming the account in it.
fn owner(account_id: &str) -> String {
    wire::sha256_hex(account_id.as_bytes())[..32].to_owned()
}

/// Whether the folder `dir` is there; anything else in its place is refused, so no
/// link is ever followed, renamed or written through.
fn there(dir: &Path) -> Result<bool, Denied> {
    match fs::symlink_metadata(dir) {
        Ok(m) if real_dir(&m) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        _ => Err(Denied::new(SAVE_FOLDER, 409)),
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Marker {
    owner: String,
    /// Lower-case names of the characters the servers have; any other one is new.
    known: BTreeSet<String>,
}

fn read_marker(dir: &Path) -> Option<Marker> {
    let marker: Marker = serde_json::from_slice(&fs::read(dir.join(MARKER)).ok()?).ok()?;
    let hex = marker.owner.bytes().all(|b| b.is_ascii_hexdigit());
    (hex && marker.owner.len() == 32).then_some(marker)
}

fn write_marker(dir: &Path, marker: &Marker) -> io::Result<()> {
    let bytes = serde_json::to_vec(marker).expect("plain values serialize");
    saves::replace_file(dir, MARKER, &bytes)
}

/// The characters whose `.d2s` lies in `dir`, with its path.
fn characters_in(dir: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let files = saves::list(dir)?.into_iter();
    Ok(files
        .filter_map(|(file, path)| match wire::character_stem(&file)? {
            (name, true) => Some((name.to_owned(), path)),
            _ => None,
        })
        .collect())
}

#[derive(Deserialize)]
struct Listed {
    id: String,
    name: String,
    mode: Mode,
}

/// Everything the servers have of one account, checked. Nothing on disk changed for it.
pub struct Fetched {
    account_id: String,
    files: Files,
}

/// A new character the servers refused, for the launcher's page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RefusedCharacter {
    pub character: String,
    /// Written for the player, the same words the game shows.
    pub text: String,
}

/// The hosted part of `get_alpha_league_status`, only in a build that has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostedStatus {
    pub refused: Vec<RefusedCharacter>,
}

#[derive(Default)]
struct Inner {
    /// The servers' characters by lower-case name, as of the last Play.
    roster: BTreeMap<String, (String, Mode)>,
    /// New characters not registered: the digest of what was sent, and why.
    refused: BTreeMap<String, (String, Denied)>,
    quiet_until: Option<Instant>,
}

/// The hosted save folder and its characters. One per launcher.
pub struct Hosted {
    live: PathBuf,
    rooms: Option<String>,
    /// Held across requests, so only one thread registers or replaces characters. Taken
    /// after the operation lock and before the account's, as the League's sync lock is.
    inner: Mutex<Inner>,
    /// What [`Hosted::status`] shows, and whose it is; never held across a request.
    shown: Mutex<(String, Vec<RefusedCharacter>)>,
    notify: Box<dyn Fn() + Send + Sync>,
    log: Box<dyn Fn(&str) + Send + Sync>,
}

impl Hosted {
    /// `live`: the `PD2RHosted` save folder; `rooms`: [`rooms`], `None` for a build
    /// without hosted multiplayer; `notify` and `log` as for `AlphaSync::new`.
    pub fn new(
        live: PathBuf,
        rooms: Option<String>,
        notify: Box<dyn Fn() + Send + Sync>,
        log: Box<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        Self {
            live,
            rooms,
            inner: Mutex::default(),
            shown: Mutex::default(),
            notify,
            log,
        }
    }

    pub fn available(&self) -> bool {
        self.rooms.is_some()
    }

    /// For the signed-in account only; `None` in a build without hosted multiplayer.
    pub fn status(&self, signed_in: Option<&str>) -> Option<HostedStatus> {
        self.rooms.as_ref()?;
        let shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        let mine = signed_in == Some(shown.0.as_str());
        Some(HostedStatus {
            refused: if mine { shown.1.clone() } else { Vec::new() },
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn show(&self, me: &str, inner: &Inner) {
        let refused = inner
            .refused
            .iter()
            .map(|(name, (_, why))| RefusedCharacter {
                character: name.clone(),
                text: why.text.clone(),
            });
        let now = (me.to_owned(), refused.collect());
        let mut shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        if *shown != now {
            *shown = now;
            drop(shown);
            (self.notify)();
        }
    }

    // ---- the service ----

    /// One request as `me`, never as anyone else.
    fn call(
        account: &Account,
        me: &str,
        method: Method,
        leaf: &str,
        body: Option<&Value>,
        limit: Limit,
    ) -> Result<Vec<u8>, Denied> {
        let path = HOSTED.route(&format!("hosted/{leaf}"));
        match account.send_as(me, method, &path, body, limit) {
            Ok(r) if r.status == 200 => Ok(r.body),
            Ok(r) => Err(Denied::answered(&r, leaf == "characters" && body.is_some())),
            Err(e) if e.code == ErrorCode::NotSignedIn => Err(Denied::new("unauthenticated", 401)),
            Err(_) => Err(Denied::unavailable()),
        }
    }

    fn list(account: &Account, me: &str) -> Result<Vec<Listed>, Denied> {
        #[derive(Deserialize)]
        struct List {
            characters: Vec<Listed>,
        }
        let body = Self::call(account, me, Method::Get, "characters", None, Limit::Json)?;
        let list: List = serde_json::from_slice(&body).map_err(|_| Denied::unavailable())?;
        let named = |c: &Listed| wire::character_stem(&format!("{}.d2s", c.name)).is_some();
        if !list.characters.iter().all(|c| named(c) && word(&c.id)) {
            return Err(Denied::unavailable());
        }
        Ok(list.characters)
    }

    /// The last committed files of `c`: its pair, and its mode's shared stash if any.
    fn download(account: &Account, me: &str, c: &Listed) -> Result<Files, Denied> {
        #[derive(Deserialize)]
        struct Raw {
            character: String,
            content_digest: String,
            files: BTreeMap<String, String>,
        }
        let leaf = format!("characters/{}", c.id);
        let body = Self::call(account, me, Method::Get, &leaf, None, Limit::Snapshot)?;
        let checked = || {
            let raw: Raw = serde_json::from_slice(&body).ok()?;
            let files = (raw.files.iter())
                .map(|(name, text)| Some((name.clone(), wire::decode(text)?)))
                .collect::<Option<Files>>()?;
            let own = |file: &String| match wire::character_stem(file) {
                Some((name, _)) => name == c.name,
                None => c.mode.stashes().contains(&file.as_str()),
            };
            let whole = files.contains_key(&format!("{}.d2s", c.name))
                && files.keys().all(own)
                && wire::check_set(&files, c.mode).is_ok();
            let same = raw.character == c.id && wire::content_digest(&files) == raw.content_digest;
            (whole && same).then_some(files)
        };
        checked().ok_or_else(Denied::unavailable)
    }

    fn create(account: &Account, me: &str, mode: Mode, files: &Files) -> Result<String, Denied> {
        let body = json!({"mode": mode.as_str(), "files": wire::encode(files)});
        let reply = Self::call(
            account,
            me,
            Method::Post,
            "characters",
            Some(&body),
            Limit::Json,
        )?;
        text_of(&reply, "character").ok_or_else(Denied::unavailable)
    }

    // ---- characters the game made ----

    /// Registers every whole character in `dir` that the servers don't have yet, and
    /// returns them. A refusal of one is noted for it; one about the account or the
    /// service ends it.
    fn register(
        &self,
        inner: &mut Inner,
        dir: &Path,
        account: &Account,
        me: &str,
    ) -> Result<Vec<Listed>, Denied> {
        let mut new = Vec::new();
        there(dir)?;
        // Never from a folder that is not this account's.
        let Some(mut marker) = read_marker(dir).filter(|m| m.owner == owner(me)) else {
            return Ok(new);
        };
        let found = characters_in(dir).map_err(|_| Denied::unavailable())?;
        inner
            .refused
            .retain(|name, _| found.iter().any(|(n, _)| n == name));
        for (name, path) in found {
            let key = name.to_ascii_lowercase();
            if marker.known.contains(&key) {
                continue;
            }
            // The game writes the second file only on Save and Exit.
            let side = path.with_extension("d2rl");
            let (Ok(save), Ok(side)) = (fs::read(&path), fs::read(side)) else {
                continue;
            };
            let Some(mode) = wire::save_mode(&save) else {
                continue;
            };
            let files = Files::from([
                (format!("{name}.d2s"), save),
                (format!("{name}.d2rl"), side),
            ]);
            let digest = wire::content_digest(&files);
            let before = inner.refused.get(&name);
            if before.is_some_and(|(sent, why)| *sent == digest && why.lasting()) {
                continue;
            }
            // One folder holds a name once, so it must be free in the other mode too. In
            // the same mode the service knows files it already has.
            let answer = match inner.roster.get(&key) {
                Some((_, other)) if *other != mode => Err(Denied::new("name_taken", 409)),
                _ => Self::create(account, me, mode, &files),
            };
            match answer {
                Ok(id) => {
                    inner.refused.remove(&name);
                    let had = inner.roster.insert(key.clone(), (id.clone(), mode));
                    if had.is_none() {
                        new.push(Listed { id, name, mode });
                    }
                    marker.known.insert(key);
                    write_marker(dir, &marker).map_err(|_| Denied::unavailable())?;
                    (self.log)("hosted: a new character was registered");
                }
                Err(why) if why.general() => return Err(why),
                Err(why) => {
                    if before.is_none_or(|(_, was)| was.code != why.code) {
                        (self.log)(&format!(
                            "hosted: a new character was refused: {}",
                            why.code
                        ));
                    }
                    inner.refused.insert(name, (digest, why));
                }
            }
        }
        Ok(new)
    }

    /// Registers what is new in the folder now: after the game has closed.
    pub fn register_new(&self, account: &Account, me: &str) {
        let mut inner = self.inner();
        let answer = self.register(&mut inner, &self.live, account, me);
        let passing = inner.refused.values().any(|(_, why)| !why.lasting());
        inner.quiet_until = (answer.is_err() || passing).then(|| Instant::now() + RETRY);
        self.show(me, &inner);
    }

    /// [`Hosted::register_new`] while the game runs, not again too soon after a refusal.
    fn look(&self, account: &Account, me: &str) {
        let quiet = self.inner().quiet_until;
        if quiet.is_none_or(|until| Instant::now() >= until) {
            self.register_new(account, me);
        }
    }

    // ---- the folder ----

    /// Where the folder of `owner` waits while another account's is in place.
    fn aside(&self, owner: &str) -> PathBuf {
        saves::suffixed(&self.live, &format!(".{owner}"))
    }

    /// Registers what the game made since the last Play and reads everything the
    /// servers have. No file in the save folder is replaced or moved.
    pub fn fetch(&self, account: &Account, me: &str) -> Result<Fetched, Denied> {
        let mut inner = self.inner();
        *inner = Inner::default();
        let mut listed = Vec::new();
        for c in Self::list(account, me)? {
            let key = c.name.to_ascii_lowercase();
            if inner.roster.contains_key(&key) {
                (self.log)("hosted: a name exists in both modes; only the first one is shown");
                continue;
            }
            inner.roster.insert(key, (c.id.clone(), c.mode));
            listed.push(c);
        }
        let mine = |dir: &Path| read_marker(dir).is_some_and(|m| m.owner == owner(me));
        let dir = if mine(&self.live) {
            self.live.clone()
        } else {
            self.aside(&owner(me))
        };
        let registered = self.register(&mut inner, &dir, account, me);
        self.show(me, &inner);
        listed.extend(registered?);
        let mut files = Files::new();
        for c in &listed {
            files.extend(Self::download(account, me, c)?);
        }
        Ok(Fetched {
            account_id: me.to_owned(),
            files,
        })
    }

    /// Moves a folder that another one has to make room for to a name of its own, for good.
    fn keep(&self, dir: &Path) -> Result<(), LauncherError> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let name = format!(".kept-{}", now.map_or(0, |d| d.as_millis()));
        (self.log)("hosted: a save folder in the way was moved to PD2RHosted.kept-<time>");
        fs::rename(dir, saves::suffixed(&self.live, &name))
            .map_err(|e| io_err("moving a folder out of the way", e))
    }

    /// The folder's lock, to be taken before the account's session lock.
    pub fn handoff(&self) -> Handoff<'_> {
        Handoff {
            hosted: self,
            inner: self.inner(),
        }
    }

    /// Puts the folder of `me` in place: another account's is set aside whole, and a
    /// folder nobody owns is taken over with all its characters as old ones, or kept
    /// under another name while this account's own one waits.
    fn own_folder(&self, me: &str) -> Result<Marker, LauncherError> {
        let me = owner(me);
        let (live, waiting) = (there(&self.live)?, there(&self.aside(&me))?);
        match read_marker(&self.live) {
            Some(marker) if marker.owner == me => return Ok(marker),
            Some(other) => {
                let aside = self.aside(&other.owner);
                if there(&aside)? {
                    self.keep(&aside)?;
                }
                fs::rename(&self.live, aside)
                    .map_err(|e| io_err("setting another account's folder aside", e))?;
            }
            // A game started outside the launcher made it while no folder was in place.
            None if live && waiting => self.keep(&self.live)?,
            None => {}
        }
        if waiting {
            fs::rename(self.aside(&me), &self.live)
                .map_err(|e| io_err("putting this account's folder back", e))?;
        }
        fs::create_dir_all(&self.live).map_err(|e| io_err("making the save folder", e))?;
        if let Some(marker) = read_marker(&self.live).filter(|m| m.owner == me) {
            return Ok(marker);
        }
        let found = characters_in(&self.live).map_err(|e| io_err("reading the save folder", e))?;
        Ok(Marker {
            owner: me,
            known: found.iter().map(|(n, _)| n.to_ascii_lowercase()).collect(),
        })
    }

    /// The characters in the folder as the plugin reads them: name, tab, 1 for Hardcore.
    fn characters(&self) -> io::Result<String> {
        let mut out = Vec::new();
        for (name, path) in characters_in(&self.live)? {
            // One the game is writing at this moment is left out.
            let mode = fs::read(path).ok().and_then(|save| wire::save_mode(&save));
            if let Some(mode) = mode {
                out.push(format!("{name}\t{}", u8::from(mode == Mode::Hardcore)));
            }
        }
        Ok(out.join("\n"))
    }

    /// A grant to join `room` with character `name`, for the installed release `build`.
    fn grant(&self, account: &Account, me: &str, ask: &Ask<'_>) -> Result<String, Denied> {
        let mut inner = self.inner();
        let mine = read_marker(&self.live).is_some_and(|m| m.owner == owner(me));
        if !mine || !ask.game_mod.eq_ignore_ascii_case(HOSTED.folder) {
            return Err(Denied::new("wrong_folder", 409));
        }
        let registered = self.register(&mut inner, &self.live, account, me);
        self.show(me, &inner);
        registered?;
        let key = ask.character.to_ascii_lowercase();
        let Some((id, _)) = inner.roster.get(&key) else {
            let refused = inner.refused.get(ask.character).map(|(_, why)| why.clone());
            return Err(refused.unwrap_or_else(|| Denied::new("unknown_character", 404)));
        };
        let here = |kind| {
            self.live
                .join(format!("{}.{kind}", ask.character))
                .is_file()
        };
        if !here("d2s") || !here("d2rl") {
            return Err(Denied::new("wrong_folder", 409));
        }
        let body = json!({"character": id, "room": ask.room, "generation": ask.generation,
            "build": ask.build});
        let reply = Self::call(
            account,
            me,
            Method::Post,
            "grants",
            Some(&body),
            Limit::Json,
        )?;
        let grant = text_of(&reply, "grant").filter(|g| g.len() >= 16);
        grant.ok_or_else(Denied::unavailable)
    }
}

/// What the plugin asks a grant for.
struct Ask<'a> {
    character: &'a str,
    room: &'a str,
    generation: u64,
    game_mod: &'a str,
    build: &'a str,
}

/// 1-128 letters, digits, `_` and `-`: ids and grants.
fn word(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && (text.bytes()).all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The [`word`] at `key` of a JSON answer.
fn text_of(body: &[u8], key: &str) -> Option<String> {
    let answer: Value = serde_json::from_slice(body).ok()?;
    answer[key].as_str().filter(|t| word(t)).map(str::to_owned)
}

/// [`Hosted::handoff`]: holds the folder until dropped.
pub struct Handoff<'a> {
    hosted: &'a Hosted,
    inner: MutexGuard<'a, Inner>,
}

impl Handoff<'_> {
    /// Makes the save folder match `fetched`. Call only while [`keep_closed`] holds and
    /// no game runs. New characters the servers may still accept stay; every other save
    /// file that differs moves to the backup folder. A character registered since the
    /// download, by the last game's exit, stays as it is. Stopped half-way, the next Play
    /// finishes it: the marker already names every character as the servers'.
    pub fn publish(&self, fetched: &Fetched) -> Result<(), LauncherError> {
        let live = &self.hosted.live;
        let mut marker = self.hosted.own_folder(&fetched.account_id)?;
        let marked = |e| io_err("naming the folder's owner", e);
        marker.known.extend(self.inner.roster.keys().cloned());
        write_marker(live, &marker).map_err(marked)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let backup = live
            .join(BACKUP)
            .join(now.map_or(0, |d| d.as_millis()).to_string());
        let downloaded: BTreeSet<_> = (fetched.files.keys())
            .filter_map(|file| Some(wire::character_stem(file)?.0.to_ascii_lowercase()))
            .collect();
        let mut moved = 0;
        for (file, path) in saves::list(live).map_err(|e| io_err("reading the save folder", e))? {
            let Some((name, kind)) = file.rsplit_once('.') else {
                continue;
            };
            let kind = kind.to_ascii_lowercase();
            if !["d2s", "d2rl", "d2i"].contains(&kind.as_str()) {
                continue;
            }
            let key = name.to_ascii_lowercase();
            let refused = self.inner.refused.get(name);
            let new = kind != "d2i"
                && !marker.known.contains(&key)
                && refused.is_none_or(|(_, why)| !why.lasting());
            let since = self.inner.roster.contains_key(&key) && !downloaded.contains(&key);
            let same = |want: &Vec<u8>| fs::read(&path).is_ok_and(|have| have == *want);
            if new || since || fetched.files.get(&file).is_some_and(same) {
                continue;
            }
            let aside = |e| io_err("moving a save to the backup folder", e);
            fs::create_dir_all(&backup).map_err(aside)?;
            // shortcut: backups are never pruned; prune by age once a folder grows large
            fs::rename(&path, backup.join(&file)).map_err(aside)?;
            moved += 1;
        }
        if moved > 0 {
            (self.hosted.log)(&format!("hosted: {moved} save files moved to {BACKUP}"));
        }
        for (file, bytes) in &fetched.files {
            if !live.join(file).exists() {
                saves::replace_file(live, file, bytes).map_err(|e| io_err("writing a save", e))?;
            }
        }
        marker.known = self.inner.roster.keys().cloned().collect();
        write_marker(live, &marker).map_err(marked)
    }
}

/// Opens `path` for reading; `share` is what others may do meanwhile (Windows).
fn open_shared(path: &Path, share: u32) -> io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut opts, share);
    #[cfg(not(windows))]
    let _ = share;
    opts.open(path)
}

/// Windows can't start the game from `d2r` until the returned files are dropped: it
/// opens a program to run it, and these are open for nobody else. A game that already
/// runs is not affected, so look for one after this and before replacing its files.
pub fn keep_closed(d2r: &Path) -> Result<Vec<fs::File>, LauncherError> {
    const SHARING_VIOLATION: i32 = 32;
    let mut held = Vec::new();
    for exe in ["D2RLoader.exe", "D2R.exe"] {
        let mut tries = 20; // a virus scanner reads them for a moment
        held.push(loop {
            match open_shared(&d2r.join(exe), 0) {
                Ok(file) => break file,
                Err(e) if e.raw_os_error() == Some(SHARING_VIOLATION) && tries > 0 => {
                    tries -= 1;
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => {
                    let message = format!("{exe} is in use or can't be read: {e}");
                    return Err(LauncherError::new(ErrorCode::GameRunning, message));
                }
            }
        });
    }
    Ok(held)
}

/// Opens the mod's loose `modinfo.json` files, so nobody can change where the game
/// saves until they are dropped, and checks them. Packed, the data folder's is inside
/// the MPQ that preflight checked.
pub fn hold_modinfo(d2r: &Path) -> Result<Vec<fs::File>, LauncherError> {
    const SHARE_READ: u32 = 1;
    let folder = HOSTED.folder;
    let root = d2r.join("mods").join(folder);
    let packed = root.join(format!("{folder}.mpq")).is_file();
    let paths = super::modinfo_paths_of(folder)
        .into_iter()
        .take(if packed { 1 } else { 2 });
    paths
        .map(|rel| {
            let read = || {
                let mut file = open_shared(&at(&root, &rel), SHARE_READ)?;
                let mut bytes = Vec::new();
                io::Read::read_to_end(&mut file, &mut bytes)?;
                Ok((file, bytes))
            };
            match read().map_err(|e: io::Error| io_err("reading modinfo.json", e))? {
                (file, bytes) if names_mod(folder, &bytes) => Ok(file),
                _ => Err(LauncherError::new(
                    ErrorCode::InventoryMismatch,
                    format!("{rel} does not name {folder}"),
                )),
            }
        })
        .collect()
}
