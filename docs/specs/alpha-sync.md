# Alpha League save sync (native)

Issue [#329](https://github.com/synpoox/resurrected-launcher/issues/329), part of [#325](https://github.com/synpoox/resurrected-launcher/issues/325). Code: `src-tauri/src/alpha/sync/`, `src-tauri/src/app/alpha.rs`. Profile checks: [alpha-profile.md](alpha-profile.md). Account: [project-account.md](project-account.md). UI contract: `docs/specs/alpha-play-ui.md` in #333 (held for owner approval).

Status: native layer and tests. **No command is registered** and no UI calls it until the Play UI is approved (#330 wiring, below). Standard play, its saves and its readiness are unchanged.

## Build pins

- `PROJECT_ALPHA_SEASON` (build time) is the one season this build joins. Without it, or without `PROJECT_ACCOUNT_URL`, Alpha is `unavailable` and nothing runs.
- `alpha::ALPHA_GAME_BUILDS`: D2R `3.4.95032` with on-disk `D2R.exe` PE TimeDateStamp `0x6ad81202`. Released manifests omit `pe_timestamp`, so Alpha requires this stamp itself, and the Alpha release must list that build. An unknown build refuses Alpha. Whole-file hashes are not compared (Steam and Battle.net differ). Standard keeps #285 (no stamp, no build check).
- The service's `GET /v1/alpha/access` must answer `eligible: true` with this `season`, `build` equal to the installed Alpha release id, `frozen: false` and both modes.
- `pd2r-alpha` is never listed as a product (`known_products`), so it stays out of the catalog and tray.

## Play (`Launcher::play_alpha`)

1. Signed in (`not_signed_in` otherwise), with the account service (`account_unavailable`).
2. Readiness of the installed `pd2r-alpha` record from the app's own assessment, the game build stamp, then `alpha::preflight` with that readiness and the installed Standard manifest.
3. The role and metadata check above, as the signed-in account. Selecting the mode checks nothing.
4. `AlphaSync::pull`, with no game running: recover, upload this account's pending progress (an upload that cannot go yet refuses the launch: `account_unavailable`), then `POST /v1/alpha/{season}/{mode}/launch` for Softcore and Hardcore (idempotent enrollment) and verify both before anything is written.
5. Under the operation lock, readiness again, then `AlphaSync::publish` and D2RLoader with `-mod PD2RLeague` and a fresh 32-hex `PD2R_ALPHA_RUN` in the game's environment (`GameHost::spawn_env`; a host that cannot pass it refuses). The existing exit watcher runs the final sync before it announces the exit.

## Verification before publication

Every file of both snapshots, before any write: flat names by the service's rules (`<name>.d2s`/`.d2rl`, 2-15 characters, the mode's shared stash, unique ignoring case), standard padded base64 that re-encodes to itself and is bounded before decoding, at most 1 MiB a file, 8 MiB and 24 characters a mode, complete pairs, each save's Hardcore bit matching the mode, and `content_digest` recomputed. Snapshot replies are read up to 12 MiB through `Account::send_as(.., Limit::Snapshot)`, only on `/v1/alpha/` routes; sign-in routes keep 64 KiB. A truncated, oversized or malformed reply refuses the pull and changes nothing.

## Profile isolation

- The game has one save folder, `Saved Games\Diablo II Resurrected\mods\PD2RLeague`. It belongs to one profile: (account, season, Alpha release id). Softcore and Hardcore are separate lines within it (stash name, Hardcore bit).
- Another profile parks the whole folder in launcher data (`alpha/parked/`) and the next one is staged beside the save folder and swapped in by directory rename. A crash leaves the old or the new folder; the next start finishes or rolls back the swap. Line states apply only with the swapped files.
- Files found with no owner are moved to `alpha/loose/` and never uploaded or reused. A fresh line (revision 1, no files) gets an empty folder: no game file is made.
- Before a pull replaces a mode's files, anything the server, the outbox or a kept copy does not already hold is kept in `alpha/kept/`.

## Capture and upload

- **Departure**: a `pd2r-session.json` (PD2R `docs/alpha-session-hint.md`) with this launch's run, version 1, `left`, a new generation, and a pid running under the D2R root. The set must read the same twice (2 s apart) and be complete; then the hint is read again, and a rejoin (another generation or `in-game`) abandons the capture. A half-written pair mid-session waits for exit. The hint is never synced.
- **Process exit** is the final departure: the same settled read, then upload. An incomplete set at exit is kept, not sent.
- Unchanged sets and empty sets are never sent. Committed files that vanish are a local problem (`kept_local`), never a deletion.
- **Outbox** (`alpha/outbox/`): each upload is the exact request, written atomically before it is first sent. A lost receipt resends the identical request; a later save waits as `next` and is based on that receipt. A 200 counts only when request id, content digest and revision (`base + 1`) match.
- **Retry**: 503 and 429 honour `Retry-After` (30 s without, at most 300 s); transport failures retry in 30 s; 403 keeps the upload pending (`kept_local` shown) and retries; 401 after one renewal stops until sign-in. 409 (conflict, frozen), 422 and 400 keep the local copy in `alpha/kept/`, leave the server copy alone and never resend it.
- **Account binding**: an upload is sent only with `Account::send_as` as the account that played it; another signed-in account never sends or sees it.
- **Background**: every 30 s, with no game under the root and no exit watch, the launcher recovers what a crash or tray quit left and retries due uploads of the signed-in account.

## Status (`get_alpha_league_status`, local)

`account_id` is the folder's owner. `sync` shows only to that account: `kept_local` (conflict, refusal, lost role or local problem) over `pending` (with `retry_after`) over `committed` (time of the last matching receipt). `eligible_until` is set only by an `eligible` answer for the signed-in account (300 s) and cleared on any other answer, sign-out, a lost session or another account; `standings` (both boards, top five, own characters by save name, fallen kept) show only to the owner while it is current.

## Remaining wiring for #330

- Register `app::alpha::{get_alpha_league_status, play_alpha}` and bind `get_alpha_access` to `get_alpha_access_noted` (build.rs, capabilities, `COMMANDS`, `src/api/live.ts`) once the #333 UI is approved.
- Pick the production season and service host; stage the Alpha release so the `pd2r-alpha` record exists.
- Runtime evidence in a disposable install: `PD2R_ALPHA_RUN` reaching the game through D2RLoader, the hint, saves landing in `PD2RLeague`, a second PC.
