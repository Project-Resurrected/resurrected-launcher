// @vitest-environment jsdom
// #445: hosted multiplayer as a third Play mode, only in a build that has it.
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { ApiContext } from "../api/context";
import { createFixtureApi, HOSTED_STATES, type AccountFixture, type FixtureApi } from "../api/fixtures";
import type { LauncherError } from "../api/types";
import { violations } from "../gate/gate";
import { Shell } from "../shell/Shell";
import { ToastProvider } from "../ui/Toast";

const NAME = "Hosted multiplayer";
const SIGNED_IN: AccountFixture = { account: "signed_in", league: "none", hosted: "ready" };
let api: FixtureApi | null = null;

function mount(account: AccountFixture, key = "ready", change: (api: FixtureApi) => void = () => {}) {
  api = createFixtureApi(key, { tick: 60_000, account, signInMs: null });
  change(api);
  const user = userEvent.setup();
  render(
    <ApiContext.Provider value={api}>
      <ToastProvider>
        <Shell product="pd2r" />
      </ToastProvider>
    </ApiContext.Provider>,
  );
  return { api, user };
}

const PLAYS = ["playProduct", "playAlpha", "playHosted", "updateAlpha", "startOperation"];
const plays = (a: FixtureApi) => a.calls.map((c) => c.name).filter((n) => PLAYS.includes(n));
const toggle = () => screen.findByRole("button", { name: /^Play mode/ });
const refusing = (code: LauncherError["code"], message: string) => (a: FixtureApi) => {
  a.playHosted = () => Promise.reject({ code, message } satisfies LauncherError);
};

async function chooseHosted(user: ReturnType<typeof userEvent.setup>) {
  await user.click(await toggle());
  await user.click(screen.getByRole("menuitemradio", { name: NAME }));
}
async function playHosted(user: ReturnType<typeof userEvent.setup>) {
  await chooseHosted(user);
  await user.click(await screen.findByRole("button", { name: "Play" }));
}

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  api?.dispose();
  api = null;
});

describe("a build without hosted multiplayer", () => {
  it.each(["ready", "offline", "update", "install", "running"])("%s: shows nothing of it", async (scene) => {
    const { user } = mount({ account: "signed_in", league: "none" }, scene);
    await screen.findByRole("heading", { level: 1 });
    const mode = await screen.findByRole("button", { name: /^Play mode/ }, { timeout: 300 }).catch(() => null);
    if (mode) {
      await user.click(mode);
      expect(screen.getAllByRole("menuitemradio").map((i) => i.textContent)).toEqual(["Standard", "Alpha League"]);
    }
    expect(document.body.textContent).not.toMatch(/hosted/i);
  });
});

