# Alpha League from the Play button (UI)

Issue [#328](https://github.com/synpoox/resurrected-launcher/issues/328), part of [#325](https://github.com/synpoox/resurrected-launcher/issues/325). Code: `src/account/account.tsx`, `src/shell/AccountControl.tsx`, `src/product/AlphaPlay.tsx`. Native account: [project-account.md](project-account.md). Profile: [alpha-profile.md](alpha-profile.md).

## Sign in

- A compact top-right **Account / Settings** dropdown in a header row below the window controls (never beside minimise/close; #363), the same on every product. States: **Account** (menu: **Sign in**, **Settings**); **Signing in…** (menu: **Cancel sign-in** with "Finish in browser", **Settings**), switching to **Cancelling…** (`aria-disabled` on **Cancel sign-in**) until native answers; **Signed in** (neutral label, menu: **Settings**, **Sign out**); **Signing out…** (menu: **Settings**, disabled **Sign out**). One action at a time.
- After every request the UI reads `get_account_status` again and shows that, never the reply it was waiting on, so a late answer cannot show a sign-in that was cancelled or signed out of. Native enforces the same (see project-account.md).
- A cancelled, declined or timed-out sign-in shows nothing; any other failure shows one toast. No account id, token or service address is ever shown.
- A build without the account service (`unavailable`, every shipped build today) shows a direct **Settings** button in that header row (no account dropdown or label) and no mode choice: the page is as before.

## Play mode

- PD2R only, in the Ready and Offline states, once the account service exists. A mode selector sits directly above the red Play, exactly as wide, about 34 px tall, on the dark translucent surface with the thin neutral border of the ⋯ button. It always shows the current mode in full, **Standard** or **Alpha League**, with a small ▾, open or closed (`Play mode: Standard` to screen readers). It opens a menu of two `menuitemradio` choices, Standard (default on every start) and Alpha League, as wide as the selector and upwards, clear of Play. Arrow keys, Enter and Esc work as in the Manage menu; focus returns to the selector. Its focus ring and its choices' rings are 2 px `--muted`, not the 3 px white ring, and show only for the keyboard: a pointer choice refocuses the selector without a ring (the Manage menu too). Only Play is red; ⋯ stays beside Play. The row fits at 1024×640.
- Choosing a mode is local state. It never launches, checks access, calls the network or prompts.
- **Standard** Play is exactly the existing Play: no account call, whatever the account or service says.
- **Alpha League** Play checks, in order: the local sign-in (`get_account_status`), the Alpha role (`get_alpha_access`), then the local league status; only then `play_alpha`. It never falls back to Standard.
  - Signed out, or the session was lost (`signed_out` from the role check, `not_signed_in` from `play_alpha`): "Alpha League needs a Project account" with a Sign in link. The shared account status is read again, so the top-right account menu agrees. Nothing starts by itself.
  - `not_eligible` (never invited, or the role was removed): "This account doesn't have Alpha League access."
  - `unavailable` (outage): "can't be reached", and Play waits `retry_after` seconds, or 30 s without a hint (at most 300 s), counting down.
  - Pending or kept-local progress adds "Your Alpha progress on this PC is kept".
- The status line beside Play in Alpha League: invite only; "progress saved on this PC · uploads automatically" (pending); "progress uploaded 5 min ago" (committed, only after a receipt); "your progress is kept on this PC" (kept local, with a notice that both copies are kept); "sign in to play".
- **Plugin approval hint** ([#347](https://github.com/synpoox/resurrected-launcher/issues/347)). When Alpha Play is available on the Overview and no blocking notice is shown, one quiet muted line sits on its own row under Play, after the status line: "First launch or update? If D2RLoader asks for plugin approval, select **Allow**. Avoid **Always allow this mod**." The two D2RLoader button names stand out in bold. Inline only: no popup, notice or toast, and it never launches or calls anything. Standard, the compact row on Patch Notes, other states and other products show no hint. The button names never break across lines. Its room is always reserved (see Layout), so showing or hiding it never moves anything. Checked at 1024×640 and 1280×720.
- **First Alpha setup progress and outcome** ([#365](https://github.com/synpoox/resurrected-launcher/issues/365)). While `play_alpha` sets up or prepares Alpha League (or launches it), native emits `operation-progress` events for `pd2r-alpha` across `reusing`, `downloading`, `extracting`, `packing`, `verifying`, `activating`, `committing`, `cleaning_up`, `recovering` and `launching`, and an `operation-outcome` event when setup finishes or fails. The launcher replaces Play with a progress bar showing the current phase (no misleading Cancel button) and locks the mode selector and Manage menu until `play_alpha` settles — independent of the 120 s button safety timeout and preserved across page switches — so slow local MPQ preparation never unlocks a duplicate Play. If setup succeeds without opening Diablo II: Resurrected, an info notice states **Alpha League is ready.** and tells the player to choose Play. If setup fails before completion, an error notice explains the actionable next step and unlocks Play to retry.
- **Direct Update in Alpha League mode** ([#367](https://github.com/synpoox/resurrected-launcher/issues/367)). When a newer PD2R release is available (`update_available` on `ProductState` or `update_available: true` on `AlphaLeagueStatus` when Alpha is behind an already-current Standard), the mode selector stays visible above **Update** so players can update without switching to Standard. Choosing **Update** in Alpha mode checks sign-in and Alpha access, then calls `update_alpha`, which verifies target release eligibility before writing anything, updates the shared Standard base once if needed (skipping Standard downloads/updates when already current), prepares and verifies the matching Alpha mod (reusing #366's copy-and-patch MPQ path when available), keeps Alpha selected, reuses #365's progress bar and lock across both steps, and returns cleanly to **Play** in Alpha. Both modes' saves are untouched. On failure, an error notice clearly explains whether Standard updated while Alpha remains pending (so retrying skips Standard) or whether the shared Standard update failed, and unlocks **Update** for a safe retry. Standard's update flow is unchanged.
- **Who sees what.** Sync state (pending, committed, kept local) shows only to the signed-in account that owns it (`account_id`); signed out or another account sees no Alpha progress, so its owner still gets the "kept" notice after losing the role. The league board is public (comment 7792746895 on #328 supersedes the earlier eligibility gate for rows): everyone sees the same rows, signed out, refused, before the first Play, with an expired or unknown eligibility, after an account switch or during a role-service outage. Nothing marks a row as the player's: ownership is never inferred from a character name.
- **The league panel** sits below the news cards on PD2R's Overview whenever the account service exists, in both Play modes and every state; the mode never changes it. Its heading names the active league: "Alpha League · `season`", ending in an ellipsis when too long for the column (the full name is its title), or "Alpha League" while the season is unknown. Rows come only from `public_standings`: Softcore and Hardcore tabs, at most five, fallen Hardcore characters muted with a "Fallen" tag, "No characters yet" for an empty ladder. A board shows only when its season equals the build's `season`: another season's board, or any board while `season` is unknown, never shows. Without a current board one neutral line and no tabs: "No current Alpha League standings." (no board, an old season, or no active league) or "isn't available in this launcher build yet" (no Alpha in this build). It never asks for a sign-in and never shows an account id. Labelled "Provisional · not official · updated 5 min ago". No manual sync, no lobby. Other products and builds without the service show no panel.
- **Layout.** With the account service, PD2R's Overview keeps one layout in Standard and Alpha League ([#364](https://github.com/synpoox/resurrected-launcher/issues/364)): the Play row is always tall enough for Play and two hint lines, hint shown or not, and the bottom row sits 16 px from the window edge (34 px without the account service). The selector sits 12 px above Play, and Standard's Update stays as wide as Alpha League's beside **Play x.y**. So switching modes, a notice replacing the hint, or Update and its retry never move Play, the selector or the news column at 1280×720 or 1600×900; only at 1024×640, when a row needs more room, it grows upward instead of clipping. The Patch Notes compact row is unchanged. News and panel share the news column (`.side`). It is never taller than the window less 130 px, so it stays under the Overview | Patch Notes frame, and scrolls instead; below 760 px tall the news cards drop their summary (still in each card's name). Checked at 1024×640, 1280×720 and 1600×900.
- The live adapter calls `get_alpha_league_status` and `play_alpha` (#330). Builds without a pinned season and account service answer `unavailable`: Alpha League Play is disabled and says "isn't available in this launcher build yet. Standard play is unaffected." No fixture or production data is shown.
- Tray, install, update, repair and the other products are unchanged; tray Play stays Standard.

## Contract for #329

Types in `src/ipc.ts`; `LauncherApi.getAlphaLeagueStatus` and `playAlpha`, which `src/api/live.ts` maps with `invoke` and `current()` like the others.

| Command | Takes | Returns |
|---|---|---|
| `get_alpha_league_status` | nothing | `Versioned<AlphaLeagueStatus>`; local, no network, no access check |
| `play_alpha` | nothing | `Versioned<RunningGame>` once D2R started with the Alpha profile |
| `update_alpha` | nothing | `Versioned<AlphaUpdateResult>` once Standard (if needed) and Alpha are updated and verified |

```ts
type AlphaLeagueStatus =
  | { state: "unavailable" }                       // this build cannot launch Alpha
  | {
      state: "available";
      season?: string | null;         // the one season this build joins (#329's PROJECT_ALPHA_SEASON); absent/null: unknown
      account_id: string | null;      // the account whose Alpha data this PC holds; null: none
      eligible_until: number | null;  // unix s; that account's last "eligible" answer counts until then
      sync: AlphaSync;
      public_standings: AlphaPublicStandings | null; // the public board, the same for every account; null: none current
    };

type AlphaSync =
  | { state: "none" }                                 // nothing waiting
  | { state: "pending"; retry_after: number | null }  // saved locally; uploads automatically
  | { state: "committed"; at: number }                // unix s of the matching server receipt
  | { state: "kept_local" };                          // conflict or lost access: local kept, both copies kept

interface AlphaPublicStandings { season: string; fetched_at: number; softcore: AlphaStanding[]; hardcore: AlphaStanding[] }
interface AlphaStanding { rank: number; character: string; class: string; level: number; fallen: boolean }
```

- `public_standings` is the last board native fetched from the league service's account-free `GET /v1/alpha/standings` (season, frozen, status, softcore, hardcore), never computed locally and never per account: native sends it in every `available` answer whatever `account_id`, the sign-in or the eligibility, with a bounded refresh that does not follow the Play mode. `null` when it has none, or the service has no active board. Native keeps only the build's `season`, and the UI hides any other season's board too. No `mine` or other personal field.
- `season` is a build constant, sent in every `available` answer. While it is unknown the panel says "Alpha League" alone and shows no rows.
- **Eligibility-protected cache.** Native keeps the cached sync per account. It sets `eligible_until` (a short time ahead) only when `get_alpha_access` answers `eligible` for the signed-in account, and clears it on sign-out, a lost session, an account change, a `not_eligible` or `signed_out` answer, and once it passes. It returns `sync: none` to anyone but `account_id`, and the UI enforces the same rule again. Personal sync, saves, access and launch stay protected; the public board is not part of this cache. Clearing an eligibility emits `product-state-changed`.
- `play_alpha` checks access and preflight again itself; it rejects with `not_signed_in` (UI asks for a sign-in; also when the account signed out or switched while the saves were pulled), `account_unavailable` (UI shows the outage wait) or another `LauncherError` (one toast). It never launches Standard.
- Native emits `product-state-changed` when the league status changes (sync started, receipt, a new public board), and the UI reads `get_alpha_league_status` again.

## Fixtures (dev builds only)

`?fixture=<scene>&account=…&access=…&league=…&cache=…&board=…`, listed in CONTRIBUTING.md; every `available` fixture answers season `alpha-1`. The public board shows with any account side, signed out too: `?fixture=ready&account=signed_out&league=committed`; after a refusal: `?fixture=ready&account=signed_in&access=not_eligible&league=committed`, then Alpha League and Play. `board=empty` (empty ladders), `board=none` (no board), `board=old` (a previous season's board, hidden), `board=long` (a long season label) and `board=unknown` (a board while the season is unknown, hidden). `cache=other` (another account's progress) and `cache=expired` hide only the progress. Release builds ignore `?fixture=` under Tauri, so there is no sign-in or access bypass outside fixtures.
