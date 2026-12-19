// Alpha League from the PD2R Play button (#328). Choosing a mode is local: it never launches,
// checks access or prompts. Only Play in Alpha League checks the sign-in and the Alpha role, then
// hands over to native Alpha play (#329, connected in #330); unconfigured builds answer "unavailable".
import { useCallback, useEffect, useId, useState, useSyncExternalStore } from "react";
import { useApi } from "../api/context";
import { subscribe } from "../api/subscribe";
import {
  isLauncherError,
  type AccountStatus,
  type AlphaChallenges,
  type AlphaLeagueStatus,
  type AlphaStanding,
  type AlphaSync,
  type LauncherApi,
  type ProgressEvent,
} from "../api/types";
import { arrowKeys } from "../ui/focus";
import { formatBytes, formatCount, formatTimeLeft, operationFailureText, startedAgo } from "./format";
import { progressStats, type Sample } from "./stats";

export type PlayMode = "standard" | "alpha";
export const MODE_NAME: Record<PlayMode, string> = { standard: "Standard", alpha: "Alpha League" };
export const ALPHA_PRODUCT_ID = "pd2r-alpha";

/** Why the last Alpha Play stopped before launching. */
export type AlphaBlock =
  | { kind: "sign_in" }
  | { kind: "not_eligible" }
  | { kind: "outage"; secs: number }
  | { kind: "unavailable" };

/** Explicit outcome when Alpha setup finishes without launching Diablo, completes an update, or fails (#365, #367). */
export type AlphaOutcome =
  | { kind: "ready"; detail: string }
  | { kind: "error"; text: string }
  | { kind: "updated"; standardUpdated: boolean; alphaUpdated: boolean; version: string }
  | { kind: "update_error"; text: string };

export type AlphaAction = "play" | "update";

export interface AlphaSetupState {
  active: boolean;
  action: AlphaAction;
  samples: Sample[];
  /** True once a setup phase (other than `launching`) or setup outcome arrived for this play. */
  sawSetup: boolean;
  /** True once `reusing` arrived during an Alpha update (meaning the shared Standard step is done). */
  sawReusing: boolean;
  setupSucceeded: boolean;
  outcome: AlphaOutcome | null;
}

const INITIAL_SETUP: AlphaSetupState = {
  active: false,
  action: "play",
  samples: [],
  sawSetup: false,
  sawReusing: false,
  setupSucceeded: false,
  outcome: null,
};

class AlphaSetupStore {
  private state: AlphaSetupState = INITIAL_SETUP;
  private listeners = new Set<() => void>();
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  };
  get = () => this.state;
  private set(next: AlphaSetupState) {
    this.state = next;
    this.listeners.forEach((l) => l());
  }
  start(action: AlphaAction = "play") {
    this.set({ active: true, action, samples: [], sawSetup: false, sawReusing: false, setupSucceeded: false, outcome: null });
  }
  progress(event: ProgressEvent) {
    if (!this.state.active) return;
    const kept = this.state.samples.filter((s) => s.event.kind === event.kind).slice(-30);
    this.set({
      ...this.state,
      sawSetup: this.state.sawSetup || event.phase !== "launching",
      sawReusing: this.state.sawReusing || event.phase === "reusing",
      samples: [...kept, { at: Date.now(), event }],
    });
  }
  markSetupOutcome(succeeded: boolean) {
    if (!this.state.active) return;
    const nextSucceeded = this.state.setupSucceeded || succeeded;
    if (this.state.sawSetup && this.state.setupSucceeded === nextSucceeded) return;
    this.set({ ...this.state, sawSetup: true, setupSucceeded: nextSucceeded });
  }
  finish(outcome: AlphaOutcome | null) {
    this.set({ active: false, action: "play", samples: [], sawSetup: false, sawReusing: false, setupSucceeded: false, outcome });
  }
  clearOutcome() {
    if (!this.state.outcome) return;
    this.set({ ...this.state, outcome: null });
  }
}

