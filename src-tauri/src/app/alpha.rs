//! Alpha League Play and automatic save sync (#329) on the existing launch and
//! exit-watch lifecycle. Native only: the commands here are not registered and
//! have no ACL entry until the Play UI (#328, #330) is approved; nothing changes
//! for Standard.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Runtime, State};

use super::game::Tracked;
use super::operations::{locked, Launcher};
use super::winapi::ProcessHandle;
use crate::account::{Account, AccountStatus, AlphaAccess};
use crate::alpha::sync::{random_hex, read_hint, AlphaSync, LeagueStatus};
use crate::alpha::{self, Refusal, ALPHA_PRODUCT, STANDARD_PRODUCT};
use crate::contract::{ErrorCode, LauncherError, ProductId, RunningGame, Versioned};
use crate::game::{launch, read_ahead};

/// How often a running Alpha game's departure hint is read.
const HINT_POLL: Duration = Duration::from_secs(2);
/// How often pending uploads are retried and crash leftovers recovered.
const RETRY_POLL: Duration = Duration::from_secs(30);

fn refused(r: Refusal) -> LauncherError {
    let code = match &r {
        Refusal::GameBuildUnsupported(_) => ErrorCode::GameBuildUnsupported,
        Refusal::LoaderUnsupported(_) => ErrorCode::LoaderNotReady,
        Refusal::NotReady(_) => ErrorCode::ProductNotInstalled,
        Refusal::Io(_) => ErrorCode::Internal,
        _ => ErrorCode::InventoryMismatch,
    };
    LauncherError::new(code, format!("Alpha League refused: {r:?}"))
}

fn signed_in(account: &Account) -> Result<String, LauncherError> {
    match account.status() {
        AccountStatus::SignedIn { account_id } => Ok(account_id),
        AccountStatus::Unavailable => Err(LauncherError::new(
            ErrorCode::AccountUnavailable,
            "this build has no account service",
        )),
        _ => Err(LauncherError::new(ErrorCode::NotSignedIn, "not signed in")),
    }
}

impl Launcher {
    /// Alpha League Play: sign-in, readiness of the internal `pd2r-alpha` record,
    /// the Alpha game build, preflight (#326), the role, season and build, then
    /// recovery, upload, pull and an isolated profile, then D2RLoader with
    /// `-mod PD2RLeague` and a fresh `PD2R_ALPHA_RUN`. Never falls back to
    /// Standard. Errors: `not_signed_in`, `account_unavailable`, or another code.
    pub fn play_alpha<R: Runtime>(
        self: &Arc<Self>,
        app: &AppHandle<R>,
        account: &Arc<Account>,
        sync: &Arc<AlphaSync>,
    ) -> Result<RunningGame, LauncherError> {
        if !sync.available() {
            return Err(LauncherError::new(
                ErrorCode::AccountUnavailable,
                "this launcher build cannot launch Alpha League",
            ));
        }
        let account_id = signed_in(account)?;
        let product = ProductId(ALPHA_PRODUCT.to_owned());
        // Checked without the operation lock: preflight hashes and the network are slow.
        let (root, alpha_manifest) = self.alpha_ready(&product)?;
        sync.check_access(account, &account_id, &alpha_manifest.release_id)?;
        if !self.games_under(&root)?.is_empty() {
            return Err(LauncherError::new(
                ErrorCode::GameRunning,
                "a game is running",
            ));
        }
        let pulled = sync.pull(account, &account_id, &alpha_manifest.release_id)?;
        // Publication and spawn under the operation lock, like Play.
        let running = self.running();
        running.refuse_any()?;
        let a = self.assess(&product)?;
        if let Some(code) = a.readiness.play_refusal() {
            return Err(LauncherError::new(
                code,
                format!("not playable: {:?}", a.readiness),
            ));
        }
        let (Some(location), Some(installed)) = (a.location, a.installed) else {
            return Err(LauncherError::new(
                ErrorCode::ProductNotInstalled,
                "Alpha League is not installed",
            ));
        };
        if installed.manifest.release_id != alpha_manifest.release_id || location.path != root {
            return Err(LauncherError::new(
                ErrorCode::InvalidRequest,
                "the Alpha install changed; try again",
            ));
        }
        sync.publish(&pulled)?;
        let run = random_hex()?;
        let env = [("PD2R_ALPHA_RUN".to_owned(), run.clone())];
        let game = launch::play_env(
            &location,
            &installed.manifest,
            &a.readiness,
            &*self.game,
            &env,
        )
        .map_err(|e| match e.code {
            ErrorCode::Internal => LauncherError::new(ErrorCode::GameRunning, e.message),
            _ => e,
        })?;
        let alive = Arc::new(AtomicBool::new(true));
        let after_exit: Box<dyn FnOnce() + Send> = {
            let (sync, account, alive) = (Arc::clone(sync), Arc::clone(account), alive.clone());
            Box::new(move || {
                alive.store(false, Ordering::SeqCst);
                // Process exit is the final departure: settle, queue, upload.
                let _ = sync.capture(None);
                sync.flush(&account);
                sync.refresh_standings(&account);
            })
        };
        let mut tracked = Tracked {
            product: product.clone(),
            started: Instant::now(),
            process: ProcessHandle::open(game.pid),
            read_ahead: None,
            after_exit: Some(after_exit),
        };
        locked(&self.startup)?.remove(&product);
        let launcher = Arc::clone(self);
        tracked.read_ahead =
            read_ahead::start(location.path.clone(), installed.manifest, move |line| {
                launcher.log(&line);
            });
        self.watch_exit(app, location.path.clone(), Some(tracked));
        drop(running);
        self.watch_departures(root, run, alive, Arc::clone(account), Arc::clone(sync));
        Ok(game)
    }

