// What the browser wallet must never let out, and what its page policy must stop. One wallet is created,
// funded, spent from, locked, closed and restored; after each step every place a secret could land is read:
//   (1) every request: URL, headers, body            (2) web storage, cookies, history state, the URL
//   (3) Cache Storage, each cached body              (4) the raw bytes of every IndexedDB store
//   (5) console messages and page errors             (6) the clipboard (after create, check, restore)
//   (7) the DOM, after the check and after the lock
// for any 3 consecutive recovery words, a password, or the seed (BIP-39 PBKDF2, in hex and as raw bytes).
// Then the page policy (wallet.caddy's CSP and Trusted Types) is provoked.

import { type BrowserContext, expect, type Page, test } from "@playwright/test";
import { readFileSync } from "node:fs";
import {
  answerCheck,
  balance,
  type Collected,
  collect,
  explorerCaughtUp,
  heading,
  keysAsked,
  leaks,
  loadState,
  mine,
  nav,
  NEW_PASSWORD,
  openContext,
  pay,
  PASSWORD,
  receiveAddress,
  requestText,
  type Secrets,
  serverRequests,
  seedHex,
  setHidden,
  setPasswordAndCreate,
  testHooks,
  toCheck,
  unlock,
  unlockedChip,
  WALLET_CADDY,
  fillRestore,
} from "./harness";

const s = loadState();
test.describe.configure({ mode: "serial" });

let context: BrowserContext;
let page: Page;
let got: Collected;
let words: string[] = [];
const secrets: Secrets = { words: [], passwords: [] };

test.beforeAll(async ({ browser }) => {
  context = await openContext(browser, s, { permissions: ["clipboard-read", "clipboard-write"] });
  await testHooks(context);
  got = collect(context);
  page = await context.newPage();
});

test.afterAll(async () => {
  await context.close();
});

// A failed test says what the wallet service answered last.
test.afterEach(async ({}, info) => {
  if (info.status === info.expectedStatus) return;
  const all = (await serverRequests(s)).filter((q) => q.url.startsWith("/api/"));
  const asked = (q: { body: string }) => (JSON.parse(q.body || "{}") as { keys?: string[] }).keys ?? [];
  const history = all.filter((q) => q.url.endsWith("/history"));
  const ok = history.filter((q) => q.status === 200);
  console.log(
    `history: ${history.length} requests, ${ok.length} answered, ${history.length - ok.length} refused; ` +
      `${ok.reduce((n, q) => n + asked(q).length, 0)} keys answered, ${new Set(ok.flatMap(asked)).size} distinct`,
  );
  const tail = all
    .slice(-25)
    .map((q) => `${q.status} ${q.method} ${q.url} ${q.method === "POST" ? q.body.length : ""} ${q.answer ?? ""} retry-after=${q.retryAfter ?? "-"}`);
  console.log(`wallet service answers (last 25):\n${tail.join("\n")}`);
});

/** The DOM as a person or a script sees it: markup, text, and what is typed into fields. */
function domText(p: Page): Promise<string> {
  return p.evaluate(() =>
    [
      document.documentElement.outerHTML,
      document.body.innerText,
      document.title,
      ...[...document.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>("input, textarea")].map((e) => e.value),
    ].join("\n"),
  );
}

/** Everything in Cache Storage: each cache, each request URL, each text-like body. */
function cacheText(p: Page): Promise<string> {
  return p.evaluate(async () => {
    let out = "";
    for (const name of await caches.keys()) {
      out += `cache ${name}\n`;
      const cache = await caches.open(name);
      for (const req of await cache.keys()) {
        out += `${req.url}\n`;
        const res = await cache.match(req);
        const type = res?.headers.get("content-type") ?? "";
        if (res && /text|json|javascript|xml|svg/.test(type)) out += `${await res.text()}\n`;
      }
    }
    return out;
  });
}

/** Every key and value of every IndexedDB store, strings as they are and bytes both as hex and as raw
 * (latin-1) text, so a plain word or a raw seed in a ciphertext's place would show. */