const setupStores = new WeakMap<LauncherApi, AlphaSetupStore>();
function setupStoreFor(api: LauncherApi): AlphaSetupStore {
  let store = setupStores.get(api);
  if (!store) setupStores.set(api, (store = new AlphaSetupStore()));
  return store;
}

/** Player-facing label, bar percentage and detail line for an active Alpha setup or update (#365, #367). */
export function alphaProgressView(
  samples: Sample[],
  action: AlphaAction = "play",
  sawReusing = false,
): { label: string; percent: number | null; detail: string } {
  const stats = progressStats(samples);
  const last = samples.at(-1)?.event ?? null;
  const phase = last?.phase;
  const standardStep = action === "update" && !sawReusing;
  const fileCount = (verb: string) =>
    stats.filesDone !== null && stats.filesTotal !== null
      ? `${verb} ${formatCount(stats.filesDone)} of ${formatCount(stats.filesTotal)} files`
      : null;

  switch (phase) {
    case "planning":
      return standardStep
        ? { label: "Checking PD2R update", percent: null, detail: "Checking your game installation before updating…" }
        : { label: "Checking Alpha League setup", percent: null, detail: "Checking your game installation…" };
    case "reusing":
      return {
        label: "Reusing existing Standard files",
        percent: stats.percent,
        detail: fileCount("Reused") ?? "Checking and reusing verified Standard files",
      };
    case "downloading": {
      const parts: string[] = [];
      if (stats.bytesDone !== null && stats.bytesTotal !== null) {
        parts.push(`${formatBytes(stats.bytesDone)} of ${formatBytes(stats.bytesTotal)}`);
      }
      if (stats.speed !== null) parts.push(`${formatBytes(stats.speed)}/s`);
      if (stats.secondsLeft !== null) parts.push(formatTimeLeft(stats.secondsLeft));
      return {
        label: standardStep ? "Updating shared PD2R files" : "Downloading Alpha League files",
        percent: stats.percent,
        detail:
          parts.join(" · ") ||
          (standardStep ? "Downloading the shared PD2R update" : "Downloading only files not already in Standard"),
      };
    }
    case "extracting":
      return {
        label: standardStep ? "Unpacking shared PD2R files" : "Preparing Alpha League files",
        percent: stats.percent,
        detail:
          stats.bytesDone !== null && stats.bytesTotal !== null
            ? `${formatBytes(stats.bytesDone)} of ${formatBytes(stats.bytesTotal)} unpacked`
            : "Unpacking downloaded files",
      };
    case "packing":
      return {
        label: standardStep ? "Packing shared PD2R files" : "Preparing Alpha League MPQ",
        percent: stats.percent,
        detail: fileCount("Packed")
          ? `${fileCount("Packed")} · this can take a few minutes`
          : standardStep
            ? "Building the shared PD2R archive locally"
            : "Building Alpha League archive locally · this can take a few minutes",
      };
    case "verifying":
      return {
        label: standardStep ? "Verifying shared PD2R files" : "Verifying Alpha League files",
        percent: stats.percent,
        detail: fileCount("Checked") ?? "Checking file integrity",
      };
    case "activating":
      return {
        label: standardStep ? "Finalizing PD2R update" : "Finalizing Alpha League setup",
        percent: stats.percent,
        detail: fileCount("Moved") ?? "Moving prepared files into place",
      };
    case "committing":
    case "cleaning_up":
      return {
        label: standardStep ? "Finishing PD2R update" : "Finishing Alpha League setup",
        percent: null,
        detail: standardStep ? "Recording the shared PD2R update" : "Recording the Alpha League installation",
      };
    case "recovering":
      return {
        label: standardStep ? "Restoring previous PD2R files" : "Recovering Alpha League files",
        percent: stats.percent,
        detail: "Restoring the previous setup state",
      };
    case "launching":
      return {
        label: "Launching Alpha League",
        percent: null,
        detail: "Syncing Alpha progress and starting Diablo II: Resurrected",
      };
    default:
      return action === "update"
        ? { label: "Updating Alpha League", percent: null, detail: "Checking Alpha League access and available update…" }
        : { label: "Starting Alpha League", percent: null, detail: "Checking Alpha League access and setup…" };
  }
}

