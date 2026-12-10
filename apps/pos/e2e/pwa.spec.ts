// The point of sale as an installable app (the "pwa" project, after the flows), on the real POS server
// (e2e/setup.ts), in a persistent Chromium profile (Chromium reports an off-the-record profile as not
// installable): the manifest; the worker keeping the shell only and the server's real 404 for a missing
// file; the server's API never from a cache; offline, the band and no charging; no installability errors;
// the install plate; the receipt printing in an installed (standalone) window; the iPhone hint.
import AxeBuilder from "@axe-core/playwright";
import { parsePaymentUri } from "@ltr/sdk";
import { type BrowserContext, chromium, expect, type Page, test } from "@playwright/test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { loadState, mine, pay, wallet } from "./harness";

const s = loadState();
let profile = "";
let context: BrowserContext;
let page: Page;

test.describe.configure({ mode: "serial" });

test.beforeAll(async () => {
  profile = mkdtempSync(path.join(tmpdir(), "ltr-pos-pwa-"));
  context = await chromium.launchPersistentContext(profile, { baseURL: s.pos, viewport: { width: 1280, height: 800 } });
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

async function keypad(p: Page) {
  await p.goto("/");
  await expect(p.getByTestId("amount")).toHaveText("0");
}

test("the manifest names the point of sale, standalone and free to turn, with what an install sheet needs", async () => {
  const r = await page.request.get("/manifest.webmanifest");
  expect(r.status()).toBe(200);
  expect(r.headers()["content-type"]).toBe("application/manifest+json");
  const m = (await r.json()) as Record<string, unknown> & { icons: { src: string; purpose: string }[]; screenshots: { src: string }[] };
  expect(m).toMatchObject({
    id: "/",
    name: "Lataris Point of Sale",
    short_name: "Point of Sale",
    start_url: "/",
    scope: "/",
    display: "standalone",
    orientation: "any",
  });
  expect(m.icons.map((i) => i.purpose).sort()).toEqual(["any", "any", "maskable", "maskable", "monochrome"]);
  for (const f of [...m.icons.map((i) => i.src), ...m.screenshots.map((x) => x.src), "apple-touch-icon.png"]) {
    const img = await page.request.get(`/${f}`);
    expect(img.status(), f).toBe(200);
    expect(img.headers()["content-type"], f).toBe("image/png");
  }
});

test("the worker controls the till and keeps the shell only; a missing file is a real 404", async () => {
  await keypad(page);
  await page.waitForFunction(() => navigator.serviceWorker.controller !== null, null, { timeout: 20_000 });
  const sw = await page.request.get("/sw.js");
  expect(sw.status()).toBe(200);
  expect(sw.headers()["cache-control"]).toBe("no-cache");
  for (const p of ["/no-such-worker.js", "/assets/old-build.js", "/missing.webmanifest"]) {
    const r = await page.request.get(p);
    expect(r.status(), p).toBe(404);
    expect(r.headers()["content-type"], p).toContain("text/plain");
  }
  const all = Object.values(await cached(page)).flat();
  expect(all).toContain("/index.html");
  expect(all.some((p) => p.startsWith("/api"))).toBe(false);
});

test("the server's API is never served from a cache", async () => {
  await keypad(page);
  const session = await page.evaluate(async () => {
    const r = await fetch("/api/session");
    return { status: r.status, cache: r.headers.get("cache-control") };
  });
  expect(session).toEqual({ status: 200, cache: "no-store" });
  await page.keyboard.type("0.25");
  await page.getByRole("button", { name: "Charge 0.25 LTR" }).click();
  await expect(page.getByTestId("status")).toHaveText("Waiting for payment");
  const all = Object.values(await cached(page)).flat();
  expect(all.filter((p) => p.startsWith("/api"))).toEqual([]);
  await page.getByRole("button", { name: /Cancel|New sale/ }).first().click();
});

test("offline: the band says so, charging waits, and resumes with the connection", async () => {
  await keypad(page);
  await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
  const before = (await wallet(s.shop).listInvoices()).length;
  await page.keyboard.type("2");
  const charge = page.getByRole("button", { name: "Charge 2 LTR" });
  await expect(charge).toBeEnabled();
  await context.setOffline(true);
  const band = page.getByRole("status").filter({ hasText: "You are offline. Charging resumes when the connection returns." });
  await expect(band).toBeVisible();
  await expect(charge).toBeDisabled();
  await expect(charge).toHaveAttribute("aria-describedby", "offline-note");
  // Enter, the keyboard's charge, waits too.
  await page.keyboard.press("Enter");
  const results = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"]).analyze();
  expect(results.violations.map((v) => v.id)).toEqual([]);
  // The shell still opens offline.
  await page.reload();
  await expect(band).toBeVisible();
  await context.setOffline(false);
  await expect(band).toHaveCount(0);
  expect((await wallet(s.shop).listInvoices()).length).toBe(before);
});

test("Chromium finds nothing that stops the point of sale installing", async () => {
  await keypad(page);
  await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
  const cdp = await context.newCDPSession(page);
  const { installabilityErrors } = (await cdp.send("Page.getInstallabilityErrors")) as { installabilityErrors: unknown[] };
  expect(installabilityErrors).toEqual([]);
  await cdp.detach();
});

test("the install plate: only on the browser's offer, a plate not the key tag, put away and remembered", async () => {
  await keypad(page);
  await expect(page.getByRole("button", { name: "Install" })).toHaveCount(0);
  const offer = () =>
    page.evaluate(() => {
      const e = new Event("beforeinstallprompt", { cancelable: true }) as Event & Record<string, unknown>;
      e.prompt = () => Promise.resolve();
      e.userChoice = Promise.resolve({ outcome: "dismissed", platform: "web" });
      window.dispatchEvent(e);
    });
  await offer();
  const plate = page.getByRole("complementary", { name: "Install the app" });
  await expect(plate).toBeVisible();
  await expect(plate.getByRole("button", { name: "Install" })).toHaveClass(/button-secondary/);
  await plate.getByRole("button", { name: "Not now" }).click();
  await expect(plate).toHaveCount(0);
  await page.reload();
  await expect(page.getByTestId("amount")).toHaveText("0");
  await offer();
  await page.waitForTimeout(300);
  await expect(plate).toHaveCount(0);
});

test("installed (standalone), the receipt still prints: window.print() runs and the sheet is the slip alone", async ({ browser }) => {
  // Headless Chromium opens no app window, so the till is told it runs standalone (display-mode), and the
  // print dialog is counted rather than shown.
  const standalone = await browser.newContext({ baseURL: s.pos, viewport: { width: 1024, height: 768 } });
  await standalone.addInitScript(() => {
    const real = window.matchMedia.bind(window);
    window.matchMedia = (q: string) => (/display-mode:\s*standalone/.test(q) ? real("all") : real(q));
    (window as unknown as { printed: number }).printed = 0;
    window.print = () => {
      (window as unknown as { printed: number }).printed += 1;
    };
  });
  const till = await standalone.newPage();
  await keypad(till);
  expect(await till.evaluate(() => matchMedia("(display-mode: standalone)").matches)).toBe(true);
  await till.keyboard.type("0.5");
  await till.getByRole("button", { name: "Charge 0.5 LTR" }).click();
  await expect(till.getByTestId("status")).toHaveText("Waiting for payment");
  const uri = (await till.locator(".pos-link code").textContent()) ?? "";
  await pay(s, parsePaymentUri(uri, "regtest").address, "0.5");
  await mine(s, 1, s.customer.address);
  await till.getByRole("button", { name: "Receipt" }).click();
  const receipt = till.getByRole("region", { name: "Receipt", exact: true });
  await expect(receipt).toBeVisible();
  await till.getByRole("button", { name: "Print" }).click();
  expect(await till.evaluate(() => (window as unknown as { printed: number }).printed)).toBe(1);
  await till.emulateMedia({ media: "print" });
  await expect(receipt).toBeVisible();
  for (const sel of [".topbar", ".footer", ".pwa-dock", ".offline-band", ".actions"]) {
    for (const el of await till.locator(sel).all()) await expect(el, sel).toBeHidden();
  }
  await standalone.close();
});

test("the footer tells an iPhone or iPad how to add the till to the Home Screen; nobody else", async ({ browser }) => {
  const ipad = await browser.newContext({
    baseURL: s.pos,
    viewport: { width: 820, height: 1180 },
    userAgent:
      "Mozilla/5.0 (iPad; CPU OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1",
  });
  const p = await ipad.newPage();
  await keypad(p);
  await expect(p.locator("footer")).toContainText("tap Share, then Add to Home Screen, and sign in from the new icon");
  await ipad.close();
  await keypad(page);
  await expect(page.getByText("Add to Home Screen")).toHaveCount(0);
});