function indexedDbText(p: Page): Promise<{ text: string; hex: string; stores: string[] }> {
  return p.evaluate(async () => {
    const hexOf = (b: Uint8Array) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
    const raw = (b: Uint8Array) => {
      let t = "";
      for (const x of b) t += String.fromCharCode(x);
      return t;
    };
    let text = "";
    let hex = "";
    const stores: string[] = [];
    const walk = (v: unknown, seen: Set<unknown>): void => {
      if (v === null || v === undefined) return;
      if (typeof v === "string") {
        text += `${v}\n`;
        return;
      }
      if (typeof v === "number" || typeof v === "boolean" || typeof v === "bigint") {
        text += `${String(v)}\n`;
        return;
      }
      const bytes = v instanceof ArrayBuffer ? new Uint8Array(v) : ArrayBuffer.isView(v) ? new Uint8Array(v.buffer, v.byteOffset, v.byteLength) : null;
      if (bytes) {
        hex += `${hexOf(bytes)}\n`;
        text += `${raw(bytes)}\n`;
        return;
      }
      if (typeof v === "object") {
        if (seen.has(v)) return;
        seen.add(v);
        for (const [k, x] of Object.entries(v)) {
          text += `${k}\n`;
          walk(x, seen);
        }
      }
    };
    for (const info of await indexedDB.databases()) {
      if (!info.name) continue;
      const name = info.name;
      const db = await new Promise<IDBDatabase>((res, rej) => {
        const q = indexedDB.open(name);
        q.onsuccess = () => res(q.result);
        q.onerror = () => rej(q.error);
      });
      for (const store of Array.from(db.objectStoreNames)) {
        stores.push(`${name}/${store}`);
        const os = db.transaction(store, "readonly").objectStore(store);
        await new Promise<void>((res, rej) => {
          const c = os.openCursor();
          c.onsuccess = () => {
            const cur = c.result;
            if (!cur) return res();
            walk(cur.key, new Set());
            walk(cur.value, new Set());
            cur.continue();
          };
          c.onerror = () => rej(c.error);
        });
      }
      db.close();
    }
    return { text, hex, stores };
  });
}

/** Read every surface and report which secrets it holds. `dom` also reads the page itself. */
async function scan(label: string, opts: { dom?: boolean } = {}) {
  await page.waitForTimeout(600);
  await page.bringToFront();
  const idb = await indexedDbText(page);
  expect(idb.stores.length, `${label}: the vault's stores`).toBeGreaterThan(0);
  const seedRaw = secrets.words.length === 24 ? Buffer.from(seedHex(secrets.words), "hex").toString("latin1") : "";
  const surfaces: Record<string, string> = {
    // The server's own log: it holds the workers' requests too, which the browser's events do not.
    "requests (URL, headers, body)": `${requestText(await serverRequests(s))}\n${got.requests.join("\n")}`,
    "console and page errors": [...got.console, ...got.errors].join("\n"),
    "web storage": await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }])),
    cookies: JSON.stringify(await context.cookies()),
    "history state and URL": await page.evaluate(() => `${JSON.stringify(history.state)}\n${location.href}`),
    "Cache Storage": await cacheText(page),
    "IndexedDB (text)": idb.text,
    "IndexedDB (hex)": idb.hex,
    clipboard: await page.evaluate(() => navigator.clipboard.readText().catch(() => "")),
  };
  if (opts.dom) surfaces.DOM = await domText(page);
  const found = Object.entries(surfaces).flatMap(([name, text]) => leaks(text, secrets).map((l) => `${name}: ${l}`));
  if (seedRaw && idb.text.includes(seedRaw)) found.push("IndexedDB: the raw seed");
  expect(found, `leaks ${label}`).toEqual([]);
  // The vault is where the wallet lives: a store holds it, as ciphertext.
  return idb;
}

