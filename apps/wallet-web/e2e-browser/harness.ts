// Real processes for the browser wallet's end-to-end tests: latarisd (regtest, with a read credential for
// the explorer and a `wallet`-role credential for broadcasting), ltr-explorer (--wallet-api,
// --wallet-node-cookie), ltr-walletd as the "node's wallet" that mines, funds and receives payments, and
// server.mjs, the static site with wallet.caddy's headers. The helpers below drive the pages and scan for
// leaks.

import AxeBuilder from "@axe-core/playwright";
import { type Browser, type BrowserContext, expect, type Page } from "@playwright/test";
import { pbkdf2Sync } from "node:crypto";
import { readFileSync } from "node:fs";
import { createServer } from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
export const STATE_FILE = path.join(REPO, "target", "wallet-browser-e2e.json");
export const SHOTS_DIR = process.env.LTR_SHOTS_DIR ?? "test-results/shots";
export const WALLET_CADDY = path.join(REPO, "contrib", "deploy", "templates", "caddy", "sites", "wallet.caddy");

export interface Endpoint {
  url: string;
  cookie: string;
}

export interface State {
  dir: string;
  /** Only processes this run started: latarisd, ltr-walletd, ltr-explorer, the static server. */
  pids: number[];
  node: Endpoint;
  /** The node's wallet: it holds the mined coins and the address the browser wallet pays. */
  funder: Endpoint & { password: string };
  /** The explorer's own address (not the site's): health, for waiting. */
  explorer: string;
  /** The wallet site (server.mjs): what the browser opens. */
  origin: string;
  /** server.mjs's side door: `POST <ctl>/visitor` starts the next visitor of the wallet service. */
  ctl: string;
  /** A funder address: the browser wallet pays it. */
  recipient: string;
  miner: string;
}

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

/** Mine `n` blocks to the node wallet's miner address; returns the new height. */
export async function mine(s: State, n: number): Promise<number> {
  await rpc(s.node, "generatetoaddress", [n, s.miner]);
  return rpc<number>(s.node, "getblockcount");
}

/** Resolves once the explorer has indexed the node's tip (its health answer is public). */
export async function explorerCaughtUp(s: State): Promise<number> {
  const height = await rpc<number>(s.node, "getblockcount");
  await waitFor("the explorer to index the tip", 60_000, async () => {
    const r = await fetch(`${s.explorer}/api/health`);
    const h = (await r.json()) as { ok: boolean; height: number | null };
    return h.ok && h.height === height ? true : undefined;
  });
  return height;
}

/** The node's wallet pays `amount` coins to `address` (unconfirmed until the next block); returns the txid. */
export async function pay(s: State, address: string, amount: string): Promise<string> {
  await rpc(s.funder, "unlock", { password: s.funder.password, timeout: 60 });
  const r = await rpc<{ txid: string }>(s.funder, "send", { address, amount });
  return r.txid;
}

/** Pay and mine one block, then wait for the explorer. */
export async function fundConfirmed(s: State, address: string, amount: string): Promise<string> {
  const txid = await pay(s, address, amount);
  await mine(s, 1);
  await explorerCaughtUp(s);
  return txid;
}

/** Start the next visitor of the wallet service: each browser context asks as someone else, so the
 * explorer's per-visitor budgets (20,000 keys per 10 minutes) hold for one test, not for the whole run. */
export async function newVisitor(s: State): Promise<void> {
  const r = await fetch(`${s.ctl}/visitor`, { method: "POST" });
  if (!r.ok) throw new Error(`visitor: ${r.status}`);
}

interface LoggedRequest {
  method: string;
  url: string;
  headers: Record<string, string | string[] | undefined>;
  body: string;
  status: number | null;
  retryAfter?: string | null;
  answer?: string;
}

/** Every request the site's server has seen since the run began: the page's and its workers' (Playwright
 * does not report a worker's), as one text per request (method, URL, headers, body, answer). */
export async function serverRequests(s: State): Promise<LoggedRequest[]> {
  const r = await fetch(`${s.ctl}/log`);
  return (await r.json()) as LoggedRequest[];
}

