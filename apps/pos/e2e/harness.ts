// Real processes: latarisd (regtest), two ltr-walletd services (the shop and a customer) and the POS
// server, talked to through @ltr/sdk itself.

import AxeBuilder from "@axe-core/playwright";
import { JsonRpcClient, NodeClient, WalletClient } from "@ltr/sdk";
import { cookieAuth } from "@ltr/sdk/node";
import { amountParts, digitGroups, fractionGroups, GROUP_SEPARATOR } from "@ltr/ui-kit";
import { expect, type Page } from "@playwright/test";
import { readFileSync } from "node:fs";
import { createServer } from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
export const STATE_FILE = path.join(REPO, "target", "pos-e2e.json");
export const CUSTOMER_PASSWORD = "customer wallet password";

export interface Endpoint {
  url: string;
  cookie: string;
}

export interface State {
  dir: string;
  pids: number[];
  node: Endpoint;
  shop: Endpoint;
  customer: Endpoint & { address: string };
  /** The POS server, with the default expiry (900 s). */
  pos: string;
  /** A second POS server whose invoices expire after 4 seconds. */
  quick: string;
  /** A third POS server that needs its access token (LOCKED_TOKEN) once per browser. */
  locked: string;
}

/** The third server's LTR_POS_ACCESS_TOKEN: base64 (upper and lower case, `+`, `/`, `=`), as `openssl rand -base64 32` makes. */
export const LOCKED_TOKEN = "Q2hh+cmdl/QWNjZXNzVG9rZW4xMjM0NTY3ODkwYWI=";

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

export function rpc(e: Endpoint): JsonRpcClient {
  return new JsonRpcClient({ url: e.url, auth: cookieAuth(e.cookie) });
}

export function nodeClient(s: State): NodeClient {
  return new NodeClient(rpc(s.node));
}

export function wallet(e: Endpoint): WalletClient {
  return new WalletClient(rpc(e), "regtest");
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

export async function mine(s: State, n: number, address: string): Promise<void> {
  await nodeClient(s).call("generatetoaddress", [n, address]);
}

/** The customer pays `amount` LTR to `address` from their own wallet service. */
export async function pay(s: State, address: string, amount: string): Promise<string> {
  const w = wallet(s.customer);
  await w.call("unlock", { password: CUSTOMER_PASSWORD, timeout: 60 });
  const { txid } = await w.send({ address, amount });
  await w.call("lock", []);
  return txid;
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
}

// The kit groups digits in threes. When the separator is white space it draws the gap with
// CSS, so the page text has none; a visible separator (a comma) would be in the text. These build what
// the page's text holds from the kit itself, so no separator is typed here.
const SEP = GROUP_SEPARATOR.trim() === "" ? "" : GROUP_SEPARATOR;

/** The typed amount as the till's figure holds it in text: `"1234.5"` → `"1234.5"` (or `"1,234.5"`). */
export function shownTyped(text: string): string {
  const [whole = "", frac] = text.split(".");
  return digitGroups(whole).join(SEP) + (frac === undefined ? "" : `.${fractionGroups(frac).join("")}`);
}

/** An amount with all 8 decimals, as the kit's ledger and large figure hold it in text: `"1.50000000"`. */
export function shownLedger(units: bigint): string {
  const p = amountParts(units, { decimals: "ledger" });
  return p.sign + p.whole.join(SEP) + (p.fraction.length ? `.${p.fraction.join("")}` : "");
}
