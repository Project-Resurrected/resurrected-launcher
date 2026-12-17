# Alpha League from the Play button (UI)

Issue [#328](https://github.com/synpoox/resurrected-launcher/issues/328), part of [#325](https://github.com/synpoox/resurrected-launcher/issues/325). Code: `src/account/account.tsx`, `src/shell/AccountControl.tsx`, `src/product/AlphaPlay.tsx`. Native account: [project-account.md](project-account.md). Profile: [alpha-profile.md](alpha-profile.md).

## Sign in

- One optional **Sign in** row above Settings, the same on every product. States: Sign in; "Finish in browser" with Cancel (then "Cancelling…" until native answers); Signed in with Sign out; "Signing out…". One action at a time.
- After every request the UI reads `get_account_status` again and shows that, never the reply it was waiting on, so a late answer cannot show a sign-in that was cancelled or signed out of. Native enforces the same (see project-account.md).
- A cancelled, declined or timed-out sign-in shows nothing; any other failure shows one toast. No account id, token or service address is ever shown.
- A build without the account service (`unavailable`, every shipped build today) shows no Sign in row and no mode choice: the page is as before.

## Play mode

- PD2R only, in the Ready and Offline states, once the account service exists. The red Play gains a square ▾ toggle (`Play mode: Standard`), a menu of two `menuitemradio` choices: **Standard** (default on every start) and **Alpha League**. Arrow keys, Enter and Esc work as in the Manage menu; focus returns to the toggle.
- Choosing a mode is local state. It never launches, checks access, calls the network or prompts.
- **Standard** Play is exactly the existing Play: no account call, whatever the account or service says.
- **Alpha League** Play checks, in order: the local sign-in (`get_account_status`), the Alpha role (`get_alpha_access`), then the local league status; only then `play_alpha`. It never falls back to Standard.
  - Signed out, or the session was lost: "Alpha League needs a Project account" with a Sign in link. Nothing starts by itself.
  - `not_eligible` (never invited, or the role was removed): "This account doesn't have Alpha League access."
  - `unavailable` (outage): "can't be reached", and Play waits `retry_after` seconds, or 30 s without a hint (at most 300 s), counting down.
  - Pending or kept-local progress adds "Your Alpha progress on this PC is kept".
- The status line beside Play in Alpha League: invite only; "progress saved on this PC · uploads automatically" (pending); "progress uploaded 5 min ago" (committed, only after a receipt); "your progress is kept on this PC" (kept local, with a notice that both copies are kept); "sign in to play".
- **Provisional standings** take the news feed's place and size while Alpha League is chosen and native reports them: Softcore and Hardcore tabs, at most five rows, the player's own characters in accent, fallen Hardcore characters muted with a "Fallen" tag. Labelled "Provisional · not official". No manual sync, no lobby.
- Until #329 is connected, the live adapter answers `unavailable` without calling native code: Alpha League Play is disabled and says "isn't available in this launcher build yet. Standard play is unaffected." No fixture or production data is shown.
- Tray, install, update, repair and the other products are unchanged; tray Play stays Standard.

## Contract for #329

Types in `src/ipc.ts`; `LauncherApi.getAlphaLeagueStatus` and `playAlpha`. When #329 adds the commands, `src/api/live.ts` maps them with `invoke` and `current()` like the others.

| Command | Takes | Returns |
|---|---|---|
| `get_alpha_league_status` | nothing | `Versioned<AlphaLeagueStatus>`; local, no network, no access check |
| `play_alpha` | nothing | `Versioned<RunningGame>` once D2R started with the Alpha profile |

```ts
type AlphaLeagueStatus =
  | { state: "unavailable" }                       // this build cannot launch Alpha
  | { state: "available"; sync: AlphaSync; standings: AlphaStandings | null };

type AlphaSync =
  | { state: "none" }                                 // nothing waiting
  | { state: "pending"; retry_after: number | null }  // saved locally; uploads automatically
  | { state: "committed"; at: number }                // unix s of the matching server receipt
  | { state: "kept_local" };                          // conflict or lost access: local kept, both copies kept

interface AlphaStandings { fetched_at: number; softcore: AlphaStanding[]; hardcore: AlphaStanding[] }
interface AlphaStanding { rank: number; character: string; class: string; level: number; fallen: boolean; mine: boolean }
```

- `standings` is the last list native received (from the service, during sync), never computed locally; `null` before the first.
- `play_alpha` checks access and preflight again itself; it rejects with `not_signed_in` (UI asks for a sign-in), `account_unavailable` (UI shows the outage wait) or another `LauncherError` (one toast). It never launches Standard.
- Native emits `product-state-changed` when the league status changes (sync started, receipt, standings), and the UI reads `get_alpha_league_status` again.

## Fixtures (dev builds only)

`?fixture=<scene>&account=…&access=…&league=…`, listed in CONTRIBUTING.md. Release builds ignore `?fixture=` under Tauri, so there is no sign-in or access bypass outside fixtures.
