// @vitest-environment jsdom
// #328: Standard / Alpha League from PD2R's one Play button, and the optional global Sign in.
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { readFileSync } from "node:fs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiContext } from "../api/context";
import { createFixtureApi, FIXTURE_SEASON, type AccountFixture, type FixtureApi } from "../api/fixtures";
import { Shell } from "../shell/Shell";
import { violations } from "../gate/gate";
import { ToastProvider } from "../ui/Toast";

let api: FixtureApi | null = null;

function mount(account: AccountFixture, key = "ready") {
  api = createFixtureApi(key, { tick: 60_000, account, signInMs: null });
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

const ACCOUNT_CALLS = ["signIn", "cancelSignIn", "signOut", "getAlphaAccess", "playAlpha", "playProduct"];
const accountCalls = (a: FixtureApi) => a.calls.map((c) => c.name).filter((n) => ACCOUNT_CALLS.includes(n));
const play = () => screen.findByRole("button", { name: "Play" });
const toggle = () => screen.findByRole("button", { name: /^Play mode/ });
const blocked = (b: HTMLElement) => b.getAttribute("aria-disabled") === "true";
const sidebar = () => screen.getByRole("navigation", { name: "Launcher" });
/** The active league panel: always there on PD2R with the account service. */
const panel = () => screen.getByRole("region", { name: /^Alpha League/ });
/** Its rows, which only the confirmed eligible owner sees. */
const standings = () => within(panel()).queryByRole("list", { name: "Standings" });

async function choose(user: ReturnType<typeof userEvent.setup>, mode: "Standard" | "Alpha League") {
  await user.click(await toggle());
  await user.click(screen.getByRole("menuitemradio", { name: mode }));
}

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  api?.dispose();
  api = null;
  vi.useRealTimers();
});

describe("a build without the account service (shipped builds today)", () => {
  it("shows the single Play and no Sign in, as before", async () => {
    const { api, user } = mount({ account: "unavailable" });
    await user.click(await play());
    expect(screen.queryByRole("button", { name: /^Play mode/ })).toBeNull();
    expect(within(sidebar()).queryByRole("button", { name: "Sign in" })).toBeNull();
    expect(screen.queryByRole("region", { name: /^Alpha League/ })).toBeNull();
    await waitFor(() => expect(accountCalls(api)).toEqual(["playProduct"]));
  });
});

