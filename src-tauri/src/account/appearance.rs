//! The account appearance snapshot from `GET /v1/account/cosmetics` (#398):
//! the legacy `genesis_footsteps` flag and its versioned successor.

use serde::Deserialize;
use serde_json::Value;

/// Looks, titles and badges this launcher knows. Anything else is ignored.
const LOOKS: [&str; 4] = [
    "genesis_footsteps",
    "angelic_footprints",
    "angelic_wings",
    "archangels_wake",
];
const TITLES: [&str; 1] = ["genesis_founder"];
const BADGES: [&str; 3] = ["member_1", "member_2", "member_3"];

/// The known rights active now. Empty means none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Appearance {
    pub looks: Vec<&'static str>,
    pub title: Option<&'static str>,
    pub badge: Option<&'static str>,
}

impl Appearance {
    pub fn has(&self, look: &str) -> bool {
        self.looks.contains(&look)
    }
}

/// The handoff value that owns nothing: signed out, offline or a failed read.
pub const NONE: &str = "null";

/// The game's `PD2R_ACCOUNT_APPEARANCE` value for a 200 `body` at `now` (#399):
/// only what [`parse`] accepts, rebuilt from the checked members so nothing else
/// in the body reaches the game. A fully valid version 1 reply in its window
/// passes whole (compact; its exact shape leaves only known members, ids and
/// integers, at most 256 looks, so it stays far below Windows' 32,767-character
/// variable limit). A valid one outside its window hands off [`NONE`]. Anything
/// else hands off the legacy flag alone, or [`NONE`] when even that is invalid.
pub fn handoff(body: &[u8], now: u64) -> String {
    let Some(legacy) = legacy(body) else {
        return NONE.to_owned();
    };
    match v1(body, legacy) {
        Some(_) => snapshot(body, now).unwrap_or_else(|| NONE.to_owned()),
        None => serde_json::json!({ "genesis_footsteps": legacy }).to_string(),
    }
}

/// A fully valid version 1 reply inside its window, rebuilt compact as
/// [`handoff`] passes it; `None` for anything else. The companion's running
/// `account` answer (#400): only this may replace the game's snapshot.
pub fn snapshot(body: &[u8], now: u64) -> Option<String> {
    let s = v1(body, legacy(body)?)?;
    if !(s.issued_at <= now && now < s.valid_until) {
        return None;
    }
    serde_json::from_slice::<Value>(body)
        .ok()
        .map(|t| t.to_string())
}

/// The legacy flag of a body that is an object with a boolean
/// `genesis_footsteps`, exactly once; `None` grants nothing. A backslash
/// anywhere means an escape, which no valid reply has and the game refuses in
/// member names.
fn legacy(body: &[u8]) -> Option<bool> {
    // Serde also accepts positional struct arrays such as [true].
    if !body.trim_ascii_start().starts_with(b"{") || body.contains(&b'\\') {
        return None;
    }
    // Ignored fields can contain invalid UTF-8 when parsed directly from bytes.
    serde_json::from_str::<Legacy>(std::str::from_utf8(body).ok()?)
        .ok()
        .map(|l| l.genesis_footsteps)
}

#[derive(Deserialize)]
struct Legacy {
    genesis_footsteps: bool,
    // Track presence, even for null, to reject a second top-level appearance.
    #[serde(rename = "appearance")]
    _appearance: Option<serde::de::IgnoredAny>,
}

/// The exact envelope of a version 1 snapshot. Duplicate keys and wrong
/// types fail here; [`shape`] has already required objects with exact keys.
#[derive(Deserialize)]
struct Envelope {
    appearance: V1,
}

#[derive(Deserialize)]
struct V1 {
    version: u64,
    #[serde(rename = "revision")]
    _revision: u64,
    issued_at: u64,
    valid_until: u64,
    looks: Vec<Entry>,
    title: Option<Entry>,
    badge: Option<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    until: Option<u64>,
}

/// `v` is an object with exactly the members `want`.
fn exact(v: &Value, want: &[&str]) -> bool {
    v.as_object()
        .is_some_and(|o| o.len() == want.len() && want.iter().all(|k| o.contains_key(*k)))
}

/// Objects all the way down, every member present, none unknown. Serde alone
/// would accept positional arrays for structs, extra members and omitted nulls.
fn shape(tree: &Value) -> bool {
    let entry = |e: &Value| exact(e, &["id", "until"]);
    let a = &tree["appearance"];
    exact(tree, &["genesis_footsteps", "appearance"])
        && exact(
            a,
            &[
                "version",
                "revision",
                "issued_at",
                "valid_until",
                "looks",
                "title",
                "badge",
            ],
        )
        && a["looks"].as_array().is_some_and(|l| l.iter().all(entry))
        && [&a["title"], &a["badge"]]
            .iter()
            .all(|e| e.is_null() || entry(e))
}

/// A fully valid version 1 snapshot, or `None` for an absent, unsupported or
/// malformed one.
fn v1(body: &[u8], legacy: bool) -> Option<V1> {
    let tree: Value = serde_json::from_slice(body).ok()?;
    if !shape(&tree) {
        return None;
    }
    let s = serde_json::from_slice::<Envelope>(body).ok()?.appearance;
    let mut ids: Vec<&str> = s.looks.iter().map(|e| e.id.as_str()).collect();
    ids.sort_unstable();
    let permanent_genesis = s
        .looks
        .iter()
        .any(|e| e.id == LOOKS[0] && e.until.is_none());
    let valid = s.version == 1
        && s.issued_at < s.valid_until
        && s.looks.len() <= 256
        && ids.windows(2).all(|p| p[0] != p[1])
        && s.looks
            .iter()
            .chain(&s.title)
            .chain(&s.badge)
            .all(Entry::valid_id)
        && permanent_genesis == legacy;
    valid.then_some(s)
}

impl Entry {
    fn valid_id(&self) -> bool {
        let b = self.id.as_bytes();
        (1..=32).contains(&b.len())
            && b[0].is_ascii_lowercase()
            && b.iter()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
    }

    fn known(&self, list: &[&'static str], now: u64) -> Option<&'static str> {
        let id = list.iter().find(|k| **k == self.id)?;
        self.until.is_none_or(|u| now < u).then_some(*id)
    }
}

/// Reads a 200 body at `now` (Unix seconds). A body that is not an object with
/// a boolean `genesis_footsteps` grants nothing. Anything but a fully valid
/// version 1 `appearance` falls back to the legacy flag alone, whatever its
/// window; a fully valid one outside `issued_at <= now < valid_until` grants
/// nothing at all.
pub fn parse(body: &[u8], now: u64) -> Appearance {
    let Some(legacy) = legacy(body) else {
        return Appearance::default();
    };
    let Some(s) = v1(body, legacy) else {
        return Appearance {
            looks: if legacy { vec![LOOKS[0]] } else { vec![] },
            ..Appearance::default()
        };
    };
    if !(s.issued_at <= now && now < s.valid_until) {
        return Appearance::default();
    }
    Appearance {
        looks: s
            .looks
            .iter()
            .filter_map(|e| e.known(&LOOKS, now))
            .collect(),
        title: s.title.as_ref().and_then(|e| e.known(&TITLES, now)),
        badge: s.badge.as_ref().and_then(|e| e.known(&BADGES, now)),
    }
}
