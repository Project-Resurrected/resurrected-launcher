//! Account whispers for one League game (#405): the launcher end of the game's
//! whisper pipe (`PD2R_CHAT_PIPE`, version 1) and the worker behind it.
//!
//! The pipe only reads and writes a small local queue, so a slow service never
//! holds up the game. One worker thread does all network work as the account
//! that started the game ([`Account::send_as`]). A sign-out or switch clears the
//! queue, is told to the game once and stops the pipe. The game never gets a
//! token or an account id. Contract: docs/specs/project-account.md.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::companion::pipe;
use super::{revoke, Account, Limit, Method, Reply};
use crate::alpha::LEAGUE;
use crate::contract::{ErrorCode, LauncherError};

pub const MAX_REQUEST: usize = 4 * 1024;
pub const MAX_REPLY: usize = 16 * 1024;
/// Lines waiting for the game, and sends waiting for the service.
const MAX_LINES: usize = 64;
const MAX_SENDS: usize = 8;
/// With no stored cursor: at most this many messages, no older than this.
const FIRST_LINES: usize = 10;
const FIRST_AGE: u64 = 24 * 60 * 60;
const TEXT_BYTES: usize = 2000;
/// The least time between syncs; the service can ask for longer.
const SYNC_EVERY: u64 = 5;
const MAX_WAIT: u64 = 60 * 60;
const MAX_BACKOFF: u64 = 120;
/// A send the service does not answer is retried for this long.
const RETRY_FOR: Duration = Duration::from_secs(30);
const TICK: Duration = Duration::from_millis(250);

const SIGNED_OUT: &str = r#"{"error":"signed_out"}"#;

