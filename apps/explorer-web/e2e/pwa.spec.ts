// The explorer as an installable app, on the real service (e2e/setup.ts), in a persistent Chromium profile
// (Chromium reports an off-the-record profile as not installable): the manifest, the service worker
// keeping the shell only, the offline state (stale figures never shown as current), API answers never from
// a cache, no installability errors, the install plate, and the iPhone hint in the search help.
// Desktop project only: one run is enough, and the checks do not depend on the viewport.
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, chromium, expect, type Page, test } from "@playwright/test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { explorerCaughtUp, loadState, mine } from "./harness";

const s = loadState();
let profile = "";
let context: BrowserContext;
let page: Page;

test.describe.configure({ mode: "serial" });

test.beforeAll(async ({}, testInfo) => {
  test.skip(testInfo.project.name !== "desktop", "one run: the checks do not depend on the viewport");
  profile = mkdtempSync(path.join(tmpdir(), "ltr-explorer-pwa-"));
  context = await chromium.launchPersistentContext(profile, { baseURL: s.explorer, viewport: { width: 1280, height: 800 } });
  page = context.pages()[0] ?? (await context.newPage());
});

test.afterAll(async () => {
  await context?.close();
  if (profile) rmSync(profile, { recursive: true, force: true });
});

/** The names of every cached request, by cache. */
function cached(p: Page) {
  return p.evaluate(async () => {
    const out: Record<string, string[]> = {};
    for (const name of await caches.keys()) {
      out[name] = (await (await caches.open(name)).keys()).map((r) => new URL(r.url).pathname);
    }
    return out;
  });
}

/** What Chromium does when it would install the app (headless Chromium never offers by itself). */
function offerInstall(p: Page) {
  return p.evaluate(() => {
    const e = new Event("beforeinstallprompt", { cancelable: true }) as Event & Record<string, unknown>;
    e.prompt = () => Promise.resolve();
    e.userChoice = Promise.resolve({ outcome: "dismissed", platform: "web" });
    window.dispatchEvent(e);
  });
}

test("the manifest names the explorer, with what an install sheet needs", async () => {
  const r = await page.request.get("/manifest.webmanifest");
  expect(r.status()).toBe(200);
  expect(r.headers()["content-type"]).toBe("application/manifest+json");
  const m = (await r.json()) as Record<string, unknown> & {
    icons: { src: string; sizes: string; purpose: string }[];
    screenshots: { src: string; sizes: string; form_factor: string }[];
  };
  expect(m).toMatchObject({ id: "/", name: "Lataris Explorer", short_name: "Explorer", start_url: "/", scope: "/", display: "standalone" });
  expect(m.theme_color).toBe("#e3e5e7");
  for (const [sizes, purpose] of [["192x192", "any"], ["512x512", "any"], ["512x512", "maskable"], ["512x512", "monochrome"]]) {
    expect(m.icons.some((i) => i.sizes === sizes && i.purpose === purpose), `${sizes} ${purpose}`).toBe(true);
  }
  expect(m.screenshots.map((x) => x.form_factor)).toEqual(["wide", "narrow"]);
  for (const f of [...m.icons.map((i) => i.src), ...m.screenshots.map((x) => x.src), "apple-touch-icon.png"]) {
    const img = await page.request.get(`/${f}`);
    expect(img.status(), f).toBe(200);
    expect(img.headers()["content-type"], f).toBe("image/png");
  }
  // The page links it, and the browser's colours follow the header rail in both schemes.
  await page.goto("/");
  await expect(page.locator('link[rel="manifest"]')).toHaveAttribute("href", "/manifest.webmanifest");
  await expect(page.locator('meta[name="theme-color"]')).toHaveCount(2);
});

test("the service worker registers, controls the page and keeps the shell only", async () => {
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await page.waitForFunction(() => navigator.serviceWorker.controller !== null, null, { timeout: 20_000 });
  const scope = await page.evaluate(async () => (await navigator.serviceWorker.ready).scope);
  expect(scope).toBe(`${s.explorer}/`);
  // The worker is checked against the server every time, never kept.
  const sw = await page.request.get("/sw.js");
  expect(sw.headers()["cache-control"]).toBe("no-cache");
  expect(sw.headers()["content-type"]).toContain("javascript");
  const c = await cached(page);
  const all = Object.values(c).flat();
  expect(all).toContain("/index.html");
  expect(all.some((p) => p.startsWith("/api"))).toBe(false);
  expect(all.some((p) => /\.(png|webp)$/.test(p))).toBe(false);
});

test("API answers are never served from a cache, and the live feed is never routed", async () => {
  const api: { path: string; fromWorker: boolean }[] = [];
  page.on("response", (r) => {
    const u = new URL(r.url());
    if (u.pathname.startsWith("/api/")) api.push({ path: u.pathname, fromWorker: r.fromServiceWorker() });
  });
  const before = await explorerCaughtUp(s);
  await page.goto("/");
  await expect(page.locator(".overview-figure .figure-value")).toHaveText(String(before));
  // A new block: a reload shows it at once (an answer kept from before would show the old tip).
  await mine(s, 1);
  const after = await explorerCaughtUp(s);
  await page.reload();
  await expect(page.locator(".overview-figure .figure-value")).toHaveText(String(after));
  expect(api.some((a) => a.path === "/api/summary")).toBe(true);
  // /api/events stays a plain stream between the page and the server.
  expect(api.filter((a) => a.path === "/api/events").every((a) => !a.fromWorker)).toBe(true);
  const all = Object.values(await cached(page)).flat();
  expect(all.filter((p) => p.startsWith("/api"))).toEqual([]);
});