/** How many keys the answered /history requests so far asked about, and how many of them were different. */
export async function keysAsked(s: State): Promise<{ asked: number; distinct: number }> {
  const lists = (await serverRequests(s))
    .filter((q) => q.url.endsWith("/history") && q.status === 200)
    .map((q) => (JSON.parse(q.body || "{}") as { keys?: string[] }).keys ?? []);
  return { asked: lists.reduce((n, k) => n + k.length, 0), distinct: new Set(lists.flat()).size };
}

export function requestText(list: LoggedRequest[]): string {
  return list.map((q) => `${q.method} ${q.url}\n${JSON.stringify(q.headers)}\n${q.body}`).join("\n\n");
}

/** A fresh browser context on the wallet site, as a new visitor. */
export async function openContext(
  browser: Browser,
  s: State,
  options: Parameters<Browser["newContext"]>[0] = {},
): Promise<BrowserContext> {
  await newVisitor(s);
  return browser.newContext({ baseURL: s.origin, ...options });
}

/** The BIP-39 seed of a phrase, as hex: PBKDF2-HMAC-SHA512, salt "mnemonic" + passphrase, 2048 rounds. */
export function seedHex(words: string[], passphrase = ""): string {
  const phrase = words.join(" ").normalize("NFKD");
  const salt = `mnemonic${passphrase}`.normalize("NFKD");
  return pbkdf2Sync(phrase, salt, 2048, 64, "sha512").toString("hex");
}

export const PASSWORD = "cobalt lantern 4821 walnut";
export const NEW_PASSWORD = "saffron meadow 7319 harbor";
export const THIRD_PASSWORD = "juniper cellar 5562 orbit";
export const FOURTH_PASSWORD = "tundra violin 9038 pepper";
export const WRONG_PASSWORD = "not the password at all";

/** What a leak check looks for. */
export interface Secrets {
  words: string[];
  passwords: string[];
}

/** The letters and digits of a text, lower case, single spaces: a URL-encoded, JSON or HTML copy of a
 * phrase reads the same. */
function flat(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, " ")
    .trim();
}

/** Which secrets occur in `haystack`: any 3 consecutive words, a password, the seed in hex. */
export function leaks(haystack: string, sec: Secrets): string[] {
  const raw = haystack.toLowerCase();
  const plain = ` ${flat(haystack)} `;
  const found: string[] = [];
  for (let i = 0; i + 3 <= sec.words.length; i++) {
    const triple = sec.words.slice(i, i + 3).map((w) => w.toLowerCase());
    if (plain.includes(` ${triple.join(" ")} `)) found.push(`words ${i + 1}-${i + 3}`);
  }
  sec.passwords.forEach((p, i) => {
    if (raw.includes(p.toLowerCase()) || plain.includes(` ${flat(p)} `)) found.push(`password #${i + 1}`);
  });
  if (sec.words.length === 24) {
    const seed = seedHex(sec.words);
    if (raw.includes(seed)) found.push("seed (hex)");
  }
  return found;
}

/** Everything a page saw, collected as it happens. */
export interface Collected {
  /** Every request: method, URL, headers, body. */
  requests: string[];
  console: string[];
  errors: string[];
  /** `securitypolicyviolation` events, as the page's own listener logged them. */
  violations: string[];
  /** What the wallet service answered: status and path (for a failure's report). */
  answers: string[];
}

/** Start collecting what `context` does: requests (the page's and its workers'), console messages (the page's
 * and the workers'), page errors and CSP violations. */