/** Seconds to wait after an outage when the service sends no retry hint, and the most any hint may ask. */
export const DEFAULT_RETRY_S = 30;
export const MAX_RETRY_S = 300;
const retryAfter = (hint: number | null) => Math.min(Math.max(hint ?? DEFAULT_RETRY_S, 1), MAX_RETRY_S);

/** The local Alpha League status (no network), read again on every state event or manual refresh. */
export function useAlphaLeague(enabled: boolean): [AlphaLeagueStatus | null, () => Promise<void>] {
  const api = useApi();
  const [status, setStatus] = useState<AlphaLeagueStatus | null>(null);
  const load = useCallback(
    () =>
      api.getAlphaLeagueStatus().then(
        (s) => setStatus(s),
        () => setStatus({ state: "unavailable" }),
      ),
    [api],
  );
  useEffect(() => {
    if (!enabled) return;
    let live = true;
    const sync = () =>
      void api.getAlphaLeagueStatus().then(
        (s) => live && setStatus(s),
        () => live && setStatus({ state: "unavailable" }),
      );
    sync();
    const sub = subscribe(api.onStateChanged(sync));
    return () => {
      live = false;
      sub.stop();
    };
  }, [api, enabled]);
  return [enabled ? status : null, load];
}

/** Counts `total` seconds down once a second, starting again whenever `key` changes. */
export function useCountdown(total: number, key: unknown): number {
  const [left, setLeft] = useState(total);
  const [counting, setCounting] = useState(key);
  if (counting !== key) {
    setCounting(key);
    setLeft(total);
  }
  useEffect(() => {
    if (left <= 0) return;
    const t = setTimeout(() => setLeft((n) => n - 1), 1000);
    return () => clearTimeout(t);
  }, [left]);
  return left;
}

/**
 * Alpha Play: sign-in, then the Alpha role, then native Alpha play. Never falls back to Standard.
 * A lost session refreshes the shared account (#328), so the Sign in row and notice agree.
 * Setup progress and outcomes are kept per API so leaving the page or passing BUSY_SAFETY_MS
 * never unlocks Play while Alpha setup is still running (#365).
 */