test("offline: the shell opens, the band says so, the figures are marked not current, then resume", async () => {
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
  await context.setOffline(true);
  const band = page.getByRole("status").filter({ hasText: "You are offline. Figures resume when the connection returns." });
  await expect(band).toBeVisible();
  await expect(band).toContainText("Last updated");
  await expect(page.locator(".rail-status")).toContainText("Offline");
  await expect(page.locator("main")).toHaveAttribute("data-offline", "true");
  await expect(page.locator("main")).toHaveAttribute("aria-describedby", "offline-note");
  // The figures step back from the ink: they are the last ones received.
  const ink = await page.evaluate(() => getComputedStyle(document.body).color);
  const figure = await page.locator(".overview-figure .figure-value").evaluate((e) => getComputedStyle(e).color);
  expect(figure).not.toBe(ink);
  await expect(page.locator(".overview-figure .figure-plate")).toHaveCSS("border-top-style", "dashed");
  const results = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"]).analyze();
  expect(results.violations.map((v) => v.id)).toEqual([]);

  // A page never opened before still opens from the shell, with the band.
  await page.goto("/mempool");
  await expect(page.getByRole("heading", { level: 1, name: "Mempool" })).toBeVisible();
  await expect(band).toBeVisible();

  await context.setOffline(false);
  await expect(band).toHaveCount(0);
  await expect(page.locator("main")).not.toHaveAttribute("data-offline", "true");
  await expect(page.locator(".rail-status")).not.toContainText("Offline");
});

test("offline cold start: a data page opened with no connection says so, then fills in when it returns", async () => {
  // The worker and the network's name are kept from the visits above; this page starts with no connection.
  await page.goto("/");
  await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
  await context.setOffline(true);
  const cold = await context.newPage();
  await cold.goto("/blocks");
  await expect(cold.getByRole("heading", { level: 1, name: "Blocks" })).toBeVisible();
  await expect(cold.getByRole("status").filter({ hasText: "You are offline. Figures resume when the connection returns." })).toBeVisible();
  await expect(cold.locator(".rail-status")).toContainText("Offline");
  await expect(cold.locator(".net-mark")).toHaveText("Regtest");
  await expect(cold.getByText("The blocks will appear when the connection returns.")).toBeVisible();
  await expect(cold.getByText(/Could not load|Loading blocks/)).toHaveCount(0);
  const results = await new AxeBuilder({ page: cold }).withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"]).analyze();
  expect(results.violations.map((v) => v.id)).toEqual([]);
  await context.setOffline(false);
  await expect(cold.locator(".blocks-ledger tbody tr").first()).toBeVisible();
  await expect(cold.getByText("You are offline.")).toHaveCount(0);
  await cold.close();
});

test("Chromium finds nothing that stops the explorer installing", async () => {
  await page.goto("/");
  await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
  const cdp = await context.newCDPSession(page);
  const { installabilityErrors } = (await cdp.send("Page.getInstallabilityErrors")) as { installabilityErrors: unknown[] };
  expect(installabilityErrors).toEqual([]);
  await cdp.detach();
});

test("the install plate: only on the browser's offer, a plate not the key tag, put away and remembered", async () => {
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Install" })).toHaveCount(0);
  await offerInstall(page);
  const plate = page.getByRole("complementary", { name: "Install the app" });
  await expect(plate).toBeVisible();
  await expect(plate).toContainText("Open the explorer in its own window");
  await expect(plate.getByRole("button", { name: "Install" })).toHaveClass(/button-secondary/);
  // The view's one red key tag stays the search's.
  await expect(page.locator(".button-primary, button:not([class])")).toHaveCount(1);
  const results = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"]).analyze();
  expect(results.violations.map((v) => v.id)).toEqual([]);
  await plate.getByRole("button", { name: "Not now" }).click();
  await expect(plate).toHaveCount(0);
  await page.reload();
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await offerInstall(page);
  await page.waitForTimeout(300);
  await expect(page.getByRole("complementary", { name: "Install the app" })).toHaveCount(0);
});

test("the search help tells an iPhone how to add the explorer to the Home Screen; nobody else", async ({ browser }) => {
  const iphone = await browser.newContext({
    baseURL: s.explorer,
    viewport: { width: 390, height: 844 },
    userAgent:
      "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1",
  });
  const p = await iphone.newPage();
  await p.goto("/search");
  await expect(p.getByText("tap Share, then Add to Home Screen")).toBeVisible();
  // Only in the help: the overview has no such line.
  await p.goto("/");
  await expect(p.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await expect(p.getByText("Add to Home Screen")).toHaveCount(0);
  await iphone.close();
  await page.goto("/search");
  await expect(page.getByRole("heading", { level: 1, name: "Search" })).toBeVisible();
  await expect(page.getByText("Add to Home Screen")).toHaveCount(0);
});
