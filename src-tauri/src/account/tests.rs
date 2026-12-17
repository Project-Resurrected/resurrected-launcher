//! Offline tests: a disposable local HTTPS mock of the identity service, an
//! in-memory secret store and a fake browser. No real Discord or service call.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicUsize;

use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use ureq::tls::{Certificate, RootCerts};

use super::*;

/// One parsed request to the mock.
#[derive(Clone, Debug)]
pub(crate) struct Hit {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) auth: Option<String>,
    pub(crate) cookie: Option<String>,
    pub(crate) body: Value,
}

/// A mock reply. `declared_len` longer than `body` sends a truncated body.
pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) body: String,
    pub(crate) retry_after: Option<u64>,
    pub(crate) declared_len: Option<usize>,
}

impl Answer {
    pub(crate) fn new(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
            retry_after: None,
            declared_len: None,
        }
    }
}

type Handler = dyn Fn(&Hit) -> Answer + Send + Sync;

/// The mock service: `handler(hit) -> (status, json body)`.
pub(crate) struct Mock {
    base: String,
    cert: Vec<u8>,
    hits: Arc<Mutex<Vec<Hit>>>,
}

impl Mock {
    fn serve(handler: impl Fn(&Hit) -> (u16, String) + Send + Sync + 'static) -> Self {
        Self::serve_with(move |hit| {
            let (status, body) = handler(hit);
            Answer {
                retry_after: (status == 503).then_some(7),
                ..Answer::new(status, body)
            }
        })
    }

    /// Serves `handler`'s full [`Answer`]s (the Alpha sync tests, #329).
    pub(crate) fn serve_with(handler: impl Fn(&Hit) -> Answer + Send + Sync + 'static) -> Self {
        let handler: Arc<Handler> = Arc::new(handler);
        let key = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
        let cert = key.cert.der().to_vec();
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert.clone())],
                PrivatePkcs8KeyDer::from(key.signing_key.serialize_der()).into(),
            )
            .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!(
            "https://127.0.0.1:{}",
            listener.local_addr().unwrap().port()
        );
        let hits = Arc::new(Mutex::new(Vec::new()));
        let hits2 = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (config, handler, hits) = (config.clone(), handler.clone(), hits2.clone());
                std::thread::spawn(move || {
                    let conn = rustls::ServerConnection::new(config).unwrap();
                    let mut tls = rustls::StreamOwned::new(conn, stream);
                    let mut reader = BufReader::new(&mut tls);
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() {
                        return;
                    }
                    let mut parts = line.split(' ');
                    let method = parts.next().unwrap_or("").to_owned();
                    let path = parts.next().unwrap_or("").to_owned();
                    let mut headers = HashMap::new();
                    loop {
                        let mut h = String::new();
                        match reader.read_line(&mut h) {
                            Ok(0) | Err(_) => return,
                            Ok(_) if h == "\r\n" => break,
                            Ok(_) => {
                                if let Some((k, v)) = h.split_once(':') {
                                    headers.insert(k.to_ascii_lowercase(), v.trim().to_owned());
                                }
                            }
                        }
                    }
                    let len = headers
                        .get("content-length")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    let mut body = vec![0; len];
                    if reader.read_exact(&mut body).is_err() {
                        return;
                    }
                    let hit = Hit {
                        method,
                        path,
                        auth: headers.get("authorization").cloned(),
                        cookie: headers.get("cookie").cloned(),
                        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
                    };
                    hits.lock().unwrap().push(hit.clone());
                    let answer = handler(&hit);
                    let (status, text) = (answer.status, &answer.body);
                    let extra = answer
                        .retry_after
                        .map(|s| format!("Retry-After: {s}\r\n"))
                        .unwrap_or_default();
                    let _ = write!(
                        tls,
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{text}",
                        answer.declared_len.unwrap_or(text.len())
                    );
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                });
            }
        });
        Self { base, cert, hits }
    }

    pub(crate) fn service(&self) -> Service {
        let root = Certificate::from_der(&self.cert).to_owned();
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::new_with_certs(&[root]))
            .build();
        Service::with_tls(&self.base, tls).unwrap()
    }

    pub(crate) fn hits(&self, path: &str) -> Vec<Hit> {
        self.hits
            .lock()
            .unwrap()
            .iter()
            .filter(|h| h.path == path)
            .cloned()
            .collect()
    }
}