export function collect(context: BrowserContext): Collected {
  const got: Collected = { requests: [], console: [], errors: [], violations: [], answers: [] };
  context.on("response", (r) => {
    if (r.url().includes("/api/")) got.answers.push(`${r.status()} ${new URL(r.url()).pathname}`);
  });
  const note = (text: string) => {
    got.console.push(text);
    if (text.startsWith("CSP-VIOLATION")) got.violations.push(text);
  };
  context.on("request", (req) => {
    void req.allHeaders().then(
      (h) => got.requests.push(`${req.method()} ${req.url()}\n${JSON.stringify(h)}\n${req.postData() ?? ""}`),
      () => got.requests.push(`${req.method()} ${req.url()}\n${req.postData() ?? ""}`),
    );
  });
  const watch = (page: Page) => {
    page.on("console", (m) => note(`${m.type()}: ${m.text()}`));
    page.on("pageerror", (e) => got.errors.push(String(e)));
    page.on("worker", (w) => w.on("console", (m) => note(`${m.type()}: ${m.text()}`)));
  };
  context.pages().forEach(watch);
  context.on("page", watch);
  void context.addInitScript(() => {
    document.addEventListener("securitypolicyviolation", (e) => {
      console.log(`CSP-VIOLATION ${e.violatedDirective} ${e.blockedURI}`);
    });
  });
  return got;
}

/** The balance shown on the overview's name plate, in coins. */
export async function balance(page: Page): Promise<number> {
  const text = await page.locator(".figure-plate .figure-value").first().innerText();
  const n = Number.parseFloat(text.replace(/[\s   ,]/gu, "").replace(/[^0-9.].*$/u, ""));
  return Number.isFinite(n) ? n : Number.NaN;
}

export function heading(page: Page, name: string | RegExp) {
  return expect(page.getByRole("heading", { level: 1, name })).toBeVisible();
}

/** The main navigation's link. */
export function nav(page: Page, name: string) {
  return page.getByRole("navigation", { name: "Main" }).getByRole("link", { name, exact: true });
}

/** Show the 24 words and read them in order (the create flow's words screen). */
export async function readWords(page: Page): Promise<string[]> {
  await page.getByRole("button", { name: "Show the words" }).click();
  const list = page.getByRole("list", { name: "Recovery words, in order" });
  await expect(list.getByRole("listitem")).toHaveCount(24);
  return (await list.getByRole("listitem").allInnerTexts()).map((w) => w.trim().replace(/^\d+\s*/, ""));
}

/** The check step: the three positions asked (from the labels), answered from `words`. */
export async function answerCheck(page: Page, words: string[], opts: { wrong?: boolean } = {}) {
  // The heading is there a moment before the form: read the labels once all three are on the page.
  await expect(page.locator(".word-open label")).toHaveCount(3);
  const labels = await page.locator(".word-open label").evaluateAll((els) => els.map((e) => e.textContent ?? ""));
  const positions = labels.map((l) => Number(l.replace(/\D+/g, "")));
  expect(positions).toHaveLength(3);
  for (const n of positions) {
    await page.getByLabel(`Word ${n}`, { exact: true }).fill(opts.wrong ? "zzzz" : (words[n - 1] ?? ""));
  }
  await page.getByRole("button", { name: "Check", exact: true }).click();
}

/** The words screen up to the check (welcome → words → tick → Continue); returns the words. */
export async function toCheck(page: Page): Promise<string[]> {
  await page.goto("/");
  await page.getByRole("link", { name: "Create a wallet" }).click();
  const words = await readWords(page);
  await page.getByLabel("I have written down all 24 words, in order.").check();
  await page.getByRole("button", { name: "Continue", exact: true }).click();
  await heading(page, "Check your recovery words");
  return words;
}

/** Type the password twice and create; the page then shows the keep-data notice (where the browser may
 * delete the data) or the overview. `keepData: "stay"` stops on the notice. */
export async function setPasswordAndCreate(page: Page, password: string, opts: { keepData?: "continue" | "stay" } = {}) {
  await page.getByLabel("Wallet password", { exact: true }).fill(password);
  await page.getByLabel("Type it again", { exact: true }).first().fill(password);
  await page.getByRole("button", { name: "Create the wallet" }).click();
  const keep = page.getByRole("heading", { level: 1, name: "Keep a copy of your wallet" });
  const overview = page.getByRole("heading", { level: 1, name: "Overview" });
  await expect(keep.or(overview)).toBeVisible({ timeout: 90_000 });
  if (opts.keepData === "stay") return;
  if (await keep.isVisible()) await page.getByRole("button", { name: "Continue", exact: true }).click();
  await expect(overview).toBeVisible();
}

