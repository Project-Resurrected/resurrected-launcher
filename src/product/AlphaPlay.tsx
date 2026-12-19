// Alpha League from the PD2R Play button (#328). Choosing a mode is local: it never launches,
// checks access or prompts. Only Play in Alpha League checks the sign-in and the Alpha role, then
// hands over to native Alpha play (#329, connected in #330); unconfigured builds answer "unavailable".
import { useCallback, useEffect, useId, useState, useSyncExternalStore } from "react";
import { useApi } from "../api/context";
import { subscribe } from "../api/subscribe";
import {
  isLauncherError,
  type AccountStatus,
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

/** Explicit outcome when Alpha setup finishes without launching Diablo or fails (#365). */
export type AlphaOutcome =
  | { kind: "ready"; detail: string }
  | { kind: "error"; text: string };

export interface AlphaSetupState {
  active: boolean;
  samples: Sample[];
  /** True once a setup phase (other than `launching`) or setup outcome arrived for this play. */
  sawSetup: boolean;
  setupSucceeded: boolean;
  outcome: AlphaOutcome | null;
}

const INITIAL_SETUP: AlphaSetupState = {
  active: false,
  samples: [],
  sawSetup: false,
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
  start() {
    this.set({ active: true, samples: [], sawSetup: false, setupSucceeded: false, outcome: null });
  }
  progress(event: ProgressEvent) {
    if (!this.state.active) return;
    const kept = this.state.samples.filter((s) => s.event.kind === event.kind).slice(-30);
    this.set({
      ...this.state,
      sawSetup: this.state.sawSetup || event.phase !== "launching",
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
    this.set({ active: false, samples: [], sawSetup: false, setupSucceeded: false, outcome });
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

/** Player-facing label, bar percentage and detail line for an active Alpha setup (#365). */
export function alphaProgressView(samples: Sample[]): { label: string; percent: number | null; detail: string } {
  const stats = progressStats(samples);
  const last = samples.at(-1)?.event ?? null;
  const phase = last?.phase;
  const fileCount = (verb: string) =>
    stats.filesDone !== null && stats.filesTotal !== null
      ? `${verb} ${formatCount(stats.filesDone)} of ${formatCount(stats.filesTotal)} files`
      : null;

  switch (phase) {
    case "planning":
      return { label: "Checking Alpha League setup", percent: null, detail: "Checking your game installation…" };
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
        label: "Downloading Alpha League files",
        percent: stats.percent,
        detail: parts.join(" · ") || "Downloading only files not already in Standard",
      };
    }
    case "extracting":
      return {
        label: "Preparing Alpha League files",
        percent: stats.percent,
        detail:
          stats.bytesDone !== null && stats.bytesTotal !== null
            ? `${formatBytes(stats.bytesDone)} of ${formatBytes(stats.bytesTotal)} unpacked`
            : "Unpacking downloaded files",
      };
    case "packing":
      return {
        label: "Preparing Alpha League MPQ",
        percent: stats.percent,
        detail: fileCount("Packed")
          ? `${fileCount("Packed")} · this can take a few minutes`
          : "Building Alpha League archive locally · this can take a few minutes",
      };
    case "verifying":
      return {
        label: "Verifying Alpha League files",
        percent: stats.percent,
        detail: fileCount("Checked") ?? "Checking file integrity",
      };
    case "activating":
      return {
        label: "Finalizing Alpha League setup",
        percent: stats.percent,
        detail: fileCount("Moved") ?? "Moving prepared files into place",
      };
    case "committing":
    case "cleaning_up":
      return {
        label: "Finishing Alpha League setup",
        percent: null,
        detail: "Recording the Alpha League installation",
      };
    case "recovering":
      return {
        label: "Recovering Alpha League files",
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
      return {
        label: "Starting Alpha League",
        percent: null,
        detail: "Checking Alpha League access and setup…",
      };
  }
}

/** Seconds to wait after an outage when the service sends no retry hint, and the most any hint may ask. */
export const DEFAULT_RETRY_S = 30;
export const MAX_RETRY_S = 300;
const retryAfter = (hint: number | null) => Math.min(Math.max(hint ?? DEFAULT_RETRY_S, 1), MAX_RETRY_S);

/** The local Alpha League status (no network), read again on every state event. */
export function useAlphaLeague(enabled: boolean): AlphaLeagueStatus | null {
  const api = useApi();
  const [status, setStatus] = useState<AlphaLeagueStatus | null>(null);
  useEffect(() => {
    if (!enabled) return;
    let live = true;
    const load = () =>
      void api.getAlphaLeagueStatus().then(
        (s) => live && setStatus(s),
        () => live && setStatus({ state: "unavailable" }),
      );
    load();
    const sub = subscribe(api.onStateChanged(load));
    return () => {
      live = false;
      sub.stop();
    };
  }, [api, enabled]);
  return enabled ? status : null;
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
      store.start();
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

  const clear = useCallback(() => {
    setBlock(null);
    store.clearOutcome();
  }, [store]);

  return { block, setup, play, clear };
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
  const season = board?.season ?? available?.season ?? null;
  const rows = board?.[ladder] ?? [];
  const title = useId();
  return (
    <section className="standings" aria-labelledby={title}>
      <div className="standings-head">
        <h2 id={title} title={season ? `Alpha League · ${season}` : undefined}>
          Alpha League{season && <span className="standings-season"> · {season}</span>}
        </h2>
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