/// An in-memory store, isolated from the launcher's real credentials.
#[derive(Clone, Default)]
pub(crate) struct Memory(Arc<Mutex<Option<Vec<u8>>>>, Arc<AtomicBool>);

impl Memory {
    /// A store already holding `account_id`'s device session with `refresh_token`.
    pub(crate) fn signed_in(account_id: &str, refresh_token: &str) -> Self {
        let m = Self::default();
        *m.0.lock().unwrap() = Some(
            serde_json::to_vec(&Stored {
                account_id: account_id.to_owned(),
                refresh_token: refresh_token.to_owned(),
            })
            .unwrap(),
        );
        m
    }
}

impl Memory {
    fn stored(&self) -> Option<Stored> {
        self.0
            .lock()
            .unwrap()
            .as_ref()
            .map(|b| serde_json::from_slice(b).unwrap())
    }
}

impl SecretStore for Memory {
    fn load(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&self, secret: &[u8]) -> io::Result<()> {
        if self.1.load(Ordering::SeqCst) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        *self.0.lock().unwrap() = Some(secret.to_vec());
        Ok(())
    }
    fn clear(&self) -> io::Result<()> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

fn tokens(n: usize, expires_in: u64) -> String {
    json!({
        "account_id": "acct-1",
        "access_token": format!("access-{n}"),
        "refresh_token": format!("refresh-{n}"),
        "expires_in": expires_in,
    })
    .to_string()
}

/// A service implementing the identity contract. `redirect` receives the
/// loopback URI from `start`; refreshes rotate `refresh-n` to `refresh-n+1`.
fn identity(
    redirect: Arc<Mutex<String>>,
    alpha: Arc<Mutex<(u16, &'static str)>>,
    refresh_ok: Arc<AtomicBool>,
    slow_exchange: Arc<AtomicBool>,
) -> Mock {
    let n = Arc::new(AtomicUsize::new(1));
    let seen = Arc::new(Mutex::new(String::new()));
    Mock::serve(move |hit| match hit.path.as_str() {
        "/v1/auth/start" => {
            *seen.lock().unwrap() = hit.body["code_challenge"].as_str().unwrap().to_owned();
            *redirect.lock().unwrap() = hit.body["redirect_uri"].as_str().unwrap().to_owned();
            let url = "https://discord.com/oauth2/authorize?client_id=1&state=srv";
            (
                200,
                json!({ "authorization_url": url, "state": "st-1" }).to_string(),
            )
        }
        "/v1/auth/exchange" => {
            if slow_exchange.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(400));
            }
            let v = hit.body["code_verifier"].as_str().unwrap_or("");
            let ok = hit.body["code"] == "code-1"
                && hit.body["state"] == "st-1"
                && challenge(v) == *seen.lock().unwrap();
            if ok {
                (200, tokens(1, 900))
            } else {
                (400, "{}".into())
            }
        }
        "/v1/auth/refresh" => {
            let cur = n.load(Ordering::SeqCst);
            if refresh_ok.load(Ordering::SeqCst)
                && hit.body["refresh_token"] == format!("refresh-{cur}")
            {
                n.store(cur + 1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(100));
                (200, tokens(cur + 1, 900))
            } else if refresh_ok.load(Ordering::SeqCst) {
                (401, "{}".into())
            } else {
                (503, "{}".into())
            }
        }
        "/v1/auth/logout" => (200, String::new()),
        "/v1/alpha/access" => {
            let (status, body) = *alpha.lock().unwrap();
            (status, body.to_owned())
        }
        _ => (404, "{}".into()),
    })
}

