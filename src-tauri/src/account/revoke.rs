//! Pending device sign-outs (#334).
//!
//! Sign-out forgets the session at once. The retired refresh token is kept here
//! only to send `logout` until the service confirms it, so an outage or a 429
//! cannot leave the session alive at the service. Entries live in their own
//! DPAPI file, never in the session file, and are never used to sign in, renew
//! or authorize anything: the only request made with them is `logout`.

use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{opaque, Method, SecretStore, Service, REPLY_LIMIT};

/// The first retry waits this long; each failure doubles it up to [`MAX_RETRY`].
const FIRST_RETRY: u64 = 30;
/// No wait, backoff or `Retry-After`, is ever longer than this.
pub(super) const MAX_RETRY: u64 = 60 * 60;
/// shortcut: a fixed client-side cap, since the service does not report refresh lifetimes;
/// use the service's lifetime once its contract states one.
pub(super) const GIVE_UP: u64 = 30 * 24 * 60 * 60;
/// Bounds the file: the oldest pending sign-outs go first.
const MAX_PENDING: usize = 32;

/// One sign-out still to confirm. No `Debug`, so the token cannot be formatted.
#[derive(Serialize, Deserialize)]
struct Pending {
    refresh_token: String,
    /// Unix seconds: dropped after this, the session has expired anyway.
    expires: u64,
    /// Unix seconds: not sent before this.
    due: u64,
    attempts: u32,
}

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Seconds to wait after `attempts` failures; `Retry-After` wins but is bounded too.
pub(super) fn delay(attempts: u32, retry_after: Option<u64>) -> u64 {
    let backoff = FIRST_RETRY
        .saturating_mul(1 << attempts.saturating_sub(1).min(16))
        .min(MAX_RETRY);
    retry_after.map_or(backoff, |r| r.clamp(1, MAX_RETRY))
}

/// The pending sign-outs and the worker that retries them.
pub(super) struct Revocations {
    store: Box<dyn SecretStore>,
    service: Option<Service>,
    queue: Mutex<Vec<Pending>>,
    wake: Condvar,
    /// One pass at a time; never held by sign-in, sign-out or the session.
    sending: Mutex<()>,
}

impl Revocations {
    pub fn new(service: Option<Service>, store: Box<dyn SecretStore>) -> Self {
        let queue = store
            .load()
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<Vec<Pending>>(&bytes).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|p| opaque(&p.refresh_token))
            .collect();
        Self {
            store,
            service,
            queue: Mutex::new(queue),
            wake: Condvar::new(),
            sending: Mutex::new(()),
        }
    }

    fn queue(&self) -> MutexGuard<'_, Vec<Pending>> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self, queue: &[Pending]) -> io::Result<()> {
        if queue.is_empty() {
            return self.store.clear();
        }
        self.store
            .save(&serde_json::to_vec(queue).expect("plain fields serialize"))
    }

    /// Whether `refresh_token` was signed out on this device.
    pub fn contains(&self, refresh_token: &str) -> bool {
        self.queue()
            .iter()
            .any(|p| p.refresh_token == refresh_token)
    }

    /// Queues a sign-out, due now, and wakes the worker. Sealed before it returns,
    /// so a crash right after still sends it on the next launch.
    pub fn add(&self, refresh_token: String) -> io::Result<()> {
        let now = now();
        let mut queue = self.queue();
        if !queue.iter().any(|p| p.refresh_token == refresh_token) {
            queue.push(Pending {
                refresh_token,
                expires: now + GIVE_UP,
                due: now,
                attempts: 0,
            });
        }
        let extra = queue.len().saturating_sub(MAX_PENDING);
        queue.drain(..extra);
        let saved = self.save(&queue);
        drop(queue);
        self.wake.notify_all();
        saved
    }

    /// Sends every sign-out due at `now` once. Done on 2xx, or when the service
    /// no longer knows the session (400/401/403); anything else is retried later.
    /// No lock other than its own is held during the requests.
    pub fn pass(&self, now: u64) {
        let Some(service) = &self.service else { return };
        let _one = self.sending.lock().unwrap_or_else(|e| e.into_inner());
        let due: Vec<String> = self
            .queue()
            .iter()
            .filter(|p| p.due <= now && p.expires > now)
            .map(|p| p.refresh_token.clone())
            .collect();
        let mut outcomes = Vec::with_capacity(due.len());
        for token in due {
            let reply = service.call(
                Method::Post,
                "/v1/auth/logout",
                None,
                Some(&json!({ "refresh_token": token })),
                REPLY_LIMIT,
            );
            let done = matches!(&reply, Ok(r) if matches!(r.status, 200..=299 | 400 | 401 | 403));
            outcomes.push((token, done, reply.ok().and_then(|r| r.retry_after)));
        }
        let mut queue = self.queue();
        for (token, done, retry_after) in outcomes {
            if done {
                queue.retain(|p| p.refresh_token != token);
            } else if let Some(p) = queue.iter_mut().find(|p| p.refresh_token == token) {
                p.attempts = p.attempts.saturating_add(1);
                p.due = now + delay(p.attempts, retry_after);
            }
        }
        queue.retain(|p| p.expires > now);
        // A failed write keeps the queue in memory; the old file only re-sends.
        let _ = self.save(&queue);
    }

    /// Retries until the launcher exits; sleeps until the next one is due or a new
    /// sign-out arrives. Started only when the build has a service.
    pub fn run(self: Arc<Self>) {
        loop {
            self.pass(now());
            let queue = self.queue();
            let now = now();
            let wait = queue
                .iter()
                .map(|p| p.due.min(p.expires).saturating_sub(now))
                .min()
                .unwrap_or(MAX_RETRY);
            if wait > 0 {
                let _ = self.wake.wait_timeout(queue, Duration::from_secs(wait));
            }
        }
    }
}