/// `[A-Za-z][A-Za-z0-9_-]{2,15}`: a PD2R username, one per account.
fn username(s: &str) -> bool {
    (3..=16).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphabetic()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `[A-Za-z0-9_-]{16,64}`: the game's id for one send, reused on every retry.
fn request_id(s: &str) -> bool {
    (16..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    /// Every line up to `ack` is on screen; answer the next ones.
    Poll { version: u64, ack: u64 },
    Send {
        version: u64,
        id: String,
        to: String,
        text: String,
    },
}

fn request(body: &[u8]) -> Option<Request> {
    // Serde would also read the members from an array.
    let object = body.trim_ascii_start().starts_with(b"{");
    let r: Request = (object && body.len() <= MAX_REQUEST)
        .then(|| serde_json::from_slice(body).ok())
        .flatten()?;
    let ok = match &r {
        Request::Poll { version, .. } => *version == 1,
        Request::Send {
            version,
            id,
            to,
            text,
        } => {
            *version == 1
                && request_id(id)
                && username(to)
                && (1..=TEXT_BYTES).contains(&text.len())
        }
    };
    ok.then_some(r)
}

/// One line for the game: `from` and `to` carry the other player's name.
struct Line {
    seq: u64,
    /// The service's id of a received message.
    id: Option<u64>,
    body: Value,
}

struct Outgoing {
    id: String,
    to: String,
    text: String,
    until: Instant,
}

#[derive(Default)]
struct Queue {
    seq: u64,
    lines: VecDeque<Line>,
    sends: VecDeque<Outgoing>,
    /// Ids of the last sends taken, so a repeated request is not sent twice.
    taken: VecDeque<String>,
    /// The signed-in account is no longer this game's.
    ended: bool,
    /// The game was answered [`SIGNED_OUT`].
    told: bool,
    wake: bool,
}

impl Queue {
    fn push(&mut self, id: Option<u64>, kind: &str, name: Option<&str>, text: &str) {
        self.seq += 1;
        let mut body = json!({ "seq": self.seq, "kind": kind, "text": text });
        if let Some(n) = name {
            body["name"] = json!(n);
        }
        self.lines.push_back(Line {
            seq: self.seq,
            id,
            body,
        });
    }

    fn end(&mut self) {
        self.lines.clear();
        self.sends.clear();
        self.taken.clear();
        self.ended = true;
    }
}

struct Shared {
    account: Arc<Account>,
    account_id: String,
    /// [`Account::ended_sessions`] at the start: any later end ends this too.
    signed_in_at: u64,
    queue: Mutex<Queue>,
    wake: Condvar,
    stop: Arc<AtomicBool>,
}

impl Shared {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Never waits for the network: only the count of ended sessions.
    fn signed_out(&self) -> bool {
        self.account.ended_sessions() != self.signed_in_at
    }

    /// The pipe's answer: local memory only.
    fn answer(&self, body: &[u8]) -> String {
        let Some(req) = request(body) else {
            return r#"{"error":"bad_request"}"#.to_owned();
        };
        let mut q = self.queue();
        if q.ended || self.signed_out() {
            q.end();
            q.told = true;
            return SIGNED_OUT.to_owned();
        }
        match req {
            Request::Poll { ack, .. } => {
                while q.lines.front().is_some_and(|l| l.seq <= ack) {
                    q.lines.pop_front();
                }
                let mut out = r#"{"lines":["#.to_owned();
                for l in &q.lines {
                    let line = l.body.to_string();
                    if out.len() + line.len() + 3 > MAX_REPLY {
                        break;
                    }
                    if !out.ends_with('[') {
                        out.push(',');
                    }
                    out.push_str(&line);
                }
                out + "]}"
            }
            Request::Send { id, to, text, .. } => {
                if !q.taken.contains(&id) {
                    if q.sends.len() >= MAX_SENDS {
                        return r#"{"error":"busy"}"#.to_owned();
                    }
                    if q.taken.len() >= 4 * MAX_SENDS {
                        q.taken.pop_front();
                    }
                    q.taken.push_back(id.clone());
                    q.sends.push_back(Outgoing {
                        id,
                        to,
                        text,
                        until: Instant::now() + RETRY_FOR,
                    });
                    q.wake = true;
                    self.wake.notify_all();
                }
                r#"{"ok":true}"#.to_owned()
            }
        }
    }
}

#[derive(Deserialize)]
struct Message {
    id: u64,
    with: String,
    from_me: bool,
    text: String,
    sent: u64,
}

#[derive(Deserialize)]
struct Synced {
    store: String,
    last: u64,
    messages: Vec<Message>,
    more: bool,
    next_in: u64,
}

/// The newest message shown in game, and the message store its id belongs to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Cursor {
    store: String,
    last: u64,
}

/// Held while the cursor file is read and written: the last launch's worker can
/// still be finishing when the next one starts.
static CURSORS: Mutex<()> = Mutex::new(());

fn cursors(file: &PathBuf) -> BTreeMap<String, Cursor> {
    std::fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn error_code(body: &[u8]) -> String {
    #[derive(Deserialize)]
    struct Refused {
        error: String,
    }
    serde_json::from_slice::<Refused>(body).map_or_else(|_| String::new(), |r| r.error)
}

/// Why a whisper to `to` was not sent, for the player.
fn refusal(code: &str, to: &str, retry_after: Option<u64>) -> String {
    match code {
        "username_required" => "Choose a PD2R username on the website before you whisper.".into(),
        "unknown_recipient" => format!(
            "No player has the PD2R username {to}. Character and Discord names don't work here."
        ),
        "not_enrolled" => {
            "Your account is not in this League season yet. Save and exit once, then try again."
                .into()
        }
        "suspended" => "Your account is suspended from whispers.".into(),
        "unauthenticated" => "Sign in to the launcher again to whisper.".into(),
        "season_ended" => "This League season has ended. Whispers are off.".into(),
        "invalid_text" | "too_large" => {
            "That whisper cannot be sent. Use plain text, up to 500 characters.".into()
        }
        "rate_limited" => {
            let when = match retry_after {
                None => "later".to_owned(),
                Some(s @ 0..120) => format!("in {} seconds", s.max(1)),
                Some(s @ 120..7200) => format!("in {} minutes", s.div_ceil(60)),
                Some(s) => format!("in {} hours", s.div_ceil(3600)),
            };
            format!("You have sent too many whispers. Not sent to {to}. Try again {when}.")
        }
        _ => format!("Your whisper to {to} was not sent."),
    }
}

/// Up to a second, so many launchers never sync in step.
fn jitter() -> Duration {
    let mut b = [0u8; 1];
    let _ = getrandom::fill(&mut b);
    Duration::from_millis(u64::from(b[0]) * 4)
}

/// Seconds to wait after `fails` failures in a row (429, 503, no answer).
fn backoff(fails: u32, first: u64, retry_after: Option<u64>) -> u64 {
    (first << fails.min(6))
        .min(MAX_BACKOFF)
        .max(retry_after.unwrap_or(0))
        .min(MAX_WAIT)
}

struct Worker {
    shared: Arc<Shared>,
    in_game: Box<dyn Fn() -> bool + Send>,
    file: PathBuf,
    /// The newest message taken from the service, shown or not.
    cursor: Option<Cursor>,
    /// What `file` holds for this account.
    saved: Option<Cursor>,
    sync_fails: u32,
    send_fails: u32,
}

impl Worker {
    fn new(shared: Arc<Shared>, in_game: Box<dyn Fn() -> bool + Send>, file: PathBuf) -> Self {
        let saved = cursors(&file).remove(&shared.account_id);
        Self {
            shared,
            in_game,
            file,
            cursor: saved.clone(),
            saved,
            sync_fails: 0,
            send_fails: 0,
        }
    }

    fn post(&self, path: &str, body: &Value) -> Result<Reply, LauncherError> {
        let s = &self.shared;
        s.account
            .send_as(&s.account_id, Method::Post, path, Some(body), Limit::Json)
    }

    /// One heartbeat and its new messages; returns when the next is due.
    fn sync(&mut self) -> Duration {
        loop {
            let c = self.cursor.as_ref();
            let body = json!({ "store": c.map(|c| &c.store), "after": c.map(|c| c.last), "in_game": true });
            let reply = self.post(&LEAGUE.route("market/sync"), &body);
            let (synced, retry_after) = match reply {
                Err(e) if e.code == ErrorCode::NotSignedIn => {
                    self.shared.queue().end();
                    return Duration::ZERO;
                }
                Ok(r) if r.status == 200 => (serde_json::from_slice::<Synced>(&r.body).ok(), None),
                Ok(r) => (None, r.retry_after),
                Err(_) => (None, None),
            };
            let Some(s) = synced else {
                let wait = backoff(self.sync_fails, 2 * SYNC_EVERY, retry_after);
                self.sync_fails += 1;
                return Duration::from_secs(wait) + jitter();
            };
            self.sync_fails = 0;
            let (more, next_in) = (s.more, s.next_in);
            if !self.take(s, revoke::now()) || !more || self.shared.stop.load(Ordering::SeqCst) {
                return Duration::from_secs(next_in.clamp(SYNC_EVERY, MAX_WAIT)) + jitter();
            }
        }
    }

    /// Queues the received messages of one page; `false` when the page did not
    /// move the cursor or some of it must wait for the game to catch up.
    fn take(&mut self, s: Synced, now: u64) -> bool {
        let shared = Arc::clone(&self.shared);
        let mut q = shared.queue();
        if q.ended || shared.signed_out() {
            q.end();
            return false;
        }
        let known = self.cursor.take().filter(|c| c.store == s.store);
        let before = known.as_ref().map(|c| c.last);
        let mut received: Vec<Message> = s
            .messages
            .into_iter()
            .filter(|m| !m.from_me && before.is_none_or(|b| m.id > b))
            .filter(|m| username(&m.with) && (1..=TEXT_BYTES).contains(&m.text.len()))
            .collect();
        received.sort_by_key(|m| m.id);
        if known.is_none() {
            // No cursor, or the store was replaced: the newest page, cut short.
            q.lines.retain(|l| l.id.is_none());
            received.retain(|m| m.sent.saturating_add(FIRST_AGE) >= now);
            received.drain(..received.len().saturating_sub(FIRST_LINES));
        }
        let mut last = s.last.max(before.unwrap_or(0));
        let mut all = before != Some(last);
        for m in received {
            if q.lines.len() >= MAX_LINES {
                // Left at the service: the next sync asks for it again.
                last = m.id - 1;
                all = false;
                break;
            }
            q.push(Some(m.id), "from", Some(&m.with), &m.text);
        }
        self.cursor = Some(Cursor {
            store: s.store,
            last,
        });
        all
    }

    /// Stores the newest message the game has shown, or passed over.
    fn save(&mut self) {
        let mut shown = {
            let q = self.shared.queue();
            let Some(c) = self.cursor.as_ref().filter(|_| !q.ended) else {
                return;
            };
            let waiting = q.lines.iter().find_map(|l| l.id);
            Cursor {
                store: c.store.clone(),
                last: waiting.map_or(c.last, |id| id - 1),
            }
        };
        // `saved` can be ahead only after a merge with another launch's cursor.
        let done = |s: &Cursor| s.store == shown.store && s.last >= shown.last;
        if self.saved.as_ref().is_some_and(done) {
            return;
        }
        let _file = CURSORS.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = cursors(&self.file);
        // A later launch may have stored more meanwhile: never move it back, nor
        // return to a message store it has already left.
        if let Some(c) = all.get(&self.shared.account_id) {
            let ours = self.saved.as_ref().is_some_and(|s| s.store == c.store);
            if c.store == shown.store {
                shown.last = shown.last.max(c.last);
            } else if !ours {
                return;
            }
        }
        all.insert(self.shared.account_id.clone(), shown.clone());
        let bytes = serde_json::to_vec(&all).expect("serializable");
        // A failed write is tried again on the next tick; at worst lines repeat.
        if crate::state::write_atomic(&self.file, &bytes).is_ok() {
            self.saved = Some(shown);
        }
    }

    /// Sends the oldest queued whisper once; returns how long to wait before the
    /// next try. A retry carries the same id, so it can never arrive twice.
    fn send(&mut self) -> Duration {
        let (body, to, until) = {
            let q = self.shared.queue();
            match q.sends.front() {
                // Its answer is a line too: it waits until the game has room for it.
                Some(o) if q.lines.len() < MAX_LINES => (
                    json!({ "request_id": o.id, "to": o.to, "text": o.text }),
                    o.to.clone(),
                    o.until,
                ),
                _ => return Duration::ZERO,
            }
        };
        let text = body["text"].as_str().unwrap_or_default();
        let line = match self.post(&LEAGUE.route("market/send"), &body) {
            Err(e) if e.code == ErrorCode::NotSignedIn => {
                self.shared.queue().end();
                return Duration::ZERO;
            }
            Ok(r) if r.status == 200 => {
                #[derive(Deserialize)]
                struct Sent {
                    message: Message,
                }
                // The name as its owner writes it.
                let name = serde_json::from_slice::<Sent>(&r.body)
                    .map(|s| s.message.with)
                    .ok()
                    .filter(|n| username(n));
                Ok(name.unwrap_or(to))
            }
            // A first 429 is final. After an unanswered try the whisper may already
            // be stored, so a 429 then says nothing about it: try again.
            Ok(r) if r.status < 500 && !(r.status == 429 && self.send_fails > 0) => {
                Err(refusal(&error_code(&r.body), &to, r.retry_after))
            }
            unanswered => {
                let after = unanswered.ok().and_then(|r| r.retry_after);
                let wait = Duration::from_secs(backoff(self.send_fails, 2, after));
                if Instant::now() + wait < until {
                    self.send_fails += 1;
                    return wait;
                }
                Err(format!(
                    "Whispers are not available right now. Your whisper to {to} may not have arrived."
                ))
            }
        };
        self.send_fails = 0;
        let mut q = self.shared.queue();
        if q.sends.pop_front().is_some() {
            match line {
                Ok(name) => q.push(None, "to", Some(&name), text),
                Err(note) => q.push(None, "note", None, &note),
            }
        }
        Duration::ZERO
    }

    fn run(mut self) {
        let (mut next_sync, mut next_send) = (Instant::now(), Instant::now());
        loop {
            {
                let (mut q, _) = self
                    .shared
                    .wake
                    .wait_timeout_while(self.shared.queue(), TICK, |q| !q.wake)
                    .unwrap_or_else(|e| e.into_inner());
                q.wake = false;
                if self.shared.signed_out() {
                    q.end();
                }
                if q.ended {
                    break;
                }
            }
            self.save();
            if self.shared.stop.load(Ordering::SeqCst) {
                return;
            }
            if Instant::now() >= next_send && !self.shared.queue().sends.is_empty() {
                next_send = Instant::now() + self.send();
            }
            if Instant::now() >= next_sync {
                next_sync = Instant::now()
                    + if (self.in_game)() {
                        self.sync()
                    } else {
                        Duration::from_secs(1)
                    };
            }
        }
        // Signed out: tell the game once, let it read that, then close the pipe.
        while !self.shared.stop.load(Ordering::SeqCst) && !self.shared.queue().told {
            std::thread::sleep(TICK);
        }
        std::thread::sleep(Duration::from_secs(1));
        self.shared.stop.store(true, Ordering::SeqCst);
    }
}

/// A running whisper pipe: it lives until this is dropped or the account signs out.
pub struct Whispers {
    name: String,
    shared: Arc<Shared>,
    pipe: Option<JoinHandle<()>>,
}

impl Whispers {
    /// Opens a fresh pipe for one League game of `account_id`. `in_game` tells
    /// whether that game is in a game now; only then does it sync and count as
    /// present. `file` keeps the last message shown, per account.
    pub fn start(
        account: Arc<Account>,
        account_id: &str,
        in_game: impl Fn() -> bool + Send + 'static,
        file: PathBuf,
    ) -> Result<Self, LauncherError> {
        // Counted before the check, so a sign-out in between is never missed.
        let signed_in_at = account.ended_sessions();
        account.while_signed_in_as(account_id, || Ok(()))?;
        let name = format!("pd2r-chat-{}", crate::alpha::sync::random_hex()?);
        let shared = Arc::new(Shared {
            account,
            account_id: account_id.to_owned(),
            signed_in_at,
            queue: Mutex::default(),
            wake: Condvar::new(),
            stop: Arc::default(),
        });
        let s = Arc::clone(&shared);
        let limits = (MAX_REQUEST, MAX_REPLY);
        let pipe = pipe::serve(&name, limits, Arc::clone(&shared.stop), move |body| {
            s.answer(&body)
        })
        .map_err(|e| LauncherError::new(ErrorCode::Internal, format!("whisper pipe: {e}")))?;
        let worker = Worker::new(Arc::clone(&shared), Box::new(in_game), file);
        std::thread::spawn(move || worker.run());
        Ok(Self {
            name,
            shared,
            pipe: Some(pipe),
        })
    }

    /// The pipe's name, without the `\\.\pipe\` prefix.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for Whispers {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.pipe.take() {
            let _ = t.join();
        }
        // Not joined: a request in flight must not hold up the exit upload. The
        // worker saves the last line shown and ends after it.
        self.shared.queue().wake = true;
        self.shared.wake.notify_all();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::account::tests::{samples, Answer, SAMPLE_TIME};
    use crate::alpha::sync::tests::World;

    const STORE: &str = "0123456789abcdef0123456789abcdef";
    const NOW: u64 = 1_798_000_500;
    const ID: &str = "AAAAAAAAAAAAAAAA";
    const SYNC: &str = "/v1/projects/pd2r/market/sync";
    const SEND: &str = "/v1/projects/pd2r/market/send";
    /// The service contract's own examples for the launcher routes.
    const SYNCED: &str = r#"{"store":"0123456789abcdef0123456789abcdef","last":8,"messages":[{"id":8,"with":"ExampleSeller","from_me":false,"text":"Sure, join my game.","sent":1798000408,"listing":null}],"more":false,"next_in":5}"#;
    const SENT: &str = r#"{"store":"0123456789abcdef0123456789abcdef","message":{"id":9,"with":"ExampleSeller","from_me":true,"text":"On my way.","sent":1798000409,"listing":null}}"#;

    struct Rig {
        w: World,
        account: Arc<Account>,
        worker: Worker,
    }

    fn rig() -> Rig {
        let w = World::new();
        let account = Arc::new(w.account("a"));
        let worker = worker(&w, &account);
        Rig { w, account, worker }
    }

    fn worker(w: &World, account: &Arc<Account>) -> Worker {
        let shared = Arc::new(Shared {
            account: Arc::clone(account),
            account_id: "a".into(),
            signed_in_at: account.ended_sessions(),
            queue: Mutex::default(),
            wake: Condvar::new(),
            stop: Arc::default(),
        });
        Worker::new(
            shared,
            Box::new(|| true),
            w.dir_path().join("whispers.json"),
        )
    }

    fn message(id: u64, text: &str) -> Message {
        Message {
            id,
            with: "Bob".into(),
            from_me: false,
            text: text.into(),
            sent: NOW - 1,
        }
    }

    fn page(store: &str, messages: Vec<Message>) -> Synced {
        Synced {
            store: store.into(),
            last: messages.iter().map(|m| m.id).max().unwrap_or(0),
            messages,
            more: false,
            next_in: 5,
        }
    }

    impl Rig {
        fn force(&self, path: &str, status: u16, body: &str) {
            self.w
                .force(&format!("POST {path}"), Answer::new(status, body));
        }
        fn ask(&self, body: Value) -> Value {
            serde_json::from_str(&self.worker.shared.answer(body.to_string().as_bytes())).unwrap()
        }
        fn poll(&self, ack: u64) -> Vec<Value> {
            let got = self.ask(json!({"op": "poll", "version": 1, "ack": ack}));
            got["lines"].as_array().expect("lines").clone()
        }
        fn whisper(&self, id: &str, text: &str) -> Value {
            self.ask(
                json!({"op": "send", "version": 1, "id": id, "to": "exampleseller", "text": text}),
            )
        }
        fn note(&self) -> String {
            let l = self.poll(0).pop().unwrap();
            assert_eq!(l["kind"], "note");
            l["text"].as_str().unwrap().to_owned()
        }
    }

    #[test]
    fn only_the_exact_requests_are_read() {
        let send = |to: &str, text: &str| {
            json!({"op": "send", "version": 1, "id": ID, "to": to, "text": text}).to_string()
        };
        assert_eq!(
            request(br#"{"op":"poll","version":1,"ack":0}"#),
            Some(Request::Poll { version: 1, ack: 0 })
        );
        // Ordinary JSON escapes are read: quotes and backslashes are text.
        let Some(Request::Send { text, .. }) = request(send("Bob", r#"a "b" \ é"#).as_bytes())
        else {
            panic!("a send")
        };
        assert_eq!(text, r#"a "b" \ é"#);
        assert!(request(send("Bob", &"x".repeat(TEXT_BYTES)).as_bytes()).is_some());
        for bad in [
            r#"{"op":"poll","version":2,"ack":0}"#.to_owned(),
            r#"{"op":"poll","version":1}"#.to_owned(),
            r#"{"op":"poll","version":1,"ack":-1}"#.to_owned(),
            r#"{"op":"poll","version":1,"ack":0,"x":1}"#.to_owned(),
            r#"{"op":"poll","version":1,"ack":0,"ack":0}"#.to_owned(),
            r#"{"op":"quit","version":1}"#.to_owned(),
            r#"["poll",1,0]"#.to_owned(),
            "{".to_owned(),
            send("no", "x"),
            send("1Bob", "x"),
            send("Bob Smith", "x"),
            send("Bob", ""),
            send("Bob", &"x".repeat(TEXT_BYTES + 1)),
            send("Bob", "x").replace(ID, "short"),
            format!("{}{}", send("Bob", "x"), " ".repeat(MAX_REQUEST)),
        ] {
            assert_eq!(request(bad.as_bytes()), None, "{bad}");
        }
    }

    /// The contract's sync example reaches the game; the cursor is stored only
    /// once the game says the line is on screen.
    #[test]
    fn a_received_line_moves_the_cursor_once_shown() {
        let mut r = rig();
        r.worker.cursor = Some(Cursor {
            store: STORE.into(),
            last: 7,
        });
        r.worker.saved.clone_from(&r.worker.cursor);
        r.force(SYNC, 200, SYNCED);
        let wait = r.worker.sync();
        assert!(wait >= Duration::from_secs(5) && wait < Duration::from_millis(6100));
        let hit = &r.w.mock.hits(SYNC)[0];
        assert_eq!(
            hit.body,
            json!({"store": STORE, "after": 7, "in_game": true})
        );
        assert_eq!(hit.auth.as_deref(), Some("Bearer at-a"));
        let line = json!({"seq": 1, "kind": "from", "name": "ExampleSeller", "text": "Sure, join my game."});
        // The same line again until it is acknowledged.
        assert_eq!([r.poll(0), r.poll(0)].concat(), [line.clone(), line]);
        r.worker.save();
        assert_eq!(r.worker.saved.as_ref().unwrap().last, 7);
        assert!(r.poll(1).is_empty());
        r.worker.save();
        // The next game starts after it.
        let next = worker(&r.w, &r.account);
        assert_eq!(next.cursor.unwrap().last, 8);
    }

    #[test]
    fn without_a_cursor_only_ten_recent_lines_show() {
        let mut r = rig();
        let mut all: Vec<_> = (1..=20).map(|i| message(i, &format!("m{i}"))).collect();
        all[18].from_me = true;
        for m in &mut all[..12] {
            m.sent = NOW - FIRST_AGE - 1;
        }
        r.worker.take(page(STORE, all), NOW);
        let ids = |r: &Rig| -> Vec<String> {
            let text = |l: &Value| l["text"].as_str().unwrap().to_owned();
            r.poll(0).iter().map(text).collect()
        };
        assert_eq!(ids(&r), ["m13", "m14", "m15", "m16", "m17", "m18", "m20"]);
        // Another store: the cursor and the lines from the old one are dropped.
        let many = (1..=15).map(|i| message(i, &format!("n{i}"))).collect();
        r.worker.take(page(&"f".repeat(32), many), NOW);
        assert_eq!(ids(&r)[..2], ["n6", "n7"]);
        assert_eq!(ids(&r).len(), 10);
        assert_eq!(r.worker.cursor.as_ref().unwrap().store, "f".repeat(32));
        r.poll(99);
        r.worker.save();
        assert_eq!(cursors(&r.worker.file)["a"].last, 15);
    }

    /// A game that does not read leaves the rest at the service, in order.
    #[test]
    fn the_queue_and_each_reply_are_bounded() {
        let mut r = rig();
        r.worker.cursor = Some(Cursor {
            store: STORE.into(),
            last: 0,
        });
        let quotes = "\"".repeat(TEXT_BYTES);
        let many = |from: u64| page(STORE, (from..=100).map(|i| message(i, &quotes)).collect());
        assert!(!r.worker.take(many(1), NOW));
        let queued = MAX_LINES as u64;
        assert_eq!(r.worker.shared.queue().lines.len(), MAX_LINES);
        assert_eq!(r.worker.cursor.as_ref().unwrap().last, queued);
        let mut ack = 0;
        while ack < queued {
            let body = json!({"op": "poll", "version": 1, "ack": ack}).to_string();
            let got = r.worker.shared.answer(body.as_bytes());
            assert!(got.len() <= MAX_REPLY);
            let got: Value = serde_json::from_str(&got).unwrap();
            let lines = got["lines"].as_array().unwrap();
            assert_eq!(lines[0]["seq"], ack + 1);
            ack += lines.len() as u64;
        }
        r.poll(ack);
        assert!(r.worker.take(many(queued + 1), NOW));
        assert_eq!(r.worker.cursor.as_ref().unwrap().last, 100);

        for i in 0..MAX_SENDS {
            assert_eq!(r.whisper(&format!("{ID}{i}"), "x"), json!({"ok": true}));
        }
        assert_eq!(r.whisper("anotherRequestId", "x"), json!({"error": "busy"}));
        // The same id again is the same whisper, also with a full queue.
        assert_eq!(r.whisper(&format!("{ID}0"), "x"), json!({"ok": true}));
        assert_eq!(r.worker.shared.queue().sends.len(), MAX_SENDS);
    }

    #[test]
    fn a_send_is_retried_with_its_own_id_then_confirmed() {
        let mut r = rig();
        r.whisper(ID, r#"On "my" \ way."#);
        r.force(SEND, 503, r#"{"error":"busy"}"#);
        assert_eq!(r.worker.send(), Duration::from_secs(2));
        assert!(r.poll(0).is_empty(), "nothing is said while it is retried");
        r.force(SEND, 200, SENT);
        assert_eq!(r.worker.send(), Duration::ZERO);
        let hits = r.w.mock.hits(SEND);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].body, hits[1].body);
        assert_eq!(
            hits[0].body,
            json!({"request_id": ID, "to": "exampleseller", "text": r#"On "my" \ way."#})
        );
        assert_eq!(
            r.poll(0),
            [json!({"seq": 1, "kind": "to", "name": "ExampleSeller", "text": r#"On "my" \ way."#})]
        );
        // Out of time: one line, and the queue moves on.
        r.whisper("BBBBBBBBBBBBBBBB", "x");
        r.worker.shared.queue().sends[0].until = Instant::now();
        r.force(SEND, 503, r#"{"error":"unavailable"}"#);
        r.worker.send();
        assert!(r
            .note()
            .starts_with("Whispers are not available right now."));
        assert!(r.worker.shared.queue().sends.is_empty());
    }

    #[test]
    fn each_refusal_is_one_plain_line() {
        let mut r = rig();
        for (i, (status, code, want)) in [
            (
                403,
                "username_required",
                "Choose a PD2R username on the website before you whisper.",
            ),
            (
                404,
                "unknown_recipient",
                "No player has the PD2R username exampleseller. Character and Discord names don't work here.",
            ),
            (
                403,
                "not_enrolled",
                "Your account is not in this League season",
            ),
            (403, "suspended", "Your account is suspended"),
            (429, "rate_limited", "You have sent too many whispers."),
            (400, "invalid_text", "That whisper cannot be sent."),
            (
                409,
                "request_conflict",
                "Your whisper to exampleseller was not sent.",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            r.whisper(&format!("{ID}{i}"), "x");
            r.force(SEND, status, &json!({ "error": code }).to_string());
            assert_eq!(r.worker.send(), Duration::ZERO);
            assert!(r.note().starts_with(want), "{code}: {}", r.note());
        }
        let limited = |s| refusal("rate_limited", "Bob", s);
        assert!(limited(Some(9)).ends_with("in 9 seconds."));
        assert!(limited(Some(121)).ends_with("in 3 minutes."));
        assert!(limited(Some(7201)).ends_with("in 3 hours."));
        assert!(limited(None).ends_with("later."));
    }

    #[test]
    fn a_busy_service_slows_the_syncs() {
        let mut r = rig();
        for want in [10, 20, 40, 80, 120, 120] {
            r.force(SYNC, 503, r#"{"error":"busy"}"#);
            let got = r.worker.sync();
            assert!(got >= Duration::from_secs(want) && got < Duration::from_secs(want + 2));
        }
        assert_eq!(backoff(0, 10, Some(300)), 300);
        assert_eq!(backoff(9, 10, Some(u64::MAX)), MAX_WAIT);
        r.force(
            SYNC,
            200,
            &SYNCED.replace("\"next_in\":5", "\"next_in\":60"),
        );
        assert!(r.worker.sync() >= Duration::from_secs(60));
        r.force(SYNC, 200, SYNCED);
        assert!(r.worker.sync() < Duration::from_secs(7), "recovered");
    }

    /// Signed out or switched, also while a sync is in flight: the queue is gone,
    /// the game hears it, and nothing goes out as anyone else.
    #[test]
    fn a_sign_out_or_switch_ends_it() {
        for switch in [false, true] {
            let mut r = rig();
            r.worker.take(page(STORE, vec![message(1, "private")]), NOW);
            r.whisper(ID, "x");
            r.force(SYNC, 200, SYNCED);
            let (entered, release) = r.w.hold(SYNC);
            let account = Arc::clone(&r.account);
            let signing = std::thread::spawn(move || {
                entered.recv_timeout(Duration::from_secs(30)).unwrap();
                account.sign_out().unwrap();
                if switch {
                    account.sign_in().unwrap();
                }
                release.send(()).unwrap();
            });
            r.worker.sync();
            signing.join().unwrap();
            let poll = json!({"op": "poll", "version": 1, "ack": 0});
            assert_eq!(r.ask(poll), json!({"error": "signed_out"}));
            assert_eq!(r.whisper(ID, "x"), json!({"error": "signed_out"}));
            let q = r.worker.shared.queue();
            assert!(q.lines.is_empty() && q.sends.is_empty() && q.told);
            drop(q);
            r.worker.send();
            assert!(r.w.mock.hits(SEND).is_empty());
            let again =
                Whispers::start(Arc::clone(&r.account), "a", || true, r.worker.file.clone());
            assert!(again.is_err(), "never for an account not signed in");
        }
    }

    /// The service ended A's session: B signing in on this PC must never let A's
    /// still-running game read what is queued for A.
    #[test]
    fn a_session_the_service_ends_ends_it_too() {
        let r = rig();
        r.worker
            .shared
            .queue()
            .push(Some(1), "from", Some("Bob"), "private");
        r.w.force("POST /v1/auth/refresh", Answer::new(401, "{}"));
        // Any part of the launcher can be the one to find out.
        let e = r
            .account
            .send(Method::Get, "/v1/projects/pd2r/access", None);
        assert_eq!(e.unwrap_err().code, ErrorCode::NotSignedIn);
        r.account.sign_in().unwrap();
        let poll = json!({"op": "poll", "version": 1, "ack": 0});
        assert_eq!(r.ask(poll), json!({"error": "signed_out"}));
        assert!(r.worker.shared.queue().lines.is_empty());
    }

    #[test]
    fn a_limit_on_a_retry_is_not_a_refusal() {
        let mut r = rig();
        r.whisper(ID, "x");
        r.force(SEND, 503, r#"{"error":"busy"}"#);
        r.worker.send();
        r.force(SEND, 429, r#"{"error":"rate_limited"}"#);
        assert_eq!(r.worker.send(), Duration::from_secs(4));
        assert!(r.poll(0).is_empty());
        r.force(SEND, 200, SENT);
        r.worker.send();
        assert_eq!(r.poll(0)[0]["kind"], "to");
    }

    #[test]
    fn confirmations_and_notes_count_as_lines() {
        let mut r = rig();
        for _ in 0..MAX_LINES {
            r.worker.shared.queue().push(None, "note", None, "x");
        }
        r.whisper(ID, "x");
        r.worker.send();
        assert!(r.w.mock.hits(SEND).is_empty(), "waits for room");
        r.poll(1);
        r.force(SEND, 200, SENT);
        r.worker.send();
        let q = r.worker.shared.queue();
        assert_eq!((q.lines.len(), q.sends.len()), (MAX_LINES, 0));
    }

    #[test]
    fn a_leftover_worker_never_moves_the_cursor_back() {
        let at = |store: &str, last| {
            Some(Cursor {
                store: store.into(),
                last,
            })
        };
        let mut old = rig();
        let stored = |r: &Rig| cursors(&r.worker.file).remove("a");
        old.worker.cursor = at(STORE, 5);
        old.worker.save();
        let mut next = worker(&old.w, &old.account);
        next.cursor = at(STORE, 9);
        next.save();
        old.worker.cursor = at(STORE, 7);
        old.worker.save();
        assert_eq!(stored(&old), at(STORE, 9));
        // It may still move it on, and the running game goes on from there.
        old.worker.cursor = at(STORE, 11);
        old.worker.save();
        next.cursor = at(STORE, 10);
        next.save();
        assert_eq!(stored(&old), at(STORE, 11));
        // The running game changed to another store: the old one stays gone.
        let other = "f".repeat(32);
        next.cursor = at(&other, 2);
        next.save();
        old.worker.cursor = at(STORE, 12);
        old.worker.save();
        assert_eq!(stored(&old), at(&other, 2));
    }

    /// Over the real local pipe: a whisper goes out and is confirmed while the
    /// service holds a request, nothing syncs outside a game, and a sign-out is
    /// told once before the pipe closes.
    #[cfg(windows)]
    #[test]
    fn the_pipe_never_waits_and_syncs_only_in_game() {
        use crate::account::companion::tests::over_pipe;
        let w = World::new();
        let account = Arc::new(w.account("a"));
        let playing = Arc::new(AtomicBool::new(false));
        let p = Arc::clone(&playing);
        let file = w.dir_path().join("whispers.json");
        let in_game = move || p.load(Ordering::SeqCst);
        let chat = Whispers::start(Arc::clone(&account), "a", in_game, file).unwrap();
        let name = chat.name().to_owned();
        assert!(name.strip_prefix("pd2r-chat-").unwrap().len() == 32);
        let poll = || {
            let got = over_pipe(&name, br#"{"op":"poll","version":1,"ack":0}"#).unwrap();
            serde_json::from_slice::<Value>(&got).unwrap()
        };
        let until = |what: &str, done: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(20);
            while !done() {
                assert!(Instant::now() < end, "{what}");
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        w.force(&format!("POST {SEND}"), Answer::new(200, SENT));
        let (entered, release) = w.hold(SEND);
        let send = json!({"op": "send", "version": 1, "id": ID, "to": "ExampleSeller", "text": "On my way."});
        over_pipe(&name, send.to_string().as_bytes()).unwrap();
        entered.recv_timeout(Duration::from_secs(20)).unwrap();
        let asked = Instant::now();
        assert_eq!(
            poll(),
            json!({"lines": []}),
            "answered while the service hangs"
        );
        assert!(asked.elapsed() < Duration::from_secs(1));
        release.send(()).unwrap();
        until("the confirmation", &|| poll()["lines"][0]["kind"] == "to");
        std::thread::sleep(Duration::from_millis(1500));
        assert!(w.mock.hits(SYNC).is_empty(), "no presence outside a game");
        w.force(&format!("POST {SYNC}"), Answer::new(200, SYNCED));
        playing.store(true, Ordering::SeqCst);
        until("the first sync", &|| w.mock.hits(SYNC).len() == 1);
        // Larger than one request: no answer.
        assert!(over_pipe(&name, &[b' '; MAX_REQUEST + 1]).map_or(true, |r| r.is_empty()));
        account.sign_out().unwrap();
        assert_eq!(poll(), json!({"error": "signed_out"}));
        until("the pipe to close", &|| over_pipe(&name, b"{}").is_err());
        drop(chat);
    }

    /// The League service's own answers (#423), through the real sync and send.
    #[test]
    fn the_whisper_service_samples_are_read() {
        samples("market.json", |s| {
            let first = s.take("sync-first");
            let store = first.body["store"].as_str().unwrap().to_owned();
            let at = |last| {
                let store = store.clone();
                Some(Cursor { store, last })
            };
            let take_it =
                |seq| json!({"seq": seq, "kind": "from", "name": "Bob", "text": "I'll take it"});

            let mut r = rig();
            let empty = s.take("sync-empty");
            r.w.sample(&empty);
            assert!(r.worker.sync() < Duration::from_secs(7));
            assert_eq!(r.w.mock.hits(SYNC)[0].body, empty.sent);
            assert_eq!((r.worker.cursor.clone(), r.poll(0)), (at(0), vec![]));
            // Only what came after the cursor, and never the player's own line.
            r.worker.cursor = at(1);
            r.w.sample(&s.take("sync-after"));
            r.worker.sync();
            assert_eq!(
                (r.worker.cursor.clone(), r.poll(0)),
                (at(2), vec![take_it(1)])
            );
            r.w.all_sent();
            // Without a cursor the messages must be recent, so on the samples' clock.
            let mut r = rig();
            let page = serde_json::from_str(&first.answer().body).unwrap();
            assert!(r.worker.take(page, SAMPLE_TIME));
            assert_eq!(
                (r.worker.cursor.clone(), r.poll(0)),
                (at(2), vec![take_it(1)])
            );
            for name in ["sync-unauthenticated", "sync-busy", "sync-unavailable"] {
                let mut r = rig();
                r.w.sample(&s.take(name));
                assert!(r.worker.sync() >= Duration::from_secs(10), "{name}");
                r.w.all_sent();
                assert!(r.poll(0).is_empty(), "{name}");
            }

            const RETRIED: &str = "Whispers are not available right now.";
            for (name, want) in [
                ("sent", ""),
                (
                    "send-not-enrolled",
                    "Your account is not in this League season yet.",
                ),
                (
                    "send-username-required",
                    "Choose a PD2R username on the website",
                ),
                ("send-request-reused", "Your whisper to Bob was not sent."),
                (
                    "send-unknown-recipient",
                    "No player has the PD2R username Nobody.",
                ),
                ("send-invalid-text", "That whisper cannot be sent."),
                ("send-invalid-request", "Your whisper to Bob was not sent."),
                (
                    "send-unauthenticated",
                    "Sign in to the launcher again to whisper.",
                ),
                ("send-suspended", "Your account is suspended from whispers."),
                (
                    "send-rate-limited",
                    "You have sent too many whispers. Not sent to Bob. Try again in 10 seconds.",
                ),
                ("send-too-large", "That whisper cannot be sent."),
                ("send-busy", RETRIED),
                ("send-unavailable", RETRIED),
            ] {
                let s = s.take(name);
                let mut r = rig();
                // Two samples answer a request the launcher never sends.
                let sent = |key: &str, or: &str| s.sent[key].as_str().unwrap_or(or).to_owned();
                let ask = json!({"request_id": sent("request_id", ID), "to": sent("to", "Bob"),
                    "text": sent("text", "hi")});
                r.ask(
                    json!({"op": "send", "version": 1, "id": ask["request_id"], "to": ask["to"],
                    "text": ask["text"]}),
                );
                r.w.sample(&s);
                if want == RETRIED {
                    assert_eq!(r.worker.send(), Duration::from_secs(2), "{name}");
                    assert!(r.poll(0).is_empty(), "{name}");
                    r.worker.shared.queue().sends[0].until = Instant::now();
                    r.w.sample(&s);
                }
                assert_eq!(r.worker.send(), Duration::ZERO, "{name}");
                r.w.all_sent();
                assert_eq!(r.w.mock.hits(SEND)[0].body, ask, "{name}");
                if want.is_empty() {
                    // Sent to "bob"; the owner writes it "Bob".
                    let line = json!({"seq": 1, "kind": "to", "name": "Bob", "text": ask["text"]});
                    assert_eq!(r.poll(0), [line]);
                } else {
                    assert!(r.note().starts_with(want), "{name}: {}", r.note());
                }
            }
        });
    }
}