    /// The Alpha install's root and manifest once readiness, the game build and
    /// preflight pass.
    fn alpha_ready(
        &self,
        product: &ProductId,
    ) -> Result<(PathBuf, crate::catalog::ReleaseManifest), LauncherError> {
        let a = self.assess(product)?;
        if let Some(code) = a.readiness.play_refusal() {
            return Err(LauncherError::new(
                code,
                format!("not playable: {:?}", a.readiness),
            ));
        }
        let (Some(location), Some(installed)) = (a.location, a.installed) else {
            return Err(LauncherError::new(
                ErrorCode::ProductNotInstalled,
                "Alpha League is not installed",
            ));
        };
        if a.mod_missing {
            return Err(LauncherError::new(
                ErrorCode::ProductNotInstalled,
                "Alpha League is not installed",
            ));
        }
        let standard = {
            let mut state = locked(&self.state)?;
            let record = state
                .installed_release(&ProductId(STANDARD_PRODUCT.to_owned()))
                .cloned()
                .ok_or_else(|| {
                    LauncherError::new(ErrorCode::ProductNotInstalled, "Standard is not installed")
                })?;
            self.releases.installed(&mut state, &record)?
        };
        alpha::check_game_build(&location.path, &installed.manifest).map_err(refused)?;
        alpha::preflight(
            &location.path,
            &installed.manifest,
            &standard.manifest,
            &a.readiness,
            &self.state,
        )
        .map_err(refused)?;
        Ok((location.path, installed.manifest))
    }

    /// While `alive`: a `left` hint of this run, from a game process now running
    /// under `root`, with a new generation, settles and uploads the save set. A
    /// rejoin before it settles abandons that capture.
    fn watch_departures(
        self: &Arc<Self>,
        root: PathBuf,
        run: String,
        alive: Arc<AtomicBool>,
        account: Arc<Account>,
        sync: Arc<AlphaSync>,
    ) {
        let launcher = Arc::clone(self);
        std::thread::spawn(move || {
            let live = sync.save_folder().to_path_buf();
            let mut handled = 0;
            while alive.load(Ordering::SeqCst) {
                std::thread::sleep(HINT_POLL);
                let Some(h) = read_hint(&live, &run).filter(|h| h.left() && h.generation > handled)
                else {
                    continue;
                };
                let ours = launcher
                    .games_under(&root)
                    .is_ok_and(|g| g.iter().any(|p| p.pid == h.pid));
                if !ours || !alive.load(Ordering::SeqCst) {
                    continue;
                }
                handled = h.generation;
                let still = |live: &Path| {
                    read_hint(live, &run).is_some_and(|n| n.left() && n.generation == h.generation)
                };
                if sync.capture(Some(&|| still(&live))).is_ok() {
                    sync.flush(&account);
                    sync.refresh_standings(&account);
                }
            }
        });
    }

