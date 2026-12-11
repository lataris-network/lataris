// The site as an installable app, on the plain static file server (e2e/setup.ts), in a persistent Chromium
// profile (Chromium reports an off-the-record profile as not installable): the manifest; the service
// worker precaching only the start page, the offline page and the shell, pages network-first with each page's own HTML,
// plates and fonts kept as they are used; offline, a kept page opens as itself and any other gets the
// designed offline page; no installability errors; no install plate of the site's own.
// Desktop project only: one run is enough, and the checks do not depend on the viewport.
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, chromium, expect, type Page, test } from "@playwright/test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { documentTitle, route } from "../src/routes";

let profile = "";
let context: BrowserContext;
let page: Page;

test.describe.configure({ mode: "serial" });

test.beforeAll(async ({}, testInfo) => {
  test.skip(testInfo.project.name !== "desktop", "one run: the checks do not depend on the viewport");
  profile = mkdtempSync(path.join(tmpdir(), "ltr-site-pwa-"));
  context = await chromium.launchPersistentContext(profile, { baseURL: process.env.LTR_SITE_URL, viewport: { width: 1280, height: 800 } });
  page = context.pages()[0] ?? (await context.newPage());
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

test("the manifest names the site, with what an install sheet needs; every page links it", async () => {
  const r = await page.request.get("/manifest.webmanifest");
  expect(r.status()).toBe(200);
  expect(r.headers()["content-type"]).toBe("application/manifest+json");
  const m = (await r.json()) as Record<string, unknown> & { icons: { src: string }[]; screenshots: { src: string; form_factor: string }[] };
  expect(m).toMatchObject({ id: "/", name: "Lataris", short_name: "Lataris", start_url: "/", scope: "/", display: "standalone" });
  expect(m.screenshots.map((x) => x.form_factor)).toEqual(["wide", "narrow"]);
  for (const f of [...m.icons.map((i) => i.src), ...m.screenshots.map((x) => x.src), "apple-touch-icon.png"]) {
    expect((await page.request.get(`/${f}`)).status(), f).toBe(200);
  }
  for (const p of ["/", "/why", "/no-such-page", "/offline.html"]) {
    expect(await (await page.request.get(p)).text(), p).toContain('<link rel="manifest" href="/manifest.webmanifest">');
  }
  expect((await page.request.get("/sw.js")).headers()["content-type"]).toContain("javascript");
});

test("the service worker controls the site and precaches the start page, the offline page and the shell only", async () => {
  await page.goto("/");
  await page.waitForFunction(() => navigator.serviceWorker.controller !== null, null, { timeout: 20_000 });
  // The home page again, now through the worker: its plates and fonts are kept as they are used.
  await page.reload();
  await page.waitForLoadState("networkidle");
  const c = await cached(page);
  const precache = Object.entries(c).find(([n]) => n.startsWith("workbox-precache"))?.[1] ?? [];
  expect(precache).toContain("/offline.html");
  expect(precache.filter((p) => p.endsWith(".html")).sort()).toEqual(["/index.html", "/offline.html"]);
  expect(precache.some((p) => /\.(woff2|webp|png)$/.test(p))).toBe(false);
  expect((c["ltr-plates"] ?? []).some((p) => p.endsWith(".webp"))).toBe(true);
  expect((c["ltr-fonts"] ?? []).some((p) => p.endsWith(".woff2"))).toBe(true);
  expect(c["ltr-pages"]).toContain("/");
});

test("offline, a page read before opens as itself; any other gets the offline page; then they come back", async () => {
  const why = route("/why");
  await page.goto("/why");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(why.h1);
  await context.setOffline(true);
  // Its own HTML, its own title (no page stands in for another).
  await page.goto("/why");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(why.h1);
  await expect(page).toHaveTitle(documentTitle(why.title));

  await page.goto("/faq");
  // "You are offline" when the browser says so; "The site is not answering" when only the site is gone.
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(/^(You are offline|The site is not answering)$/);
  await expect(page).toHaveTitle("Offline · Lataris");
  await expect(page.getByText(`${route("/faq").label} is not kept on this device yet.`)).toBeVisible();
  await expect(page.getByRole("link", { name: "Try again" })).toHaveClass(/button-primary/);
  const kept = page.getByRole("list", { name: "Kept on this device" });
  await expect(kept.getByRole("link", { name: why.label })).toHaveAttribute("href", "/why");
  const results = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"]).analyze();
  expect(results.violations.map((v) => v.id)).toEqual([]);
  // The browser's "online" is only a hint: with the site still out of reach (it also flickers while the
  // network changes) the offline page stays, so it cannot cancel the page the reader opens from its list.
  const stayed = await page.evaluate(async () => {
    (window as unknown as { __stays: boolean }).__stays = true;
    window.dispatchEvent(new Event("online"));
    await new Promise((done) => setTimeout(done, 1500));
    return (window as unknown as { __stays?: boolean }).__stays === true;
  });
  expect(stayed).toBe(true);
  // From the offline page, a kept page opens.
  await kept.getByRole("link", { name: why.label }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(why.h1);

  await context.setOffline(false);
  await page.goto("/faq");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(route("/faq").h1);
  // An unknown address is still the not-found page, with its 404, and is not kept.
  const missing = await page.goto("/no-such-page");
  expect(missing?.status()).toBe(404);
  expect((await cached(page))["ltr-pages"]).not.toContain("/no-such-page");
});

test("Chromium finds nothing that stops the site installing; the site makes no install offer of its own", async () => {
  await page.goto("/");
  await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
  const cdp = await context.newCDPSession(page);
  const { installabilityErrors } = (await cdp.send("Page.getInstallabilityErrors")) as { installabilityErrors: unknown[] };
  expect(installabilityErrors).toEqual([]);
  await cdp.detach();
  const prevented = await page.evaluate(() => {
    const e = new Event("beforeinstallprompt", { cancelable: true });
    window.dispatchEvent(e);
    return e.defaultPrevented;
  });
  expect(prevented).toBe(false);
  await expect(page.locator(".pwa-dock")).toHaveCount(0);
});