export function useAlphaPlay(
  league: AlphaLeagueStatus | null,
  onLaunched: () => Promise<unknown>,
  fail: (e: unknown) => void,
  refreshAccount: () => Promise<AccountStatus | null>,
  refreshLeague?: () => Promise<unknown>,
) {
  const api = useApi();
  const store = setupStoreFor(api);
  const setup = useSyncExternalStore(store.subscribe, store.get);
  const [block, setBlock] = useState<AlphaBlock | null>(null);

  useEffect(() => {
    const sub = subscribe(
      api.onProgress((event) => {
        if (event.product_id === ALPHA_PRODUCT_ID) store.progress(event);
      }),
      api.onOutcome((outcome) => {
        if (outcome.product_id !== ALPHA_PRODUCT_ID) return;
        store.markSetupOutcome(outcome.status === "succeeded");
      }),
    );
    return sub.stop;
  }, [api, store]);

  const play = useCallback(async () => {
    if (store.get().active) return;
    setBlock(null);
    store.clearOutcome();
    const lost = async (setupSucceeded: boolean) => {
      await refreshAccount();
      setBlock({ kind: "sign_in" });
      if (setupSucceeded) {
        store.finish({ kind: "ready", detail: "Alpha League is set up. Sign in, then choose Play to launch it." });
      }
    };
    try {
      const account = await refreshAccount();
      if (account?.state !== "signed_in") return setBlock({ kind: "sign_in" });
      const access = await api.getAlphaAccess();
      if (access.status === "signed_out") return await lost(false);
      if (access.status === "not_eligible") return setBlock({ kind: "not_eligible" });
      if (access.status === "unavailable") return setBlock({ kind: "outage", secs: retryAfter(access.retry_after) });
      if (league?.state !== "available") return setBlock({ kind: "unavailable" });
      store.start("play");
      await api.playAlpha();
      store.finish(null);
      await onLaunched().catch(fail);
    } catch (e) {
      const { setupSucceeded, sawSetup } = store.get();
      const code = isLauncherError(e) ? e.code : null;
      if (code === "not_signed_in") {
        store.finish(setupSucceeded ? { kind: "ready", detail: "Alpha League is set up. Sign in, then choose Play to launch it." } : null);
        await lost(false);
      } else if (code === "account_unavailable") {
        store.finish(
          setupSucceeded
            ? { kind: "ready", detail: "Alpha League is set up. Once the service is back, choose Play to launch it." }
            : null,
        );
        setBlock({ kind: "outage", secs: retryAfter(null) });
      } else if (setupSucceeded) {
        const detail =
          code === "cancelled"
            ? "Diablo II: Resurrected wasn't opened in this attempt."
            : `Diablo II: Resurrected didn't open: ${operationFailureText(e, "Alpha League")}`;
        store.finish({ kind: "ready", detail });
      } else if (sawSetup) {
        store.finish({ kind: "error", text: operationFailureText(e, "Alpha League") });
      } else {
        store.finish(null);
        fail(e);
      }
    }
  }, [api, league, onLaunched, fail, refreshAccount, store]);

  const update = useCallback(
    async (wasStandardOutdated: boolean) => {
      if (store.get().active) return;
      setBlock(null);
      store.clearOutcome();
      const lost = async () => {
        await refreshAccount();
        setBlock({ kind: "sign_in" });
      };
      try {
        const account = await refreshAccount();
        if (account?.state !== "signed_in") return setBlock({ kind: "sign_in" });
        const access = await api.getAlphaAccess();
        if (access.status === "signed_out") return await lost();
        if (access.status === "not_eligible") return setBlock({ kind: "not_eligible" });
        if (access.status === "unavailable") return setBlock({ kind: "outage", secs: retryAfter(access.retry_after) });
        if (league?.state !== "available") return setBlock({ kind: "unavailable" });
        store.start("update");
        const result = await api.updateAlpha();
        await Promise.all([onLaunched(), refreshLeague?.()]).catch(() => undefined);
        store.finish({
          kind: "updated",
          standardUpdated: result.standard_updated,
          alphaUpdated: result.alpha_updated,
          version: result.display_version,
        });
      } catch (e) {
        const code = isLauncherError(e) ? e.code : null;
        if (code === "not_signed_in") {
          store.finish(null);
          await lost();
        } else if (code === "account_unavailable") {
          store.finish(null);
          setBlock({ kind: "outage", secs: retryAfter(null) });
        } else {
          const fresh = await api.getProductState("pd2r").catch(() => null);
          const detail = operationFailureText(e, "Alpha League");
          let text = detail;
          if (fresh?.readiness.status === "ready") {
            const ver = fresh.installed?.display_version ? ` ${fresh.installed.display_version}` : "";
            text = wasStandardOutdated
              ? `Standard PD2R updated to${ver}, but Alpha League couldn't finish. ${detail} Choose Update to retry Alpha League — Standard won't be downloaded again.`
              : `Standard PD2R is already up to date, but Alpha League couldn't finish. ${detail} Choose Update to retry Alpha League.`;
          } else if (wasStandardOutdated) {
            text = `The shared PD2R update couldn't finish, so Alpha League wasn't updated. ${operationFailureText(e, "PD2R")} Your saves weren't touched. Choose Update to try again.`;
          }
          await Promise.all([onLaunched(), refreshLeague?.()]).catch(() => undefined);
          store.finish({ kind: "update_error", text });
        }
      }
    },
    [api, league, onLaunched, refreshAccount, refreshLeague, store],
  );

  const clear = useCallback(() => {
    setBlock(null);
    store.clearOutcome();
  }, [store]);

  return { block, setup, play, update, clear };
}