    /// Background recovery and retry: every [`RETRY_POLL`], with no game under the
    /// selected root and no exit watch running, recovers what a crash or tray quit
    /// left and uploads due progress of the signed-in account. Runs until exit.
    pub fn run_alpha_sync(self: &Arc<Self>, account: Arc<Account>, sync: Arc<AlphaSync>) {
        if !sync.available() {
            return;
        }
        let launcher = Arc::clone(self);
        std::thread::spawn(move || loop {
            {
                let _running = launcher.running();
                let root = locked(&launcher.state)
                    .ok()
                    .and_then(|s| s.preferences().d2r_location.clone());
                let idle = launcher.exit_watches.load(Ordering::SeqCst) == 0
                    && root.is_some_and(|r| launcher.games_under(&r).is_ok_and(|g| g.is_empty()));
                if idle {
                    let _ = sync.recover();
                }
            }
            if matches!(account.status(), AccountStatus::SignedIn { .. }) {
                sync.flush(&account);
            }
            std::thread::sleep(RETRY_POLL);
        });
    }
}

/// `get_alpha_league_status` (#330, not registered yet): local only, no network,
/// no access check; another account sees no progress or standings.
#[tauri::command]
pub fn get_alpha_league_status(
    account: State<'_, Arc<Account>>,
    sync: State<'_, Arc<AlphaSync>>,
) -> Versioned<LeagueStatus> {
    let me = match account.status() {
        AccountStatus::SignedIn { account_id } => Some(account_id),
        _ => None,
    };
    Versioned::new(sync.status(me.as_deref()))
}

/// The role check that also feeds the eligibility cache (#330 binds
/// `get_alpha_access` to this): only `eligible` for the signed-in account sets it.
#[tauri::command]
pub async fn get_alpha_access_noted(
    account: State<'_, Arc<Account>>,
    sync: State<'_, Arc<AlphaSync>>,
) -> Result<Versioned<AlphaAccess>, LauncherError> {
    let (account, sync) = (Arc::clone(&account), Arc::clone(&sync));
    tauri::async_runtime::spawn_blocking(move || {
        let me = signed_in(&account).ok();
        let access = account.alpha_access();
        match &access {
            AlphaAccess::Eligible => sync.note_access(me.as_deref(), true),
            AlphaAccess::Unavailable { .. } => {}
            _ => sync.note_access(None, false),
        }
        Versioned::new(access)
    })
    .await
    .map_err(|e| LauncherError::new(ErrorCode::Internal, e.to_string()))
}

/// `play_alpha` (#330, not registered yet): see [`Launcher::play_alpha`].
#[tauri::command]
pub async fn play_alpha<R: Runtime>(
    app: AppHandle<R>,
    launcher: State<'_, Arc<Launcher>>,
    account: State<'_, Arc<Account>>,
    sync: State<'_, Arc<AlphaSync>>,
) -> Result<Versioned<RunningGame>, LauncherError> {
    let (launcher, account, sync) = (
        Arc::clone(&launcher),
        Arc::clone(&account),
        Arc::clone(&sync),
    );
    tauri::async_runtime::spawn_blocking(move || launcher.play_alpha(&app, &account, &sync))
        .await
        .map_err(|e| LauncherError::new(ErrorCode::Internal, e.to_string()))?
        .map(Versioned::new)
}
