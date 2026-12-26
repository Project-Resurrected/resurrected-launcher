//! The local service of one hosted game (#445): its hosted-rooms plugin asks here for
//! the characters in the save folder and for grants to join a room. The game gets this
//! address and a token made for the run, never the session.
//!
//! Handover: [`HANDOVER`] beside `D2R.exe`. Line 1 is the room directory; line 2 is
//! `http://127.0.0.1:<port> <token>`. The launcher owns the file and removes it when
//! the service stops: without it the plugin does nothing.
//!
//! Requests need `Host` as in line 2, the token in `X-PD2R-Helper` and no `Origin`,
//! which a browser would send. Answers are text:
//! - `GET /v1/characters`: a line `<name><tab><1 for Hardcore, else 0>` each.
//! - `POST /v1/grant` with the form fields `character`, `room`, `generation` and
//!   `mod`: the grant.
//! - a refusal: `<code><tab><text for the player>`.

use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{word, Ask, Denied, Hosted};
use crate::account::{loopback, Account};
use crate::alpha::sync::random_hex;
use crate::alpha::sync::wire::character_stem;
use crate::contract::{ErrorCode, LauncherError};

pub const HANDOVER: &str = "pd2r-rooms.url";
const POLL: Duration = Duration::from_millis(50);
/// How often the folder is searched for a character the game has just made.
const LOOK: Duration = Duration::from_secs(3);
/// One request must have arrived by then.
const READ_TIME: Duration = Duration::from_secs(5);
const HEAD_LIMIT: usize = 8 * 1024;
const BODY_LIMIT: usize = 1024;

/// Whose game the service is for.
pub struct Run {
    pub hosted: Arc<Hosted>,
    pub account: Arc<Account>,
    pub account_id: String,
    /// [`Account::ended_sessions`] from while `account_id` was signed in: any later
    /// sign-out or switch ends the service.
    pub sessions: u64,
    /// The installed release id.
    pub build: String,
    pub d2r: PathBuf,
}

struct Shared {
    run: Run,
    /// `127.0.0.1:<port>`.
    host: String,
    token: String,
    handover: String,
    stop: AtomicBool,
}

/// A running service; dropping it ends it and removes the handover.
pub struct Service {
    shared: Arc<Shared>,
    /// Files nobody may change while the game runs.
    _held: Vec<fs::File>,
}

impl Drop for Service {
    fn drop(&mut self) {
        self.shared.end();
    }
}

/// Starts the service and writes the handover, just before the game starts. Waits for
/// neither the network nor the account, so it may run under the account's lock.
pub fn start(run: Run, held: Vec<fs::File>) -> Result<Service, LauncherError> {
    let failed = |e: io::Error| {
        let message = format!("starting the local hosted service: {e}");
        LauncherError::new(ErrorCode::Internal, message)
    };
    let (listener, _) = loopback::bind().map_err(failed)?;
    let host = listener.local_addr().map_err(failed)?.to_string();
    let token = random_hex()? + &random_hex()?;
    let rooms = run.hosted.rooms.clone().unwrap_or_default();
    let shared = Arc::new(Shared {
        handover: format!("{rooms}\nhttp://{host} {token}\n"),
        run,
        host,
        token,
        stop: AtomicBool::new(false),
    });
    let service = Service {
        shared: Arc::clone(&shared),
        _held: held,
    };
    let path = shared.run.d2r.join(HANDOVER);
    crate::state::write_atomic(&path, shared.handover.as_bytes())?;
    let looking = Arc::clone(&shared);
    std::thread::spawn(move || shared.serve(&listener));
    std::thread::spawn(move || looking.look());
    Ok(service)
}

/// Removes a handover that a launcher which ended with its game still open left in
/// `d2r`: nothing answers there any more. Only one of this build's room directory.
pub fn clear_stale(hosted: &Hosted, d2r: &Path) {
    let path = d2r.join(HANDOVER);
    let ours = |text: String| text.lines().next() == hosted.rooms.as_deref();
    if hosted.available() && fs::read_to_string(&path).is_ok_and(ours) {
        let _ = fs::remove_file(path);
    }
}

/// Equal, in a time that tells nothing about where they differ.
fn same_secret(a: &str, b: &str) -> bool {
    let differ = a.bytes().zip(b.bytes()).fold(0, |d, (a, b)| d | (a ^ b));
    a.len() == b.len() && std::hint::black_box(differ) == 0
}

impl Shared {
    fn end(&self) {
        self.stop.store(true, Ordering::SeqCst);
        // Only what this service wrote: a later game's handover is not its own.
        let path = self.run.d2r.join(HANDOVER);
        if fs::read_to_string(&path).is_ok_and(|text| text == self.handover) {
            let _ = fs::remove_file(path);
        }
    }

    /// Whether the game has closed or the account signed out.
    fn over(&self) -> bool {
        if self.run.account.ended_sessions() != self.run.sessions {
            self.end();
        }
        self.stop.load(Ordering::SeqCst)
    }

    /// Registers new characters soon after the game's Save and Exit.
    fn look(&self) {
        let mut next = Instant::now() + LOOK;
        while !self.over() {
            if Instant::now() >= next {
                self.run
                    .hosted
                    .look(&self.run.account, &self.run.account_id);
                next = Instant::now() + LOOK;
            }
            std::thread::sleep(POLL);
        }
    }

