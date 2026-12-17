# Alpha League save sync (native)

Issue [#329](https://github.com/synpoox/resurrected-launcher/issues/329), part of [#325](https://github.com/synpoox/resurrected-launcher/issues/325). Code: `src-tauri/src/alpha/sync/`, `src-tauri/src/app/alpha.rs`. Profile checks: [alpha-profile.md](alpha-profile.md). Account: [project-account.md](project-account.md). UI contract: `docs/specs/alpha-play-ui.md` in #333 (held for owner approval).

Status: connected to the Play UI (#330): `get_alpha_league_status`, `get_alpha_access` and `play_alpha` are registered and allowed (build.rs, `capabilities/default.json`), and `src/api/live.ts` calls them. Shipped builds pin no season and no service, so Alpha stays `unavailable` and Play refuses before any account, network or disk step. Standard play, its saves and its readiness are unchanged.

## Build pins

- `PROJECT_ALPHA_SEASON` (build time) is the one season this build joins. Without it, or without `PROJECT_ACCOUNT_URL`, Alpha is `unavailable` and nothing runs.
- `alpha::ALPHA_GAME_BUILDS`: D2R `3.4.95032` with on-disk `D2R.exe` PE TimeDateStamp `0x6ad81202`. Released manifests omit `pe_timestamp`, so Alpha requires this stamp itself, and the Alpha release must list that build. An unknown build refuses Alpha. Whole-file hashes are not compared (Steam and Battle.net differ). Standard keeps #285 (no stamp, no build check).
- The service's `GET /v1/alpha/access` must answer `eligible: true` with this `season`, `build` equal to the installed Alpha release id, `frozen: false` and both modes.
- `pd2r-alpha` is never listed as a product (`known_products`), so it stays out of the catalog and tray.

## Play (`Launcher::play_alpha`)

1. Signed in (`not_signed_in` otherwise), with the account service (`account_unavailable`). One Alpha launch at a time (`operation_in_progress`), held from here to the exit watch.
2. Readiness of the installed `pd2r-alpha` record from the app's own assessment, the game build stamp, then `alpha::preflight` with that readiness and the installed Standard manifest.
3. The role and metadata check above, as the signed-in account. Selecting the mode checks nothing.
4. `AlphaSync::pull`, with no game running and no exit watch: recover, upload this account's pending progress of this season and build (one that cannot go yet refuses the launch: `account_unavailable`; another season's or build's never blocks it), then `POST /v1/alpha/{season}/{mode}/launch` for Softcore and Hardcore (idempotent enrollment) and verify both before anything is written.
5. Under the operation lock, readiness again, then the running check again right before the folder is replaced (any exit watch, which covers a Play's loader hand-off, or a process under the root; a listing failure refuses: `game_running`), then, only while the account that pulled is still signed in (`Account::while_signed_in_as`, below), `AlphaSync::publish` and D2RLoader with `-mod PD2RLeague` and a fresh 32-hex `PD2R_ALPHA_RUN` in the game's environment (`GameHost::spawn_env`; a host that cannot pass it refuses). The existing exit watcher runs the final sync before it announces the exit. If the watch fails (the process list can't be read), it still stops the departure watcher and captures nothing; the background loop recovers once nothing runs.

**Account handoff (#330).** The pull runs outside the operation lock, so the account can sign out or switch meanwhile. Publish and spawn run inside `Account::while_signed_in_as(account_id, ..)`, which holds the session lock and then the sign-out (epoch) lock, the order a renewal takes them, and checks the session is still current: since #334 a sign-out takes only the epoch lock, so the session lock alone would not hold it off. If anyone else (or no one) is signed in, nothing is published or launched and Play answers `not_signed_in`; a sign-out, sign-in or renewal that starts during the handoff waits until the game is spawned; it never waits on the pull or a renewal, which run before the handoff. A build without the account service never hands off (`account_unavailable`). The pulled snapshots were only verified in memory, so a refused handoff publishes and launches nothing; the save folder, parked and kept copies stay as the pull left them, but the handoff's settle (#337) may already have queued a late local save in the outbox, which the next Play uploads before it pulls.

**Lock order and stale pulls (#337).** Every path takes the operation lock, then the sync lock, then the session lock, then the epoch lock, never the reverse: Play takes the sync lock (`AlphaSync::handoff`) before `while_signed_in_as`, as an upload holds sync and then takes session to send. So a capture or upload finishing as a new Play starts only delays that Play, and a sign-out never waits on it. Under those locks, before the folder is replaced, the handoff settles the save folder (no game runs) and refuses (`account_unavailable`, nothing published or launched) if this account has a pending upload of this season and build, or if either mode's committed revision moved past the pulled one: a capture or upload since the pull made the pulled bytes stale. The next Play uploads first and pulls the new revision.

## Verification before publication

Every file of both snapshots, before any write: flat names by the service's rules (`<name>.d2s`/`.d2rl`, 2-15 characters, the mode's shared stash, unique ignoring case), standard padded base64 that re-encodes to itself and is bounded before decoding, at most 1 MiB a file, 8 MiB and 24 characters a mode, complete pairs, each save's Hardcore bit matching the mode, and `content_digest` recomputed. Snapshot replies are read up to 12 MiB through `Account::send_as(.., Limit::Snapshot)`, only on `/v1/alpha/` routes; sign-in routes keep 64 KiB. A truncated, oversized or malformed reply refuses the pull and changes nothing.

## Profile isolation

- The game has one save folder, `Saved Games\Diablo II Resurrected\mods\PD2RLeague`. It belongs to one profile: (account, season, Alpha release id). Softcore and Hardcore are separate lines within it (stash name, Hardcore bit).
- Another profile parks the whole folder in launcher data (`alpha/parked/`) and the next one is staged beside the save folder and swapped in by directory rename. A crash leaves the old or the new folder; the next start finishes or rolls back the swap. Line states apply only with the swapped files.
- Files found with no owner are moved to `alpha/loose/` and never uploaded or reused. A fresh line (revision 1, no files) gets an empty folder: no game file is made.
- Before a pull replaces a mode's files, anything the server, the outbox or a kept copy does not already hold is kept in `alpha/kept/`.
- A kept copy suppresses only its own bytes on the base revision and build it was made on. After a newer head is restored, a new session that ends on identical bytes is new progress: it queues on the new base with a new request id and uploads. The rejected request is never rebased or resent; its copy stays in `alpha/kept/`.

## Capture and upload

- **Departure**: a `pd2r-session.json` (PD2R `docs/alpha-session-hint.md`) with this launch's run, version 1, `left`, a new generation, and a pid running under the D2R root. The set must read the same twice (2 s apart) and be complete; then the hint is read again, and a rejoin (another generation or `in-game`) abandons the capture. A half-written pair mid-session waits for exit. The hint is never synced.
- **Process exit** is the final departure: the same settled read, then upload. An incomplete set at exit is kept, not sent.
- Unchanged sets and empty sets are never sent. Committed files that vanish are a local problem (`kept_local`), never a deletion.
- **Outbox** (`alpha/outbox/`): each upload is the exact request, bound to the account, season and Alpha release id it was played on, written atomically before it is first sent.
- **Scope**: an upload is sent only while the service confirms its season and build (`GET /v1/alpha/access`, cached for 300 s, fetched when not current). Another season's or build's upload is never sent, never blocks a launch and stays in the outbox (`kept_local`). A 404 (the service no longer serves that season) drops the confirmation and keeps the upload; nothing goes there again until an answer confirms that season. A lost receipt resends the identical request; a later save waits as `next` and is based on that receipt. A 200 counts only when request id, content digest and revision (`base + 1`) match.
- **Retry**: 503 and 429 honour `Retry-After` (30 s without, at most 300 s); transport failures retry in 30 s; 403 keeps the upload pending (`kept_local` shown) and retries; 401 after one renewal stops until sign-in. 409 (conflict, frozen), 422 and 400 keep the local copy in `alpha/kept/`, leave the server copy alone and never resend it.
- **Account binding**: an upload is sent only with `Account::send_as` as the account that played it; another signed-in account never sends or sees it.
- **Background**: every 30 s, with no game under the root and no exit watch, the launcher recovers what a crash or tray quit left and retries due uploads of the signed-in account. Every 5 s it clears the cache on sign-out, an account switch or expiry; on startup, sign-in, a switch and every 120 s it refreshes the signed-in account's access. On startup and every 120 s (longer after a `Retry-After`) it fetches the public board (below), signed in or not. No prompt, no launch.

## Status (`get_alpha_league_status`, local)

Local only: it reads the in-memory cache and the launcher's sync files, never the network. Everything but `season` and `public_standings` is about the **signed-in account**; signed out, those fields are empty.

| Field | Value |
|---|---|
| `state` | `unavailable` (no pinned season or no account service: shipped builds) or `available` |
| `season` | this build's pinned season (`PROJECT_ALPHA_SEASON`), in every `available` answer. The service's confirmed season stays internal: it scopes uploads, and Play refuses (`game_build_unsupported`) when it differs. |
| `account_id` | the signed-in account, or `null`. Never the account whose files the save folder holds. |
| `eligible_until` | unix s until the last `eligible` answer for the signed-in account counts (300 s), or `null` |
| `sync` | the signed-in account's own progress: `kept_local` (conflict, refusal, lost role, a local problem, or an upload of another season or build kept here) over `pending` (`retry_after`) over `committed` (time of the last matching receipt) over `none` |
| `public_standings` | `{season, fetched_at, softcore, hardcore}`: the public board (top five each; rank, character, class, level, fallen), the same for every viewer, or `null` |

**Public standings** are account-free: `Account::public_standings` sends `GET /v1/alpha/standings` to the same build-time service and trust roots with no bearer, cookie, renewal or session state, so they show signed out, denied, before any play and whatever Play mode is selected. Selecting a mode makes no account call. The answer is kept only when it names this build's season, `frozen: false` and `provisional`; rows carry no ownership (a character name never implies an account) and no `mine`. The board is separate from the eligibility cache: sign-out, a switch, expiry or a refusal never touch it, and it never reveals anyone's progress.

**Public board dropped** (emits `product-state-changed`): any failure (transport, non-200, 429 or 503, malformed), a freeze, a board of another season (an old one, or a rollover past this build's pin) or one not provisional sets it to `null`; the getter also hides one older than 600 s. A `Retry-After` only lengthens the next wait, up to 300 s.

**Eligibility cleared** (each emits `product-state-changed`): sign-out, an account switch or expiry (within 5 s); a refusal (`eligible: false` or 403), an outage (transport error, 5xx, unreadable answer) or a lost session. The UI rereads the status on the event. `get_alpha_access` clears the cache on every answer but `eligible`, an outage included.

## Integration evidence (#330)

Unit tests on disposable fixtures (`src-tauri/src/app/alpha_play_tests.rs`): verified Alpha and Standard install records in one root and state store, D2R 3.4.95032 by stamp, the loopback HTTPS league mock with the real `Account` client, a fake game host, and the real `Launcher::play_alpha` from readiness and preflight to publish, spawn, departure and exit. The only test substitutes are the injected game host and the fixture loader bytes, trusted through a `#[cfg(test)]` field; release builds always check `alpha::ALPHA_LOADER`.

- Commands over the registered handler and capability ACL: status, the noting role check, signed-out board, signed-out Play and an inert build.
- Play: automatic pull of both modes, one spawn of `D2RLoader.exe -mod PD2RLeague` with a 32-hex `PD2R_ALPHA_RUN`, a second Play refused while it runs, a departure hint upload, a process-exit upload, the committed status and an untouched Standard tree and record.
- A pull held at the service while account A signs out, or signs out and B signs in: `not_signed_in`, nothing spawned, and the whole launcher data and save folder byte-identical to what the pull left.
- Restart, outage, receipt-only commits, rejoin, conflicts and second-account isolation are covered at the sync layer (`alpha/sync/tests.rs`).

## Private staging

- **Build.** Set `PROJECT_ACCOUNT_URL` and `PROJECT_ALPHA_SEASON` at build time for a private staging build only. Both unset (every shipped build) keeps Alpha inert.
- **Hidden record.** `pd2r-alpha` is never listed (`known_products`), so the catalog never offers it. The first Alpha Play with no `pd2r-alpha` record provisions it (#338, `src-tauri/src/app/alpha_install.rs`); a Play with a record never reinstalls. The record then counts only after readiness, the 3.4.95032 stamp and every preflight check pass on the player's machine.
- **Provisioning path (#338).** Play provisions when Alpha has no record and updates when its record is not the build's pinned manifest (a new pin); a Play on the pinned profile reads no staging input. A build with no pin never provisions or updates. Build pin `PROJECT_ALPHA_MANIFEST_SHA256` (0.8.1-alpha: `15288db80bc64f270682e7080141df80e1c20ddec846b5b7d879f8a2b390855e`). Inputs, placed by hand in the launcher's local data folder: `alpha/staging/manifest.json` (the staged Alpha manifest) and `alpha/staging/archive.7z` (the archive it names). Nothing is downloaded or distributed, and there is no fallback: a missing manifest or archive refuses Play with `product_not_installed`, a manifest that is not the pinned one or an archive whose copy fails its size or SHA-256 with `verification_failed`. In order, before any write: the manifest's SHA-256 against the pin (read at most 64 MiB, never through a link), then parse; product `pd2r-alpha`; a verified Standard record at the selected D2R folder and `check_release` against its manifest; the 3.4.95032 stamp; `check_access` for the signed-in account and this release id; the staged archive exists as a plain file (its content is checked only as it is copied, below). Then, reserved like an operation while no other operation (Standard's included) or recovery runs and no game runs (`operation_in_progress`, `game_running`): `install::ops::recover` on the hidden product's journal (an interrupted provisioning resolves here, since startup recovery skips unlisted products), the manifest into the metadata cache, and, unless recovery left the pinned record, `install::ops::run` with the game-aware host: Install with no Alpha record, otherwise Update from the recorded (cached) Alpha manifest. An interrupted update thus rolls back or forward, then updates. Its downloader is `Downloader::local`: it copies the staged archive beside the product root while hashing and requires the manifest's size and SHA-256 of the copy before extraction; it has no network path. A wrong archive therefore fails after the journal recovery and the cache write but before extraction, the partial copy removed and `mods/PD2RLeague` unchanged. The ordinary transaction writes only `mods/PD2RLeague` and refuses an existing unknown folder there. Then Play continues as below: readiness, stamp, preflight, access, pull and the handoff rechecks.
- **Service.** The staged release id must equal the `build` that `GET /v1/alpha/access` confirms for the pinned season.

## Remaining real gates

No real game, loader, service, Discord sign-in or second PC was used. Before inviting players:

- Distribution of the staged inputs (#338 provisions only from local files placed by hand).
- The production season and service host, and an Alpha release staged after PD2R's departure hint (the 7f90fc58 staging predates it).
- Runtime on a disposable install with the official D2RLoader 1.4.0-beta: `PD2R_ALPHA_RUN` reaching the game, the hint written in order with the saves, saves landing in `PD2RLeague`, Debug settings and extension isolation as observed at runtime, and Standard's profile unchanged.
- Live Discord sign-in, an automatic sync to the real service, and a second PC restoring the same characters.
