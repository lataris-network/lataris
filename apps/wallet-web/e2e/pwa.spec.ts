// The web wallet as an installable desktop app (the "pwa" project, after the flows have made Alice's wallet),
// on a real ltr-walletd (e2e/setup.ts), in a persistent Chromium profile (Chromium reports an off-the-record
// profile as not installable): the manifest; the worker keeping the shell only; every /api answer marked
// no-store and never cached; the network in the window's title; offline, the shell opens and says the
// service cannot be reached (nothing kept is shown); no installability errors; the install plate; and
// inside the desktop app's window (Tauri), no worker and no install offer.
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, chromium, expect, type Page, test } from "@playwright/test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { csrfToken, loadState, loginLink } from "./harness";

const s = loadState();
let profile = "";
let context: BrowserContext;
let page: Page;

test.describe.configure({ mode: "serial" });

test.beforeAll(async () => {
  profile = mkdtempSync(path.join(tmpdir(), "ltr-wallet-pwa-"));
  context = await chromium.launchPersistentContext(profile, { baseURL: s.alice.origin, viewport: { width: 1280, height: 800 } });
  page = context.pages()[0] ?? (await context.newPage());
  await page.goto(await loginLink(s.alice));
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
});

test.afterAll(async () => {
  await context?.close();
  if (profile) rmSync(profile, { recursive: true, force: true });
});

function cached(p: Page) {
  return p.evaluate(async () => {
    const out: Record<string, string[]> = {};
    for (const name of await caches.keys()) {
      out[name] = (await (await caches.open(name)).keys()).map((r) => new URL(r.url).pathname);
    }
    return out;
  });
}

function offerInstall(p: Page) {
  return p.evaluate(() => {
    const e = new Event("beforeinstallprompt", { cancelable: true }) as Event & Record<string, unknown>;
    e.prompt = () => Promise.resolve();
    e.userChoice = Promise.resolve({ outcome: "dismissed", platform: "web" });
    window.dispatchEvent(e);
    return e.defaultPrevented;
  });
}

test("the manifest names the wallet, with what an install sheet needs", async () => {
  const r = await page.request.get("/manifest.webmanifest");
  expect(r.status()).toBe(200);
  expect(r.headers()["content-type"]).toBe("application/manifest+json");
  const m = (await r.json()) as Record<string, unknown> & { icons: { src: string }[]; screenshots: { src: string }[] };
  expect(m).toMatchObject({ id: "/", name: "Lataris Wallet", short_name: "Wallet", start_url: "/", scope: "/", display: "standalone" });
  for (const f of [...m.icons.map((i) => i.src), ...m.screenshots.map((x) => x.src), "apple-touch-icon.png"]) {
    expect((await page.request.get(`/${f}`)).status(), f).toBe(200);
  }
  // One build serves every network: the window's title says which.
  await expect(page).toHaveTitle("Overview · Lataris Wallet · Regtest");
});

test("the worker controls the wallet and keeps the shell only; every /api answer is no-store and never cached", async () => {
  await page.waitForFunction(() => navigator.serviceWorker.controller !== null, null, { timeout: 20_000 });
  // The page's own question, through the worker: with the tab's CSRF token, as the wallet asks it.
  const answer = await page.evaluate(async (token) => {
    const r = await fetch("/api/session", { headers: { "x-csrf-token": token } });
    return { status: r.status, cache: r.headers.get("cache-control"), body: (await r.json()) as Record<string, unknown> };
  }, await csrfToken(page));
  expect(answer).toMatchObject({ status: 200, cache: "no-store", body: { network: "regtest" } });
  expect(answer.body).not.toHaveProperty("csrf");
  expect((await page.request.get("/api/nothing")).headers()["cache-control"]).toBe("no-store");
  // A navigation under /api is the service's own answer (the cookie without the token: refused), never
  // the shell the worker keeps.
  const nav = await page.goto("/api/session");
  expect(nav?.status()).toBe(403);
  expect(nav?.headers()["content-type"] ?? "").not.toContain("text/html");
  await expect(page.locator("#root")).toHaveCount(0);
  // Every page of the wallet reads the service again: nothing of the API is kept.
  for (const p of ["/history", "/receive", "/"]) {
    await page.goto(p);
    await page.waitForLoadState("networkidle");
  }
  const all = Object.values(await cached(page)).flat();
  expect(all).toContain("/index.html");
  expect(all.filter((p) => p.startsWith("/api"))).toEqual([]);
  expect(all.some((p) => /\.png$/.test(p))).toBe(false);
});

test("offline, the shell opens and says the wallet service cannot be reached; nothing kept is shown", async () => {
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await context.setOffline(true);
  await page.reload();
  await expect(page.getByText("The wallet service could not be reached. Check that it is running.")).toBeVisible();
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toHaveCount(0);
  await context.setOffline(false);
  await page.goto(await loginLink(s.alice));
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
});

test("Chromium finds nothing that stops the wallet installing", async () => {
  await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
  const cdp = await context.newCDPSession(page);
  const { installabilityErrors } = (await cdp.send("Page.getInstallabilityErrors")) as { installabilityErrors: unknown[] };
  expect(installabilityErrors).toEqual([]);
  await cdp.detach();
});

test("the install plate: only on the browser's offer, a plate not the key tag, put away and remembered", async () => {
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  expect(await offerInstall(page)).toBe(true);
  const plate = page.getByRole("complementary", { name: "Install the app" });
  await expect(plate).toContainText("Open the wallet in its own window, from your desktop.");
  await expect(plate.getByRole("button", { name: "Install" })).toHaveClass(/button-secondary/);
  const results = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"]).analyze();
  expect(results.violations.map((v) => v.id)).toEqual([]);
  await plate.getByRole("button", { name: "Not now" }).click();
  await expect(plate).toHaveCount(0);
  await page.reload();
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await offerInstall(page);
  await page.waitForTimeout(300);
  await expect(plate).toHaveCount(0);
});

test("inside the desktop app's window no worker is registered and no install is offered", async () => {
  // Tauri marks every page it opens (window.isTauri); the desktop app's wallet window keeps nothing on disk.
  const dir = mkdtempSync(path.join(tmpdir(), "ltr-wallet-desktop-"));
  const desktop = await chromium.launchPersistentContext(dir, { baseURL: s.alice.origin });
  try {
    await desktop.addInitScript(() => Object.defineProperty(window, "isTauri", { value: true }));
    const p = desktop.pages()[0] ?? (await desktop.newPage());
    await p.goto(await loginLink(s.alice));
    await expect(p.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
    await p.waitForLoadState("networkidle");
    await p.waitForTimeout(1_500);
    expect(await p.evaluate(async () => (await navigator.serviceWorker.getRegistrations()).length)).toBe(0);
    expect(await p.evaluate(() => navigator.serviceWorker.controller)).toBeNull();
    expect(await offerInstall(p)).toBe(false);
    await expect(p.getByRole("complementary", { name: "Install the app" })).toHaveCount(0);
  } finally {
    await desktop.close();
    rmSync(dir, { recursive: true, force: true });
  }
});