    /// Answers one request after the other: the plugin sends no two at once.
    fn serve(&self, listener: &TcpListener) {
        while !self.over() {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let answer = read(&mut stream).map_or_else(
                        || Err(malformed(400, "invalid_request")),
                        |request| self.answer(&request),
                    );
                    // Signed out meanwhile: the answer is nobody's now.
                    if !self.over() {
                        reply(&mut stream, &answer);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(POLL),
                Err(_) => std::thread::sleep(LOOK),
            }
        }
    }

    fn answer(&self, r: &Request) -> Result<String, Denied> {
        let trusted = r.header("host") == Some(self.host.as_str())
            && !r.headers.iter().any(|(name, _)| name == "origin")
            && (r.header("x-pd2r-helper")).is_some_and(|t| same_secret(t, &self.token));
        if !trusted {
            return Err(malformed(403, "forbidden"));
        }
        match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/v1/characters") => {
                (self.run.hosted.characters()).map_err(|_| Denied::unavailable())
            }
            ("POST", "/v1/grant") => {
                let invalid = || malformed(400, "invalid_request");
                let field = |name| r.field(name).ok_or_else(invalid);
                let (character, room) = (field("character")?, field("room")?);
                let (generation, game_mod) = (field("generation")?, field("mod")?);
                let named = character_stem(&format!("{character}.d2s")).is_some();
                // As large as a time in milliseconds: at most 15 digits.
                let digits = generation.bytes().all(|b| b.is_ascii_digit());
                let whole = digits && generation.len() <= 15 && !generation.starts_with('0');
                let generation = generation.parse().ok().filter(|_| whole);
                let ask = Ask {
                    character: &character,
                    room: &room,
                    generation: generation
                        .filter(|_| named && word(&room) && room.len() <= 64)
                        .ok_or_else(invalid)?,
                    game_mod: &game_mod,
                    build: &self.run.build,
                };
                self.run
                    .hosted
                    .grant(&self.run.account, &self.run.account_id, &ask)
            }
            _ => Err(malformed(404, "not_found")),
        }
    }
}

/// A refusal of a request the plugin never sends, without a text.
fn malformed(status: u16, code: &'static str) -> Denied {
    Denied {
        code,
        status,
        text: String::new(),
    }
}

struct Request {
    method: String,
    path: String,
    /// Lower-case names.
    headers: Vec<(String, String)>,
    body: String,
}

impl Request {
    /// The value of `name`, only if it is sent once.
    fn header(&self, name: &str) -> Option<&str> {
        let mut found = self.headers.iter().filter(|(n, _)| n == name);
        let first = found.next()?;
        found.next().is_none().then_some(first.1.as_str())
    }

    fn field(&self, name: &str) -> Option<String> {
        let pairs = self.body.split('&').filter_map(|pair| pair.split_once('='));
        let value = pairs.into_iter().find(|(n, _)| *n == name)?.1;
        loopback::decode(value)
    }
}

/// One HTTP/1 request within the size and time limits; `None` for anything else.
fn read(stream: &mut TcpStream) -> Option<Request> {
    stream.set_nonblocking(false).ok()?;
    stream.set_write_timeout(Some(READ_TIME)).ok()?;
    let until = Instant::now() + READ_TIME;
    let mut more = |into: &mut Vec<u8>| {
        let left = until
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())?;
        stream.set_read_timeout(Some(left)).ok()?;
        let mut buf = [0u8; 1024];
        let n = stream.read(&mut buf).ok().filter(|n| *n > 0)?;
        into.extend_from_slice(&buf[..n]);
        Some(())
    };
    let mut bytes = Vec::new();
    let end = loop {
        if let Some(at) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        if bytes.len() >= HEAD_LIMIT {
            return None;
        }
        more(&mut bytes)?;
    };
    let mut body = bytes.split_off(end + 4);
    let head = String::from_utf8(bytes).ok()?;
    let mut lines = head.trim_end().split("\r\n");
    let [method, path, version] = lines.next()?.split(' ').collect::<Vec<_>>()[..] else {
        return None;
    };
    let headers = lines
        .map(|l| l.split_once(':'))
        .map(|l| l.map(|(n, v)| (n.to_ascii_lowercase(), v.trim().to_owned())))
        .collect::<Option<Vec<_>>>()?;
    let mut request = Request {
        method: method.to_owned(),
        path: path.to_owned(),
        headers,
        body: String::new(),
    };
    let sized = request.headers.iter().any(|(n, _)| n == "content-length");
    let length = match request.header("content-length") {
        Some(n) => n.parse().ok().filter(|n| *n <= BODY_LIMIT)?,
        None if sized || method == "POST" => return None,
        None => 0,
    };
    while body.len() < length {
        more(&mut body)?;
    }
    body.truncate(length);
    request.body = String::from_utf8(body).ok()?;
    version.starts_with("HTTP/1.").then_some(request)
}

fn reply(stream: &mut TcpStream, answer: &Result<String, Denied>) {
    let (status, text) = match answer {
        Ok(text) => (200, text.clone()),
        Err(why) => (why.status, format!("{}\t{}", why.code, why.text)),
    };
    let phrase = if status == 200 { "OK" } else { "Refused" };
    let _ = write!(
        stream,
        "HTTP/1.1 {status} {phrase}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{text}\n",
        text.len() + 1
    );
    let _ = stream.flush();
}
