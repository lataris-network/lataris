// Real processes: latarisd (regtest) and ltr-walletd, talked to over JSON-RPC.

import AxeBuilder from "@axe-core/playwright";
import { type Browser, type BrowserContext, type BrowserContextOptions, expect, type Page, test } from "@playwright/test";
import { readFileSync } from "node:fs";
import { createServer } from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
export const STATE_FILE = path.join(REPO, "target", "wallet-e2e.json");

export interface Endpoint {
  url: string;
  cookie: string;
}

export interface WalletService extends Endpoint {
  origin: string;
  dir: string;
}

export interface State {
  dir: string;
  pids: number[];
  node: Endpoint;
  alice: WalletService;
  bob: WalletService & { address: string };
  carol: WalletService;
  /** A wallet service of its own for e2e/everyday.spec.ts: its wallet is made there, in the browser. */
  dave: WalletService;
  /** Three wallet services with no wallet, one per cosigner of e2e/shared.spec.ts (a 2-of-3 shared wallet). */
  shared: WalletService[];
  /** A fourth one: the device that starts over, and restores one of theirs. */
  spare: WalletService;
  /** A wallet service of its own for the split-sheets create test in e2e/everyday.spec.ts. */
  erin: WalletService;
}

export const PASSWORD = "alice wallet password";
export const NEW_PASSWORD = "alice's new wallet password";

export function loadState(): State {
  return JSON.parse(readFileSync(STATE_FILE, "utf8")) as State;
}

export function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const s = createServer();
    s.once("error", reject);
    s.listen(0, "127.0.0.1", () => {
      const addr = s.address();
      const port = typeof addr === "object" && addr ? addr.port : 0;
      s.close(() => resolve(port));
    });
  });
}

export async function rpc<T = unknown>(e: Endpoint, method: string, params: unknown = []): Promise<T> {
  const auth = Buffer.from(readFileSync(e.cookie, "utf8").trim()).toString("base64");
  const r = await fetch(e.url, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: `Basic ${auth}` },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
  });
  const body = (await r.json()) as { result?: T; error?: { code: number; message: string } };
  if (body.error) throw new Error(`${method}: ${body.error.message} (${body.error.code})`);
  return body.result as T;
}

