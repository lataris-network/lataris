// Real processes: latarisd (regtest) and ltr-walletd, talked to over JSON-RPC.

import AxeBuilder from "@axe-core/playwright";
import { expect, type Page } from "@playwright/test";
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

/** No WCAG 2.2 A/AA violations axe can detect. */
export async function accessible(page: Page) {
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