describe("hosted multiplayer", () => {
  it("is chosen by keyboard, starts nothing by that, and its Play starts only it", async () => {
    const { api, user } = mount(SIGNED_IN);
    (await toggle()).focus();
    await user.keyboard("{ArrowDown}");
    expect(screen.getAllByRole("menuitemradio").map((i) => i.textContent)).toEqual(["Standard", "Alpha League", NAME]);
    await user.keyboard("{ArrowDown}{ArrowDown}{Enter}");
    expect((await toggle()).getAttribute("aria-label")).toBe(`Play mode: ${NAME}`);
    expect(document.activeElement).toBe(await toggle());
    expect(plays(api)).toEqual([]);
    await user.click(await screen.findByRole("button", { name: "Play" }));
    await waitFor(() => expect(plays(api)).toEqual(["playHosted"]));
  });

  it("signed out: asks for a sign-in and starts nothing", async () => {
    const { api, user } = mount({ ...SIGNED_IN, account: "signed_out" });
    await chooseHosted(user);
    expect(screen.getByText(`${NAME} · sign in to play`)).toBeTruthy();
    await user.click(await screen.findByRole("button", { name: "Play" }));
    expect((await screen.findByText(`${NAME} needs a Project account.`)).closest("[role=status]")).toBeTruthy();
    expect(plays(api)).toEqual([]);
  });

  it("with an update of PD2R, offers only the shared Update", async () => {
    const { api, user } = mount(SIGNED_IN, "update");
    await chooseHosted(user);
    expect(screen.queryByRole("button", { name: /^Play \d/ })).toBeNull();
    await user.click(await screen.findByRole("button", { name: "Update" }));
    await waitFor(() => expect(api.calls.map((c) => c.name)).toContain("inspectOperation"));
    expect(plays(api).filter((n) => n !== "startOperation")).toEqual([]);
  });

  it("names every new character the servers refused, and only in its own mode", async () => {
    const { user } = mount({ ...SIGNED_IN, hosted: "refused" });
    await toggle();
    expect(document.body.textContent).not.toMatch(/already have a hosted character/);
    await chooseHosted(user);
    const notice = (await screen.findByText("Ashwalker wasn't added to the servers.")).closest("[role=status]")!;
    expect(notice.textContent).toBe(
      "Ashwalker wasn't added to the servers. You already have a hosted character with this name. Make one with another name. Also not added: Moorlight.",
    );
  });

  it.each([
    ["wrong_build", /servers run another version of PD2R/],
    ["suspended", /suspended from hosted multiplayer/],
    ["no_rooms", /release has no hosted multiplayer/],
    ["season_ended", /season has ended or is frozen.*can't play Hosted multiplayer/],
  ] as const)("%s: says why Play stopped, without a diagnostic", async (hosted, words) => {
    expect(HOSTED_STATES).toContain(hosted);
    const { api, user } = mount({ ...SIGNED_IN, hosted });
    await playHosted(user);
    await waitFor(() => expect(document.body.textContent).toMatch(words));
    expect(document.body.textContent).not.toMatch(/refused$|_build|no_rooms/);
    expect(plays(api)).toEqual(["playHosted"]);
  });

  it.each([
    ["sign_in_refused", "not_eligible: x", /doesn't have Hosted multiplayer access/],
    ["account_unavailable", "x", /account service can't be reached/],
    ["game_running", "x", /Quit Diablo II: Resurrected, then try again/],
    ["hosted_refused", "brand_new: C:\\secret", /Hosted multiplayer couldn't start\. Try again\./],
    ["hosted_refused", "save_folder: C:\\secret", /PD2RHosted is a link or a file/],
    ["alpha_loader_settings", "trusted_mods: x", /Hosted multiplayer can't start because trusted_mods .* PD2RHosted /],
  ] as const)("%s (%s) has its own words", async (code, message, words) => {
    const { user } = mount(SIGNED_IN, "ready", refusing(code, message));
    await playHosted(user);
    await waitFor(() => expect(document.body.textContent).toMatch(words));
    expect(document.body.textContent).not.toMatch(/secret|PD2RLeague/);
  });

  it("a session that ended meanwhile asks for a sign-in", async () => {
    const { api, user } = mount(SIGNED_IN);
    await toggle();
    api.loseSession();
    await playHosted(user);
    expect(await screen.findByText(`${NAME} needs a Project account.`)).toBeTruthy();
    expect(plays(api)).toEqual([]);
  });

  it("shows its own setup progress and keeps Play locked to it", async () => {
    let progress: (phase: "packing" | "launching") => void = () => {};
    const { user } = mount(SIGNED_IN, "ready", (a) => {
      const listen = a.onProgress.bind(a);
      a.onProgress = (cb) => {
        progress = (phase) =>
          cb({ product_id: "pd2r-hosted", kind: "install", phase, bytes: null, files: [1, 2], elapsed_ms: 1 } as unknown as Parameters<typeof cb>[0]);
        return listen(cb);
      };
      a.playHosted = () => new Promise(() => {});
    });
    await playHosted(user);
    await screen.findByText(`Starting ${NAME}`);
    act(() => progress("packing"));
    expect(await screen.findByText(`Preparing ${NAME} MPQ`)).toBeTruthy();
    act(() => progress("launching"));
    expect(await screen.findByText(/Getting your characters from the servers/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Play" })).toBeNull();
  });

  it("the open menu and the refusals have no accessibility violations", async () => {
    const { user } = mount({ ...SIGNED_IN, hosted: "refused" });
    await chooseHosted(user);
    await screen.findByText(/wasn't added to the servers/);
    expect(await violations()).toEqual([]);
    await user.click(await toggle());
    expect(await violations()).toEqual([]);
  });
});
