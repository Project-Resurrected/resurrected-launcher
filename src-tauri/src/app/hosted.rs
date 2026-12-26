//! Hosted multiplayer Play (#445): [`super::alpha`]'s steps with the [`HOSTED`] record,
//! the servers' characters instead of the League's save sync, and a local service for
//! the game's hosted-rooms plugin. Refuses at once in a build without it.

use std::sync::Arc;

use tauri::{AppHandle, Runtime, State};

use super::alpha::{check_access, signed_in};
use super::operations::{locked, Launcher};
use crate::account::companion::Companion;
use crate::account::Account;
use crate::alpha::hosted::{self, local, Hosted};
use crate::alpha::sync::AlphaSync;
use crate::alpha::HOSTED;
use crate::contract::{ErrorCode, LauncherError, RunningGame, Versioned};
use crate::game::launch;

impl Launcher {
    /// Hosted Play: sign-in, the installed hosted profile, the season and build, then
    /// the servers' characters, published with the game closed, then D2RLoader with
    /// `-mod PD2RHosted` and the local service. Shares the League's launch gate, so only
    /// one of the two starts at a time. Never falls back to another mode.
    pub fn play_hosted<R: Runtime>(
        self: &Arc<Self>,
        app: &AppHandle<R>,
        account: &Arc<Account>,
        sync: &Arc<AlphaSync>,
        hosted: &Arc<Hosted>,
    ) -> Result<RunningGame, LauncherError> {
        if !sync.available() || !hosted.available() {
            return Err(LauncherError::new(
                ErrorCode::AccountUnavailable,
                "this launcher build has no hosted multiplayer",
            ));
        }
        let account_id = signed_in(account)?;
        let Some(_launching) = sync.try_launch() else {
            return Err(LauncherError::new(
                ErrorCode::OperationInProgress,
                "Alpha League or hosted multiplayer is already starting",
            ));
        };
        let (root, manifest) = self.ready_profile(app, &HOSTED, account, sync, &account_id)?;
        let build = &manifest.release_id;
        check_access(&HOSTED, sync, account, &account_id, build)?;
        self.refuse_running_game(&root)?;
        // All of it is here before the first file on disk changes.
        let fetched = hosted.fetch(account, &account_id)?;
        let grant = account.launch_grant(&account_id);
        let companion = Companion::start(Arc::clone(account), &account_id).ok();
        let env = launch::grant_env(grant, companion.as_ref());

        let running = self.running();
        running.refuse_any()?;
        let ready = self.recheck_profile(&HOSTED, &root, build)?;
        // The folder's lock before the account's, as an upload takes them.
        let handoff = hosted.handoff();
        let sessions = account.ended_sessions();
        let mut service = None;
        let publish = || {
            // From here on Windows starts no game from this folder. One that started a
            // moment before is in the list, so it is found before any file changes.
            let closed = hosted::keep_closed(&root)?;
            self.refuse_running_game(&root)?;
            let modinfo = hosted::hold_modinfo(&root)?;
            handoff.publish(&fetched)?;
            let run = local::Run {
                hosted: Arc::clone(hosted),
                account: Arc::clone(account),
                account_id: account_id.clone(),
                sessions,
                build: build.clone(),
                d2r: root.clone(),
            };
            service = Some(local::start(run, modinfo)?);
            drop(closed);
            Ok(())
        };
        let game = self.start_profile(&HOSTED, &ready, account, &account_id, &env, publish)?;
        drop(handoff);
        // The programs were free again for the moment before our own start. Another game
        // from then has its files complete but not this service, so it is not a success.
        // Our loader cannot have started the game itself yet.
        let alone = self
            .games_under(&root)
            .is_ok_and(|g| g.iter().all(|p| p.pid == game.pid));
        let service = service.filter(|_| alone);
        let after_exit = {
            let (launcher, root) = (Arc::clone(self), root.clone());
            let (hosted, account) = (Arc::clone(hosted), Arc::clone(account));
            Box::new(move |exited: bool| {
                drop(service);
                if !exited {
                    return None;
                }
                let op = launcher.running();
                launcher.restore_held(&root);
                drop(op);
                let register = move || hosted.register_new(&account, &account_id);
                Some(Box::new(register) as Box<dyn FnOnce() + Send>)
            })
        };
        self.track_profile(app, &HOSTED, ready, &game, after_exit, companion, None)?;
        drop(running);
        if !alone {
            return Err(LauncherError::new(
                ErrorCode::GameRunning,
                "another game started at the same moment",
            ));
        }
        Ok(game)
    }

    /// At startup and on Quit: see [`local::clear_stale`].
    pub fn clear_stale_rooms(&self, hosted: &Hosted) {
        let roots = locked(&self.state).map(|s| s.preferences().locations());
        for root in roots.unwrap_or_default() {
            local::clear_stale(hosted, &root);
        }
    }
}

/// `play_hosted`: see [`Launcher::play_hosted`].
#[tauri::command]
pub async fn play_hosted<R: Runtime>(
    app: AppHandle<R>,
    launcher: State<'_, Arc<Launcher>>,
    account: State<'_, Arc<Account>>,
    sync: State<'_, Arc<AlphaSync>>,
    hosted: State<'_, Arc<Hosted>>,
) -> Result<Versioned<RunningGame>, LauncherError> {
    let (launcher, account) = (Arc::clone(&launcher), Arc::clone(&account));
    let (sync, hosted) = (Arc::clone(&sync), Arc::clone(&hosted));
    tauri::async_runtime::spawn_blocking(move || {
        launcher.play_hosted(&app, &account, &sync, &hosted)
    })
    .await
    .map_err(|e| LauncherError::new(ErrorCode::Internal, e.to_string()))?
    .map(Versioned::new)
}

#[cfg(test)]
#[path = "hosted_play_tests.rs"]
mod play_tests;
