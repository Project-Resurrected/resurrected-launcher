# Alpha League from the Play button (UI)

Issue [#328](https://github.com/synpoox/resurrected-launcher/issues/328), part of [#325](https://github.com/synpoox/resurrected-launcher/issues/325). Code: `src/account/account.tsx`, `src/shell/AccountControl.tsx`, `src/product/AlphaPlay.tsx`. Native account: [project-account.md](project-account.md). Profile: [alpha-profile.md](alpha-profile.md).

## Sign in

- One optional **Sign in** row above Settings, the same on every product. States: Sign in; "Finish in browser" with Cancel (then "Cancelling…" until native answers); Signed in with Sign out; "Signing out…". One action at a time.
- After every request the UI reads `get_account_status` again and shows that, never the reply it was waiting on, so a late answer cannot show a sign-in that was cancelled or signed out of. Native enforces the same (see project-account.md).
- A cancelled, declined or timed-out sign-in shows nothing; any other failure shows one toast. No account id, token or service address is ever shown.
- A build without the account service (`unavailable`, every shipped build today) shows no Sign in row and no mode choice: the page is as before.

## Play mode

- PD2R only, in the Ready and Offline states, once the account service exists. A mode selector sits directly above the red Play, exactly as wide, about 34 px tall, on the dark translucent surface with the thin neutral border of the ⋯ button. It always shows the current mode in full, **Standard** or **Alpha League**, with a small ▾, open or closed (`Play mode: Standard` to screen readers). It opens a menu of two `menuitemradio` choices, Standard (default on every start) and Alpha League, as wide as the selector and upwards, clear of Play. Arrow keys, Enter and Esc work as in the Manage menu; focus returns to the selector. Its focus ring and its choices' rings are 2 px `--muted`, not the 3 px white ring, and show only for the keyboard: a pointer choice refocuses the selector without a ring (the Manage menu too). Only Play is red; ⋯ stays beside Play. The row fits at 1024×640.
- Choosing a mode is local state. It never launches, checks access, calls the network or prompts.
- **Standard** Play is exactly the existing Play: no account call, whatever the account or service says.
- **Alpha League** Play checks, in order: the local sign-in (`get_account_status`), the Alpha role (`get_alpha_access`), then the local league status; only then `play_alpha`. It never falls back to Standard.
  - Signed out, or the session was lost (`signed_out` from the role check, `not_signed_in` from `play_alpha`): "Alpha League needs a Project account" with a Sign in link. The shared account status is read again, so the Sign in row agrees. Nothing starts by itself.
  - `not_eligible` (never invited, or the role was removed): "This account doesn't have Alpha League access."
  - `unavailable` (outage): "can't be reached", and Play waits `retry_after` seconds, or 30 s without a hint (at most 300 s), counting down.
  - Pending or kept-local progress adds "Your Alpha progress on this PC is kept".
- The status line beside Play in Alpha League: invite only; "progress saved on this PC · uploads automatically" (pending); "progress uploaded 5 min ago" (committed, only after a receipt); "your progress is kept on this PC" (kept local, with a notice that both copies are kept); "sign in to play".
- **Who sees what.** Sync state (pending, committed, kept local) shows only to the signed-in account that owns it (`account_id`); signed out or another account sees no Alpha progress, so its owner still gets the "kept" notice after losing the role. Standings need that owner signed in with a confirmed, current eligibility (`eligible_until` in the future) and no refusal from the last role check; they hide at once on sign-out, an account change, a lost session, an expired or unknown eligibility, or a refused role check.
- **The league panel** sits below the news cards on PD2R's Overview whenever the account service exists, in both Play modes and every state; the mode never changes it. Its heading names the active league: "Alpha League · `season`" from native, or "Alpha League" while the season is unknown. Rows (Softcore and Hardcore tabs, at most five, the player's own characters in accent, fallen Hardcore characters muted with a "Fallen" tag) show only to the confirmed eligible owner (above). Everyone else gets one line and no tabs: this build can't play Alpha; "Sign in to see the Alpha League standings. Invite only." (signed out); "This account doesn't have access." (refused role check); "once your Alpha League invite is confirmed" (unknown or expired eligibility, or another account's data); "appear after your first Alpha League upload" (no standings yet); "No characters yet" (empty ladders). Never an account id. Labelled "Provisional · not official". No manual sync, no lobby. Other products and builds without the service show no panel.
- **Layout.** News and panel share the news column (`.side`). It is never taller than the window less 130 px, so it stays under the Overview | Patch Notes frame, and scrolls instead; below 760 px tall the news cards drop their summary (still in each card's name). Checked at 1024×640, 1280×720 and 1600×900.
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
  | {
      state: "available";
      season?: string | null;         // the one season this build joins (#329's PROJECT_ALPHA_SEASON); absent/null: unknown
      account_id: string | null;      // the account whose Alpha data this PC holds; null: none
      eligible_until: number | null;  // unix s; that account's last "eligible" answer counts until then
      sync: AlphaSync;
      standings: AlphaStandings | null;
    };

type AlphaSync =
  | { state: "none" }                                 // nothing waiting
  | { state: "pending"; retry_after: number | null }  // saved locally; uploads automatically
  | { state: "committed"; at: number }                // unix s of the matching server receipt
  | { state: "kept_local" };                          // conflict or lost access: local kept, both copies kept

interface AlphaStandings { fetched_at: number; softcore: AlphaStanding[]; hardcore: AlphaStanding[] }
interface AlphaStanding { rank: number; character: string; class: string; level: number; fallen: boolean; mine: boolean }
```

- `standings` is the last list native received (from the service, during sync), never computed locally; `null` before the first. It is only ever `season`'s (native checks the board's season, mode and `provisional` status).
- `season` is a build constant, sent in every `available` answer; #329 adds it to `LeagueStatus::Available`. Until it does, the panel says "Alpha League" alone.
- **Eligibility-protected cache.** Native keeps the cached sync and standings per account. It sets `eligible_until` (a short time ahead) only when `get_alpha_access` answers `eligible` for the signed-in account, and clears it on sign-out, a lost session, an account change, a `not_eligible` or `signed_out` answer, and once it passes. It returns `standings: null` unless the signed-in account is `account_id` and `eligible_until` is in the future, and `sync: none` to anyone but `account_id`. The UI enforces the same rules again. Clearing an eligibility emits `product-state-changed`.
- `play_alpha` checks access and preflight again itself; it rejects with `not_signed_in` (UI asks for a sign-in), `account_unavailable` (UI shows the outage wait) or another `LauncherError` (one toast). It never launches Standard.
- Native emits `product-state-changed` when the league status changes (sync started, receipt, standings), and the UI reads `get_alpha_league_status` again.

## Fixtures (dev builds only)

`?fixture=<scene>&account=…&access=…&league=…&cache=…&board=…`, listed in CONTRIBUTING.md; every `available` fixture answers season `alpha-1`. Signed-in eligible standings without a real sign-in: `?fixture=ready&account=signed_in&access=eligible&league=committed` (rows in Standard too). `board=empty` and `board=none` show the empty states. `cache=other` (another account's data) and `cache=expired` show the hidden cases. Release builds ignore `?fixture=` under Tauri, so there is no sign-in or access bypass outside fixtures.