test("create: nothing leaks after the words, the check and the create", async () => {
  words = await toCheck(page);
  secrets.words = words;
  // The words are on the clipboard nowhere (the panel has no copy button and blocks copy).
  await scan("after the words (no password yet)");
  await answerCheck(page, words);
  await heading(page, "Set a password");
  // The DOM after the check holds no word, and the clipboard none.
  await scan("after the check", { dom: true });
  secrets.passwords.push(PASSWORD);
  await setPasswordAndCreate(page, PASSWORD);
  const idb = await scan("after create", { dom: true });
  expect(idb.stores.some((n) => n.endsWith("/vault"))).toBe(true);
});

test("send: nothing leaks after a payment is signed and broadcast", async () => {
  const address = await receiveAddress(page);
  await pay(s, address, "20");
  await mine(s, 1);
  await explorerCaughtUp(s);
  await nav(page, "Overview").click();
  await expect.poll(() => balance(page), { timeout: 60_000 }).toBe(20);

  await nav(page, "Send").click();
  await page.getByLabel("Pay to").fill(s.recipient);
  await page.getByLabel("Amount (LTR)").fill("3");
  await page.getByRole("button", { name: "Review payment" }).click();
  await heading(page, "Check the payment");
  await page.getByRole("button", { name: "Send payment" }).click();
  await heading(page, "Payment sent");
  await scan("after send", { dom: true });
  // The broadcast went to the wallet service as a transaction, and nothing but that.
  const sent = (await serverRequests(s)).filter((q) => q.method === "POST" && q.url === "/api/wallet/v1/broadcast");
  expect(sent.length).toBeGreaterThan(0);
});

test("lock: nothing leaks after signing is locked", async () => {
  await nav(page, "Overview").click();
  await page.getByRole("button", { name: "Lock now" }).click();
  await expect(page.getByRole("link", { name: /Locked/ })).toBeVisible();
  await scan("after lock", { dom: true });
});

test("unlock: nothing leaks after the password is typed again", async () => {
  await page.getByRole("link", { name: /Locked/ }).click();
  await heading(page, "Unlock your wallet");
  await unlock(page);
  await expect(unlockedChip(page)).toBeVisible();
  await scan("after unlock", { dom: true });
});

test("close: nothing leaks after the vault closes on its own", async () => {
  // The fast clock for this load: hidden for 15 minutes is 90 s here, and 5 minutes idle are 30 s, so that a slow
  // machine sees the wallet open first.
  await page.goto("/?fast=10");
  await heading(page, "Unlock your wallet");
  await unlock(page);
  await expect(unlockedChip(page)).toBeVisible();
  await setHidden(page, true);
  await expect(page.getByRole("heading", { level: 1, name: "Unlock your wallet" })).toBeVisible({ timeout: 120_000 });
  await setHidden(page, false);
  await scan("after close", { dom: true });
});

test("restore: nothing leaks after the words are typed back into a new vault", async () => {
  await unlock(page);
  await heading(page, "Overview");
  await nav(page, "Settings").click();
  await page.getByRole("button", { name: "Remove from this browser" }).click();
  await page.getByRole("button", { name: "Yes, remove the wallet" }).click();
  await heading(page, "Set up your wallet");
  await scan("after removing the wallet", { dom: true });

  await page.getByRole("link", { name: "Restore from recovery words" }).click();
  secrets.passwords.push(NEW_PASSWORD);
  const before = await keysAsked(s);
  await fillRestore(page, words, NEW_PASSWORD);
  await expect(page.getByText("Restored 1 address, last used index 0")).toBeVisible({ timeout: 150_000 });
  const after = await keysAsked(s);
  await page.getByRole("button", { name: "Continue", exact: true }).click();
  await heading(page, "Overview");
  await scan("after restore", { dom: true });
  // The service lets a visitor ask about 20,000 keys in 10 minutes and says a restore's 5,000-address window fits
  // (docs/EXPLORER.md): one restore asks each of its ~10,000 keys about once.
  const asked = after.asked - before.asked;
  console.log(`one restore asked ${asked} keys in answered requests`);
  expect(asked).toBeLessThanOrEqual(12_000);
});

