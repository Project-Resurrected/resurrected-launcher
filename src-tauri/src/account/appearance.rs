//! The account appearance snapshot from `GET /v1/account/cosmetics` (#398):
//! the legacy `genesis_footsteps` flag and its versioned successor.

use serde::Deserialize;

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

#[derive(Deserialize)]
struct Legacy {
    genesis_footsteps: bool,
}

#[derive(Deserialize)]
struct Outer<T> {
    appearance: Option<T>,
}

#[derive(Deserialize)]
struct Window {
    version: u64,
    #[serde(rename = "revision")]
    _revision: u64,
    issued_at: u64,
    valid_until: u64,
}

#[derive(Deserialize)]
struct V1 {
    looks: Vec<Entry>,
    title: Option<Entry>,
    badge: Option<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    // deserialize_with makes `until` required: null is permanent, a missing key is malformed.
    #[serde(deserialize_with = "Option::deserialize")]
    until: Option<u64>,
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
/// a boolean `genesis_footsteps` grants nothing. An absent, malformed or
/// unsupported `appearance` falls back to the legacy flag; a version 1
/// snapshot outside `issued_at <= now < valid_until` grants nothing at all.
pub fn parse(body: &[u8], now: u64) -> Appearance {
    // Serde also accepts positional struct arrays such as [true].
    if !body.trim_ascii_start().starts_with(b"{") {
        return Appearance::default();
    }
    let Ok(legacy) = serde_json::from_slice::<Legacy>(body) else {
        return Appearance::default();
    };
    let fallback = Appearance {
        looks: if legacy.genesis_footsteps {
            vec![LOOKS[0]]
        } else {
            vec![]
        },
        ..Appearance::default()
    };
    match serde_json::from_slice::<Outer<Window>>(body) {
        Ok(Outer {
            appearance: Some(w),
        }) if w.version == 1 => {
            if !(w.issued_at <= now && now < w.valid_until) {
                return Appearance::default();
            }
        }
        _ => return fallback,
    }
    let Ok(Outer {
        appearance: Some(s),
    }) = serde_json::from_slice::<Outer<V1>>(body)
    else {
        return fallback;
    };
    let mut ids: Vec<&str> = s.looks.iter().map(|e| e.id.as_str()).collect();
    ids.sort_unstable();
    let unique = ids.windows(2).all(|p| p[0] != p[1]);
    let permanent_genesis = s
        .looks
        .iter()
        .any(|e| e.id == LOOKS[0] && e.until.is_none());
    let well_formed = s
        .looks
        .iter()
        .chain(&s.title)
        .chain(&s.badge)
        .all(Entry::valid_id);
    if !unique || !well_formed || permanent_genesis != legacy.genesis_footsteps {
        return fallback;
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