export async function waitFor<T>(what: string, ms: number, probe: () => Promise<T | undefined>): Promise<T> {
  const end = Date.now() + ms;
  let last: unknown;
  while (Date.now() < end) {
    try {
      const v = await probe();
      if (v !== undefined) return v;
    } catch (e) {
      last = e;
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`timed out waiting for ${what}${last ? `: ${String(last)}` : ""}`);
}

/** A sign-in link as `ltr-wallet-cli weburl` prints it: a fresh one-time token from `websignin`. */
export async function loginLink(w: WalletService): Promise<string> {
  const { token } = await rpc<{ token: string }>(w, "websignin");
  return `${w.origin}/#token=${token}`;
}

/** Where a signed-in tab keeps its session's CSRF token (sessionStorage; CSRF_KEY in src/api.ts). Only
 * the sign-in's answer carries it, and every /api call needs it beside the cookie. */
export const CSRF_KEY = "ltr.wallet.csrf";

/** The CSRF token of the session signed in in `page`'s tab ("" when none). */
export function csrfToken(page: Page): Promise<string> {
  return page.evaluate((key) => sessionStorage.getItem(key) ?? "", CSRF_KEY);
}

export async function mine(s: State, n: number, address: string): Promise<number> {
  await rpc(s.node, "generatetoaddress", [n, address]);
  return rpc<number>(s.node, "getblockcount");
}

/** The ARIA element-reference getters (`ariaLabelledByElements`, `ariaDescribedByElements`, …). */
const ARIA_ELEMENTS_GETTER = /^aria[A-Z]\w*Elements$/;

/**
 * Firefox's content process crashes (SIGSEGV: a null write in Element::GetAttrAssociatedElementsForBindings; stock
 * Firefox 153 ESR and 162 and Playwright's Firefox 159 alike) once one element's `ariaLabelledByElements`, or another
 * `aria…Elements` getter, has been read from two script worlds. In these suites the two are Playwright's isolated
 * world, which reads it to find elements by role and name, and the page's own world, where axe and Playwright's
 * main-world selectors read it. The wallet itself never reads these getters. On Firefox every context therefore
 * hides them from the page's world before the page runs: axe and Playwright then read the aria-* attributes, which
 * name the same elements, and only the isolated world reads the getters. Other engines are left as they are.
 */
export async function guardContext(context: BrowserContext) {
  if (context.browser()?.browserType().name() !== "firefox") return;
  await context.addInitScript((source) => {
    const getter = new RegExp(source);
    const proto = Element.prototype as unknown as Record<string, unknown>;
    for (const name of Object.getOwnPropertyNames(Element.prototype)) if (getter.test(name)) delete proto[name];
  }, ARIA_ELEMENTS_GETTER.source);
}

/** A new browser context, with the Firefox guard above. */
export async function newContext(browser: Browser, options: BrowserContextOptions): Promise<BrowserContext> {
  const context = await browser.newContext(options);
  await guardContext(context);
  return context;
}

/** No WCAG 2.2 A/AA violations axe can detect. */
export async function accessible(page: Page) {
  if (page.context().browser()?.browserType().name() === "firefox") {
    const shown = await page.evaluate(
      (source) => Object.getOwnPropertyNames(Element.prototype).filter((n) => new RegExp(source).test(n)),
      ARIA_ELEMENTS_GETTER.source,
    );
    expect(shown, "on Firefox, the context is made with newContext or guardContext (the harness), or axe crashes the page").toEqual([]);
  }
  // The page's h1 first: a screen still being drawn after a navigation would be checked without it (axe's
  // page-has-heading-one). The rule stays as it is: a page that never shows an h1 fails here instead.
  await expect(page.getByRole("heading", { level: 1 }).first(), "the page shows its h1 before axe checks it").toBeAttached();
  // axe measures the colours the page has now. A link's colour moves over a short transition (--t-state)
  // when the theme changes, and a check that starts inside it reads a colour between the two themes (the
  // same links failed color-contrast on WebKit, and on Chromium with a longer transition). Finish the
  // running transitions, so the check is of the colours the page settles on, on every engine alike.
  await page.evaluate(() => {
    for (const a of document.getAnimations()) if (a instanceof CSSTransition) a.finish();
  });
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
    .analyze();
  expect(
    results.violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`),
  ).toEqual([]);
}

/** Nothing wider than the viewport. */
export async function fitsWidth(page: Page) {
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  expect(overflow).toBeLessThanOrEqual(1);
  // Nor does content spill out of its box (which the page width alone would not show).
  const spilled = await page.evaluate(() =>
    [...document.querySelectorAll<HTMLElement>(".stat, .card, .fact, .notice, .ledger-row, .figure")]
      .filter((el) => el.scrollWidth > el.clientWidth + 1)
      .map((el) => el.textContent?.slice(0, 60)),
  );
  expect(spilled).toEqual([]);
}

/** The value of a ledger row (or an old stat) by its label. */
export function stat(page: Page, label: string) {
  return page
    .locator(".ledger-row, .stat")
    .filter({ has: page.locator("dt", { hasText: new RegExp(`^${label}$`) }) })
    .locator("dd");
}

/**
 * For a test that replaces the camera: skips it, and closes `cam` (a page already opened on the wallet), on an engine
 * that cannot fake one. The fake needs navigator.mediaDevices and a canvas.captureStream that gives a video track; an
 * engine build without them has no camera to fake. Playwright's WebKit on Linux has both, yet the page's call never
 * reaches the test's getUserMedia, so no track ever exists there; camera reading is covered on Chromium and Firefox.
 * Call it before the first step that needs the fake camera.
 */
export async function skipWithoutFakeCamera(cam: Page): Promise<void> {
  const canFake = await cam.evaluate(() => {
    if (!navigator.mediaDevices || typeof HTMLCanvasElement.prototype.captureStream !== "function") return false;
    const c = document.createElement("canvas");
    c.width = 2;
    c.height = 2;
    c.getContext("2d")?.fillRect(0, 0, 2, 2);
    try {
      const stream = c.captureStream(1);
      const ok = stream.getVideoTracks().length > 0;
      for (const t of stream.getTracks()) t.stop();
      return ok;
    } catch {
      return false;
    }
  });
  const skip = !canFake || process.env.LTR_E2E_ENGINE === "webkit";
  if (skip) await cam.close();
  test.skip(skip, "this engine cannot fake a camera here (no video track from canvas.captureStream, or WebKit on Linux, where getUserMedia cannot be replaced)");
}