test("the page broke no rule of its policy during all of that", async () => {
  expect(got.violations).toEqual([]);
  expect(got.errors).toEqual([]);
});

/** wallet.caddy's `header { … }` block, as `Name "value"` pairs. */
function caddyHeaders(): Record<string, string> {
  const block = /^\theader \{\n([\s\S]*?)^\t\}/m.exec(readFileSync(WALLET_CADDY, "utf8"));
  if (!block?.[1]) throw new Error("no header block in wallet.caddy");
  const out: Record<string, string> = {};
  for (const line of block[1].split("\n")) {
    const m = /^\s*([A-Za-z-]+) "(.*)"\s*$/.exec(line);
    if (m?.[1] && m[2] !== undefined) out[m[1].toLowerCase()] = m[2];
  }
  return out;
}

test("headers: the page carries wallet.caddy's CSP and camera=(self); /api is closed but the wallet service", async () => {
  const want = caddyHeaders();
  const res = await context.request.get("/");
  expect(res.status()).toBe(200);
  const h = res.headers();
  expect(h["content-security-policy"]).toBe(want["content-security-policy"]);
  expect(h["content-security-policy"]).toContain("require-trusted-types-for 'script'");
  expect(h["content-security-policy"]).toContain("trusted-types lataris-vault lataris-sw");
  expect(h["content-security-policy"]).toContain("script-src 'self' 'wasm-unsafe-eval';");
  expect(h["content-security-policy"]).not.toContain("'unsafe-eval'");
  expect(h["content-security-policy"]).not.toContain("'unsafe-inline'");
  expect(h["permissions-policy"]).toBe(want["permissions-policy"]);
  expect(h["permissions-policy"]).toContain("camera=(self)");
  expect(h["integrity-policy"]).toBe(want["integrity-policy"]);
  expect(h["cross-origin-opener-policy"]).toBe("same-origin");
  expect(h["cross-origin-resource-policy"]).toBe("same-origin");
  // A deep link falls back to the app, with the same headers.
  const deep = await context.request.get("/receive");
  expect(deep.status()).toBe(200);
  expect(deep.headers()["content-security-policy"]).toBe(want["content-security-policy"]);
  // The wallet service and the region hint pass through; no other /api path does.
  const tip = await context.request.get("/api/wallet/v1/tip");
  expect(tip.status()).toBe(200);
  expect(tip.headers()["cache-control"]).toBe("no-store");
  expect(((await tip.json()) as { network: string }).network).toBe("regtest");
  expect((await context.request.get("/api/region")).status()).toBe(200);
  expect((await context.request.get("/api/health")).status()).toBe(404);
  expect((await context.request.get("/api/blocks")).status()).toBe(404);
});

test("Trusted Types and the CSP stop an injected sink and an injected script", async () => {
  // Code that Playwright evaluates arrives through DevTools, which Chrome exempts from the page's CSP, so eval()
  // and new Function() cannot be tried from here; the CSP's script-src (no 'unsafe-eval') is asserted by the
  // headers test above. The sinks below are the page's own and are refused.
  const r = await page.evaluate(() => {
    const out: { html: string; script: string; ran: boolean } = { html: "", script: "", ran: false };
    try {
      document.body.innerHTML = "<b>x</b>";
      out.html = "no error";
    } catch (e) {
      out.html = (e as Error).name;
    }
    const w = window as unknown as { __ran?: boolean };
    try {
      const el = document.createElement("script");
      el.textContent = "window.__ran = true";
      document.head.append(el);
      out.script = "no error";
    } catch (e) {
      out.script = (e as Error).name;
    }
    out.ran = w.__ran === true;
    return out;
  });
  expect(r.html).toBe("TypeError");
  expect(r.script).toBe("TypeError");
  expect(r.ran).toBe(false);
  // (Refusals of code evaluated through DevTools raise the TypeError but no securitypolicyviolation event.)
  // The wallet underneath is untouched.
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
});