describe("the Play mode", () => {
  it("defaults to Standard, and choosing a mode by keyboard never launches, checks access or prompts", async () => {
    const { api, user } = mount({ account: "signed_out", league: "none" });
    const t = await toggle();
    expect(t.getAttribute("aria-label")).toBe("Play mode: Standard");
    t.focus();
    await user.keyboard("{ArrowDown}");
    const items = screen.getAllByRole("menuitemradio");
    expect(items.map((i) => [i.textContent, i.getAttribute("aria-checked")])).toEqual([
      ["Standard", "true"],
      ["Alpha League", "false"],
    ]);
    expect(document.activeElement).toBe(items[0]);
    await user.keyboard("{ArrowDown}{Enter}");
    expect((await toggle()).getAttribute("aria-label")).toBe("Play mode: Alpha League");
    expect(document.activeElement).toBe(await toggle());
    // Escape closes without choosing.
    await user.keyboard("{ArrowDown}{Escape}");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(accountCalls(api)).toEqual([]);
    expect(screen.getByText(/Alpha League · sign in to play/)).toBeTruthy();
  });

  it("shows the current mode in full above Play, with a chevron, open or closed, as wide as Play", async () => {
    const { api, user } = mount({ account: "signed_out", league: "none" });
    const t = await toggle();
    const stack = t.closest(".play-stack")!;
    // The selector comes first (above), then the one red Play; ⋯ stays beside Play.
    expect([...stack.querySelectorAll("button")].map((b) => b.getAttribute("aria-label") ?? b.textContent)).toEqual(["Play mode: Standard", "Play"]);
    expect(t.className).toMatch(/\bghost\b/);
    expect(t.className).not.toMatch(/\bprimary\b/);
    expect(stack.nextElementSibling?.querySelector("button")?.getAttribute("aria-label")).toBe("Manage PD2R");
    expect(t.textContent).toBe("Standard▾");
    await user.click(t);
    expect((await toggle()).textContent).toBe("Standard▾");
    await user.click(screen.getByRole("menuitemradio", { name: "Alpha League" }));
    expect((await toggle()).textContent).toBe("Alpha League▾");
    // By keyboard: Enter opens, arrows move, Enter chooses; the visible text follows.
    (await toggle()).focus();
    await user.keyboard("{Enter}");
    expect(document.activeElement?.textContent).toBe("Alpha League");
    await user.keyboard("{ArrowUp}{Enter}");
    expect((await toggle()).textContent).toBe("Standard▾");
    expect(document.activeElement).toBe(await toggle());
    expect(accountCalls(api)).toEqual([]);
    // Same width in both modes: it stretches to Play, never truncates, and only Play is red.
    const css = readFileSync("src/product/product.css", "utf8");
    expect(css).toMatch(/\.play-stack > \.menu-wrap \{\s*position: absolute;\s*left: 0;\s*right: 0;\s*bottom: calc\(100% \+ 6px\);/);
    expect(css).toMatch(/\.btn\.wide\.mode-select \{\s*width: 100%;\s*min-height: 34px;/);
    expect(css).toMatch(/\.mode-select > span \{[^}]*white-space: nowrap;/);
  });

  it("a pointer choice refocuses the selector without a ring; the keyboard keeps a subdued one", async () => {
    const { user } = mount({ account: "signed_out", league: "none" });
    const focus = vi.spyOn(HTMLElement.prototype, "focus");
    const ringFor = () => focus.mock.calls.at(-1)?.[0];
    await choose(user, "Alpha League");
    expect(document.activeElement).toBe(await toggle());
    expect(ringFor()).toEqual({ focusVisible: false });
    await user.keyboard("{Enter}{ArrowUp}{Enter}");
    expect(document.activeElement).toBe(await toggle());
    expect(ringFor()).toEqual({ focusVisible: true });
    await user.keyboard("{Enter}{Escape}");
    expect(ringFor()).toEqual({ focusVisible: true });
    focus.mockRestore();
    // 2px and muted, not the 3px white ring, and only on :focus-visible.
    const css = readFileSync("src/product/product.css", "utf8");
    expect(css).toMatch(/\.btn\.mode-select:focus-visible,\s*\.mode-menu \[role="menuitemradio"\]:focus-visible \{\s*outline: 2px solid var\(--muted\);/);
    expect(css).not.toMatch(/\.mode-select:focus[^-]/);
  });

  it("the news column scrolls instead of growing under the tabs at 1024x640", () => {
    const css = readFileSync("src/product/product.css", "utf8");
    expect(css).toMatch(/\.side \{[^}]*max-height: calc\(100vh - 130px\);\s*overflow-y: auto;/);
    expect(css).toMatch(/@media \(max-height: 760px\) \{[^@]*\.side \.feed-summary \{\s*display: none;/);
  });

  it("keeps the compact mode selector above Play on Patch Notes", async () => {
    const { api, user } = mount({ account: "signed_out", league: "none" });
    await user.click(await screen.findByRole("tab", { name: "Patch Notes" }));
    const stack = (await toggle()).closest(".topact .play-stack")!;
    expect(stack.querySelector(".mode-select")?.textContent).toContain("Standard");
    expect(stack.querySelector(".primary")).toBe(await play());
    await choose(user, "Alpha League");
    expect((await toggle()).textContent).toContain("Alpha League");
    expect(accountCalls(api)).toEqual([]);
  });

  it("Standard plays account-free, whatever the account says", async () => {
    const { api, user } = mount({ account: "signed_out", access: "unavailable", league: "pending" });
    await choose(user, "Alpha League");
    await choose(user, "Standard");
    await user.click(await play());
    await waitFor(() => expect(accountCalls(api)).toEqual(["playProduct"]));
  });

  it("fails closed with an honest notice while native Alpha play (#329) is not connected", async () => {
    const { api, user } = mount({ account: "signed_in" });
    await choose(user, "Alpha League");
    const p = await play();
    expect(blocked(p)).toBe(true);
    const why = document.getElementById(p.getAttribute("aria-describedby")!)!;
    expect(why.textContent).toMatch(/isn't available in this launcher build yet/);
    await user.click(p);
    expect(accountCalls(api)).toEqual([]);
    // The league panel stays, with a placeholder and no rows.
    expect(standings()).toBeNull();
    expect(within(panel()).getByText(/isn't available in this launcher build yet/)).toBeTruthy();
  });
});

describe("Alpha League Play", () => {
  it("signed out: asks for a sign-in, never the role, and never falls back to Standard", async () => {
    const { api, user } = mount({ account: "signed_out", league: "none" });
    await choose(user, "Alpha League");
    await user.click(await play());
    const notice = await screen.findByText(/Alpha League needs a Project account/);
    expect(accountCalls(api)).toEqual([]);
    expect(standings()).toBeNull();
    await user.click(within(notice.closest(".notice") as HTMLElement).getByRole("button", { name: "Sign in" }));
    expect(await within(sidebar()).findByText("Finish in browser")).toBeTruthy();
    api.finishSignIn(true);
    expect(await within(sidebar()).findByText("Signed in")).toBeTruthy();
    await waitFor(() => expect(screen.queryByText(/Alpha League needs a Project account/)).toBeNull());
    expect(accountCalls(api)).toEqual(["signIn"]);
  });

  it("eligible: checks the role and launches Alpha, with Softcore and Hardcore standings and fallen characters", async () => {
    const { api, user } = mount({ account: "signed_in", league: "committed" });
    await choose(user, "Alpha League");
    expect(screen.getByText(/Alpha League · progress uploaded/)).toBeTruthy();
    const standings = panel();
    expect(within(standings).getByText(/Provisional · not official/)).toBeTruthy();
    expect(within(standings).queryByText("Fallen")).toBeNull();
    within(standings).getByRole("tab", { name: "Softcore" }).focus();
    await user.keyboard("{ArrowRight}");
    expect(within(standings).getByRole("tab", { name: "Hardcore" }).getAttribute("aria-selected")).toBe("true");
    expect(within(standings).getByText("Fallen").closest("li")!.textContent).toMatch(/Thornreach/);
    await user.click(await play());
    await waitFor(() => expect(accountCalls(api)).toEqual(["getAlphaAccess", "playAlpha"]));
  });

  it("role removed: refuses Alpha and says pending progress is kept", async () => {
    const { api, user } = mount({ account: "signed_in", access: "not_eligible", league: "pending" });
    await choose(user, "Alpha League");
    expect(screen.getByText(/progress saved on this PC · uploads automatically/)).toBeTruthy();
    expect(standings()).toBeNull();
    await user.click(await play());
    expect(await screen.findByText(/doesn't have Alpha League access/)).toBeTruthy();
    expect(screen.getByText(/progress on this PC is kept/)).toBeTruthy();
    expect(accountCalls(api)).toEqual(["getAlphaAccess"]);
  });

  it("outage: waits the default delay with no retry hint, then Play retries", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const { api } = mount({ account: "signed_in", access: "unavailable", league: "none" });
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    await choose(user, "Alpha League");
    await user.click(await play());
    expect(await screen.findByText(/can't be reached/)).toBeTruthy();
    expect(screen.getByText(/Try again in 30 s/)).toBeTruthy();
    // Unknown eligibility: no standings.
    expect(standings()).toBeNull();
    expect(blocked(await play())).toBe(true);
    await user.click(await play());
    expect(accountCalls(api)).toEqual(["getAlphaAccess"]);
    for (let i = 0; i < 30; i++) await act(() => vi.advanceTimersByTime(1000));
    expect(blocked(await play())).toBe(false);
    expect(screen.getByText(/Choose Play to try again/)).toBeTruthy();
    api.setAccess("eligible");
    await user.click(await play());
    await waitFor(() => expect(accountCalls(api)).toEqual(["getAlphaAccess", "getAlphaAccess", "playAlpha"]));
  });

  it("a conflict keeps both copies and says so", async () => {
    mount({ account: "signed_in", league: "kept_local" });
    const user = userEvent.setup();
    await choose(user, "Alpha League");
    expect(screen.getByText(/Both are kept/)).toBeTruthy();
    expect(screen.getByText(/your progress is kept on this PC/)).toBeTruthy();
  });
});

describe("who sees Alpha League data", () => {
  it("standings hide when the role check refuses an account that was eligible", async () => {
    const { api, user } = mount({ account: "signed_in", league: "pending" });
    await choose(user, "Alpha League");
    expect(standings()).toBeTruthy();
    api.setAccess("not_eligible");
    await user.click(await play());
    expect(await screen.findByText(/doesn't have Alpha League access/)).toBeTruthy();
    expect(standings()).toBeNull();
    // Its own pending progress is still mentioned.
    expect(screen.getByText(/progress on this PC is kept/)).toBeTruthy();
  });

  it("standings hide on sign-out, and the next sign-in shows them only once eligible again", async () => {
    const { user } = mount({ account: "signed_in", league: "committed" });
    await choose(user, "Alpha League");
    expect(standings()).toBeTruthy();
    await user.click(await within(sidebar()).findByRole("button", { name: "Sign out" }));
    await within(sidebar()).findByRole("button", { name: "Sign in" });
    expect(standings()).toBeNull();
    // Signed out sees no cached progress either.
    expect(screen.queryByText(/progress uploaded/)).toBeNull();
    expect(screen.getByText(/Alpha League · sign in to play/)).toBeTruthy();
  });

  it("another account's cached progress and standings stay hidden", async () => {
    const { user } = mount({ account: "signed_in", league: "pending", cache: "other" });
    await choose(user, "Alpha League");
    expect(standings()).toBeNull();
    expect(screen.queryByText(/progress saved on this PC/)).toBeNull();
    expect(screen.getByText(/Alpha League · invite only/)).toBeTruthy();
  });

  it("an expired eligibility hides standings but keeps the owner's pending notice", async () => {
    const { user } = mount({ account: "signed_in", league: "pending", cache: "expired" });
    await choose(user, "Alpha League");
    expect(standings()).toBeNull();
    expect(screen.getByText(/progress saved on this PC · uploads automatically/)).toBeTruthy();
  });

  it("a lost session refreshes the shared account, asks for a sign-in and hides standings", async () => {
    const { api, user } = mount({ account: "signed_in", league: "committed" });
    await choose(user, "Alpha League");
    expect(standings()).toBeTruthy();
    expect(await within(sidebar()).findByText("Signed in")).toBeTruthy();
    api.loseSession();
    await user.click(await play());
    expect(await screen.findByText(/Alpha League needs a Project account/)).toBeTruthy();
    expect(await within(sidebar()).findByRole("button", { name: "Sign in" })).toBeTruthy();
    expect(standings()).toBeNull();
    expect(accountCalls(api)).toEqual(["getAlphaAccess"]);
  });

  it("standings show in Standard too, below the news, without choosing a mode or calling the account", async () => {
    const { api, user } = mount({ account: "signed_in", league: "committed" });
    await waitFor(() => expect(standings()).toBeTruthy());
    expect((await toggle()).getAttribute("aria-label")).toBe("Play mode: Standard");
    expect(within(panel()).getByRole("heading").textContent).toBe(`Alpha League · ${FIXTURE_SEASON}`);
    const side = panel().closest(".side")!;
    const news = await waitFor(() => side.querySelector<HTMLElement>(".feed-item")!);
    // News first, then the league.
    expect(news.compareDocumentPosition(panel()) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await choose(user, "Alpha League");
    expect(standings()).toBeTruthy();
    await choose(user, "Standard");
    expect(standings()).toBeTruthy();
    expect(accountCalls(api)).toEqual([]);
  });

  it("everyone else sees one placeholder line in the panel, never rows, tabs or account details", async () => {
    const cases: [AccountFixture, RegExp][] = [
      [{ account: "signed_out", league: "committed" }, /Sign in to see the Alpha League standings/],
      [{ account: "signed_in", league: "committed", cache: "expired" }, /once your Alpha League invite is confirmed/],
      [{ account: "signed_in", league: "committed", cache: "other" }, /once your Alpha League invite is confirmed/],
      [{ account: "signed_in", league: "unavailable" }, /isn't available in this launcher build yet/],
      [{ account: "signed_in", league: "none", board: "none" }, /appear after your first Alpha League upload/],
      [{ account: "signed_in", league: "committed", board: "empty" }, /No characters yet/],
    ];
    for (const [fixture, text] of cases) {
      const { api } = mount(fixture);
      expect(await within(await screen.findByRole("region", { name: /^Alpha League/ })).findByText(text)).toBeTruthy();
      expect(standings()).toBeNull();
      if (fixture.board !== "empty") expect(within(panel()).queryByRole("tab")).toBeNull();
      expect(panel().textContent).not.toMatch(/fixture-account|Quietbolt|Thornreach/);
      expect(accountCalls(api)).toEqual([]);
      cleanup();
      api.dispose();
    }
  });

  it("a refused role check turns the panel's rows into the invite-only line", async () => {
    const { api, user } = mount({ account: "signed_in", league: "committed" });
    await choose(user, "Alpha League");
    expect(standings()).toBeTruthy();
    api.setAccess("not_eligible");
    await user.click(await play());
    expect(await within(panel()).findByText(/This account doesn't have access/)).toBeTruthy();
    expect(standings()).toBeNull();
  });
});

describe("the global Sign in", () => {
  it("sits above Settings on every product and keeps one row through every state", async () => {
    const { user } = mount({ account: "signed_out" });
    await within(sidebar()).findByRole("button", { name: "Sign in" });
    const items = [...sidebar().querySelectorAll("button")].map((b) => b.textContent);
    expect(items.indexOf("Sign in")).toBe(items.indexOf("Settings") - 1);
    await user.click(screen.getByRole("button", { name: "Diablo II: Resurrected 09" }));
    expect(within(sidebar()).getByRole("button", { name: "Sign in" })).toBeTruthy();
    // The league panel is PD2R's only.
    expect(screen.queryByRole("region", { name: /^Alpha League/ })).toBeNull();
    const css = readFileSync("src/shell/shell.css", "utf8");
    expect(css).toMatch(/\.sidebar \.account \{\s*margin-top: auto;\s*min-height: 50px;/);
  });

  it("cancel while waiting for the browser: no error, and a late answer does not sign in", async () => {
    const { api, user } = mount({ account: "signed_out" });
    await user.click(await within(sidebar()).findByRole("button", { name: "Sign in" }));
    await within(sidebar()).findByText("Finish in browser");
    const cancel = await within(sidebar()).findByRole("button", { name: "Cancel sign-in" });
    await user.click(cancel);
    expect(await within(sidebar()).findByRole("button", { name: "Sign in" })).toBeTruthy();
    api.finishSignIn(true);
    await waitFor(() => expect(within(sidebar()).queryByText("Signed in")).toBeNull());
    expect(screen.queryByRole("alert")).toBeNull();
    expect(accountCalls(api)).toEqual(["signIn", "cancelSignIn"]);
  });

  it("a refused sign-in says so; sign-out returns to Sign in", async () => {
    const { api, user } = mount({ account: "signed_out" });
    await user.click(await within(sidebar()).findByRole("button", { name: "Sign in" }));
    await within(sidebar()).findByText("Finish in browser");
    api.finishSignIn(false);
    expect(await screen.findByText("Sign-in didn't complete. Try again.")).toBeTruthy();
    await user.click(await within(sidebar()).findByRole("button", { name: "Sign in" }));
    api.finishSignIn(true);
    await user.click(await within(sidebar()).findByRole("button", { name: "Sign out" }));
    expect(await within(sidebar()).findByRole("button", { name: "Sign in" })).toBeTruthy();
  });
});

describe("axe-core (#328)", () => {
  it("the mode menu, standings, the sign-in notice and the sign-in wait have no violations", async () => {
    const { api, user } = mount({ account: "signed_out", league: "committed" });
    await user.click(await toggle());
    expect(await violations()).toEqual([]);
    await user.click(screen.getByRole("menuitemradio", { name: "Alpha League" }));
    await user.click(await play());
    await screen.findByText(/Alpha League needs a Project account/);
    expect(standings()).toBeNull();
    expect(await violations()).toEqual([]);
    await user.click(within(sidebar()).getByRole("button", { name: "Sign in" }));
    await within(sidebar()).findByText("Finish in browser");
    expect(await violations()).toEqual([]);
    api.finishSignIn(true);
    await within(sidebar()).findByText("Signed in");
    expect(await violations()).toEqual([]);
  });

  it("signed-in eligible standings have no violations", async () => {
    const { user } = mount({ account: "signed_in", league: "committed" });
    await choose(user, "Alpha League");
    expect(standings()).toBeTruthy();
    expect(await violations()).toEqual([]);
  });
});