/// A fake system browser: checks the page and plays Discord + the backend
/// callback by sending `query` to the loopback URI.
pub(crate) fn browser(
    redirect: Arc<Mutex<String>>,
    query: &'static str,
    opened: Arc<Mutex<Vec<String>>>,
) -> Browser {
    Box::new(move |url| {
        opened.lock().unwrap().push(url.to_owned());
        let target = redirect.lock().unwrap().clone();
        if !query.is_empty() {
            std::thread::spawn(move || {
                let rest = target.strip_prefix("http://").unwrap();
                let (addr, path) = rest.split_once('/').unwrap();
                let mut s = TcpStream::connect(addr).unwrap();
                write!(s, "GET /{path}?{query} HTTP/1.1\r\nHost: {addr}\r\n\r\n").unwrap();
                let mut out = String::new();
                let _ = s.read_to_string(&mut out);
            });
        }
        Ok(())
    })
}

struct World {
    mock: Mock,
    store: Memory,
    account: Account,
    alpha: Arc<Mutex<(u16, &'static str)>>,
    refresh_ok: Arc<AtomicBool>,
    slow_exchange: Arc<AtomicBool>,
    opened: Arc<Mutex<Vec<String>>>,
}

fn world(query: &'static str) -> World {
    let redirect = Arc::new(Mutex::new(String::new()));
    let alpha = Arc::new(Mutex::new((200, r#"{"eligible":true}"#)));
    let refresh_ok = Arc::new(AtomicBool::new(true));
    let slow_exchange = Arc::new(AtomicBool::new(false));
    let mock = identity(
        redirect.clone(),
        alpha.clone(),
        refresh_ok.clone(),
        slow_exchange.clone(),
    );
    let store = Memory::default();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let account = Account::new(
        Some(mock.service()),
        Box::new(store.clone()),
        browser(redirect, query, opened.clone()),
    )
    .with_timeout(Duration::from_secs(20));
    World {
        mock,
        store,
        account,
        alpha,
        refresh_ok,
        slow_exchange,
        opened,
    }
}

fn signed_in() -> World {
    let w = world("state=st-1&code=code-1");
    w.account.sign_in().unwrap();
    w
}

#[test]
fn pkce_matches_rfc_7636_and_verifiers_are_fresh() {
    assert_eq!(
        challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    let (a, b) = (verifier().unwrap(), verifier().unwrap());
    assert_ne!(a, b);
    assert!((43..=128).contains(&a.len()));
    assert!(a
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"-._~".contains(&c)));
}

#[test]
fn sign_in_exchanges_the_code_with_state_and_verifier_and_seals_only_the_refresh_token() {
    let w = signed_in();
    assert_eq!(
        w.account.status(),
        AccountStatus::SignedIn {
            account_id: "acct-1".into()
        }
    );
    let start = &w.mock.hits("/v1/auth/start")[0];
    let redirect = start.body["redirect_uri"].as_str().unwrap();
    let port: u16 = redirect
        .strip_prefix("http://127.0.0.1:")
        .and_then(|r| r.strip_suffix("/callback"))
        .unwrap()
        .parse()
        .unwrap();
    assert!(port >= 1000);
    let exchange = &w.mock.hits("/v1/auth/exchange")[0];
    assert_eq!(
        (start.method.as_str(), exchange.method.as_str()),
        ("POST", "POST")
    );
    let verifier = exchange.body["code_verifier"].as_str().unwrap();
    assert_eq!(start.body["code_challenge"], challenge(verifier));
    assert_eq!(exchange.body["state"], "st-1");
    let stored = w.store.stored().unwrap();
    assert_eq!(stored.refresh_token, "refresh-1");
    assert!(
        !String::from_utf8(w.store.0.lock().unwrap().clone().unwrap())
            .unwrap()
            .contains("access-1")
    );
    // The listener is gone after the one callback.
    assert!(TcpStream::connect(
        redirect
            .trim_start_matches("http://")
            .trim_end_matches("/callback")
    )
    .is_err());
    // The browser saw only Discord's page; the status never carries a token.
    assert!(w.opened.lock().unwrap()[0].starts_with("https://discord.com/oauth2/authorize?"));
    let status = serde_json::to_string(&w.account.status()).unwrap();
    assert!(!status.contains("refresh") && !status.contains("access-"));
}

#[test]
fn stored_session_is_reused_on_the_next_launch() {
    let w = signed_in();
    let again = Account::new(
        Some(w.mock.service()),
        Box::new(w.store.clone()),
        Box::new(|_| Ok(())),
    );
    assert!(matches!(again.status(), AccountStatus::SignedIn { .. }));
    // No access token in memory yet: the first use renews with the stored token.
    assert_eq!(again.alpha_access(), AlphaAccess::Eligible);
    assert_eq!(w.mock.hits("/v1/auth/refresh").len(), 1);
    assert_eq!(w.store.stored().unwrap().refresh_token, "refresh-2");
}

#[test]
fn declined_and_cancelled_sign_ins_store_nothing() {
    let w = world("state=st-1&error=access_denied");
    let e = w.account.sign_in().unwrap_err();
    assert_eq!(e.code, ErrorCode::Cancelled);
    assert!(w.store.stored().is_none());
    assert!(w.mock.hits("/v1/auth/exchange").is_empty());

    let w = Arc::new(world(""));
    let a = w.clone();
    let t = std::thread::spawn(move || a.account.sign_in());
    while w.account.status() != AccountStatus::SigningIn {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        w.account.sign_in().unwrap_err().code,
        ErrorCode::OperationInProgress
    );
    while w.opened.lock().unwrap().is_empty() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(w.account.cancel_sign_in());
    assert_eq!(t.join().unwrap().unwrap_err().code, ErrorCode::Cancelled);
    assert_eq!(w.account.status(), AccountStatus::SignedOut);
    assert!(!w.account.cancel_sign_in());
}

/// A cancel or sign-out while the final exchange is in flight wins: the late
/// tokens are never stored and are ended at the service (#328).
#[test]
fn a_late_exchange_never_signs_back_in_after_cancel_or_sign_out() {
    for sign_out in [false, true] {
        let w = Arc::new(world("state=st-1&code=code-1"));
        w.slow_exchange.store(true, Ordering::SeqCst);
        let a = w.clone();
        let t = std::thread::spawn(move || a.account.sign_in());
        while w.mock.hits("/v1/auth/exchange").is_empty() {
            std::thread::sleep(Duration::from_millis(10));
        }
        if sign_out {
            w.account.sign_out().unwrap();
        } else {
            assert!(w.account.cancel_sign_in());
        }
        assert_eq!(t.join().unwrap().unwrap_err().code, ErrorCode::Cancelled);
        assert_eq!(w.account.status(), AccountStatus::SignedOut);
        assert!(w.store.stored().is_none());
        assert!(w
            .mock
            .hits("/v1/auth/logout")
            .iter()
            .any(|h| h.body["refresh_token"] == "refresh-1"));
    }
}

#[test]
fn sign_in_times_out() {
    let mut w = world("state=wrong&code=code-1");
    w.account.sign_in_timeout = Duration::from_millis(500);
    let e = w.account.sign_in().unwrap_err();
    assert_eq!(
        (e.code, e.message.as_str()),
        (ErrorCode::Cancelled, "sign-in timed out")
    );
    assert!(w.store.stored().is_none());
}

#[test]
fn a_service_naming_another_page_is_never_opened() {
    for url in [
        "https://evil.example/oauth2/authorize",
        "http://discord.com/oauth2/authorize",
        "https://discord.com.evil.example/oauth2/authorize",
        "https://discord.com@evil.example/oauth2/authorize",
        "https://discord.com/oauth2/authorize/../x",
        "https://discord.com/api/other",
    ] {
        assert!(!authorize_url_ok(url), "{url}");
    }
    assert!(authorize_url_ok("https://discord.com/oauth2/authorize?a=b"));

    let opened = Arc::new(Mutex::new(Vec::new()));
    let elsewhere = "https://evil.example/";
    let mock = Mock::serve(move |_| {
        (
            200,
            json!({ "authorization_url": elsewhere, "state": "s" }).to_string(),
        )
    });
    let account = Account::new(
        Some(mock.service()),
        Box::new(Memory::default()),
        browser(Arc::default(), "", opened.clone()),
    );
    assert_eq!(
        account.sign_in().unwrap_err().code,
        ErrorCode::AccountUnavailable
    );
    assert!(opened.lock().unwrap().is_empty());
}

#[test]
fn concurrent_renewals_share_one_rotation() {
    let w = Arc::new(signed_in());
    // Expire the access token so every caller needs a renewal.
    w.account.session().as_mut().unwrap().access = None;
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let w = w.clone();
            std::thread::spawn(move || w.account.alpha_access())
        })
        .collect();
    for t in threads {
        assert_eq!(t.join().unwrap(), AlphaAccess::Eligible);
    }
    assert_eq!(w.mock.hits("/v1/auth/refresh").len(), 1);
    assert_eq!(w.store.stored().unwrap().refresh_token, "refresh-2");
    for hit in w.mock.hits("/v1/alpha/access") {
        assert_eq!(hit.auth.as_deref(), Some("Bearer access-2"));
    }
}

#[test]
fn a_rejected_access_token_is_renewed_once() {
    let w = signed_in();
    *w.alpha.lock().unwrap() = (401, "{}");
    // Still 401 after one renewal: reported, not retried forever, session kept.
    assert!(matches!(
        w.account.alpha_access(),
        AlphaAccess::Unavailable { .. }
    ));
    assert_eq!(w.mock.hits("/v1/auth/refresh").len(), 1);
    assert_eq!(w.mock.hits("/v1/alpha/access").len(), 2);
    assert!(matches!(w.account.status(), AccountStatus::SignedIn { .. }));
}

#[test]
fn losing_alpha_or_an_outage_keeps_the_global_session() {
    let w = signed_in();
    assert_eq!(w.account.alpha_access(), AlphaAccess::Eligible);
    *w.alpha.lock().unwrap() = (200, r#"{"eligible":false}"#);
    assert_eq!(w.account.alpha_access(), AlphaAccess::NotEligible);
    *w.alpha.lock().unwrap() = (503, "{}");
    assert_eq!(
        w.account.alpha_access(),
        AlphaAccess::Unavailable {
            retry_after: Some(7)
        }
    );
    // The refresh endpoint down too: still signed in, nothing erased.
    w.account.session().as_mut().unwrap().access = None;
    w.refresh_ok.store(false, Ordering::SeqCst);
    assert!(matches!(
        w.account.alpha_access(),
        AlphaAccess::Unavailable { .. }
    ));
    assert!(matches!(w.account.status(), AccountStatus::SignedIn { .. }));
    assert_eq!(w.store.stored().unwrap().refresh_token, "refresh-1");
}

#[test]
fn a_refused_session_signs_out_locally() {
    let w = signed_in();
    // Another holder rotated the token away: the service refuses ours.
    w.account.session().as_mut().unwrap().refresh_token = "refresh-old".into();
    w.account.session().as_mut().unwrap().access = None;
    assert_eq!(w.account.alpha_access(), AlphaAccess::SignedOut);
    assert_eq!(w.account.status(), AccountStatus::SignedOut);
    assert!(w.store.stored().is_none());
}

#[test]
fn sign_out_is_device_local_and_survives_an_outage() {
    let w = signed_in();
    assert_eq!(w.account.sign_out().unwrap(), AccountStatus::SignedOut);
    assert!(w.store.stored().is_none());
    assert_eq!(
        w.mock.hits("/v1/auth/logout")[0].body["refresh_token"],
        "refresh-1"
    );

    // Service unreachable: the device still forgets the session.
    let store = Memory::default();
    store
        .save(br#"{"account_id":"acct-1","refresh_token":"refresh-1"}"#)
        .unwrap();
    let dead = Service::with_tls("https://127.0.0.1:1", TlsConfig::default()).unwrap();
    let account = Account::new(Some(dead), Box::new(store.clone()), Box::new(|_| Ok(())));
    assert_eq!(account.sign_out().unwrap(), AccountStatus::SignedOut);
    assert!(store.stored().is_none());
}

#[test]
fn a_session_that_cannot_be_sealed_is_not_kept() {
    let w = world("state=st-1&code=code-1");
    w.store.1.store(true, Ordering::SeqCst);
    assert_eq!(w.account.sign_in().unwrap_err().code, ErrorCode::Internal);
    assert_eq!(w.account.status(), AccountStatus::SignedOut);
    assert_eq!(w.mock.hits("/v1/auth/logout").len(), 1);
}

#[test]
fn send_is_limited_to_account_service_paths() {
    let w = signed_in();
    for path in [
        "/v1/auth/refresh",
        "/v2/x",
        "https://evil.example/v1/x",
        "/v1/../auth/start",
        "/v1//x",
        "/v1/a b",
    ] {
        assert_eq!(
            w.account.send(Method::Get, path, None).unwrap_err().code,
            ErrorCode::InvalidRequest,
            "{path}"
        );
    }
    let reply = w
        .account
        .send(Method::Get, "/v1/alpha/access", None)
        .unwrap();
    assert_eq!(reply.status, 200);
}

#[test]
fn without_a_service_standard_needs_no_account() {
    let account = Account::new(None, Box::new(Memory::default()), Box::new(|_| Ok(())));
    assert_eq!(account.status(), AccountStatus::Unavailable);
    assert_eq!(account.alpha_access(), AlphaAccess::SignedOut);
    assert_eq!(
        account.sign_in().unwrap_err().code,
        ErrorCode::AccountUnavailable
    );
    assert_eq!(account.sign_out().unwrap(), AccountStatus::Unavailable);
}

#[test]
fn service_urls_are_https_only() {
    for bad in [
        "http://127.0.0.1:1",
        "https://",
        "https://h/path",
        "https://u@h",
        "ftp://h",
    ] {
        assert!(
            Service::with_tls(bad, TlsConfig::default()).is_err(),
            "{bad}"
        );
    }
    // The shipped launcher only accepts a public HTTPS host at build time.
    assert!(crate::catalog::public_https_host("x", "https://127.0.0.1".into()).is_err());
    assert!(crate::catalog::public_https_host("x", "http://example.com".into()).is_err());
}

#[test]
fn errors_never_carry_tokens() {
    let w = signed_in();
    w.account.session().as_mut().unwrap().access = None;
    w.refresh_ok.store(false, Ordering::SeqCst);
    let e = w
        .account
        .send(Method::Get, "/v1/alpha/access", None)
        .unwrap_err();
    let text = format!("{e} {e:?}");
    assert!(
        !text.contains("refresh-") && !text.contains("access-") && !text.contains("127.0.0.1"),
        "{text}"
    );
}

#[test]
fn send_as_is_bound_to_one_account_and_snapshot_limits_to_alpha_routes() {
    let w = signed_in();
    let e = w
        .account
        .send_as("acct-2", Method::Get, "/v1/alpha/access", None, Limit::Json)
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotSignedIn);
    assert!(
        w.mock.hits("/v1/alpha/access").is_empty(),
        "nothing sent as acct-1"
    );
    let ok = w
        .account
        .send_as("acct-1", Method::Get, "/v1/alpha/access", None, Limit::Json)
        .unwrap();
    assert_eq!(ok.status, 200);
    let e = w
        .account
        .send_as("acct-1", Method::Get, "/v1/other", None, Limit::Snapshot)
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidRequest);
}

#[test]
fn a_handoff_runs_only_as_its_account_and_holds_off_sign_out() {
    let w = signed_in();
    let ran = AtomicBool::new(false);
    let e = w
        .account
        .while_signed_in_as("acct-2", || {
            ran.store(true, Ordering::SeqCst);
            Ok(())
        })
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotSignedIn);
    assert!(
        !ran.load(Ordering::SeqCst),
        "never runs for another account"
    );

    // A sign-out that starts during the handoff waits for it to finish.
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        w.account
            .while_signed_in_as("acct-1", || {
                let out = s.spawn(|| {
                    w.account.sign_out().unwrap();
                    done.load(Ordering::SeqCst)
                });
                std::thread::sleep(Duration::from_millis(200));
                assert!(!out.is_finished(), "sign-out waited");
                done.store(true, Ordering::SeqCst);
                Ok(out)
            })
            .map(|out| assert!(out.join().unwrap(), "sign-out ran after the handoff"))
            .unwrap();
    });
    assert_eq!(w.account.status(), AccountStatus::SignedOut);
    let e = w
        .account
        .while_signed_in_as("acct-1", || Ok(()))
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::NotSignedIn);
}