/** The whole create flow, from the welcome page to the overview; returns the words read off the screen. */
export async function createWallet(page: Page, password = PASSWORD): Promise<string[]> {
  const words = await toCheck(page);
  await answerCheck(page, words);
  await heading(page, "Set a password");
  await setPasswordAndCreate(page, password);
  return words;
}

/** The receive page's current address (read from the payment link, which has no group spacing). The
 * keep-data notice, when it comes first, is answered with "Continue". */
export async function receiveAddress(page: Page): Promise<string> {
  await nav(page, "Receive").click();
  const keep = page.getByRole("heading", { level: 1, name: "Keep a copy of your wallet" });
  const receive = page.getByRole("heading", { level: 1, name: "Receive" });
  await expect(keep.or(receive)).toBeVisible();
  if (await keep.isVisible()) {
    await page.getByRole("button", { name: "Continue", exact: true }).click();
    await expect(receive).toBeVisible();
  }
  const code = page.locator(".payment-link code");
  await expect(code).toBeVisible();
  const uri = (await code.innerText()).trim();
  return /^lataris:([^?]+)/.exec(uri)?.[1] ?? uri;
}

/** Unlock from the unlock screen. */
export async function unlock(page: Page, password = PASSWORD) {
  await page.getByLabel("Wallet password", { exact: true }).fill(password);
  await page.getByRole("button", { name: "Unlock", exact: true }).click();
}

/** The rail says signing is open ("Unlocked · 5 min"). */
export function unlockedChip(page: Page) {
  return page.getByRole("banner").getByText(/^Unlocked/);
}

/** The restore form: words, new password twice. */
export async function fillRestore(page: Page, words: string[], password: string) {
  await page.getByLabel("Recovery words", { exact: true }).fill(words.join(" "));
  await page.getByLabel("New wallet password", { exact: true }).fill(password);
  await page.getByLabel("Type it again", { exact: true }).first().fill(password);
  await page.getByRole("button", { name: "Restore the wallet" }).click();
}

/** Make the page believe it is hidden (or visible again): the page's own listeners see a
 * `visibilitychange`. */
export async function setHidden(page: Page, hidden: boolean) {
  await page.evaluate((h) => {
    Object.defineProperty(document, "visibilityState", { value: h ? "hidden" : "visible", configurable: true });
    Object.defineProperty(document, "hidden", { value: h, configurable: true });
    document.dispatchEvent(new Event("visibilitychange"));
  }, hidden);
}

/** The regtest core's test hooks, switched on per page load by the address: `/?fast=60` runs the
 * auto-lock's clock 60 times as fast (5 minutes idle: 5 s; 60 s hidden: 1 s; 15 minutes hidden: 15 s),
 * `/?failat=3` makes a replacing restore fail at step 3. A reload to a plain address turns them off. */
export function testHooks(context: BrowserContext) {
  return context.addInitScript(() => {
    const q = new URLSearchParams(location.search);
    const w = window as unknown as { __LTR_TEST_TIME_SCALE?: number; __LTR_TEST_FAIL_AT?: number };
    const fast = Number(q.get("fast"));
    if (fast >= 1) w.__LTR_TEST_TIME_SCALE = fast;
    const failAt = Number(q.get("failat"));
    if (failAt >= 1) w.__LTR_TEST_FAIL_AT = failAt;
  });
}

/** Wait for every button that says it is busy to finish (a key derivation or a scan). */
export async function settled(page: Page, ms = 90_000) {
  await page.waitForTimeout(400);
  await page.waitForFunction(() => !document.querySelector("button[aria-busy='true']"), undefined, { timeout: ms });
}

/** No WCAG 2.2 A/AA violations axe can detect. */
export async function accessible(page: Page, what = "") {
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"])
    .analyze();
  expect(
    results.violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`),
    `axe ${what}`,
  ).toEqual([]);
}

/** Nothing wider than the viewport. */
export async function fitsWidth(page: Page, what = "") {
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  expect(overflow, `horizontal overflow ${what}`).toBeLessThanOrEqual(1);
}