/** The league as this player may see it: sync only for its owner. The public board needs no account. */
export function visibleLeague(league: AlphaLeagueStatus | null, accountId: string | null): AlphaLeagueStatus | null {
  if (league?.state !== "available") return league;
  const own = accountId !== null && league.account_id === accountId;
  return own ? league : { ...league, sync: { state: "none" } };
}

/** The status line beside Play in Alpha League. */
export function alphaLine(league: AlphaLeagueStatus | null, signedIn: boolean): { dot: "ok" | "warn" | "idle"; text: string } {
  if (!league || league.state === "unavailable") return { dot: "idle", text: "Alpha League · not available in this launcher build yet" };
  const sync: AlphaSync = league.sync;
  if (sync.state === "pending") return { dot: "warn", text: "Alpha League · progress saved on this PC · uploads automatically" };
  if (sync.state === "kept_local") return { dot: "warn", text: "Alpha League · your progress is kept on this PC" };
  if (!signedIn) return { dot: "idle", text: "Alpha League · sign in to play" };
  if (sync.state === "committed") return { dot: "ok", text: `Alpha League · progress uploaded ${startedAgo(sync.at)}` };
  return { dot: "ok", text: "Alpha League · invite only" };
}

/** Whether progress waits on this PC, so a lost role or outage can say it is kept. */
export const keepsLocal = (league: AlphaLeagueStatus | null) =>
  league?.state === "available" && (league.sync.state === "pending" || league.sync.state === "kept_local");

/** Whether the signed-in account holds this PC's Alpha data with a current eligibility (native clears it on expiry too). */
const ownsEligibility = (league: AlphaLeagueStatus | null, accountId: string | null, now = Date.now()) =>
  league?.state === "available" && accountId !== null && league.account_id === accountId && (league.eligible_until ?? 0) * 1000 > now;

/**
 * The signed-in account's confirmed Season Challenges track (#379), or null: signed out, another account's or no
 * current eligibility, Alpha not installed, or the service unavailable. Read on eligibility and after each receipt,
 * never by the Play mode; an answer for an earlier account never shows.
 */
export function useAlphaChallenges(league: AlphaLeagueStatus | null, accountId: string | null): AlphaChallenges | null {
  const api = useApi();
  const available = league?.state === "available" ? league : null;
  const owner = ownsEligibility(league, accountId) ? accountId : null;
  const receipt = available?.sync.state === "committed" ? available.sync.at : null;
  const [got, setGot] = useState<{ owner: string; track: AlphaChallenges } | null>(null);
  useEffect(() => {
    if (!owner) return;
    let live = true;
    api.getAlphaChallenges().then(
      (track) => live && setGot({ owner, track }),
      () => live && setGot(null),
    );
    return () => {
      live = false;
    };
  }, [api, owner, receipt]);
  return owner !== null && got?.owner === owner ? got.track : null;
}

/** How long before a configured season end the launcher announces it (#379). */
export const SEASON_END_NOTICE_DAYS = 14;
const DAY_MS = 86_400_000;

/** Where the track stands against its configured end, if any: final once frozen or past it. */
function seasonEnd(track: AlphaChallenges, now = Date.now()) {
  const end = track.end ? Date.parse(track.end) : NaN;
  return { final: track.frozen || end <= now, days: Math.ceil((end - now) / DAY_MS), end: new Date(end) };
}

