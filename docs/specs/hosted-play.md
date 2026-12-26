# Hosted multiplayer Play

Spec for #445: playing characters that the servers own, in rooms on dedicated servers. The launcher downloads the
characters, starts the game in a profile of its own, and proves the player's identity to the servers. Creating,
browsing and joining rooms are the game's own screens, from PD2R's hosted-rooms plugin.

## Build setting

`PROJECT_HOSTED_ROOMS` (build time) is the public HTTPS address of the room directory. Hosted multiplayer also needs
`PROJECT_ACCOUNT_URL` and `PROJECT_ALPHA_SEASON`. `release.yml` does not pass the setting, so an ordinary build has no
hosted multiplayer: `get_alpha_league_status` has no `hosted`, the UI shows nothing, `play_hosted` refuses at once, and
no file is read or written for it.

## Profile

The second record, `HOSTED`, in `src-tauri/src/alpha/league.rs`:

| | |
| --- | --- |
| Mod folder | `mods/PD2RHosted`, made from the verified Standard release like [League's](alpha-profile.md) |
| Save folder | `PD2RHosted`, by the profile's own `modinfo.json` |
| Installed as | `pd2r-hosted`, a hidden product. It keeps League's release ID, because the service approves one build per season |
| Release must ship | `d2rloader/plugins/pd2r-hosted-rooms.dll` and the `Rooms`, `Notice` and `Characters` layouts as managed files. Without them Play is refused before anything is written |

Standard and League folders, saves and records are never touched. Global plugins and patches are held aside as for League.

## Play

`Launcher::play_hosted`, in this order. A refusal at any step starts nothing and never falls back to another mode.

1. Signed in, no other League or hosted Play starting, and the profile installed or updated from Standard.
2. The service says that the account has access, the season runs, and its `build` is the installed release.
3. New characters in the save folder are registered. Then all of the account's characters are downloaded and checked: ID,
   name, mode, file set and digest. Nothing on disk has changed yet, so an unreachable service changes nothing.
4. With the account still signed in, `D2RLoader.exe` and `D2R.exe` are opened so that Windows cannot start them. A game that
   started earlier is found now and refuses Play.
5. The save folder is made to match the servers, and the local service and its handover file are set up. Then the programs are
   released and the launcher starts the game.
6. The running games are listed once more. A game that someone else started in that last moment has complete files but not this
   service: Play ends with "quit the game" and the service stops.

### Lock times

- Play holds the operation lock while it waits for the save folder. The last game's exit may still be registering characters there, up
  to 30 seconds for each request that gets no answer. No install or other Play starts meanwhile.
- Step 4 holds the account's session lock. A program that something else has open, such as a virus scanner, is tried for 2 seconds, so
  about 4 seconds for both. A sign-out waits that long.

### Save folder

- **The servers' copy always wins.** A local file that differs, or that the servers don't have, moves to
  `pd2r-hosted-backup/<time>/` in the save folder. Nothing is deleted. Settings files stay.
- **One account per folder.** `pd2r-hosted-profile.json` holds a hash of the account and the names that came from the servers.
  For another account the whole folder moves aside to `PD2RHosted.<hash>` and comes back when its account plays again. A folder
  without this file belongs to nobody: its characters move to the backup and are never registered.
- If a folder without that file is in place while this account's own one waits aside, it moves to `PD2RHosted.kept-<time>` and the own
  one comes back.
- A link or a file in place of the folder, or of one set aside, is refused.
- A character that the player deletes in the game and makes again under the same name is not a new one: the next Play replaces it with
  the servers' copy, and the new files move to the backup.

### New characters

The game makes a character with its normal screens. Once Save and Exit has written both files (`.d2s` and `.d2rl`), the launcher
sends them: while the game runs, after it closes, and before the next Play. A character that the servers refuse for good (not new,
name taken, too many) is not sent again unless its files change, and is named beside Play and in the game. A refusal that can pass is
tried again. One folder holds a name once, so a name also has to be free in the other mode.

## Local service

One per game, on `127.0.0.1` with a random port, for the hosted-rooms plugin (`alpha/hosted/local.rs`).

- **Handover**: `pd2r-rooms.url` beside `D2R.exe`. Line 1 is the room directory, line 2 `http://127.0.0.1:<port> <token>`. The
  token is made for this run. The game never gets the session or a refresh token.
- **Every request** needs the exact `Host`, the token in `X-PD2R-Helper` (compared in constant time) and no `Origin`. A head is at
  most 8 KiB, a body 1 KiB, and both must arrive within 5 seconds.
- `GET /v1/characters`: one line `<name><tab><1 for Hardcore, else 0>` each.
- `POST /v1/grant` with `character`, `room`, `generation` and `mod`: a one-time grant for that room, asked from the service with the
  installed `build`. `generation` is a whole number of up to 15 digits.
- A refusal is `<code><tab><text for the player>`.
- **End**: when the game closes, on sign-out, on account switch or on Quit, the service stops and the handover is removed. A handover left by a
  launcher that crashed is removed at the next start.

## Service requests

Under `/v1/projects/pd2r/hosted/`, always as the account that started Play. Real answers are in
`fixtures/league-service/hosted.json`, and `alpha::hosted` tests read each of them.

| Request | Use |
| --- | --- |
| `GET characters` | the account's characters |
| `GET characters/{id}` | the last saved files of one |
| `POST characters` | registers a new one |
| `POST grants` | lets one character into one room |

## UI

A third choice, "Hosted multiplayer", in the Play mode menu ([alpha-play-ui.md](alpha-play-ui.md)). It uses League's sign-in, access
and outage notices under its own name. When Standard has an update, only the shared Update is offered. The next Play brings the hosted
profile up to date.

`play_hosted` rejects like `play_alpha`, or with `hosted_refused`, whose message starts with a reason:

| Reason | The player reads |
| --- | --- |
| `wrong_build` | the servers run another version of PD2R |
| `suspended` | this account is suspended from hosted multiplayer |
| `no_rooms` | the installed release has no hosted multiplayer |
| `save_folder` | a save folder is a link or a file |

`hosted.refused` in `get_alpha_league_status` names the new characters that the servers refused, for the signed-in account only.

Fixtures: `?fixture=ready&account=signed_in&league=none&hosted=` with `ready`, `refused`, `wrong_build`, `suspended`, `no_rooms` or
`season_ended`.

## Limits

- Quitting the launcher ends the local service. A room that is already joined goes on, but the game can't join another one until it
  is started again from the launcher.
- Only a game in the chosen D2R folder is seen as the running game.