/**
 * The small read-only Season Challenges summary above Play (#379): completed out of the catalog's objectives and the
 * next milestone, then a season-end announcement from SEASON_END_NOTICE_DAYS before `end`. Final once frozen or ended.
 * shortcut: the time is read at render, so the announcement appears on the next re-render after the window opens.
 */
export function ChallengeSummary({ track }: { track: AlphaChallenges }) {
  const { final, days, end } = seasonEnd(track);
  const next = track.rewards.find((r) => !r.unlocked);
  const progress = `${track.completed} of ${track.objectives.length} objectives`;
  return (
    <div className="challenges">
      <p>
        <b>Season Challenges{final ? " · final" : ""}</b> · {progress}
        {final ? "" : next ? ` · next reward at ${next.objectives}` : " · every reward unlocked"}
      </p>
      {!final && days <= SEASON_END_NOTICE_DAYS && (
        <p className="challenges-end">
          This Alpha League season ends {end.toLocaleDateString(undefined, { month: "long", day: "numeric" })} (in {days}{" "}
          {days === 1 ? "day" : "days"}). Season Challenges become final then.
        </p>
      )}
    </div>
  );
}

function Row({ s }: { s: AlphaStanding }) {
  return (
    <li className={`standing${s.fallen ? " fallen" : ""}`}>
      <span className="standing-rank">{s.rank}</span>
      <span className="standing-name">{s.character}</span>
      <span className="standing-meta">
        {s.class} · {s.level}
      </span>
      {s.fallen && <span className="standing-tag">Fallen</span>}
    </li>
  );
}

/**
 * The current public league board (#328), always below the news on PD2R once the account service exists, in
 * either Play mode. Everyone sees the same rows: sign-in, eligibility, a refused role check, another account or a
 * role-service outage never change it, and nothing marks a row as the player's. A board for another season
 * than this build's, or while its season is unknown, never shows. Shows only what native fetched.
 */
export function LeaguePanel({ league }: { league: AlphaLeagueStatus | null }) {
  const [ladder, setLadder] = useState<"softcore" | "hardcore">("softcore");
  const available = league?.state === "available" ? league : null;
  const pub = available?.public_standings ?? null;
  // Only a board of this build's own, known season: an unknown season never shows any rows.
  const board = pub && available?.season && pub.season === available.season ? pub : null;
  const rows = board?.[ladder] ?? [];
  const title = useId();
  return (
    <section className="standings" aria-labelledby={title}>
      <div className="standings-head">
        {/* The season id stays internal: it only selects the board. */}
        <h2 id={title}>Alpha League</h2>
        {board && (
          <div role="tablist" aria-label="Ladder" className="standings-tabs" onKeyDown={arrowKeys("[role=tab]", "horizontal", true)}>
            {(["softcore", "hardcore"] as const).map((l) => (
              <button
                key={l}
                type="button"
                role="tab"
                aria-selected={ladder === l}
                tabIndex={ladder === l ? 0 : -1}
                onClick={() => setLadder(l)}
              >
                {l === "softcore" ? "Softcore" : "Hardcore"}
              </button>
            ))}
          </div>
        )}
      </div>
      {board ? (
        <div role="tabpanel" aria-label={ladder === "softcore" ? "Softcore" : "Hardcore"} className="standings-body">
          {rows.length === 0 ? (
            <p className="standings-empty">No characters yet.</p>
          ) : (
            <ol className="standings-list" aria-label="Standings">
              {rows.slice(0, 5).map((s) => (
                <Row key={`${s.rank}-${s.character}`} s={s} />
              ))}
            </ol>
          )}
        </div>
      ) : (
        <p className="standings-empty">
          {league?.state === "unavailable" ? "Alpha League isn't available in this launcher build yet." : league ? "No current Alpha League standings." : ""}
        </p>
      )}
      <p className="standings-note">
        Provisional · not official{board ? ` · updated ${startedAgo(board.fetched_at)}` : ""}
      </p>
    </section>
  );
}
